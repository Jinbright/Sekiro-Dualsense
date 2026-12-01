// SPDX-License-Identifier: GPL-3.0-or-later

//! Where does the ~100 ms between "trigger" and "the pad moves" go?
//!
//!   queue  = trigger -> the moment the audio driver says that frame is playing
//!   device = that moment -> first accelerometer movement
//!
//! The queue part is Windows/driver buffering (tunable); the device part is USB, the pad's own
//! processing and the sensor, and no setting can remove it.

use crate::audio::{self, Mode};
use crate::{hid, ms, qpc, qpf, sleep_ms};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::{mpsc, Arc};
use windows::core::{Interface, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;

const PULSE_FRAMES: u64 = 1440; // 30 ms at 48 kHz

struct Diag {
    trigger: AtomicU32,
    /// QPC of the trigger, frame index where the pulse starts, and (position, qpc) clock samples.
    start_frame: AtomicU64,
    clock: std::sync::Mutex<Vec<(u64, i64)>>,
    stop: AtomicBool,
    written: AtomicI64,
}

unsafe fn pcm16x4() -> WAVEFORMATEXTENSIBLE {
    let sub = windows::core::GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX { wFormatTag: 0xFFFE, nChannels: 4, nSamplesPerSec: 48000, nAvgBytesPerSec: 384000, nBlockAlign: 8, wBitsPerSample: 16, cbSize: 22 },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 16 },
        dwChannelMask: 0x33,
        SubFormat: sub,
    }
}

unsafe fn run(mode: Mode, d: Arc<Diag>, tx: mpsc::Sender<Result<String>>) -> Result<()> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    let dev = audio::find_device()?;
    let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let mix = client.GetMixFormat()?;
    let ex = pcm16x4();
    let (mut def, mut min) = (0, 0);
    client.GetDevicePeriod(Some(&mut def), Some(&mut min))?;
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    if mode == Mode::SharedRaw || mode == Mode::SharedRawLow {
        let props = AudioClientProperties {
            cbSize: size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Other,
            Options: AUDCLNT_STREAMOPTIONS_RAW,
        };
        client.cast::<IAudioClient2>()?.SetClientProperties(&props)?;
    }
    let fmt: *const WAVEFORMATEX = match mode {
        Mode::Shared | Mode::SharedRaw => {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, mix, None)?;
            mix
        }
        Mode::SharedLowLatency | Mode::SharedRawLow => {
            let c3: IAudioClient3 = client.cast()?;
            let (mut dp, mut fp, mut mn, mut mx) = (0, 0, 0, 0);
            c3.GetSharedModeEnginePeriod(mix, &mut dp, &mut fp, &mut mn, &mut mx)?;
            c3.InitializeSharedAudioStream(flags, mn, mix, None)?;
            mix
        }
        Mode::Exclusive => {
            let mut dur = min;
            if let Err(e) = client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, dur, dur, &ex.Format, None) {
                if e.code() != AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                    return Err(e);
                }
                let n = client.GetBufferSize()?;
                dur = (1e7 * n as f64 / 48000.0).round() as i64;
                client = dev.Activate(CLSCTX_ALL, None)?;
                client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, dur, dur, &ex.Format, None)?;
            }
            &ex.Format
        }
    };
    let w = fmt.read_unaligned();
    let (ch, is_float) = (w.nChannels as usize, w.wBitsPerSample == 32);
    let ev = CreateEventW(None, false, false, PCWSTR::null())?;
    client.SetEventHandle(ev)?;
    let total = client.GetBufferSize()?;
    let rc: IAudioRenderClient = client.GetService()?;
    let clock: IAudioClock = client.GetService()?;
    let f = clock.GetFrequency()?;
    let mut task = 0;
    let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task);
    let mut written: u64 = 0;
    let mut pulse_at: Option<u64> = None;
    let fill = |n: u32, pulse: &mut Option<u64>, written: &mut u64| -> Result<()> {
        if d.trigger.swap(0, SeqCst) != 0 {
            *pulse = Some(*written);
            d.start_frame.store(*written, SeqCst);
        }
        let p = rc.GetBuffer(n)?;
        for k in 0..n as u64 {
            let s = match *pulse {
                Some(st) if *written + k >= st && *written + k < st + PULSE_FRAMES => {
                    let t = (*written + k - st) as f32 / 48000.0;
                    0.95 * (std::f32::consts::TAU * 70.0 * t).sin()
                }
                _ => 0.0,
            };
            for c in 0..ch {
                let v = if c >= 2 { s } else { 0.0 };
                let i = k as usize * ch + c;
                if is_float {
                    (p as *mut f32).add(i).write_unaligned(v);
                } else {
                    (p as *mut i16).add(i).write_unaligned((v * 32767.0) as i16);
                }
            }
        }
        *written += n as u64;
        rc.ReleaseBuffer(n, 0)
    };
    fill(total, &mut pulse_at, &mut written)?;
    client.Start()?;
    let _ = tx.send(Ok(format!("buffer {:.1} ms, clock {} Hz", total as f64 / 48.0, f)));
    while !d.stop.load(SeqCst) {
        if WaitForSingleObject(ev, 200) != WAIT_OBJECT_0 {
            continue;
        }
        let n = if mode == Mode::Exclusive { total } else { total - client.GetCurrentPadding()? };
        if n > 0 {
            fill(n, &mut pulse_at, &mut written)?;
        }
        d.written.store(written as i64, SeqCst);
        let (mut p, mut q) = (0u64, 0u64);
        if clock.GetPosition(&mut p, Some(&mut q)).is_ok() {
            let mut c = d.clock.lock().unwrap();
            // position in frames, QPC in ticks (the API returns 100 ns units)
            c.push(((p as f64 / f as f64 * 48000.0) as u64, q as i64));
            if c.len() > 4000 {
                c.drain(..2000);
            }
        }
    }
    client.Stop()?;
    CoTaskMemFree(Some(mix as *const _));
    Ok(())
}

/// When did the clock say that frame was playing? Linear interpolation between samples.
fn played_at(c: &[(u64, i64)], frame: u64) -> Option<i64> {
    let i = c.iter().position(|s| s.0 >= frame)?;
    if i == 0 {
        return Some(c[0].1);
    }
    let (a, b) = (c[i - 1], c[i]);
    let frac = (frame - a.0) as f64 / (b.0 - a.0).max(1) as f64;
    Some(a.1 + ((b.1 - a.1) as f64 * frac) as i64)
}

fn med(v: &mut Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.total_cmp(b));
    if v.is_empty() { f64::NAN } else { v[v.len() / 2] }
}

pub fn run_all() -> Result<()> {
    let h = hid::Reader::open()?;
    let _ = h.write_flags(0x00);
    sleep_ms(400);
    // Baseline noise: threshold = 4x the 99th percentile of a still pad.
    let q0 = qpc();
    sleep_ms(1200);
    let mut j: Vec<f64> = h.jerk_since(q0).into_iter().map(|x| x.1).collect();
    j.sort_by(|a, b| a.total_cmp(b));
    let thr = (j[(j.len() as f64 * 0.99) as usize] * 4.0).max(150.0);
    println!("IMU threshold {thr:.0}, report interval ~{:.1} ms\n", 1000.0 / h.rate().max(1.0));

    println!("1) references that do not use Windows audio at all");
    for (name, v2) in [("HID rumble, v1", false), ("HID rumble, v2 (firmware smoothing off)", true)] {
        let mut on = vec![];
        for _ in 0..16 {
            sleep_ms(330);
            let t = qpc();
            if v2 {
                h.write_rumble_v2(220)?;
            } else {
                h.write_rumble(220)?;
            }
            sleep_ms(40);
            if v2 {
                h.write_rumble_v2(0)?;
            } else {
                h.write_rumble(0)?;
            }
            sleep_ms(120);
            if let Some((th, _)) = h.jerk_since(t).into_iter().find(|x| x.1 > thr) {
                on.push(ms(th - t));
            }
        }
        println!("   {name:<42} detected {:>2}/16, onset median {:>5.1} ms", on.len(), med(&mut on));
        let _ = h.write_flags(0x00);
        sleep_ms(300);
    }

    println!("\n2) audio path: queue + device\n   {:<18} {:>9} {:>8} {:>8} {:>8}   {}", "mode", "queue", "device", "total", "detected", "(median ms)");
    for m in [Mode::SharedRawLow, Mode::SharedRaw, Mode::Exclusive, Mode::SharedLowLatency, Mode::Shared] {
        let d = Arc::new(Diag { trigger: AtomicU32::new(0), start_frame: AtomicU64::new(0), clock: std::sync::Mutex::new(vec![]), stop: AtomicBool::new(false), written: AtomicI64::new(0) });
        let (tx, rx) = mpsc::channel();
        let d2 = d.clone();
        let th = std::thread::spawn(move || unsafe {
            let tx2 = tx.clone();
            if let Err(e) = run(m, d2, tx) {
                let _ = tx2.send(Err(e));
            }
        });
        let desc = match rx.recv().unwrap() {
            Ok(s) => s,
            Err(e) => {
                println!("   {m:?}: unavailable ({e})");
                let _ = th.join();
                continue;
            }
        };
        sleep_ms(500);
        let (mut q, mut dv, mut tot, mut ok) = (vec![], vec![], vec![], 0);
        for k in 0..24u64 {
            sleep_ms(330 + (k * 41) % 80);
            d.clock.lock().unwrap().clear();
            sleep_ms(15);
            let t = qpc();
            d.trigger.store(1, SeqCst);
            sleep_ms(260);
            let sf = d.start_frame.load(SeqCst);
            let c = d.clock.lock().unwrap().clone();
            let onset = h.jerk_since(t).into_iter().find(|x| x.1 > thr);
            if let (Some(play), Some((o, _))) = (played_at(&c, sf), onset) {
                q.push(ms(play - t));
                dv.push(ms(o - play));
                tot.push(ms(o - t));
                ok += 1;
            }
        }
        d.stop.store(true, SeqCst);
        let _ = th.join();
        println!("   {:<18} {:>7.1}ms {:>6.1}ms {:>6.1}ms {:>5}/24    {}", format!("{m:?}"), med(&mut q), med(&mut dv), med(&mut tot), ok, desc);
        sleep_ms(500);
    }
    let _ = qpf();
    Ok(())
}
