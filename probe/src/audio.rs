// SPDX-License-Identifier: GPL-3.0-or-later

//! WASAPI side: find the DualSense render endpoint, open it in several modes,
//! and synthesise haptic patterns into channels 3/4 (back left / back right).

use crate::playtrace::{AudioTrace, PATTERN_MASK};
use crate::{ms, qpc};
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::sync::OnceLock;
use std::sync::{mpsc, Arc};
use windows::core::{Error, Interface, Result, GUID, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::*;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;

pub const P_SILENCE: u32 = 1;
pub const P_PULSE: u32 = 2;
pub const P_LEFT: u32 = 3;
pub const P_RIGHT: u32 = 4;
pub const P_DEFLECT: u32 = 5;
pub const P_BLOCK: u32 = 6;
pub const P_DEFLECT_L: u32 = 7;
pub const P_DEFLECT_R: u32 = 8;
pub const P_DEATHBLOW: u32 = 9;
pub const P_LIGHTNING: u32 = 10;
pub const P_FRONT: u32 = 11;
pub const P_TAP1: u32 = 20;
pub const P_TAP2: u32 = 21;
pub const P_TAP3: u32 = 22;
pub const P_BUZZ: u32 = 23;
pub const P_HIT: u32 = 24;
pub const P_SLASH: u32 = 25;
pub const P_DODGE: u32 = 29;
pub const P_CLASH: u32 = 38;
pub const P_MIKIRI: u32 = 50;
pub const P_GRAPPLE_SHOOT: u32 = 51;
pub const P_GRAPPLE_LAND: u32 = 52;
pub const P_PROSTHETIC: u32 = 53;
pub const P_PROSTHETIC_HIT: u32 = 54;
pub const P_HEAL: u32 = 55;
pub const P_ITEM: u32 = 56;
pub const P_STEP: u32 = 60;
pub const P_STEP_L: u32 = 61;
pub const P_STEP_R: u32 = 62;
pub const P_LAND: u32 = 63;
pub const P_AXE_SWING: u32 = 64;
pub const P_AXE_CONTACT: u32 = 65;
pub const P_FLAME_VENT: u32 = 66;
pub const P_FLAME_HIT: u32 = 67;
pub const P_SPEAR_THRUST: u32 = 68;
pub const P_SPEAR_PULL: u32 = 69;
pub const P_SPEAR_GRAB: u32 = 70;
pub const P_SPEAR_IMPACT: u32 = 71;
pub const P_MIST_RAVEN: u32 = 72;
pub const P_SABIMARU_SWING: u32 = 73;
pub const P_SABIMARU_CONTACT: u32 = 74;
pub const P_SABIMARU_FINISH: u32 = 75;
pub const P_DIVINE_CHARGE: u32 = 76;
pub const P_DIVINE_GUST: u32 = 77;
pub const P_DIVINE_TURN: u32 = 78;
pub const P_WHISTLE: u32 = 79;
pub const P_DOUSING_POWDER: u32 = 80;
pub const P_FIRECRACKER: u32 = 81;
pub const P_UMBRELLA_OPEN: u32 = 82;
pub const P_FLAME_SPEAR_SWEEP: u32 = 83;
pub const P_SACRED_FLAME: u32 = 84;
pub const P_FIRECRACKER_SPRING: u32 = 85;
pub const P_FIRECRACKER_LONG: u32 = 86;
pub const P_FIRECRACKER_PURPLE: u32 = 87;
pub const P_WHISTLE_ECHO: u32 = 88;
pub const P_AXE_SPIN: u32 = 89;
pub const P_AXE_BLAST: u32 = 90;
pub const P_SPEAR_CHARGE: u32 = 91;
pub const P_SPEAR_SWEEP: u32 = 92;
pub const P_MIST_RAVEN_FIRE: u32 = 93;
pub const P_MIST_RAVEN_TRAVEL: u32 = 94;
pub const P_MIST_RAVEN_JUMP: u32 = 95;
pub const P_SHURIKEN_CHARGE: u32 = 96;
pub const P_SHURIKEN_SPIN: u32 = 97;
pub const P_KUNAI_RELEASE: u32 = 98;
pub const P_KUNAI_BUTTERFLIES: u32 = 99;
pub const P_SEN_RELEASE: u32 = 100;
pub const P_KUNAI_BUTTERFLIES_CHARGE: u32 = 101;
pub const P_SHURIKEN_TAP_HIT: u32 = 102;
pub const P_ENEMY_DEFLECT: u32 = 103;
pub const P_PUPPETEER: u32 = 104;
pub const P_BLOODSMOKE: u32 = 105;
pub const P_BESTOWAL: u32 = 106;
const PUPPETEER_SECONDS: f32 = 1.4;
const BLOODSMOKE_TAIL_SECONDS: f32 = 1.6;
const BESTOWAL_SECONDS: f32 = 2.6;
const SPEAR_SWEEP_SECONDS: f32 = 1.28;
/// Recorded samples (mono f32, 48 kHz). Patterns 300 + k play SAMPLE[k].
pub static SAMPLE: OnceLock<Vec<Vec<f32>>> = OnceLock::new();
pub const P_SPK_SAMPLE: u32 = 300;

static SPEAKER_GAIN: AtomicU32 = AtomicU32::new(0x3F80_0000);
pub fn set_speaker_gain(v: f64) {
    SPEAKER_GAIN.store((v.clamp(0.0, 3.0) as f32).to_bits(), SeqCst);
}
fn speaker_gain() -> f32 {
    f32::from_bits(SPEAKER_GAIN.load(SeqCst))
}
pub const P_SPK_TONE: u32 = 40;
pub const P_SPK_CLANG: u32 = 41;
pub const P_DEFLECT2: u32 = 30;
pub const P_DEFLECT_OLD: u32 = 33;
pub const P_BLOCK2: u32 = 31;
pub const P_SLASH2: u32 = 32;
pub const P_DB_STAB: u32 = 26;
pub const P_DB_RIP: u32 = 27;
pub const P_DB_END: u32 = 28;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Shared,
    SharedRaw,
    SharedLowLatency,
    SharedRawLow,
    Exclusive,
}

const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);

pub fn find_device() -> Result<IMMDevice> {
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let col = en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..col.GetCount()? {
            let d = col.Item(i)?;
            let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
            if name.contains("DualSense") {
                return Ok(d);
            }
        }
    }
    Err(Error::new(E_FAIL, "no active DualSense audio endpoint"))
}

fn describe(f: *const WAVEFORMATEX) -> String {
    unsafe {
        let w = f.read_unaligned();
        let (tag, ch, hz, bits) = (w.wFormatTag, w.nChannels, w.nSamplesPerSec, w.wBitsPerSample);
        let mut s = format!("{ch}ch {hz}Hz {bits}bit tag=0x{tag:04X}");
        if tag == 0xFFFE {
            let x = (f as *const WAVEFORMATEXTENSIBLE).read_unaligned();
            let (mask, sub) = (x.dwChannelMask, x.SubFormat);
            s += &format!(" mask=0x{mask:X} {}", if sub == SUBTYPE_FLOAT { "float" } else if sub == SUBTYPE_PCM { "pcm" } else { "?" });
        }
        s
    }
}

fn pcm16x4() -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX { wFormatTag: 0xFFFE, nChannels: 4, nSamplesPerSec: 48000, nAvgBytesPerSec: 48000 * 8, nBlockAlign: 8, wBitsPerSample: 16, cbSize: 22 },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 16 },
        dwChannelMask: 0x33,
        SubFormat: SUBTYPE_PCM,
    }
}

pub fn info() -> Result<()> {
    unsafe {
        let d = find_device()?;
        let vol: IAudioEndpointVolume = d.Activate(CLSCTX_ALL, None)?;
        println!("endpoint volume {:.0}%  muted {}", vol.GetMasterVolumeLevelScalar()? * 100.0, vol.GetMute()?.as_bool());
        println!("endpoint volume/mute implemented in hardware: {:#b} (bit0 volume, bit1 mute)", vol.QueryHardwareSupport()?);
        let n = vol.GetChannelCount()?;
        let per: Vec<String> = (0..n).map(|c| format!("{:.0}%", vol.GetChannelVolumeLevelScalar(c).unwrap_or(-1.0) * 100.0)).collect();
        println!("per-channel volume: {}", per.join(" "));
        let c: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
        let mix = c.GetMixFormat()?;
        println!("mix format: {}", describe(mix));
        let (mut def, mut min) = (0, 0);
        c.GetDevicePeriod(Some(&mut def), Some(&mut min))?;
        println!("device period: default {:.2} ms, minimum {:.2} ms", def as f64 / 1e4, min as f64 / 1e4);
        if let Ok(c3) = c.cast::<IAudioClient3>() {
            let (mut dp, mut fp, mut mn, mut mx) = (0, 0, 0, 0);
            match c3.GetSharedModeEnginePeriod(mix, &mut dp, &mut fp, &mut mn, &mut mx) {
                Ok(()) => println!("shared engine period (frames): default {dp}, fundamental {fp}, min {mn}, max {mx}"),
                Err(e) => println!("shared engine period: {e}"),
            }
        }
        let f = pcm16x4();
        let hr = c.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &f.Format, None);
        println!("exclusive 4ch/48k/16bit: {}", if hr.is_ok() { "supported".into() } else { format!("{hr:?}") });
        CoTaskMemFree(Some(mix as *const _));
    }
    Ok(())
}

/// How long a pattern lasts, in milliseconds (found by asking the renderer).
pub fn duration_ms(p: u32) -> f64 {
    let mut noise = 1;
    let mut ms = 0u32;
    while ms < 3000 && render(p, ms * 48, &mut noise).is_some() {
        ms += 5;
    }
    ms as f64
}

/// Pattern voice: sample `n` at 48 kHz -> (left, right, front).
fn render(p: u32, n: u32, noise: &mut u32) -> Option<(f32, f32, f32)> {
    let t = n as f32 / 48000.0;
    let sine = |f: f32| (TAU * f * t).sin();
    let decay = |tau: f32| (-t / tau).exp();
    let mut rnd = || {
        *noise ^= *noise << 13;
        *noise ^= *noise >> 17;
        *noise ^= *noise << 5;
        *noise as f32 / u32::MAX as f32 * 2.0 - 1.0
    };
    // Deflect. Measured response: the actuator peaks at 60-70 Hz and is ~5x weaker by 150 Hz, so
    // the strength sits low (instant 72 Hz punch) and the metal character is a fluttering 100 Hz
    // ring (28 Hz beat). Soft clipping keeps it dense without hard-clipping.
    let deflect = || {
        let punch = sine(72.0) * decay(0.040);
        let crack = 0.5 * sine(150.0) * decay(0.012);
        let ring = if t > 0.030 { 0.85 * sine(100.0) * (0.55 + 0.45 * (TAU * 28.0 * t).sin()) * (-(t - 0.030) / 0.180).exp() } else { 0.0 };
        (1.35 * (punch + crack + ring)).tanh()
    };
    let deflect_old = || {
        let ring = if t > 0.010 { 0.55 * sine(245.0) * (0.65 + 0.35 * (TAU * 30.0 * t).sin()) * (-(t - 0.010) / 0.130).exp() } else { 0.0 };
        1.0 * sine(210.0) * decay(0.012) + ring
    };
    let (v, dur) = match p {
        P_SILENCE => (0.0, 0.030),
        // 100 + Hz: steady sine for measuring the actuator
        p if (P_SPK_SAMPLE..P_SPK_SAMPLE + 8).contains(&p) => {
            let d = SAMPLE.get().and_then(|v| v.get((p - P_SPK_SAMPLE) as usize));
            (d.and_then(|v| v.get(n as usize)).copied().unwrap_or(0.0), d.map_or(0, |v| v.len()) as f32 / 48000.0)
        }
        P_SPK_TONE => (0.5 * sine(180.0), 0.40),
        // Original synthesised metal strike (inharmonic partials), used until game audio is available.
        P_SPK_CLANG => {
            let parts = [(1180.0f32, 0.30f32, 0.10f32), (1890.0, 0.25, 0.14), (2760.0, 0.20, 0.09), (3910.0, 0.14, 0.06), (5230.0, 0.10, 0.04)];
            let mut x = rnd() * 0.35 * decay(0.004);
            for (f, a, tau) in parts { x += a * sine(f) * decay(tau); }
            (x * 0.6, 0.55)
        }
        P_PULSE | P_LEFT | P_RIGHT | P_FRONT => (0.9 * sine(160.0), 0.030),
        P_DEFLECT | P_DEFLECT_L | P_DEFLECT_R => (deflect(), 0.65),
        P_DEFLECT_OLD => (deflect_old(), 0.50),
        P_DEFLECT2 => {
            // alternative: two quick bright taps 55 ms apart
            let k = (t / 0.055) as u32;
            let u = t - k as f32 * 0.055;
            (if k < 2 { 1.0 * (TAU * 230.0 * u).sin() * (-u / 0.010).exp() } else { 0.25 * sine(250.0) * (-(t - 0.11) / 0.06).exp() }, 0.30)
        }
        // Block: one dull, low, soft-edged thud with no ring at all.
        P_BLOCK => (0.95 * sine(50.0) * (t / 0.008).min(1.0) * decay(0.060), 0.28),
        P_BLOCK2 => (0.85 * sine(65.0) * decay(0.030), 0.12),
        P_DEATHBLOW => {
            let a = if t < 0.06 { 0.95 * sine(90.0) * decay(0.025) } else { 0.0 };
            let u = t - 0.38;
            let b = if u > 0.0 { 0.9 * (TAU * 180.0 * u).sin() * (-u / 0.05).exp() } else { 0.0 };
            (a + b, 0.70)
        }
        P_TAP1 | P_TAP2 | P_TAP3 => {
            // n taps of 25 ms, 90 ms apart: countable by feel
            let n = p - P_TAP1 + 1;
            let k = (t / 0.090) as u32;
            let u = t - k as f32 * 0.090;
            (if k < n && u < 0.025 { 0.95 * (TAU * 170.0 * u).sin() } else { 0.0 }, 0.090 * n as f32)
        }
        // Slash: bites in, then drags through for a quarter second.
        // Mikiri counter: the foot comes down on the thrust - hard low stomp with a long weight behind it.
        P_MIKIRI => {
            let a = 1.0 * sine(64.0) * decay(0.050);
            let b = 0.8 * sine(48.0) * (1.0 - t / 0.42).max(0.0) * (t / 0.010).min(1.0);
            ((1.25 * (a + b)).tanh(), 0.42)
        }
        // Grapple: rope snaps out (fast rise), then the pull and the landing arrive as separate events.
        P_GRAPPLE_SHOOT => {
            let f = 60.0 + 80.0 * (t / 0.12).min(1.0);
            (0.85 * (TAU * f * t).sin() * (t / 0.006).min(1.0) * (1.0 - t / 0.20).max(0.0), 0.20)
        }
        P_GRAPPLE_LAND => ((1.0 * sine(68.0) + 0.3 * rnd()) * decay(0.055), 0.26),
        // Prosthetic: mechanical click, then a short push as it fires.
        P_PROSTHETIC => {
            let tick = if t < 0.018 { 0.7 * sine(150.0) } else { 0.0 };
            let u = t - 0.050;
            let push = if u > 0.0 { 0.95 * (TAU * 70.0 * u).sin() * (-u / 0.045).exp() } else { 0.0 };
            (tick + push, 0.26)
        }
        P_PROSTHETIC_HIT => ((0.9 * sine(80.0) + 0.35 * rnd()) * decay(0.030), 0.14),
        P_SHURIKEN_CHARGE => {
            let duration = 0.21;
            let phase = TAU * (94.0 * t - 70.0 * t * t);
            let attack = (t / 0.007).min(1.0);
            let tail = ((duration - t) / 0.09).clamp(0.0, 1.0);
            let release = 1.15 * phase.sin() * decay(0.074) + 0.28 * sine(61.0) * decay(0.035);
            (release.tanh() * attack * tail, duration)
        }
        P_SHURIKEN_SPIN => {
            let duration = 0.47;
            let tooth = (t % 0.175) / 0.175;
            let ripple = 0.40 + 0.60 * (TAU * tooth).cos().max(0.0);
            let attack = (t / 0.008).min(1.0);
            let tail = ((duration - t) / 0.095).clamp(0.0, 1.0);
            (0.94 * sine(67.0) * ripple * attack * tail, duration)
        }
        P_SHURIKEN_TAP_HIT => {
            let duration = 0.13;
            let thump = 1.24 * sine(66.0) * decay(0.040);
            let tip = 0.40 * sine(135.0) * decay(0.012);
            let tail = ((duration - t) / 0.04).clamp(0.0, 1.0);
            ((thump + tip).tanh() * tail, duration)
        }
        P_KUNAI_RELEASE => {
            let duration = 0.18;
            let edge = 0.42 * sine(124.0) * decay(0.024);
            let body = 1.08 * sine(73.0) * decay(0.062);
            let tail = ((duration - t) / 0.06).clamp(0.0, 1.0);
            ((edge + body).tanh() * tail, duration)
        }
        P_KUNAI_BUTTERFLIES | P_KUNAI_BUTTERFLIES_CHARGE => {
            let duration = if p == P_KUNAI_BUTTERFLIES_CHARGE { 0.86 } else { 0.36 };
            let beat = (t * 17.0).fract();
            let downstroke = (-((beat - 0.18) / 0.13).powi(2)).exp();
            let upstroke = 0.46 * (-((beat - 0.46) / 0.11).powi(2)).exp();
            let attack = (t / 0.009).min(1.0);
            let tail = ((duration - t) / 0.12).clamp(0.0, 1.0);
            let flutter = 0.94 * sine(73.0) + 0.16 * sine(112.0);
            (flutter * (downstroke + upstroke) * attack * tail, duration)
        }
        P_SEN_RELEASE => {
            let duration = 0.26;
            let body = 0.92 * sine(63.0) * decay(0.077);
            let coins = (0.46 * rnd() + 0.40 * sine(107.0)) * (0.64 + 0.36 * sine(31.0)) * decay(0.095);
            let tail = ((duration - t) / 0.07).clamp(0.0, 1.0);
            ((body + coins).tanh() * tail, duration)
        }
        P_AXE_SWING => {
            let rise = (t / 0.045).min(1.0);
            let fall = (1.0 - t / 0.23).max(0.0);
            (1.1 * sine(59.0) * rise * fall, 0.23)
        }
        P_AXE_CONTACT => {
            let impulse = 1.4 * sine(65.0) + 0.30 * sine(105.0) + 0.20 * rnd();
            ((impulse * decay(0.045)).tanh(), 0.17)
        }
        P_AXE_SPIN => {
            let duration = 0.43;
            let phase = TAU * (57.0 * t + 17.0 * t * t);
            let rise = (t / 0.08).min(1.0);
            let tail = ((duration - t) / 0.25).clamp(0.0, 1.0);
            (0.95 * phase.sin() * rise * tail, duration)
        }
        P_AXE_BLAST => {
            let duration = 0.62;
            let thump = 1.65 * decay(0.085);
            let ring = 0.50 * decay(0.38);
            let sparks = 0.28 * rnd() * decay(0.045);
            let attack = (t / 0.004).min(1.0);
            let tail = ((duration - t) / 0.14).clamp(0.0, 1.0);
            ((sine(62.0) * (thump + ring) + sparks).tanh() * attack * tail, duration)
        }
        P_FLAME_VENT => {
            let burst = 0.58 * sine(66.0) + 0.28 * sine(91.0) + 0.25 * rnd();
            let envelope = (t / 0.004).min(1.0) * decay(0.090);
            (burst * envelope, 0.28)
        }
        P_FLAME_HIT => {
            let impact = 1.25 * sine(65.0) + 0.35 * sine(95.0) + 0.28 * rnd();
            ((impact * decay(0.065)).tanh(), 0.24)
        }
        P_SPEAR_THRUST => {
            let snap = 0.55 * sine(130.0) * decay(0.016);
            let pulse = 1.55 * sine(66.0) * decay(0.075);
            let tail = ((0.22 - t) / 0.05).clamp(0.0, 1.0);
            ((snap + pulse).tanh() * tail, 0.22)
        }
        P_SPEAR_PULL => {
            let phase = TAU * (90.0 * t - 100.0 * t * t);
            let envelope = (t / 0.015).min(1.0) * decay(0.115);
            let tail = ((0.30 - t) / 0.06).clamp(0.0, 1.0);
            (phase.sin() * envelope * tail, 0.30)
        }
        P_SPEAR_GRAB => {
            // A quick catch followed by sustained tension as the target is dragged.
            let catch = 0.7 * sine(88.0) * decay(0.033);
            let phase = TAU * (78.0 * t - 28.0 * t * t);
            let rise = (t / 0.028).min(1.0);
            let fade = ((0.42 - t) / 0.11).clamp(0.0, 1.0);
            let drag = 0.68 * phase.sin() * rise * fade;
            ((catch + drag).tanh(), 0.42)
        }
        P_SPEAR_IMPACT => {
            let punch = 1.85 * sine(60.0) * decay(0.065);
            let snap = 0.55 * sine(145.0) * decay(0.012);
            let tail = ((0.24 - t) / 0.05).clamp(0.0, 1.0);
            ((punch + snap).tanh() * tail, 0.24)
        }
        P_SPEAR_CHARGE => {
            let phase = TAU * (59.0 * t + 18.0 * t * t);
            let attack = (t / 0.012).min(1.0);
            let tail = ((0.41 - t) / 0.15).clamp(0.0, 1.0);
            (1.12 * phase.sin().tanh() * attack * tail, 0.41)
        }
        P_MIST_RAVEN => {
            let duration = 0.20;
            let phase = TAU * (57.0 * t + 105.0 * t * t);
            let attack = (t / 0.010).min(1.0);
            let tail = ((duration - t) / 0.14).clamp(0.0, 1.0);
            let snap = 0.22 * sine(118.0) * decay(0.025);
            ((0.72 * phase.sin() + snap) * attack * tail, duration)
        }
        P_MIST_RAVEN_FIRE => {
            let duration = 0.50;
            let attack = (t / 0.012).min(1.0);
            let tail = ((duration - t) / 0.17).clamp(0.0, 1.0);
            let flame = sine(64.0) * (0.74 + 0.70 * decay(0.08));
            let crackle = 0.34 * rnd() * (0.65 + 0.35 * sine(15.0));
            ((flame + crackle).tanh() * attack * tail, duration)
        }
        P_MIST_RAVEN_TRAVEL => {
            let duration = 0.80;
            let attack = (t / 0.009).min(1.0);
            let tail = ((duration - t) / 0.24).clamp(0.0, 1.0);
            let thump = 1.15 * decay(0.075);
            let rush = sine(66.0) * (0.84 + thump) + 0.32 * rnd() * decay(0.24);
            (rush.tanh() * attack * tail, duration)
        }
        P_MIST_RAVEN_JUMP => {
            let duration = 0.45;
            let phase = TAU * (51.0 * t + 27.0 * t * t);
            let lift = (t / 0.055).min(1.0);
            let tail = ((duration - t) / 0.20).clamp(0.0, 1.0);
            (0.82 * phase.sin() * lift * tail, duration)
        }
        P_SABIMARU_SWING => {
            let phase = TAU * (80.0 * t + 170.0 * t * t);
            (0.88 * phase.sin() * (t / 0.004).min(1.0) * decay(0.024), 0.085)
        }
        P_SABIMARU_CONTACT => {
            let bite = 1.22 * sine(72.0) * decay(0.030);
            let edge = 0.40 * sine(144.0) * decay(0.011);
            ((bite + edge).tanh(), 0.12)
        }
        P_SABIMARU_FINISH => {
            let impact = 1.45 * sine(65.0) * decay(0.052);
            let edge = 0.50 * sine(140.0) * decay(0.015);
            ((impact + edge).tanh(), 0.17)
        }
        P_DIVINE_CHARGE => {
            let envelope = (std::f32::consts::PI * (t / 0.27).min(1.0)).sin().powi(2);
            let phase = TAU * (55.0 * t + 62.0 * t * t);
            (0.85 * phase.sin() * envelope, 0.27)
        }
        P_DIVINE_GUST => {
            let duration = 1.5;
            let phase = TAU * (88.0 * t - 11.0 * t * t);
            let rush = 0.84 * phase.sin() + 0.20 * rnd();
            let attack = (t / 0.006).min(1.0);
            let tail = ((duration - t) / 0.22).clamp(0.0, 1.0);
            let envelope = 0.60 * decay(0.080) + 0.40 * decay(0.90);
            (rush * attack * envelope * tail, duration)
        }
        P_DIVINE_TURN => {
            let thump = 1.25 * sine(64.0) * decay(0.048);
            let snap = 0.35 * sine(115.0) * decay(0.012);
            ((thump + snap).tanh(), 0.16)
        }
        P_WHISTLE | P_WHISTLE_ECHO => {
            let duration = if p == P_WHISTLE_ECHO { 1.35 } else { 0.55 };
            let attack = (t / 0.018).min(1.0);
            let taper = ((duration - t) / (duration - 0.39)).clamp(0.0, 1.0);
            let sweep = t.min(0.55);
            // Sustain the ending pitch during the extended tail.
            let phase = TAU * (73.0 * sweep - 13.0 * sweep * sweep + 58.7 * (t - sweep));
            let breath = 0.88 + 0.12 * sine(9.0);
            (0.82 * phase.sin() * breath * attack * taper, duration)
        }
        P_DOUSING_POWDER => {
            let scatter = 0.76 * sine(87.0) + 0.42 * rnd();
            let envelope = (t / 0.005).min(1.0) * decay(0.045);
            (scatter * envelope, 0.17)
        }
        P_FIRECRACKER | P_FIRECRACKER_SPRING | P_FIRECRACKER_LONG | P_FIRECRACKER_PURPLE => {
            // The low thump keeps the pops perceptible on the DualSense actuators.
            let (pops, ring, dur): (&[(f32, f32)], f32, f32) = match p {
                P_FIRECRACKER => (&[(0.0, 1.0), (0.047, 0.80), (0.098, 0.63)], 0.070, 0.23),
                P_FIRECRACKER_SPRING => (&[(0.0, 0.92), (0.039, 0.80), (0.088, 0.85), (0.148, 0.65), (0.207, 0.46)], 0.085, 0.34),
                P_FIRECRACKER_LONG => (&[(0.0, 0.92), (0.055, 0.78), (0.12, 0.74), (0.196, 0.67), (0.28, 0.58), (0.37, 0.47)], 0.16, 0.51),
                _ => (&[(0.0, 1.26), (0.075, 0.77), (0.162, 0.52)], 0.115, 0.32),
            };
            let mut crackle = 0.76 * sine(64.0) * decay(ring);
            for &(at, weight) in pops {
                let u = t - at;
                if (0.0..0.11).contains(&u) {
                    let pop = (TAU * 70.0 * u).sin() + 0.34 * rnd();
                    crackle += weight * pop * (-u / 0.031).exp();
                }
            }
            let burst_fade = ((dur - t) / 0.025).clamp(0.0, 1.0);
            let ringout_seconds = if p == P_FIRECRACKER_LONG { 1.40 } else { 0.60 };
            let duration = dur + ringout_seconds;
            let ring_attack = ((t - (dur - 0.065)) / 0.065).clamp(0.0, 1.0);
            let ring_fade = ((duration - t) / ringout_seconds).clamp(0.0, 1.0);
            let ringout = 0.32 * sine(63.0) * ring_attack * ring_fade;
            (crackle.tanh() * burst_fade + ringout, duration)
        }
        P_UMBRELLA_OPEN => {
            let lock = 1.30 * sine(65.0) * decay(0.052);
            let latch = 0.44 * sine(135.0) * decay(0.011);
            ((lock + latch).tanh(), 0.20)
        }
        P_SPEAR_SWEEP | P_FLAME_SPEAR_SWEEP => {
            let phase = TAU * (74.0 * t - 7.0 * t * t);
            let attack = (t / 0.022).min(1.0);
            let body = 0.40 + 0.82 * decay(0.28);
            let flame = if p == P_FLAME_SPEAR_SWEEP { 0.24 * rnd() * decay(0.52) } else { 0.0 };
            let tail = ((SPEAR_SWEEP_SECONDS - t) / 0.26).clamp(0.0, 1.0);
            ((phase.sin() * body + flame).tanh() * attack * tail, SPEAR_SWEEP_SECONDS)
        }
        P_SACRED_FLAME => {
            let phase = TAU * (77.0 * t - 17.0 * t * t);
            let flame = 1.28 * phase.sin() + 0.42 * sine(103.0) + 0.36 * rnd();
            let attack = (t / 0.008).min(1.0);
            let envelope = 0.62 * decay(0.105) + 0.38 * decay(0.24);
            let tail = ((0.46 - t) / 0.11).clamp(0.0, 1.0);
            ((flame * attack * envelope).tanh() * tail, 0.46)
        }
        // Footstep: a short low tick, deliberately small so it never competes with combat.
        P_STEP | P_STEP_L | P_STEP_R => (0.9 * sine(68.0) * decay(0.014) * (t / 0.002).min(1.0), 0.06),
        // Landing: one soft-edged thud with a little body.
        P_LAND => ((1.0 * sine(54.0) + 0.25 * sine(85.0)) * (t / 0.006).min(1.0) * decay(0.055), 0.24),
        // Any quick item: a light click that says "used".
        P_ITEM => ((0.6 * sine(90.0) + 0.2 * sine(150.0)) * decay(0.022), 0.10),
        // Heal: a soft swell, nothing sharp.
        P_HEAL => (0.55 * sine(58.0) * (std::f32::consts::PI * (t / 0.60).min(1.0)).sin().powi(2), 0.60),
        // Dodge step: a light falling whoosh, no sharp attack so it never competes with a deflect.
        P_DODGE => {
            let k = (t / 0.16).min(1.0);
            let f = 110.0 - 45.0 * k;
            let env = (t / 0.012).min(1.0) * (1.0 - t / 0.20).max(0.0);
            (0.8 * (TAU * f * t).sin() * env, 0.20)
        }
        P_SLASH => {
            let bite = if t < 0.060 { 0.95 * sine(100.0) } else { 0.0 };
            let u = (t - 0.060).max(0.0);
            let drag = if t >= 0.060 { (0.55 * sine(70.0) + 0.45 * rnd()) * (-u / 0.090).exp() } else { 0.0 };
            ((bite + drag) * 0.78, 0.34)
        }
        // My blade stopped by a guard: one hard knock, then a smaller one as it bounces back.
        // No drag and no ring, so it cannot be taken for a cut or a deflect.
        P_CLASH => {
            let knock = sine(66.0) * decay(0.030) + 0.4 * sine(150.0) * decay(0.008);
            let u = t - 0.070;
            let bounce = if u > 0.0 { 0.55 * (TAU * 66.0 * u).sin() * (-u / 0.022).exp() } else { 0.0 };
            ((1.4 * (knock + bounce)).tanh(), 0.17)
        }
        P_ENEMY_DEFLECT => {
            // Two distinct low-frequency pulses: the collision, then the blade kicking back.
            let strike = 1.45 * sine(68.0) * decay(0.045) * ((0.075 - t) / 0.018).clamp(0.0, 1.0);
            let recoil_time = (t - 0.085).max(0.0);
            let recoil = 1.65 * (TAU * 61.0 * recoil_time).sin()
                * (-recoil_time / 0.073).exp() * ((0.28 - t) / 0.04).clamp(0.0, 1.0);
            ((strike + recoil).tanh(), 0.28)
        }
        P_SLASH2 => ((0.80 * sine(70.0) + 0.30 * rnd()) * decay(0.080), 0.30),
        // deathblow, split to follow the three sounds: blade in, blade out, finish
        P_DB_STAB => ((1.0 * sine(60.0) + 0.5 * sine(150.0)) * decay(0.090), 0.32),
        P_DB_RIP => {
            let f = 95.0 - 45.0 * (t / 0.30).min(1.0); // tearing down-sweep
            ((0.9 * (TAU * f * t).sin() + 0.35 * rnd()) * (1.0 - t / 0.42).max(0.0), 0.42)
        }
        P_DB_END => (1.0 * sine(48.0) * decay(0.160), 0.55),
        P_PUPPETEER | P_BLOODSMOKE if t <= PUPPETEER_SECONDS => {
            let build = (t / 0.12).min(1.0) * (0.28 + 0.42 * (t / 0.60).min(1.0));
            let onset = t - 0.61;
            let surge = if onset >= 0.0 {
                1.32 * (TAU * 63.0 * onset).sin() * (-onset / 0.16).exp()
            } else {
                0.0
            };
            let fade = ((PUPPETEER_SECONDS - t) / 0.52).clamp(0.0, 1.0);
            (((build * sine(58.0) + surge) * fade).tanh(), PUPPETEER_SECONDS)
        }
        P_BLOODSMOKE => {
            let u = t - PUPPETEER_SECONDS;
            let remaining = (1.0 - u / BLOODSMOKE_TAIL_SECONDS).max(0.0);
            let envelope = (u / 0.10).min(1.0) * remaining * (0.70 + 0.30 * remaining);
            let eddies = 0.86 + 0.14 * (TAU * 6.0 * u).sin();
            (envelope * eddies * (0.68 * sine(63.0) + 0.16 * sine(54.0) + 0.08 * rnd()), PUPPETEER_SECONDS + BLOODSMOKE_TAIL_SECONDS)
        }
        P_BESTOWAL => {
            let accent = |onset: f32, frequency: f32, time_constant: f32| {
                let u = (t - onset).max(0.0);
                (TAU * frequency * u).sin() * (-u / time_constant).exp()
            };
            let rise = (t / 0.66).min(1.0);
            let sustain = 0.22 + 0.28 * rise;
            let sweep = (TAU * (54.0 * t + 5.0 * t * t)).sin();
            let grip = 0.42 * accent(0.0, 63.0, 0.11);
            let seal = 0.95 * accent(1.10, 64.0, 0.11) + 0.21 * accent(1.10, 138.0, 0.04);
            let flick = (t - 2.1).max(0.0);
            let flick_envelope = (flick / 0.055).min(1.0) * (-flick / 0.27).exp();
            let flick_sweep = (TAU * (82.0 * flick - 24.0 * flick * flick)).sin();
            let flick_tail = flick_envelope * (1.18 * flick_sweep + 0.20 * rnd());
            let body = grip + sustain * (sweep + 0.13 * rnd()) + seal;
            let fade = ((BESTOWAL_SECONDS - t) / 0.13).clamp(0.0, 1.0);
            (((body * (1.0 - (flick / 0.22).min(0.8)) + flick_tail) * fade).tanh(), BESTOWAL_SECONDS)
        }
        P_HIT => ((0.95 * sine(55.0) + 0.25 * rnd()) * decay(0.060), 0.22),
        P_BUZZ => (0.8 * sine(120.0) * decay(0.5), 0.45),
        P_LIGHTNING => {
            if t < 0.45 {
                (rnd() * (t / 0.45) * 0.5, 0.75)
            } else {
                let u = t - 0.45;
                (0.95 * (TAU * 120.0 * u).sin() * (-u / 0.06).exp() + rnd() * 0.4 * (-u / 0.03).exp(), 0.75)
            }
        }
        f if (140..=500).contains(&f) => (0.9 * sine((f - 100) as f32), 0.25),
        _ => return None,
    };
    if t > dur {
        return None;
    }
    Some(match p {
        P_LEFT | P_STEP_L => (v, 0.0, 0.0),
        P_RIGHT | P_STEP_R => (0.0, v, 0.0),
        P_FRONT => (0.0, 0.0, v * 0.3),
        P_SPK_TONE | P_SPK_CLANG => (0.0, 0.0, v * speaker_gain()),
        p if (P_SPK_SAMPLE..P_SPK_SAMPLE + 8).contains(&p) => (0.0, 0.0, v * speaker_gain()),
        P_DEFLECT_L => (v, v * 0.12, 0.0),
        P_DEFLECT_R => (v * 0.12, v, 0.0),
        P_ENEMY_DEFLECT => (0.74 * v, v, 0.0),
        P_BESTOWAL => {
            // Alternate actuator emphasis on each turn, then sweep across on the final flick.
            let turn = (t - 0.30).max(0.0);
            let spin = (TAU * (1.15 * turn + 0.40 * turn * turn)).sin();
            let flick = ((t - 2.1) / 0.32).clamp(0.0, 1.0);
            let pan = spin * (1.0 - flick) + (2.0 * flick - 1.0) * flick;
            (v * (0.70 - 0.30 * pan), v * (0.70 + 0.30 * pan), 0.0)
        }
        _ => (v, v, 0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bloodsmoke_keeps_the_opening_and_continues_with_a_fading_tail() {
        let mut a = 1;
        let mut b = 1;
        for ms in (0..1400).step_by(5) {
            assert_eq!(render(P_PUPPETEER, ms * 48, &mut a), render(P_BLOODSMOKE, ms * 48, &mut b));
        }
        let mut rms = |start_ms: u32, end_ms: u32| {
            let range = start_ms * 48..end_ms * 48;
            let frames = range.len() as f32;
            let power = range.map(|frame| render(P_BLOODSMOKE, frame, &mut b).unwrap().0.powi(2)).sum::<f32>();
            (power / frames).sqrt()
        };
        let opening = rms(1500, 1600);
        let extended = rms(2300, 2400);
        let ending = rms(2900, 3000);
        assert!(opening > 0.24 && (0.10..opening).contains(&extended) && ending < extended * 0.25);
        assert!(render(P_BLOODSMOKE, 3001 * 48, &mut b).is_none());
        assert_eq!(duration_ms(P_BLOODSMOKE), 3000.0);
    }

    #[test]
    fn bestowal_sustains_feedback_through_the_closing_motion() {
        let mut noise = 1;
        for start in [280, 1500, 1830, 2310] {
            let peak = (start..start + 20)
                .filter_map(|ms| render(P_BESTOWAL, ms * 48, &mut noise))
                .map(|sample| sample.0.abs().max(sample.1.abs()))
                .fold(0.0, f32::max);
            assert!(peak > 0.2, "weak segment at {start} ms: {peak}");
        }
        for (ms, right_is_stronger) in [(480, true), (880, false)] {
            let (left, right, _) = render(P_BESTOWAL, ms * 48, &mut noise).unwrap();
            assert_eq!(right.abs() > left.abs(), right_is_stronger);
        }
        assert!(render(P_BESTOWAL, 2601 * 48, &mut noise).is_none());
    }

    #[test]
    fn butterfly_wingbeats_have_gaps_and_charged_chase_lasts_half_a_second_longer() {
        let mut noise = 1;
        for (pattern, duration_ms) in [(P_KUNAI_BUTTERFLIES, 360), (P_KUNAI_BUTTERFLIES_CHARGE, 860)] {
            let end = duration_ms * 48;
            assert!(render(pattern, end - 1, &mut noise).is_some());
            assert!(render(pattern, end + 1, &mut noise).is_none());
        }
        let mut peak = |start_ms: u32, end_ms: u32| {
            (start_ms * 48..end_ms * 48)
                .map(|frame| render(P_KUNAI_BUTTERFLIES_CHARGE, frame, &mut noise).unwrap().0.abs())
                .fold(0.0, f32::max)
        };
        assert!(peak(65, 77) > 0.45);
        assert!(peak(101, 110) < 0.12);
        assert!(peak(715, 740) > 0.45);
    }

    #[test]
    fn raven_motion_and_fire_render_for_their_full_durations() {
        for (pattern, duration_ms) in [(P_MIST_RAVEN_TRAVEL, 800), (P_MIST_RAVEN_JUMP, 450), (P_MIST_RAVEN_FIRE, 500)] {
            let mut noise = 1;
            let end = duration_ms * 48;
            assert!(render(pattern, end - 1, &mut noise).is_some());
            assert!(render(pattern, end + 1, &mut noise).is_none());
        }
    }

    #[test]
    fn spear_sweeps_keep_vibrating_through_the_recovery() {
        for pattern in [P_SPEAR_SWEEP, P_FLAME_SPEAR_SWEEP] {
            let mut noise = 1;
            let late_peak = (1100 * 48..1130 * 48)
                .map(|frame| render(pattern, frame, &mut noise).unwrap().0.abs())
                .fold(0.0, f32::max);
            assert!(late_peak > 0.18);
            assert!(render(pattern, 1281 * 48, &mut noise).is_none());
        }
    }

    #[test]
    fn sparking_axe_blast_has_a_strong_impact_and_a_perceptible_tail() {
        let mut noise = 1;
        let mut peak = |start_ms: u32, end_ms: u32| {
            (start_ms * 48..end_ms * 48)
                .map(|frame| render(P_AXE_BLAST, frame, &mut noise).unwrap().0.abs())
                .fold(0.0, f32::max)
        };
        assert!(peak(4, 30) > 0.9);
        assert!(peak(400, 450) > 0.15);
        assert!(render(P_AXE_BLAST, 621 * 48, &mut noise).is_none());
    }

    #[test]
    fn whistle_echo_adds_eight_hundred_milliseconds_of_vibration() {
        let mut noise = 1;
        let short_end = 550 * 48;
        let echo_end = 1350 * 48;
        assert!(render(P_WHISTLE, short_end - 1, &mut noise).is_some());
        assert!(render(P_WHISTLE, short_end + 1, &mut noise).is_none());
        assert!(render(P_WHISTLE_ECHO, echo_end - 1, &mut noise).is_some());
        assert!(render(P_WHISTLE_ECHO, echo_end + 1, &mut noise).is_none());
        let tail_peak = (950 * 48..980 * 48)
            .map(|frame| render(P_WHISTLE_ECHO, frame, &mut noise).unwrap().0.abs())
            .fold(0.0, f32::max);
        assert!(tail_peak > 0.2);
    }

    #[test]
    fn firecracker_tails_have_the_expected_durations() {
        for (pattern, burst_ms, duration_ms) in [
            (P_FIRECRACKER, 230, 830),
            (P_FIRECRACKER_SPRING, 340, 940),
            (P_FIRECRACKER_LONG, 510, 1910),
            (P_FIRECRACKER_PURPLE, 320, 920),
        ] {
            let end = duration_ms * 48;
            let mut noise = 1;
            assert!(render(pattern, end - 1, &mut noise).is_some());
            assert!(render(pattern, end + 1, &mut noise).is_none());
            let midpoint_ms = (burst_ms + duration_ms) / 2;
            let peak = (midpoint_ms * 48..(midpoint_ms + 30) * 48)
                .map(|frame| render(pattern, frame, &mut noise).unwrap().0.abs())
                .fold(0.0, f32::max);
            assert!(peak > 0.12, "the midpoint of the tail still has measurable amplitude");
        }
    }
}

pub struct Stream {
    cmd: Arc<AtomicU64>,
    divine_gust: Arc<AtomicU64>,
    spk: Arc<AtomicU64>,
    trace: Option<AudioTrace>,
    pub pickup_qpc: Arc<AtomicI64>,
    pub glitches: Arc<AtomicU32>,
    pub desc: String,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Stream {
    pub fn open(mode: Mode) -> Result<Self> {
        Self::open_traced(mode, None)
    }

    pub(crate) fn open_traced(mode: Mode, trace: Option<AudioTrace>) -> Result<Self> {
        let cmd = Arc::new(AtomicU64::new(0));
        let divine_gust = Arc::new(AtomicU64::new(0));
        let wind = divine_gust.clone();
        let spk = Arc::new(AtomicU64::new(0));
        let pick = Arc::new(AtomicI64::new(0));
        let gl = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        let (c, k, p, g, s, a) = (cmd.clone(), spk.clone(), pick.clone(), gl.clone(), stop.clone(), alive.clone());
        let audio_trace = trace.clone();
        let th = std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(e) = run(mode, &tx, &c, &wind, &k, &p, &g, &s, audio_trace.as_ref()) {
                let _ = tx.send(Err(e));
            }
            a.store(false, SeqCst);
        });
        match rx.recv().unwrap_or_else(|_| Err(Error::new(E_FAIL, "audio thread died"))) {
            Ok(desc) => Ok(Self { cmd, divine_gust, spk, trace, pickup_qpc: pick, glitches: gl, desc, stop, alive, th: Some(th) }),
            Err(e) => {
                let _ = th.join();
                Err(e)
            }
        }
    }
    /// False once the endpoint has gone away (unplugged, disabled); open a new stream then.
    pub fn alive(&self) -> bool {
        self.alive.load(SeqCst)
    }
    pub fn trigger(&self, p: u32) {
        self.trigger_gain(p, 1.0);
    }
    /// Same, scaled: 1.0 = as designed. Values above 1 get louder until the output clips.
    pub fn trigger_gain(&self, p: u32, gain: f32) {
        self.trigger_traced_gain(p, gain, 0);
    }

    pub(crate) fn trigger_traced_gain(&self, p: u32, gain: f32, id: u32) {
        let command = if p == P_DIVINE_GUST { &self.divine_gust } else { &self.cmd };
        let gain = u64::from(gain.max(0.0).to_bits()) << 32;
        if let Some(trace) = &self.trace {
            let pattern = if p <= PATTERN_MASK { p } else { P_SILENCE };
            let old = command.swap(gain | u64::from((id << 12) | pattern), SeqCst);
            trace.mark(old as u32 >> 12, "overwritten-before-pickup", id);
        } else {
            command.store(gain | u64::from(p), SeqCst);
        }
    }

    /// Second voice: controller speaker (channels 1/2), independent of the haptic voice.
    pub fn trigger_speaker(&self, p: u32) {
        self.trigger_speaker_delayed(p, 0);
    }
    /// Same, but the sound starts `frames` (48 kHz) later; voices overlap instead of cutting each other.
    pub fn trigger_speaker_delayed(&self, p: u32, frames: u32) {
        self.spk.store((frames as u64) << 32 | p as u64, SeqCst);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

unsafe fn run(mode: Mode, tx: &mpsc::Sender<Result<String>>, cmd: &AtomicU64, divine_gust: &AtomicU64, spk: &AtomicU64, pick: &AtomicI64, gl: &AtomicU32, stop: &AtomicBool, trace: Option<&AudioTrace>) -> Result<()> {
    let dev = find_device()?;
    let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
    let mix = client.GetMixFormat()?;
    let ex = pcm16x4();
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    let (mut def, mut min) = (0, 0);
    client.GetDevicePeriod(Some(&mut def), Some(&mut min))?;

    if mode == Mode::SharedRaw || mode == Mode::SharedRawLow {
        let props = AudioClientProperties {
            cbSize: size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Other,
            Options: AUDCLNT_STREAMOPTIONS_RAW,
        };
        client.cast::<IAudioClient2>()?.SetClientProperties(&props)?;
    }
    let (fmt, period_ms): (*const WAVEFORMATEX, f64) = match mode {
        Mode::Shared | Mode::SharedRaw => {
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 0, 0, mix, None)?;
            (mix, def as f64 / 1e4)
        }
        Mode::SharedLowLatency | Mode::SharedRawLow => {
            let c3: IAudioClient3 = client.cast()?;
            let (mut dp, mut fp, mut mn, mut mx) = (0, 0, 0, 0);
            c3.GetSharedModeEnginePeriod(mix, &mut dp, &mut fp, &mut mn, &mut mx)?;
            c3.InitializeSharedAudioStream(flags, mn, mix, None)?;
            (mix, mn as f64 / 48.0)
        }
        Mode::Exclusive => {
            let mut dur = min;
            let r = client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, dur, dur, &ex.Format, None);
            if let Err(e) = r {
                if e.code() != AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED {
                    return Err(e);
                }
                let n = client.GetBufferSize()?;
                dur = (1e7 * n as f64 / 48000.0).round() as i64;
                client = dev.Activate(CLSCTX_ALL, None)?;
                client.Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, flags, dur, dur, &ex.Format, None)?;
            }
            (&ex.Format as *const _, dur as f64 / 1e4)
        }
    };
    let w = fmt.read_unaligned();
    let ch = w.nChannels as usize;
    let bits = w.wBitsPerSample;
    if ch < 4 {
        return Err(Error::new(E_FAIL, "endpoint is not in a 4-channel format"));
    }
    let is_float = bits == 32;
    let ev = CreateEventW(None, false, false, PCWSTR::null())?;
    client.SetEventHandle(ev)?;
    let total = client.GetBufferSize()?;
    let rc: IAudioRenderClient = client.GetService()?;
    let lat = client.GetStreamLatency().unwrap_or(0);
    let mut task = 0;
    let _ = AvSetMmThreadCharacteristicsW(windows::core::w!("Pro Audio"), &mut task);

    let mut pat = 0u32;
    let mut vg = 1.0f32;
    let mut pos = 0u32;
    let mut svoices: Vec<(u32, i64)> = Vec::with_capacity(8);
    let mut noise = 0x1234_5678u32;
    let mut noise2 = 0x8765_4321u32;
    let mut wind_noise = 0x3abc_2121u32;
    let mut wind_voice: Option<(u32, f32)> = None;
    let (mut active_id, mut wind_id) = (0, 0);
    let decode = |command: u64| {
        let key = command as u32;
        if trace.is_some() { (key & PATTERN_MASK, key >> 12) } else { (key, 0) }
    };
    let mark = |id, stage, related| {
        if let Some(trace) = trace {
            trace.mark(id, stage, related);
        }
    };
    let mut fill = |frames: u32| -> Result<()> {
        let new = cmd.swap(0, SeqCst);
        let (pattern, start_id) = decode(new);
        if pattern != 0 {
            mark(active_id, "interrupted", start_id);
            active_id = start_id;
            mark(start_id, "picked-up", 0);
            pat = pattern;
            vg = f32::from_bits((new >> 32) as u32);
            pos = 0;
            pick.store(qpc(), SeqCst);
        }
        let wind_cmd = divine_gust.swap(0, SeqCst);
        let (_, wind_start) = decode(wind_cmd);
        if wind_cmd != 0 {
            mark(wind_id, "interrupted", wind_start);
            wind_id = wind_start;
            mark(wind_start, "picked-up", 0);
            wind_voice = Some((0, f32::from_bits((wind_cmd >> 32) as u32)));
            pick.store(qpc(), SeqCst);
        }
        let snew = spk.swap(0, SeqCst);
        if snew != 0 {
            if svoices.len() >= 8 {
                svoices.remove(0);
            }
            svoices.push((snew as u32, -((snew >> 32) as i64)));
        }
        let p = rc.GetBuffer(frames).inspect_err(|_| {
            mark(active_id, "buffer-error", 0);
            mark(wind_id, "buffer-error", 0);
        })?;
        let (mut finished, mut wind_finished) = (0, 0);
        for f in 0..frames as usize {
            let (mut l, mut r, fr) = match if pat != 0 { render(pat, pos, &mut noise) } else { None } {
                Some(v) => {
                    pos += 1;
                    (v.0 * vg, v.1 * vg, v.2)
                }
                None => {
                    pat = 0;
                    if active_id != 0 {
                        finished = std::mem::take(&mut active_id);
                    }
                    (0.0, 0.0, 0.0)
                }
            };
            if let Some((pos, gain)) = wind_voice.as_mut() {
                match render(P_DIVINE_GUST, *pos, &mut wind_noise) {
                    Some((wind_l, wind_r, _)) => {
                        l += wind_l * *gain;
                        r += wind_r * *gain;
                        *pos += 1;
                    }
                    None => {
                        wind_voice = None;
                        wind_finished = std::mem::take(&mut wind_id);
                    }
                }
            }
            let mut sv = 0.0f32;
            svoices.retain_mut(|(p, pos)| {
                if *pos < 0 {
                    *pos += 1;
                    return true;
                }
                match render(*p, *pos as u32, &mut noise2) {
                    Some(v) => {
                        sv += v.2;
                        *pos += 1;
                        true
                    }
                    None => false,
                }
            });
            for c in 0..ch {
                let v = match c {
                    0 | 1 => fr + sv,
                    2 => l,
                    3 => r,
                    _ => 0.0,
                }
                .clamp(-1.0, 1.0);
                let i = f * ch + c;
                if is_float {
                    (p as *mut f32).add(i).write_unaligned(v);
                } else {
                    (p as *mut i16).add(i).write_unaligned((v * 32767.0) as i16);
                }
            }
        }
        let result = rc.ReleaseBuffer(frames, 0);
        if result.is_ok() {
            mark(start_id, "submitted", 0);
            mark(wind_start, "submitted", 0);
            mark(finished, "finished", 0);
            mark(wind_finished, "finished", 0);
        } else {
            mark(active_id.max(finished), "buffer-error", 0);
            mark(wind_id.max(wind_finished), "buffer-error", 0);
        }
        result
    };
    fill(total)?;
    client.Start()?;
    let _ = tx.send(Ok(format!("{} | period {:.2} ms | buffer {} frames ({:.1} ms) | reported stream latency {:.1} ms", describe(fmt), period_ms, total, total as f64 / 48.0, lat as f64 / 1e4)));
    let mut last = qpc();
    while !stop.load(SeqCst) {
        if WaitForSingleObject(ev, 500) != WAIT_OBJECT_0 {
            // An unplugged device stops signalling; asking it something tells the difference.
            client.GetCurrentPadding()?;
            continue;
        }
        let now = qpc();
        if ms(now - last) > period_ms * 2.5 {
            gl.fetch_add(1, SeqCst);
        }
        last = now;
        let n = if mode == Mode::Exclusive { total } else { total - client.GetCurrentPadding()? };
        if n > 0 {
            fill(n)?;
        }
    }
    client.Stop()?;
    let _ = CloseHandle(ev);
    CoTaskMemFree(Some(mix as *const _));
    Ok(())
}
