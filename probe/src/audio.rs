// SPDX-License-Identifier: GPL-3.0-or-later

//! WASAPI side: find the DualSense render endpoint, open it in several modes,
//! and synthesise haptic patterns into channels 3/4 (back left / back right).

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
        P_SLASH2 => ((0.80 * sine(70.0) + 0.30 * rnd()) * decay(0.080), 0.30),
        // deathblow, split to follow the three sounds: blade in, blade out, finish
        P_DB_STAB => ((1.0 * sine(60.0) + 0.5 * sine(150.0)) * decay(0.090), 0.32),
        P_DB_RIP => {
            let f = 95.0 - 45.0 * (t / 0.30).min(1.0); // tearing down-sweep
            ((0.9 * (TAU * f * t).sin() + 0.35 * rnd()) * (1.0 - t / 0.42).max(0.0), 0.42)
        }
        P_DB_END => (1.0 * sine(48.0) * decay(0.160), 0.55),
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
        _ => (v, v, 0.0),
    })
}

pub struct Stream {
    cmd: Arc<AtomicU64>,
    spk: Arc<AtomicU64>,
    pub pickup_qpc: Arc<AtomicI64>,
    pub glitches: Arc<AtomicU32>,
    pub desc: String,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Stream {
    pub fn open(mode: Mode) -> Result<Self> {
        let cmd = Arc::new(AtomicU64::new(0));
        let spk = Arc::new(AtomicU64::new(0));
        let pick = Arc::new(AtomicI64::new(0));
        let gl = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let (tx, rx) = mpsc::channel();
        let (c, k, p, g, s, a) = (cmd.clone(), spk.clone(), pick.clone(), gl.clone(), stop.clone(), alive.clone());
        let th = std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(e) = run(mode, &tx, &c, &k, &p, &g, &s) {
                let _ = tx.send(Err(e));
            }
            a.store(false, SeqCst);
        });
        match rx.recv().unwrap_or_else(|_| Err(Error::new(E_FAIL, "audio thread died"))) {
            Ok(desc) => Ok(Self { cmd, spk, pickup_qpc: pick, glitches: gl, desc, stop, alive, th: Some(th) }),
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
        self.cmd.store((gain.max(0.0).to_bits() as u64) << 32 | p as u64, SeqCst);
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

unsafe fn run(mode: Mode, tx: &mpsc::Sender<Result<String>>, cmd: &AtomicU64, spk: &AtomicU64, pick: &AtomicI64, gl: &AtomicU32, stop: &AtomicBool) -> Result<()> {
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
    let mut fill = |frames: u32| -> Result<()> {
        let new = cmd.swap(0, SeqCst);
        if new as u32 != 0 {
            pat = new as u32;
            vg = f32::from_bits((new >> 32) as u32);
            pos = 0;
            pick.store(qpc(), SeqCst);
        }
        let snew = spk.swap(0, SeqCst);
        if snew != 0 {
            if svoices.len() >= 8 {
                svoices.remove(0);
            }
            svoices.push((snew as u32, -((snew >> 32) as i64)));
        }
        let p = rc.GetBuffer(frames)?;
        for f in 0..frames as usize {
            let (l, r, fr) = match if pat != 0 { render(pat, pos, &mut noise) } else { None } {
                Some(v) => {
                    pos += 1;
                    (v.0 * vg, v.1 * vg, v.2)
                }
                None => {
                    pat = 0;
                    (0.0, 0.0, 0.0)
                }
            };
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
        rc.ReleaseBuffer(frames, 0)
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
