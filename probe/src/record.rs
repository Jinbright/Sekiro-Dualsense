// SPDX-License-Identifier: GPL-3.0-or-later

//! Record the audio one process is playing (WASAPI process loopback). No microphone, no
//! injection: Windows hands us exactly what that process renders, before the speakers.
//! Output: 16-bit stereo 48 kHz WAV plus a sidecar with the QPC time of each packet, so
//! sound positions can be matched against game events.

use crate::{ms, qpc};
use std::io::Write;
use std::sync::mpsc;
use windows::core::{implement, Interface, Result, HRESULT, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Done(mpsc::Sender<()>);

impl IActivateAudioInterfaceCompletionHandler_Impl for Done_Impl {
    fn ActivateCompleted(&self, _op: windows::core::Ref<'_, IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn open(pid: u32) -> Result<IAudioClient> {
    unsafe {
        let params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        // PROPVARIANT of type VT_BLOB pointing at `params` (x64 layout: vt, pad, size, ptr).
        let mut pv = [0u64; 3];
        pv[0] = 65; // VT_BLOB
        pv[1] = size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u64;
        pv[2] = &params as *const _ as u64;
        let (tx, rx) = mpsc::channel();
        let h: IActivateAudioInterfaceCompletionHandler = Done(tx).into();
        let path = windows::core::w!("VAD\\Process_Loopback");
        let op = ActivateAudioInterfaceAsync(path, &IAudioClient::IID, Some(pv.as_ptr() as *const PROPVARIANT), &h)?;
        rx.recv_timeout(std::time::Duration::from_secs(5)).map_err(|_| windows::core::Error::new(E_FAIL, "activation timed out"))?;
        let mut hr = HRESULT(0);
        let mut unk = None;
        op.GetActivateResult(&mut hr, &mut unk)?;
        hr.ok()?;
        unk.ok_or_else(|| windows::core::Error::new(E_FAIL, "no interface"))?.cast()
    }
}

/// Record `pid` for `secs` seconds (or until `stop` returns true). Returns (frames, packets).
pub fn record(pid: u32, secs: f64, wav: &str, stop: impl Fn() -> bool) -> Result<(u64, u64)> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let client = open(pid)?;
        let fmt = WAVEFORMATEX { wFormatTag: 1, nChannels: 2, nSamplesPerSec: 48000, nAvgBytesPerSec: 192000, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, 2_000_000, 0, &fmt, None)?;
        let ev = CreateEventW(None, false, false, PCWSTR::null())?;
        client.SetEventHandle(ev)?;
        let cap: IAudioCaptureClient = client.GetService()?;
        let mut data: Vec<u8> = vec![];
        let mut side = String::from("frame\tqpc\tframes\tflags\n");
        let (mut frames_total, mut packets) = (0u64, 0u64);
        client.Start()?;
        let t0 = qpc();
        while ms(qpc() - t0) < secs * 1000.0 && !stop() {
            if WaitForSingleObject(ev, 200) != WAIT_OBJECT_0 {
                continue;
            }
            loop {
                let next = cap.GetNextPacketSize()?;
                if next == 0 {
                    break;
                }
                let (mut p, mut n, mut flags, mut dev, mut q) = (std::ptr::null_mut(), 0u32, 0u32, 0u64, 0u64);
                cap.GetBuffer(&mut p, &mut n, &mut flags, Some(&mut dev), Some(&mut q))?;
                let bytes = n as usize * 4;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 {
                    data.extend(std::iter::repeat(0u8).take(bytes));
                } else {
                    data.extend_from_slice(std::slice::from_raw_parts(p, bytes));
                }
                cap.ReleaseBuffer(n)?;
                // q is in 100 ns units, the same scale as QPC when the counter runs at 10 MHz
                side.push_str(&format!("{frames_total}\t{q}\t{n}\t{flags}\n"));
                frames_total += n as u64;
                packets += 1;
            }
        }
        client.Stop()?;
        let _ = CloseHandle(ev);
        let mut f = std::io::BufWriter::new(std::fs::File::create(wav).expect("create wav"));
        let sz = data.len() as u32;
        f.write_all(b"RIFF").ok();
        f.write_all(&(36 + sz).to_le_bytes()).ok();
        f.write_all(b"WAVEfmt ").ok();
        f.write_all(&16u32.to_le_bytes()).ok();
        f.write_all(&1u16.to_le_bytes()).ok();
        f.write_all(&2u16.to_le_bytes()).ok();
        f.write_all(&48000u32.to_le_bytes()).ok();
        f.write_all(&192000u32.to_le_bytes()).ok();
        f.write_all(&4u16.to_le_bytes()).ok();
        f.write_all(&16u16.to_le_bytes()).ok();
        f.write_all(b"data").ok();
        f.write_all(&sz.to_le_bytes()).ok();
        f.write_all(&data).ok();
        std::fs::write(format!("{wav}.qpc.tsv"), side).ok();
        Ok((frames_total, packets))
    }
}
