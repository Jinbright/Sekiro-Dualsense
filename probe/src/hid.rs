// SPDX-License-Identifier: GPL-3.0-or-later

//! DualSense HID access: IMU stream (USB input report 0x01) and the minimal
//! output report used by the rumble/haptics conflict test.

use crate::{qpc, qpf};
use std::collections::VecDeque;
use crate::trigctl::TriggerCtl;
use crate::trigger::Block;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use windows::core::{Error, Result, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent};

fn find_path() -> Result<Option<String>> {
    unsafe {
        let guid = HidD_GetHidGuid();
        let set = SetupDiGetClassDevsW(Some(&guid), PCWSTR::null(), None, DIGCF_PRESENT | DIGCF_DEVICEINTERFACE)?;
        let mut found = None;
        for i in 0.. {
            let mut d = SP_DEVICE_INTERFACE_DATA { cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32, ..Default::default() };
            if SetupDiEnumDeviceInterfaces(set, None, &guid, i, &mut d).is_err() {
                break;
            }
            let mut need = 0;
            let _ = SetupDiGetDeviceInterfaceDetailW(set, &d, None, 0, Some(&mut need), None);
            let mut buf = vec![0u64; (need as usize + 7) / 8 + 1];
            let det = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*det).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &d, Some(det), need, None, None).is_ok() {
                let p = PCWSTR(std::ptr::addr_of!((*det).DevicePath) as *const u16).to_string().unwrap_or_default();
                let l = p.to_lowercase();
                // Wired DualSense only: VID/PID form used by USB, interface 3.
                if l.contains("vid_054c&pid_0ce6&mi_03") {
                    found = Some(p);
                    break;
                }
            }
        }
        let _ = SetupDiDestroyDeviceInfoList(set);
        Ok(found)
    }
}

fn open(access: u32) -> Result<HANDLE> {
    let p = find_path()?.ok_or_else(|| Error::new(E_FAIL, "no wired DualSense HID interface"))?;
    unsafe {
        CreateFileW(&HSTRING::from(p), access, FILE_SHARE_READ | FILE_SHARE_WRITE, None, OPEN_EXISTING, FILE_FLAG_OVERLAPPED, None)
    }
}

fn caps(h: HANDLE) -> HIDP_CAPS {
    unsafe {
        let mut pd = PHIDP_PREPARSED_DATA::default();
        let mut c = HIDP_CAPS::default();
        if HidD_GetPreparsedData(h, &mut pd) {
            let _ = HidP_GetCaps(pd, &mut c);
            let _ = HidD_FreePreparsedData(pd);
        }
        c
    }
}

#[derive(Clone, Copy)]
struct Sample {
    t: i64,
    acc: [f64; 3],
    gyro: [f64; 3],
}

pub struct Reader {
    buf: Arc<Mutex<VecDeque<Sample>>>,
    stop: Arc<AtomicBool>,
    h: isize,
    out_len: usize,
}

fn write_triggers_raw(h: HANDLE, out_len: usize, right: Option<Block>, left: Option<Block>) -> Result<()> {
    let mut r = vec![0u8; out_len];
    r[0] = 0x02;
    if let Some(b) = right {
        r[1] |= 0x04;
        r[11..22].copy_from_slice(&b);
    }
    if let Some(b) = left {
        r[1] |= 0x08;
        r[22..33].copy_from_slice(&b);
    }
    unsafe {
        let ev = CreateEventW(None, true, false, None)?;
        let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
        let res = WriteFile(h, Some(&r), None, Some(&mut ov));
        let out = io_wait(h, &mut ov, res).map(|_| ());
        let _ = CloseHandle(ev);
        out
    }
}

unsafe fn io_wait(h: HANDLE, ov: &mut OVERLAPPED, r: Result<()>) -> Result<u32> {
    if let Err(e) = r {
        if e.code() != ERROR_IO_PENDING.to_hresult() {
            return Err(e);
        }
    }
    let mut n = 0;
    GetOverlappedResult(h, ov, &mut n, true)?;
    Ok(n)
}

impl Reader {
    pub fn open() -> Result<Self> {
        let h = open(GENERIC_READ.0 | GENERIC_WRITE.0)?;
        let c = caps(h);
        unsafe { let _ = HidD_SetNumInputBuffers(h, 64); }
        let buf = Arc::new(Mutex::new(VecDeque::<Sample>::with_capacity(4096)));
        let stop = Arc::new(AtomicBool::new(false));
        let (b2, s2, hv, len) = (buf.clone(), stop.clone(), h.0 as isize, c.InputReportByteLength as usize);
        std::thread::spawn(move || unsafe {
            let h = HANDLE(hv as *mut _);
            let ev = CreateEventW(None, true, false, None).unwrap();
            let mut r = vec![0u8; len];
            while !s2.load(SeqCst) {
                let _ = ResetEvent(ev);
                let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
                let res = ReadFile(h, Some(&mut r), None, Some(&mut ov));
                if io_wait(h, &mut ov, res).is_err() {
                    break;
                }
                let t = qpc();
                if r[0] != 0x01 || len < 32 {
                    continue;
                }
                let i = |o: usize| i16::from_le_bytes([r[o], r[o + 1]]) as f64;
                let s = Sample { t, gyro: [i(16), i(18), i(20)], acc: [i(22), i(24), i(26)] };
                let mut g = b2.lock().unwrap();
                if g.len() >= 4096 {
                    g.pop_front();
                }
                g.push_back(s);
            }
        });
        Ok(Self { buf, stop, h: h.0 as isize, out_len: c.OutputReportByteLength as usize })
    }

    pub fn rate(&self) -> f64 {
        let g = self.buf.lock().unwrap();
        if g.len() < 2 {
            return 0.0;
        }
        (g.len() - 1) as f64 / ((g[g.len() - 1].t - g[0].t) as f64 / qpf())
    }

    /// (arrival time, |Δaccel|) for each sample that arrived after `t`.
    pub fn jerk_since(&self, t: i64) -> Vec<(i64, f64)> {
        let g = self.buf.lock().unwrap();
        let mut v = vec![];
        for i in 1..g.len() {
            if g[i].t > t {
                let d: f64 = (0..3).map(|k| (g[i].acc[k] - g[i - 1].acc[k]).powi(2)).sum();
                v.push((g[i].t, d.sqrt()));
            }
        }
        v
    }

    /// Mean |Δaccel| and |Δgyro| in a window.
    pub fn energy(&self, a: i64, b: i64) -> (f64, f64) {
        let g = self.buf.lock().unwrap();
        let (mut x, mut y, mut n) = (0.0, 0.0, 0.0f64);
        for i in 1..g.len() {
            if g[i].t > a && g[i].t <= b {
                x += (0..3).map(|k| (g[i].acc[k] - g[i - 1].acc[k]).powi(2)).sum::<f64>().sqrt();
                y += (0..3).map(|k| (g[i].gyro[k] - g[i - 1].gyro[k]).powi(2)).sum::<f64>().sqrt();
                n += 1.0;
            }
        }
        (x / n.max(1.0), y / n.max(1.0))
    }

    /// USB output report 0x02 with only valid_flag0 set; everything else zero.
    pub fn write_flags(&self, flag0: u8) -> Result<()> {
        let mut r = vec![0u8; self.out_len];
        r[0] = 0x02;
        r[1] = flag0;
        unsafe {
            let h = HANDLE(self.h as *mut _);
            let ev = CreateEventW(None, true, false, None)?;
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let res = WriteFile(h, Some(&r), None, Some(&mut ov));
            let out = io_wait(h, &mut ov, res).map(|_| ());
            let _ = CloseHandle(ev);
            out
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst); // thread exits on the next report; process exit closes the handle
    }
}

pub fn info() -> Result<()> {
    let h = open(0)?;
    let c = caps(h);
    println!("HID: input report {} bytes, output report {} bytes, feature {} bytes", c.InputReportByteLength, c.OutputReportByteLength, c.FeatureReportByteLength);
    unsafe { let _ = CloseHandle(h); }
    Ok(())
}

impl Reader {
    /// Classic rumble burst through HID (reference path that bypasses audio entirely).
    pub fn write_rumble(&self, strong: u8) -> Result<()> {
        let mut r = vec![0u8; self.out_len];
        r[0] = 0x02;
        r[1] = 0x03;
        r[3] = strong;
        r[4] = strong;
        unsafe {
            let h = HANDLE(self.h as *mut _);
            let ev = CreateEventW(None, true, false, None)?;
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let res = WriteFile(h, Some(&r), None, Some(&mut ov));
            let out = io_wait(h, &mut ov, res).map(|_| ());
            let _ = CloseHandle(ev);
            out
        }
    }

    /// Rumble through the firmware "v2" path (compat vibration 2): less smoothing, no emulation ramp.
    pub fn write_rumble_v2(&self, strong: u8) -> Result<()> {
        let mut r = vec![0u8; self.out_len];
        r[0] = 0x02;
        r[1] = 0x02; // haptics select
        r[3] = strong;
        r[4] = strong;
        r[39] = 0x04; // valid_flag2: compatible vibration v2
        unsafe {
            let h = HANDLE(self.h as *mut _);
            let ev = CreateEventW(None, true, false, None)?;
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let res = WriteFile(h, Some(&r), None, Some(&mut ov));
            let out = io_wait(h, &mut ov, res).map(|_| ());
            let _ = CloseHandle(ev);
            out
        }
    }

    /// Add |Δaccel| of samples in [t, t+dur) into 4 ms bins (for ensemble averaging).
    pub fn accumulate(&self, t: i64, bins: &mut [(f64, f64)]) {
        let g = self.buf.lock().unwrap();
        for i in 1..g.len() {
            let dt = crate::ms(g[i].t - t);
            if dt >= 0.0 && dt < bins.len() as f64 * 4.0 {
                let d: f64 = (0..3).map(|k| (g[i].acc[k] - g[i - 1].acc[k]).powi(2)).sum::<f64>().sqrt();
                let b = &mut bins[(dt / 4.0) as usize];
                b.0 += d;
                b.1 += 1.0;
            }
        }
    }
}

impl Reader {
    /// Route the right audio channel to the built-in speaker (values follow hid-playstation's
    /// "headphones unplugged" path). Does not touch rumble/haptics selection.
    pub fn speaker_on(&self, volume: u8, preamp: u8) -> Result<()> {
        let mut r = vec![0u8; self.out_len];
        r[0] = 0x02;
        r[1] = 0x20 | 0x80; // speaker volume + audio control valid
        r[2] = 0x80; // audio control 2 valid
        r[6] = volume;
        r[8] = 0x3 << 4; // output path: R channel to speaker
        r[38] = preamp & 7;
        unsafe {
            let h = HANDLE(self.h as *mut _);
            let ev = CreateEventW(None, true, false, None)?;
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let res = WriteFile(h, Some(&r), None, Some(&mut ov));
            let out = io_wait(h, &mut ov, res).map(|_| ());
            let _ = CloseHandle(ev);
            out
        }
    }
}

/// Minimal handle used by the in-game DLL: button edges in, neutral/rumble flags out.
pub struct Pad {
    h: isize,
    out_len: usize,
    alive: Arc<AtomicBool>,
    left_stick_active: Arc<AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Pad {
    fn drop(&mut self) {
        self.alive.store(false, SeqCst);
        let h = HANDLE(self.h as *mut _);
        unsafe {
            // The reader is usually waiting for a report: wake it up, then the handle is ours alone.
            let _ = CancelIoEx(h, None);
            if let Some(t) = self.th.take() {
                let _ = t.join();
            }
            let _ = CloseHandle(h);
        }
    }
}

impl Pad {
    /// Opens the wired DualSense and calls `cb(new_buttons)` whenever the button word changes
    /// (bytes 8..11 of USB input report 0x01).
    pub fn watch(cb: impl Fn(u32) + Send + 'static) -> Result<Pad> {
        Self::watch_triggers(cb, None)
    }

    /// Same; `ctl` decides the adaptive triggers from each report's pull depth (every 4 ms).
    pub fn watch_triggers(cb: impl Fn(u32) + Send + 'static, ctl: Option<Arc<TriggerCtl>>) -> Result<Pad> {
        let h = open(GENERIC_READ.0 | GENERIC_WRITE.0)?;
        let olen = caps(h).OutputReportByteLength as usize;
        let c = caps(h);
        let (hv, len) = (h.0 as isize, c.InputReportByteLength as usize);
        let alive = Arc::new(AtomicBool::new(true));
        let a = alive.clone();
        let left_stick_active = Arc::new(AtomicBool::new(false));
        let stick = left_stick_active.clone();
        let th = std::thread::spawn(move || unsafe {
            let h = HANDLE(hv as *mut _);
            let ev = match CreateEventW(None, true, false, None) {
                Ok(e) => e,
                Err(_) => return,
            };
            let mut r = vec![0u8; len.max(16)];
            let mut last = u32::MAX;
            while a.load(SeqCst) {
                let _ = ResetEvent(ev);
                let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
                let res = ReadFile(h, Some(&mut r), None, Some(&mut ov));
                if io_wait(h, &mut ov, res).is_err() {
                    break;
                }
                if r[0] != 0x01 {
                    continue;
                }
                // USB report 0x01 carries the left-stick axes in bytes 1 and 2.
                let x = i32::from(r[1]) - 128;
                let y = i32::from(r[2]) - 128;
                stick.store(x * x + y * y >= 28 * 28, SeqCst);
                if let Some(c) = &ctl {
                    // bytes 5/6 are the analog L2/R2 positions
                    let [rt, lt] = c.update([r[6], r[5]], crate::qpc());
                    if rt.is_some() || lt.is_some() {
                        let _ = write_triggers_raw(h, olen, rt, lt);
                    }
                }
                let b = u32::from_le_bytes([r[8], r[9], r[10], 0]);
                if b != last {
                    last = b;
                    cb(b);
                }
            }
            let _ = CloseHandle(ev);
            a.store(false, SeqCst);
        });
        Ok(Pad { h: h.0 as isize, out_len: c.OutputReportByteLength as usize, alive, left_stick_active, th: Some(th) })
    }

    pub fn left_stick_active(&self) -> bool {
        self.alive() && self.left_stick_active.load(SeqCst)
    }

    /// False once the controller has gone away.
    pub fn alive(&self) -> bool {
        self.alive.load(SeqCst)
    }

    /// Adaptive trigger blocks (11 bytes each). `None` leaves that trigger as it is. Does not touch
    /// rumble, haptics or audio routing: only the trigger valid bits are set.
    pub fn write_triggers(&self, right: Option<Block>, left: Option<Block>) -> Result<()> {
        write_triggers_raw(HANDLE(self.h as *mut _), self.out_len, right, left)
    }

    /// Route the right audio channel to the built-in speaker. Leaves rumble/haptics selection alone.
    pub fn speaker_on(&self, volume: u8, preamp: u8) -> Result<()> {
        let mut r = vec![0u8; self.out_len];
        r[0] = 0x02;
        r[1] = 0x20 | 0x80; // speaker volume + audio control valid
        r[2] = 0x80; // audio control 2 valid
        r[6] = volume;
        r[8] = 0x3 << 4; // output path: R channel to speaker
        r[38] = preamp & 7;
        unsafe {
            let h = HANDLE(self.h as *mut _);
            let ev = CreateEventW(None, true, false, None)?;
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let res = WriteFile(h, Some(&r), None, Some(&mut ov));
            let out = io_wait(h, &mut ov, res).map(|_| ());
            let _ = CloseHandle(ev);
            out
        }
    }

    /// Output report 0x02 with only valid_flag0 set. 0x00 hands the actuators back to audio haptics.
    pub fn write_flags(&self, flag0: u8) -> Result<()> {
        let mut r = vec![0u8; self.out_len];
        r[0] = 0x02;
        r[1] = flag0;
        unsafe {
            let h = HANDLE(self.h as *mut _);
            let ev = CreateEventW(None, true, false, None)?;
            let mut ov = OVERLAPPED { hEvent: ev, ..Default::default() };
            let res = WriteFile(h, Some(&r), None, Some(&mut ov));
            let out = io_wait(h, &mut ov, res).map(|_| ());
            let _ = CloseHandle(ev);
            out
        }
    }
}
