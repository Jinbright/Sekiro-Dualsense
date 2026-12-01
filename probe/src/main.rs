// SPDX-License-Identifier: GPL-3.0-or-later

//! Phase-0 probe for DualSense haptics over USB audio.
//!
//!   probe info      endpoint formats, periods, volume, HID caps (sends nothing)
//!   probe latency   trigger -> accelerometer latency for each WASAPI mode
//!   probe sides     left-only / right-only actuator separation
//!   probe conflict  does HID "compatible vibration" mode mute audio haptics?
//!   probe feel      plays candidate patterns for a human to judge

mod audio;
mod hid;
mod config;
mod trigger;
mod trigctl;
mod serve;
mod latdiag;
mod udptest;
mod record;

use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;
use windows::core::Result;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

pub fn qpc() -> i64 {
    let mut v = 0;
    unsafe { QueryPerformanceCounter(&mut v).unwrap() };
    v
}
pub fn qpf() -> f64 {
    let mut v = 0;
    unsafe { QueryPerformanceFrequency(&mut v).unwrap() };
    v as f64
}
pub fn ms(ticks: i64) -> f64 {
    ticks as f64 * 1000.0 / qpf()
}
pub fn sleep_ms(v: u64) {
    std::thread::sleep(Duration::from_millis(v));
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((sorted.len() - 1) as f64 * p).round() as usize]
}

struct Baseline {
    threshold: f64,
    median: f64,
}

/// Jerk (sample-to-sample accel change) statistics while nothing is playing.
fn baseline(h: &hid::Reader, dur_ms: u64) -> Baseline {
    let t0 = qpc();
    sleep_ms(dur_ms);
    let mut j = h.jerk_since(t0).into_iter().map(|x| x.1).collect::<Vec<_>>();
    j.sort_by(|a, b| a.total_cmp(b));
    let p99 = pct(&j, 0.99);
    // Well clear of the quiet-noise p99, with a floor for a perfectly still pad.
    Baseline { threshold: (p99 * 2.0).max(60.0), median: pct(&j, 0.5) }
}

struct Run {
    lat: Vec<f64>,
    pickup: Vec<f64>,
    tried: u32,
    noisy: u32,
}

/// Fire `n` pulses at random instants; time until the accelerometer reacts.
fn pulses(h: &hid::Reader, s: &audio::Stream, b: &Baseline, n: u32, pattern: u32) -> Run {
    let mut r = Run { lat: vec![], pickup: vec![], tried: 0, noisy: 0 };
    let mut seed = qpc() as u64 | 1;
    for _ in 0..n {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        sleep_ms(360 + seed % 130);
        let quiet_from = qpc() - (0.060 * qpf()) as i64;
        if h.jerk_since(quiet_from).iter().any(|x| x.1 > b.threshold) {
            r.noisy += 1; // pad is being moved; this trial would be meaningless
            continue;
        }
        r.tried += 1;
        let t = qpc();
        s.trigger(pattern);
        sleep_ms(330);
        let hit = h.jerk_since(t).into_iter().find(|x| x.1 > b.threshold);
        let p = s.pickup_qpc.load(SeqCst);
        if p >= t {
            r.pickup.push(ms(p - t));
        }
        if let Some((th, _)) = hit {
            r.lat.push(ms(th - t));
        }
    }
    r.lat.sort_by(|a, b| a.total_cmp(b));
    r.pickup.sort_by(|a, b| a.total_cmp(b));
    r
}

fn print_run(label: &str, r: &Run) {
    println!(
        "{label:<26} detected {:>2}/{:<2} noisy-skipped {:<2} | latency ms  min {:>5.1}  p50 {:>5.1}  p90 {:>5.1}  max {:>5.1} | app->buffer p50 {:>4.1}",
        r.lat.len(), r.tried, r.noisy,
        pct(&r.lat, 0.0), pct(&r.lat, 0.5), pct(&r.lat, 0.9), pct(&r.lat, 1.0),
        pct(&r.pickup, 0.5)
    );
}

fn cmd_latency() -> Result<()> {
    let h = hid::Reader::open()?;
    sleep_ms(300);
    println!("IMU report rate: {:.0} Hz", h.rate());
    let b = baseline(&h, 1500);
    println!("quiet jerk median {:.0}, detection threshold {:.0} (raw accel units)\n", b.median, b.threshold);
    // Control: same detector, nothing played. Must be ~0 or the numbers below mean nothing.
    if let Ok(s) = audio::Stream::open(audio::Mode::Shared) {
        print_run("CONTROL (silence)", &pulses(&h, &s, &b, 15, audio::P_SILENCE));
    }
    for m in [audio::Mode::Shared, audio::Mode::SharedRaw, audio::Mode::SharedLowLatency, audio::Mode::Exclusive] {
        match audio::Stream::open(m) {
            Ok(s) => {
                sleep_ms(300);
                println!("  [{}]", s.desc);
                print_run(&format!("{m:?}"), &pulses(&h, &s, &b, 40, audio::P_PULSE));
                if s.glitches.load(SeqCst) > 0 {
                    println!("  late wakeups: {}", s.glitches.load(SeqCst));
                }
            }
            Err(e) => println!("{m:?}: unavailable ({e})"),
        }
        sleep_ms(400);
    }
    Ok(())
}

fn cmd_sides() -> Result<()> {
    let h = hid::Reader::open()?;
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    sleep_ms(400);
    for (name, p) in [("left only (ch3)", audio::P_LEFT), ("right only (ch4)", audio::P_RIGHT), ("both", audio::P_PULSE), ("front ch1/2 (speaker)", audio::P_FRONT)] {
        let (mut acc, mut gy) = (0.0, 0.0);
        let n = 12;
        for _ in 0..n {
            sleep_ms(280);
            let q0 = h.energy(qpc() - (0.10 * qpf()) as i64, qpc());
            let t = qpc();
            s.trigger(p);
            sleep_ms(330);
            let e = h.energy(t + (0.06 * qpf()) as i64, t + (0.20 * qpf()) as i64);
            acc += e.0 - q0.0;
            gy += e.1 - q0.1;
        }
        println!("{name:<24} accel energy above quiet {:>8.0}   gyro {:>8.0}", acc / n as f64, gy / n as f64);
    }
    Ok(())
}

fn cmd_conflict() -> Result<()> {
    let h = hid::Reader::open()?;
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    sleep_ms(400);
    let b = baseline(&h, 1200);
    print_run("1 audio haptics, as found", &pulses(&h, &s, &b, 12, audio::P_PULSE));
    h.write_flags(0x03)?; // COMPATIBLE_VIBRATION | HAPTICS_SELECT, motors = 0
    sleep_ms(120);
    print_run("2 after rumble-mode report", &pulses(&h, &s, &b, 12, audio::P_PULSE));
    h.write_flags(0x00)?; // nothing selected
    sleep_ms(120);
    print_run("3 after neutral report", &pulses(&h, &s, &b, 12, audio::P_PULSE));
    h.write_flags(0x02)?; // HAPTICS_SELECT alone
    sleep_ms(120);
    print_run("4 after HAPTICS_SELECT only", &pulses(&h, &s, &b, 12, audio::P_PULSE));
    h.write_flags(0x00)?;
    Ok(())
}

fn cmd_feel() -> Result<()> {
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    let pad = hid::Pad::watch(|_| {})?; // also used to leave rumble mode, which mutes audio haptics
    println!("握好手柄。每个样本播放 3 次。\n");
    sleep_ms(2500);
    for (name, p) in [
        ("弹刀 新版：重击 + 颤动余鸣（默认）", audio::P_DEFLECT), ("弹刀 旧版", audio::P_DEFLECT_OLD),
        ("弹刀 B：两下急促脆响", audio::P_DEFLECT2),
        ("格挡 A：一下低沉闷响，无余振（默认）", audio::P_BLOCK),
        ("格挡 B：旧版，短促闷响", audio::P_BLOCK2),
        ("砍中 A：咬入 + 拖曳（默认）", audio::P_SLASH),
        ("砍中 B：一下重击", audio::P_SLASH2),
        ("被防住：硬碰 + 回弹", audio::P_CLASH),
    ] {
        println!("{name}");
        for _ in 0..3 {
            let _ = pad.write_flags(0x00);
            s.trigger(p);
            sleep_ms(1500);
        }
        sleep_ms(700);
    }
    Ok(())
}

fn main() -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
    match std::env::args().nth(1).as_deref() {
        Some("info") => {
            audio::info()?;
            hid::info()
        }
        Some("latency") => cmd_latency(),
        Some("sides") => cmd_sides(),
        Some("trace") => cmd_trace(),
        Some("hidref") => cmd_hidref(),
        Some("conflict") => cmd_conflict(),
        Some("feel") => cmd_feel(),
        Some("serve") => serve::run(),
        Some("replay") => {
            serve::replay();
            Ok(())
        }
        Some("fake") => cmd_fake(),
        Some("listen") => cmd_listen(),
        Some("extract") => cmd_extract(),
        Some("recpid") => cmd_recpid(),
        Some("flood") => cmd_flood(),
        Some("sparse") => cmd_sparse(),
        Some("udptest") => { udptest::run(); Ok(()) }
        Some("latdiag") => latdiag::run_all(),
        Some("prio") => cmd_prio(),
        Some("triggers") => cmd_triggers(),
        Some("pulse") => cmd_pulse(),
        Some("sweep") => cmd_sweep(),
        Some("rank") => cmd_rank(),
        Some("playone") => cmd_playone(),
        Some("coherence") => cmd_coherence(),
        Some("record") => cmd_record(),
        Some("rectest") => cmd_rectest(),
        Some("speaker") => cmd_speaker(),
        Some("energy") => cmd_energy(),
        Some("buttons") => cmd_buttons(),
        Some("steammode") => cmd_steammode(),
        _ => {
            println!("usage: companion serve <log> <seconds>   run the mod
       probe info|feel|energy|sweep|latency|latdiag|replay|pulse|triggers|record|rank  (see docs/DEVELOPMENT.md)");
            Ok(())
        }
    }
}

fn show(label: &str, bins: &[(f64, f64)]) {
    let avg: Vec<f64> = bins.iter().map(|b| b.0 / b.1.max(1.0)).collect();
    let peak = avg.iter().cloned().fold(1.0, f64::max);
    let lv = [' ', '.', ':', '-', '=', '+', '*', '#', '%', '@'];
    let line: String = avg.iter().map(|v| lv[((v / peak) * 9.0).round() as usize]).collect();
    let thr = avg[..2].iter().sum::<f64>() / 2.0 + peak * 0.15;
    let on = avg.iter().position(|v| *v > thr).map(|i| i as f64 * 4.0);
    let off = avg.iter().rposition(|v| *v > thr).map(|i| i as f64 * 4.0 + 4.0);
    println!("{label:<18} peak {peak:>7.0}  onset {:>5} ms  end {:>5} ms  |{line}|", on.map_or("-".into(), |v| format!("{v:.0}")), off.map_or("-".into(), |v| format!("{v:.0}")));
}

/// Ensemble-averaged jerk after the trigger: shows when the 30 ms pulse really lands.
fn cmd_trace() -> Result<()> {
    let h = hid::Reader::open()?;
    sleep_ms(400);
    println!("each character = 4 ms after trigger; pulse is 30 ms long\n");
    for round in 1..=2 {
        println!("round {round}");
        let order = if round == 1 {
            [audio::Mode::SharedRawLow, audio::Mode::Exclusive, audio::Mode::SharedLowLatency, audio::Mode::SharedRaw]
        } else {
            [audio::Mode::Shared, audio::Mode::SharedRaw, audio::Mode::SharedLowLatency, audio::Mode::Exclusive]
        };
        for m in order {
            let s = match audio::Stream::open(m) {
                Ok(s) => s,
                Err(e) => {
                    println!("{m:?}: {e}");
                    continue;
                }
            };
            sleep_ms(400);
            let mut bins = vec![(0.0, 0.0); 70];
            for i in 0..20u64 {
                let t = qpc();
                s.trigger(audio::P_PULSE);
                sleep_ms(330 + (i * 37) % 60);
                h.accumulate(t, &mut bins);
            }
            show(&format!("{m:?}"), &bins);
            drop(s);
            sleep_ms(400);
        }
    }
    Ok(())
}

/// Same detector, but the stimulus goes through HID rumble. Calibrates the measuring chain.
fn cmd_hidref() -> Result<()> {
    let h = hid::Reader::open()?;
    sleep_ms(400);
    let mut bins = vec![(0.0, 0.0); 70];
    let mut w = vec![];
    for i in 0..20u64 {
        let t = qpc();
        h.write_rumble(200)?;
        w.push(ms(qpc() - t));
        sleep_ms(40);
        h.write_rumble(0)?;
        sleep_ms(320 + (i * 37) % 60);
        h.accumulate(t, &mut bins);
    }
    h.write_flags(0x00)?;
    w.sort_by(|a, b| a.total_cmp(b));
    show("HID rumble", &bins);
    println!("HID write call: p50 {:.1} ms  max {:.1} ms", pct(&w, 0.5), pct(&w, 1.0));
    Ok(())
}

/// Print IMU activity per 60 ms window (used to watch another process drive the pad).
fn cmd_listen() -> Result<()> {
    let h = hid::Reader::open()?;
    let secs: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(8);
    sleep_ms(300);
    let t0 = qpc();
    while ms(qpc() - t0) < secs as f64 * 1000.0 {
        let a = qpc();
        sleep_ms(60);
        let e = h.energy(a, qpc());
        if e.0 > 300.0 {
            println!("{:7.0} ms  {:6.0} {}", ms(qpc() - t0), e.0, "#".repeat(((e.0 / 150.0) as usize).min(40)));
        }
    }
    Ok(())
}

/// Imitate Steam Input: put the pad in rumble mode repeatedly (motors zero) for a few seconds.
fn cmd_steammode() -> Result<()> {
    let h = hid::Reader::open()?;
    let t0 = qpc();
    while ms(qpc() - t0) < 9000.0 {
        h.write_flags(0x03)?;
        sleep_ms(400);
    }
    h.write_flags(0x00)?;
    Ok(())
}

/// Log controller button edges (absolute QPC) from outside the game. Args: seconds, output path.
fn cmd_buttons() -> Result<()> {
    use std::io::Write;
    let secs: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(1800);
    let path = std::env::args().nth(3).unwrap_or_else(|| "buttons.tsv".into());
    let (tx, rx) = std::sync::mpsc::channel::<(i64, u32)>();
    let _pad = hid::Pad::watch(move |b| {
        let _ = tx.send((qpc(), b));
    })?;
    let mut f = std::fs::File::create(&path).expect("create log");
    writeln!(f, "# qpf={} wall_ms={} qpc={}", qpf(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis(), qpc()).ok();
    let t0 = qpc();
    while ms(qpc() - t0) < secs as f64 * 1000.0 {
        if let Ok((t, b)) = rx.recv_timeout(Duration::from_millis(200)) {
            writeln!(f, "{t}\t{b:06X}").ok();
        }
    }
    Ok(())
}

/// Send the four signature events over loopback, spaced out, to exercise `serve` without the game.
fn cmd_fake() -> Result<()> {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    for (name, gap) in [("s000030202", 1300u64), ("z100000101", 1300), ("z100000103", 1300), ("c999999991", 450), ("s000229500", 630), ("s000220500", 560), ("s000300051", 1500), ("s000030202", 1300)] {
        let _ = s.send_to(format!("S\t{}\t{name}\t4.5\t0.10", qpc()).as_bytes(), ("127.0.0.1", serve::PORT));
        sleep_ms(gap);
    }
    Ok(())
}

/// Compare patterns by what the accelerometer sees (it under-reads anything above ~100 Hz).
fn cmd_energy() -> Result<()> {
    let h = hid::Reader::open()?;
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    sleep_ms(400);
    for (name, p) in [
        ("deflect new", audio::P_DEFLECT), ("deflect old", audio::P_DEFLECT_OLD), ("deflect B", audio::P_DEFLECT2), ("block A (new)", audio::P_BLOCK), ("block B (old)", audio::P_BLOCK2),
        ("slash A (new)", audio::P_SLASH), ("slash B", audio::P_SLASH2), ("clash", audio::P_CLASH), ("deathblow stab", audio::P_DB_STAB),
    ] {
        let mut bins = vec![(0.0, 0.0); 150];
        for _ in 0..8 {
            let t = qpc();
            s.trigger(p);
            sleep_ms(820);
            h.accumulate(t, &mut bins);
        }
        let avg: Vec<f64> = bins.iter().map(|b| b.0 / b.1.max(1.0)).collect();
        let peak = avg.iter().cloned().fold(0.0, f64::max);
        let quiet = avg[130..].iter().sum::<f64>() / 20.0;
        let on: Vec<usize> = (0..130).filter(|i| avg[*i] > quiet + 0.15 * (peak - quiet)).collect();
        let dur = if on.is_empty() { 0 } else { (on[on.len() - 1] - on[0]) * 4 };
        let total: f64 = avg[..130].iter().map(|v| (v - quiet).max(0.0)).sum::<f64>() * 4.0 / 1000.0;
        println!("{name:<18} peak {peak:>6.0}   active for {dur:>3} ms   total motion {total:>5.1}");
    }
    Ok(())
}

/// Speaker path check. Plays a 180 Hz tone on channels 1/2 before and after routing the speaker,
/// and lets the accelerometer tell whether anything moved. Ends with three audible clangs.
fn cmd_speaker() -> Result<()> {
    let h = hid::Reader::open()?;
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    sleep_ms(400);
    let measure = |label: &str| {
        let (mut a, mut q) = (0.0, 0.0);
        for _ in 0..6 {
            sleep_ms(250);
            let now = qpc();
            q += h.energy(now - (0.15 * qpf()) as i64, now).0;
            let t = qpc();
            s.trigger(audio::P_SPK_TONE);
            sleep_ms(560);
            a += h.energy(t + (0.10 * qpf()) as i64, t + (0.50 * qpf()) as i64).0;
        }
        println!("{label:<34} quiet {:>5.1}   during tone {:>6.1}", q / 6.0, a / 6.0);
    };
    measure("as found (no speaker routing)");
    h.speaker_on(0x64, 2)?;
    sleep_ms(150);
    measure("after routing R to speaker, vol 0x64");
    println!("\n下面播放 3 声合成的金属声，请听手柄扬声器有没有声音。");
    for _ in 0..3 {
        sleep_ms(1200);
        s.trigger(audio::P_SPK_CLANG);
    }
    sleep_ms(1000);
    Ok(())
}

fn pid_of(name: &str) -> Option<u32> {
    let out = std::process::Command::new("tasklist").args(["/FI", &format!("IMAGENAME eq {name}"), "/NH", "/FO", "CSV"]).output().ok()?;
    String::from_utf8_lossy(&out.stdout).split(',').nth(1)?.trim_matches('"').parse().ok()
}

/// probe record <seconds> <out.wav>  - record what sekiro.exe plays (stops early if the game closes)
fn cmd_record() -> Result<()> {
    let secs: f64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(120.0);
    let wav = std::env::args().nth(3).unwrap_or_else(|| "capture.wav".into());
    let Some(pid) = pid_of("sekiro.exe") else {
        println!("没找到 sekiro.exe，请先开游戏");
        return Ok(());
    };
    println!("正在录制 sekiro.exe（PID {pid}）的声音，最多 {secs:.0} 秒……");
    let (f, p) = {
        // Process lookups are slow, so only check for the game every 3 s.
        let last = std::cell::Cell::new(std::time::Instant::now());
        record::record(pid, secs, &wav, || {
            if last.get().elapsed().as_secs() < 3 {
                return false;
            }
            last.set(std::time::Instant::now());
            pid_of("sekiro.exe").is_none()
        })?
    };
    println!("录制结束：{:.1} 秒，{p} 个数据包 -> {wav}", f as f64 / 48000.0);
    Ok(())
}

/// Self test: record our own process while it plays the synthetic clang, and report what arrived.
fn cmd_rectest() -> Result<()> {
    let me = std::process::id();
    let s = audio::Stream::open(audio::Mode::Shared)?;
    let h = std::thread::spawn(move || record::record(me, 3.0, "rectest.wav", || false));
    sleep_ms(900);
    let mut marks = vec![];
    for _ in 0..3 {
        marks.push(qpc());
        s.trigger_speaker_delayed(audio::P_SPK_CLANG, if marks.len() == 3 { 9600 } else { 0 });
        sleep_ms(600);
    }
    let (frames, packets) = h.join().unwrap()?;
    let b = std::fs::read("rectest.wav").unwrap();
    let pcm: Vec<i16> = b[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    let peak = pcm.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
    println!("recorded {:.2} s in {packets} packets, peak sample {peak}", frames as f64 / 48000.0);
    let side = std::fs::read_to_string("rectest.wav.qpc.tsv").unwrap();
    let first: Vec<u64> = side.lines().nth(1).unwrap().split('\t').map(|v| v.parse().unwrap_or(0)).collect();
    let t0_qpc = first[1] as i64;
    // First audible sample after each mark, on the captured timeline.
    for m in marks {
        let from = (((m - t0_qpc) as f64 / 1e7) * 48000.0) as usize * 2;
        let hit = (from..pcm.len()).step_by(2).find(|i| pcm[*i].unsigned_abs() > 600);
        match hit {
            Some(i) => println!("clang trigger -> captured onset: {:.1} ms", ((i - from) / 2) as f64 / 48.0),
            None => println!("no onset found after a trigger"),
        }
    }
    Ok(())
}

fn read_wav_mono16(path: &str) -> Option<Vec<f32>> {
    let b = std::fs::read(path).ok()?;
    let i = b.windows(4).position(|w| w == b"data")? + 8;
    let ch = u16::from_le_bytes([b[22], b[23]]) as usize;
    let s: Vec<f32> = b[i..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
    Some(s.chunks_exact(ch.max(1)).map(|c| c.iter().sum::<f32>() / ch as f32).collect())
}

fn write_wav_mono16(path: &str, x: &[f32]) {
    use std::io::Write;
    let sz = (x.len() * 2) as u32;
    let mut f = std::fs::File::create(path).expect("create wav");
    let mut h: Vec<u8> = vec![];
    h.extend(b"RIFF");
    h.extend((36 + sz).to_le_bytes());
    h.extend(b"WAVEfmt ");
    h.extend(16u32.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(1u16.to_le_bytes());
    h.extend(48000u32.to_le_bytes());
    h.extend(96000u32.to_le_bytes());
    h.extend(2u16.to_le_bytes());
    h.extend(16u16.to_le_bytes());
    h.extend(b"data");
    h.extend(sz.to_le_bytes());
    f.write_all(&h).ok();
    for v in x {
        f.write_all(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes()).ok();
    }
}

/// probe extract <capture.wav> <companion.tsv> <out_prefix>
/// Cuts the sound that follows each deflect event out of the capture. Reports how long after the
/// event the game actually made the noise, and saves the cleanest takes.
fn cmd_extract() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (wav, tsv, prefix) = (&a[2], &a[3], &a[4]);
    let x = read_wav_mono16(wav).expect("read capture");
    let side = std::fs::read_to_string(format!("{wav}.qpc.tsv")).expect("sidecar");
    // (first frame, qpc) per packet; qpc is in the same ticks as the event log.
    let pk: Vec<(i64, i64)> = side
        .lines()
        .skip(1)
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            Some((c.first()?.parse().ok()?, c.get(1)?.parse().ok()?))
        })
        .collect();
    let frame_at = |q: i64| -> Option<i64> {
        let i = pk.partition_point(|p| p.1 <= q).checked_sub(1)?;
        Some(pk[i].0 + ((q - pk[i].1) as f64 / 1e7 * 48000.0) as i64)
    };
    let log = std::fs::read_to_string(tsv).expect("log");
    let events: Vec<i64> = log
        .lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.get(1) == Some(&"S") && c.get(2) == Some(&"s000030202")).then(|| c[0].parse::<i64>().ok()).flatten()
        })
        .collect();
    println!("capture {:.1} s, {} deflect events in the log", x.len() as f64 / 48000.0, events.len());
    let rms = |a: usize, b: usize| -> f32 {
        let b = b.min(x.len());
        let a = a.min(b);
        if b <= a {
            return 0.0;
        }
        (x[a..b].iter().map(|v| v * v).sum::<f32>() / (b - a) as f32).sqrt()
    };
    let mut takes: Vec<(f32, f64, usize)> = vec![]; // (quality, onset ms, onset frame)
    let mut onsets: Vec<f64> = vec![];
    for ev in &events {
        let Some(f0) = frame_at(*ev) else { continue };
        if f0 < 4800 || f0 as usize + 48000 > x.len() {
            continue;
        }
        let f0 = f0 as usize;
        let bg = rms(f0 - 2400, f0); // 50 ms before the event
        let Some(on) = (0..28800).step_by(48).find(|o| rms(f0 + o, f0 + o + 240) > (bg * 4.0).max(0.02)) else { continue };
        let loud = rms(f0 + on, f0 + on + 4800);
        onsets.push(on as f64 / 48.0);
        takes.push((loud / (bg + 0.002), on as f64 / 48.0, f0 + on));
    }
    onsets.sort_by(|a, b| a.total_cmp(b));
    if onsets.is_empty() {
        println!("没有找到可用的弹刀片段（背景太吵？还是录音和日志没对上？）");
        return Ok(());
    }
    println!("event -> audible onset in the captured mix: median {:.0} ms, 10..90% {:.0}..{:.0} ms ({} takes)", pct(&onsets, 0.5), pct(&onsets, 0.1), pct(&onsets, 0.9), onsets.len());
    takes.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (i, (q, on, f)) in takes.iter().take(5).enumerate() {
        let start = f.saturating_sub(96); // keep 2 ms of pre-attack
        let mut c: Vec<f32> = x[start..(start + 26400).min(x.len())].to_vec(); // 0.55 s
        let n = c.len();
        for k in 0..4800.min(n) {
            c[n - 1 - k] *= k as f32 / 4800.0; // fade out over 100 ms
        }
        let peak = c.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6);
        for v in &mut c {
            *v *= 0.85 / peak;
        }
        let p = format!("{prefix}{}.wav", i + 1);
        write_wav_mono16(&p, &c);
        println!("take {}: snr {q:.1}, onset {on:.0} ms -> {p}", i + 1);
    }
    Ok(())
}

/// probe recpid <pid> <seconds> <out.wav>  - same recorder for any process (used to verify our own output)
fn cmd_recpid() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (f, p) = record::record(a[2].parse().unwrap(), a[3].parse().unwrap(), &a[4], || false)?;
    println!("recorded {:.1} s in {p} packets", f as f64 / 48000.0);
    Ok(())
}

/// probe coherence <capture.wav> <companion.tsv> <out_prefix>
/// Align every deflect occurrence on its own sound and average them: the part that is the same
/// each time (the sword clang) survives, everything else averages away.
fn cmd_coherence() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (wav, tsv, prefix) = (&a[2], &a[3], &a[4]);
    let x = read_wav_mono16(wav).expect("read capture");
    let side = std::fs::read_to_string(format!("{wav}.qpc.tsv")).expect("sidecar");
    let pk: Vec<(i64, i64)> = side.lines().skip(1).filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); Some((c.first()?.parse().ok()?, c.get(1)?.parse().ok()?)) }).collect();
    let frame_at = |q: i64| -> Option<i64> { let i = pk.partition_point(|p| p.1 <= q).checked_sub(1)?; Some(pk[i].0 + ((q - pk[i].1) as f64 / 1e7 * 48000.0) as i64) };
    let log = std::fs::read_to_string(tsv).expect("log");
    let ev: Vec<i64> = log.lines().filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); (c.get(1) == Some(&"S") && c.get(2) == Some(&"s000030202")).then(|| c[0].parse().ok()).flatten() }).collect();
    // High-passed copy (first difference, twice) so the metallic part drives the alignment.
    let mut h = vec![0.0f32; x.len()];
    for i in 2..x.len() { h[i] = x[i] - 2.0 * x[i - 1] + x[i - 2]; }
    let len = 28800usize; // 600 ms window after each event
    let fs: Vec<usize> = ev.iter().filter_map(|e| frame_at(*e)).filter(|f| *f > 0 && *f as usize + len + 4800 < x.len()).map(|f| f as usize).collect();
    println!("{} occurrences usable", fs.len());
    if fs.len() < 4 { println!("too few"); return Ok(()); }
    // Coarse: find, for each occurrence, the loudest high-passed moment in 100..240 ms after the event.
    let peak_of = |f: usize| -> usize { (f + 4800..f + 11520).max_by(|a, b| h[*a].abs().total_cmp(&h[*b].abs())).unwrap_or(f) };
    let mut pos: Vec<i64> = fs.iter().map(|f| peak_of(*f) as i64).collect();
    let w = 2400i64; // 50 ms template around the peak
    let mut templ: Vec<f32> = vec![0.0; w as usize * 2];
    for it in 0..4 {
        // mean template from the current alignment
        templ.iter_mut().for_each(|v| *v = 0.0);
        for p in &pos { for k in 0..templ.len() { let i = (*p - w + k as i64).clamp(0, h.len() as i64 - 1) as usize; templ[k] += h[i] / pos.len() as f32; } }
        // re-align each occurrence by cross-correlation within +/- 30 ms
        for p in pos.iter_mut() {
            let mut best = (f32::MIN, *p);
            for d in (-1440i64..1440).step_by(6) {
                let mut s = 0.0f32;
                for k in (0..templ.len()).step_by(3) { let i = (*p + d - w + k as i64).clamp(0, h.len() as i64 - 1) as usize; s += templ[k] * h[i]; }
                if s > best.0 { best = (s, *p + d); }
            }
            *p = best.1;
        }
        println!("pass {it}: mean |template| {:.4}", templ.iter().map(|v| v.abs()).sum::<f32>() / templ.len() as f32);
    }
    // How similar is each occurrence to the mean of the others? (normalised correlation, whole band)
    let seg = |p: i64| -> Vec<f32> { (0..9600).map(|k| x[((p - 480 + k as i64).clamp(0, x.len() as i64 - 1)) as usize]).collect() };
    let segs: Vec<Vec<f32>> = pos.iter().map(|p| seg(*p)).collect();
    let mut scored: Vec<(f32, usize)> = vec![];
    for i in 0..segs.len() {
        let m: Vec<f32> = (0..9600).map(|k| (segs.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| s[k]).sum::<f32>()) / (segs.len() - 1) as f32).collect();
        let (mut d, mut na, mut nb) = (0.0, 0.0, 0.0);
        for k in 0..9600 { d += segs[i][k] * m[k]; na += segs[i][k] * segs[i][k]; nb += m[k] * m[k]; }
        scored.push((d / (na.sqrt() * nb.sqrt() + 1e-9), i));
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("similarity to the mean of the others: best {:.2}, median {:.2}, worst {:.2}", scored[0].0, scored[scored.len() / 2].0, scored[scored.len() - 1].0);
    let offs: Vec<f64> = fs.iter().zip(&pos).map(|(f, p)| (*p - *f as i64) as f64 / 48.0).collect();
    let mut so = offs.clone();
    so.sort_by(|a, b| a.total_cmp(b));
    println!("clang peak after the event: median {:.0} ms, range {:.0}..{:.0} ms", pct(&so, 0.5), so[0], so[so.len() - 1]);
    // Averages: full mean, and mean of the 8 most typical.
    let best: Vec<usize> = scored.iter().take(8).map(|s| s.1).collect();
    for (name, idx) in [("mean_all", (0..segs.len()).collect::<Vec<_>>()), ("mean_best8", best)] {
        let mut m: Vec<f32> = (0..24000).map(|k| idx.iter().map(|i| { let p = (pos[*i] - 480 + k as i64).clamp(0, x.len() as i64 - 1) as usize; x[p] }).sum::<f32>() / idx.len() as f32).collect();
        for k in 0..6000 { m[23999 - k] *= k as f32 / 6000.0; }
        let pk = m.iter().fold(0.0f32, |a, v| a.max(v.abs())).max(1e-6);
        m.iter_mut().for_each(|v| *v *= 0.85 / pk);
        write_wav_mono16(&format!("{prefix}{name}.wav"), &m);
        println!("{prefix}{name}.wav written");
    }
    // Single most typical take, plus the two next most typical.
    for (n, (s, i)) in scored.iter().take(3).enumerate() {
        let mut m: Vec<f32> = (0..24000).map(|k| x[(pos[*i] - 480 + k as i64).clamp(0, x.len() as i64 - 1) as usize]).collect();
        for k in 0..6000 { m[23999 - k] *= k as f32 / 6000.0; }
        let pk = m.iter().fold(0.0f32, |a, v| a.max(v.abs())).max(1e-6);
        m.iter_mut().for_each(|v| *v *= 0.85 / pk);
        write_wav_mono16(&format!("{prefix}typical{}.wav", n + 1), &m);
        println!("{prefix}typical{}.wav  similarity {s:.2}  (event {:.1} s)", n + 1, 0.0);
    }
    Ok(())
}

/// probe rank <capture.wav> <companion.tsv> <out_dir>
/// The clang differs every time (the game randomises it), so pick single clean takes instead of
/// averaging: score each by how much bright (high-passed) energy the hit adds over the 100 ms before it.
fn cmd_rank() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let (wav, tsv, dir) = (&a[2], &a[3], &a[4]);
    let x = read_wav_mono16(wav).expect("read capture");
    let side = std::fs::read_to_string(format!("{wav}.qpc.tsv")).expect("sidecar");
    let pk: Vec<(i64, i64)> = side.lines().skip(1).filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); Some((c.first()?.parse().ok()?, c.get(1)?.parse().ok()?)) }).collect();
    let frame_at = |q: i64| -> Option<i64> { let i = pk.partition_point(|p| p.1 <= q).checked_sub(1)?; Some(pk[i].0 + ((q - pk[i].1) as f64 / 1e7 * 48000.0) as i64) };
    let log = std::fs::read_to_string(tsv).expect("log");
    let mut rows: Vec<(i64, String)> = log.lines().filter_map(|l| { let c: Vec<&str> = l.split('\t').collect(); (c.get(1) == Some(&"S")).then(|| Some((c[0].parse::<i64>().ok()?, c.get(2)?.to_string()))).flatten() }).collect();
    rows.sort();
    // one-pole high-pass at about 1.5 kHz
    let k = 0.82f32;
    let mut h = vec![0.0f32; x.len()];
    for i in 1..x.len() { h[i] = k * (h[i - 1] + x[i] - x[i - 1]); }
    let en = |v: &[f32], s: i64, e: i64| -> f32 { let s = s.max(0) as usize; let e = (e.max(0) as usize).min(v.len()); if e <= s { 0.0 } else { (v[s..e].iter().map(|z| z * z).sum::<f32>() / (e - s) as f32).sqrt() } };
    let mut out: Vec<(f32, i64, f64, f32, f32)> = vec![];
    for (q, _n) in rows.iter().filter(|r| r.1 == "s000030202") {
        let Some(f) = frame_at(*q) else { continue };
        if f < 12000 || f as usize + 48000 > x.len() { continue; }
        // sharpest bright rise in 100..240 ms after the event
        let (mut best, mut at) = (0.0f32, f + 7000);
        for o in (f + 4800..f + 11520).step_by(48) {
            let r = en(&h, o, o + 480) / (en(&h, o - 960, o) + 0.002);
            if r > best { best = r; at = o; }
        }
        let hp = en(&h, at, at + 5760);
        let pre = en(&h, at - 5760, at - 480);
        out.push((hp / (pre + 0.001), at, (at - f) as f64 / 48.0, hp, pre));
    }
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!("{} takes. ratio = bright energy in the hit / bright energy before it", out.len());
    for (n, (r, at, dt, hp, _)) in out.iter().take(5).enumerate() {
        let s = (*at - 240).max(0) as usize;
        let mut c: Vec<f32> = x[s..(s + 26400).min(x.len())].to_vec();
        let l = c.len();
        for i in 0..4800.min(l) { c[l - 1 - i] *= i as f32 / 4800.0; }
        let p = c.iter().fold(0.0f32, |m, v| m.max(v.abs())).max(1e-6);
        c.iter_mut().for_each(|v| *v *= 0.85 / p);
        write_wav_mono16(&format!("{dir}/deflect_{}.wav", n + 1), &c);
        println!("deflect_{}: ratio {r:.1}  hit energy {hp:.3}  {dt:.0} ms after the event, at {:.1} s in the recording", n + 1, *at as f64 / 48000.0);
    }
    Ok(())
}

/// probe playone <wav>  - play one file on the controller speaker
fn cmd_playone() -> Result<()> {
    let p = std::env::args().nth(2).unwrap();
    let x = read_wav_mono16(&p).expect("read wav");
    let _ = audio::SAMPLE.set(vec![x]);
    let pad = hid::Pad::watch(|_| {})?;
    let _ = pad.speaker_on(0x64, 2);
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    sleep_ms(250);
    s.trigger_speaker(audio::P_SPK_SAMPLE);
    sleep_ms(1400);
    Ok(())
}

/// Steady-sine response of the actuators as seen by the 250 Hz accelerometer (trust only below ~110 Hz).
fn cmd_sweep() -> Result<()> {
    let h = hid::Reader::open()?;
    let s = audio::Stream::open(audio::Mode::SharedRawLow)?;
    let _ = h.write_flags(0x00);
    sleep_ms(400);
    for f in [40u32, 50, 60, 70, 80, 90, 100, 110, 130, 150, 170, 200, 230, 260] {
        let mut e = 0.0;
        for _ in 0..4 {
            sleep_ms(250);
            let t = qpc();
            s.trigger(100 + f);
            sleep_ms(420);
            e += h.energy(t + (0.14 * qpf()) as i64, t + (0.30 * qpf()) as i64).0;
        }
        println!("{f:>4} Hz  accel change {:>7.0}  {}", e / 4.0, "#".repeat(((e / 4.0 / 250.0) as usize).min(60)));
    }
    Ok(())
}

/// probe pulse <event> <times>  - send one event repeatedly to a running companion (500 ms apart)
fn cmd_pulse() -> Result<()> {
    let (name, n) = (std::env::args().nth(2).unwrap(), std::env::args().nth(3).and_then(|v| v.parse().ok()).unwrap_or(6u32));
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    for _ in 0..n {
        let _ = s.send_to(format!("S\t{}\t{name}\t4.5\t0.0", qpc()).as_bytes(), ("127.0.0.1", serve::PORT));
        sleep_ms(700);
    }
    Ok(())
}

/// probe triggers off | test   - release both triggers, or step through the modes by hand
fn cmd_triggers() -> Result<()> {
    let pad = hid::Pad::watch(|_| {})?;
    if std::env::args().nth(2).as_deref() != Some("test") {
        pad.write_triggers(Some(trigger::OFF), Some(trigger::OFF))?;
        println!("两个扳机已恢复正常");
        return Ok(());
    }
    for (name, l, r) in [
        ("1 L2：断点（weapon，起 2 止 6，强度 4）", Some(trigger::weapon(2, 6, 4)), None),
        ("2 R2：断点（weapon，起 2 止 5，强度 3）", None, Some(trigger::weapon(2, 5, 3))),
        ("3 L2：持续阻力（feedback，起 3，强度 5）", Some(trigger::feedback(3, 5)), None),
        ("4 R2：振动（vibration，起 2，强度 5，45Hz）", None, Some(trigger::vibration(2, 5, 45))),
    ] {
        println!("{name} —— 请扣动扳机，4 秒");
        pad.write_triggers(r, l)?;
        sleep_ms(4000);
        pad.write_triggers(Some(trigger::OFF), Some(trigger::OFF))?;
        sleep_ms(800);
    }
    println!("结束，扳机已恢复正常");
    Ok(())
}

/// probe prio  - does a burst of footsteps cut a deflect short? (needs a running companion)
fn cmd_prio() -> Result<()> {
    let h = hid::Reader::open()?;
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let send = |n: &str| {
        let _ = s.send_to(format!("S\t{}\t{n}\t4.5\t0.0", qpc()).as_bytes(), ("127.0.0.1", serve::PORT));
    };
    let mut res = vec![];
    for with_steps in [false, true] {
        let mut total = 0.0;
        for _ in 0..4 {
            sleep_ms(900);
            let t = qpc();
            send("s000030202");
            for k in 0..8u64 {
                sleep_ms(70);
                if with_steps {
                    send(if k % 2 == 0 { "c000002013" } else { "c000001013" });
                }
            }
            sleep_ms(400);
            let mut bins = vec![(0.0, 0.0); 160];
            h.accumulate(t, &mut bins);
            total += bins.iter().map(|b| b.0 / b.1.max(1.0)).sum::<f64>();
        }
        res.push(total / 4.0);
    }
    println!("motion energy: deflect alone {:.0}, deflect + footsteps {:.0}", res[0], res[1]);
    // and a footstep by itself, so we know the steps do play when nothing else does
    sleep_ms(900);
    let t = qpc();
    for k in 0..6u64 {
        send(if k % 2 == 0 { "c000002013" } else { "c000001013" });
        sleep_ms(180);
    }
    sleep_ms(500);
    let mut bins = vec![(0.0, 0.0); 300];
    h.accumulate(t, &mut bins);
    println!("footsteps alone (6 steps): motion energy {:.0}", bins.iter().map(|b| b.0 / b.1.max(1.0)).sum::<f64>());
    Ok(())
}

/// probe flood <seconds>  - 16 senders throwing harmless events at a running companion (event name matches no effect)
fn cmd_flood() -> Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
    let secs: u64 = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(40);
    let n = std::sync::Arc::new(AtomicU64::new(0));
    let mut th = vec![];
    for lane in 0..16u64 {
        let n = n.clone();
        th.push(std::thread::spawn(move || {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut seed = (lane + 1) * 0x9E37_79B9_7F4A_7C15;
            let t = std::time::Instant::now();
            while t.elapsed().as_secs() < secs {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                std::thread::sleep(Duration::from_millis(5 + seed % 41));
                let line = format!("S\t{}\tc999999990\t4.43\t0.00", qpc());
                if s.send_to(line.as_bytes(), ("127.0.0.1", serve::PORT)).is_ok() {
                    n.fetch_add(1, SeqCst);
                }
            }
        }));
    }
    for t in th {
        let _ = t.join();
    }
    println!("sent {}", n.load(SeqCst));
    Ok(())
}

/// probe sparse <seconds>  - one sender, isolated events 5..45 ms apart (the pattern of the real losses)
fn cmd_sparse() -> Result<()> {
    let secs: u64 = std::env::args().nth(2).and_then(|v| v.parse().ok()).unwrap_or(100);
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let (mut seed, mut n) = (0x9E37_79B9_7F4A_7C15u64, 0u64);
    let t = std::time::Instant::now();
    while t.elapsed().as_secs() < secs {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        std::thread::sleep(Duration::from_millis(5 + seed % 41));
        let line = format!("S\t{}\tc999999990\t4.43\t0.00", qpc());
        if s.send_to(line.as_bytes(), ("127.0.0.1", serve::PORT)).is_ok() {
            n += 1;
        }
    }
    println!("sent {n}");
    Ok(())
}
