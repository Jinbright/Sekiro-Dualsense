// SPDX-License-Identifier: GPL-3.0-or-later

//! The companion: haptics, adaptive triggers and speaker sound for a wired DualSense, driven by
//! what the in-game DLL reports. Used by the command line tool (main.rs) and the settings window.

pub mod audio;
pub mod cfgfile;
pub mod config;
pub mod hid;
pub mod latdiag;
mod playtrace;
pub mod preset;
mod quickitems;
pub mod record;
pub mod serve;
pub mod trigctl;
pub mod trigger;
pub mod udptest;

use std::time::Duration;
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

pub fn read_wav_mono16(path: &str) -> Option<Vec<f32>> {
    let b = std::fs::read(path).ok()?;
    let i = b.windows(4).position(|w| w == b"data")? + 8;
    let ch = u16::from_le_bytes([b[22], b[23]]) as usize;
    let s: Vec<f32> = b[i..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
    Some(s.chunks_exact(ch.max(1)).map(|c| c.iter().sum::<f32>() / ch as f32).collect())
}
