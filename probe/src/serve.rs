// SPDX-License-Identifier: GPL-3.0-or-later

//! Companion process: receives sound events from the in-game DLL over loopback UDP,
//! plays haptics, keeps the pad out of rumble mode, and records button edges.
//! It lives outside the game because Steam hides the controller inside it.
//! What each event does is data (companion.cfg), see config.rs.

use crate::config::{Config, SampleMode, Trigger, PATTERNS};
use crate::trigctl::{Ready, Side, TriggerCtl};
use crate::{audio, hid, ms, qpc, qpf, trigger};
use std::sync::atomic::Ordering::SeqCst;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::{Error, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub const PORT: u16 = 47813;

pub struct Options {
    /// Where to record events and buttons.
    pub log: Option<PathBuf>,
    pub secs: u64,
    /// No controller speaker, whatever the settings say.
    pub quiet: bool,
    /// Keep running without a controller and connect when one appears.
    pub wait: bool,
    /// Print progress to the console.
    pub console: bool,
}

/// Requests from the settings window.
pub enum Cmd {
    /// The settings file was just written.
    Reload,
    /// Play one waveform now (before the master strength).
    Play { pattern: u32, strength: f32, alternate: bool },
    /// Play the deflect sound on the controller speaker.
    Speaker,
    /// Let a trigger be felt without the game for the next second.
    TryTrigger { right: bool },
    /// The same, and its kick.
    Kick { right: bool },
    Stop,
}

/// What the settings window shows.
#[derive(Clone, Default, Debug)]
pub struct Status {
    pub pad: bool,
    pub audio: bool,
    /// Another program already listens for the game's events.
    pub port_busy: bool,
    /// Events or state reports arrived within the last seconds.
    pub game: bool,
    /// The DLL can read the game's state (known build).
    pub state_known: bool,
    pub in_play: bool,
    pub ready: [Ready; 2], // [right, left]
    pub tool: Option<i32>,
    pub cost: Option<i32>,
    pub emblems: Option<i32>,
    pub samples: usize,
    pub events: u64,
    /// Effects that fired lately, newest last, with a running number and the time (qpc).
    pub recent: VecDeque<(u64, i64, String)>,
    pub stopped: bool,
}

pub struct Handle {
    tx: Sender<Cmd>,
    status: Arc<Mutex<Status>>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Handle {
    pub fn start(opts: Options) -> Handle {
        let (tx, rx) = std::sync::mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let s = status.clone();
        let th = std::thread::Builder::new().name("engine".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine(opts, rx, &s)));
            s.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        });
        Handle { tx, status, th: th.ok() }
    }
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
    pub fn status(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Release the triggers and end the engine.
    pub fn stop(&mut self) {
        self.send(Cmd::Stop);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

struct Engine {
    stream: Option<audio::Stream>,
    pad: Option<hid::Pad>,
    console: bool,
    recent: VecDeque<(u64, i64, String)>,
    fired_count: u64,
    buttons: Sender<(i64, u32)>,
    cfg: Config,
    last_neutral: i64,
    /// Keep reclaiming the actuators until this time (deathblow patterns are long).
    hold_until: i64,
    last_spk_route: i64,
    next_sample: usize,
    rng: u64,
    /// When each effect last fired, and when each event used by `after =` was last heard.
    fired: HashMap<String, i64>,
    heard: HashMap<String, i64>,
    /// When each button was last pressed (used by `needs_button`).
    pressed: HashMap<&'static str, i64>,
    /// The haptic now playing: its priority and when it ends (a lower priority must not cut it).
    playing: (i32, i64),
    foot_left: bool,
    /// Adaptive triggers: base effects are only applied while the game is sending events.
    trig: Arc<TriggerCtl>,
    /// Last time any game event arrived: our sign that the game is running.
    last_packet: i64,
    link: Link,
    r2_profile: Option<i32>,
    sound_cues: SoundCues,
    raven_travel: Option<RavenTravel>,
}

struct RavenTravel {
    blink_at: i64,
    directed: bool,
    motion_started: bool,
    fire_pending: bool,
}

impl RavenTravel {
    const START_MS: f64 = 400.0;
    const FIRE_MS: f64 = 1300.0;
    const EXPIRE_MS: f64 = Self::FIRE_MS + 100.0;

    fn sample(&mut self, elapsed: f64, stick_active: bool) -> Option<&'static str> {
        if elapsed > Self::EXPIRE_MS {
            return None;
        }
        if elapsed < Self::START_MS {
            self.directed |= stick_active;
            return None;
        }
        if !self.motion_started {
            self.motion_started = true;
            if elapsed <= Self::START_MS + 80.0 {
                return Some(if self.directed {
                    "prosthetic.mist_raven.travel"
                } else {
                    "prosthetic.mist_raven.jump"
                });
            }
        }
        if self.fire_pending && elapsed >= Self::FIRE_MS {
            self.fire_pending = false;
            return Some("prosthetic.mist_raven.fire");
        }
        None
    }
}

/// Attribute sounds using recent player actions reported by the game DLL.
#[derive(Clone, Copy)]
enum ItemUse {
    Powder,
    CeramicShard,
}

#[derive(Clone, Copy)]
enum SpearMove {
    Preparing { flame: bool },
    Thrusting,
    Charging,
}

struct PendingFirecracker {
    at: f64,
    sound: &'static str,
    effect: &'static str,
    earliest_ms: f64,
    latest_ms: f64,
}

impl PendingFirecracker {
    fn from_cast(marker: &str, at: f64) -> Option<Self> {
        let (sound, effect, earliest_ms, latest_ms) = match marker {
            "prosthetic.firecracker.cast" => ("s000300071", "prosthetic.firecracker", 100.0, 950.0),
            "prosthetic.firecracker.spring.cast" => ("s000300071", "prosthetic.firecracker.spring", 100.0, 950.0),
            "prosthetic.firecracker.long.cast" => ("s000300075", "prosthetic.firecracker.long", 100.0, 1050.0),
            "prosthetic.firecracker.purple.cast" => ("s000304020", "prosthetic.firecracker.purple", 850.0, 2050.0),
            _ => return None,
        };
        Some(Self { at, sound, effect, earliest_ms, latest_ms })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Whistle {
    MountainEcho,
    Malcontent,
}

// The held whistle's remote sound arrived about five seconds after its emblem debit.
const WHISTLE_ECHO_MIN_MS: f64 = 4700.0;
const WHISTLE_ECHO_MAX_MS: f64 = 5500.0;

struct PendingAxe {
    started_at: f64,
    blast: Option<&'static str>,
    spun_at: Option<f64>,
}

#[derive(Clone, Copy)]
enum RavenCue {
    Windup { fire: bool },
    Fire,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shuriken {
    Spinning,
    Kunai,
    Sen,
}

struct ShurikenCast {
    tool: Shuriken,
    at: f64,
    tap: bool,
}

struct ShurikenFollowUp {
    at: f64,
    effect: &'static str,
}

#[derive(Default)]
struct ShurikenCues {
    cast: Option<ShurikenCast>,
    tap_at: Option<f64>,
    tap_hits: VecDeque<ShurikenFollowUp>,
    spins: VecDeque<ShurikenFollowUp>,
    butterflies: VecDeque<ShurikenFollowUp>,
}

impl ShurikenCues {
    fn route(&mut self, name: &str, now: f64) -> Option<&'static str> {
        let windup = match name {
            "prosthetic.shuriken.spin.windup" => Some(Shuriken::Spinning),
            "prosthetic.shuriken.kunai.windup" => Some(Shuriken::Kunai),
            "prosthetic.shuriken.sen.windup" => Some(Shuriken::Sen),
            _ => None,
        };
        if let Some(tool) = windup {
            self.cast = Some(ShurikenCast { tool, at: now, tap: false });
            self.spins.retain(|release| now - release.at <= 460.0);
            self.butterflies.retain(|release| now - release.at <= 930.0);
        }
        match name {
            "prosthetic.shuriken.tap" => {
                self.tap_at = Some(now);
                if let Some(cast) = self.cast.as_mut().filter(|cast| (180.0..=485.0).contains(&(now - cast.at))) {
                    cast.tap = true;
                }
            }
            "c000004043" => {
                self.release(Shuriken::Spinning, now, 500.0..=870.0, false)?;
                self.spins.push_back(ShurikenFollowUp { at: now, effect: "prosthetic.shuriken.spin.hit" });
                return Some("prosthetic.shuriken.charge");
            }
            "s100304010" => {
                let tap = self.release(Shuriken::Kunai, now, 275.0..=870.0, true)?;
                let effect = if tap {
                    "prosthetic.shuriken.kunai.butterflies"
                } else {
                    "prosthetic.shuriken.kunai.butterflies.charge"
                };
                self.butterflies.push_back(ShurikenFollowUp { at: now, effect });
                return (!tap).then_some("prosthetic.shuriken.kunai.release");
            }
            "c000004105" => {
                self.release(Shuriken::Sen, now, 500.0..=870.0, false)?;
                return Some("prosthetic.shuriken.sen.release");
            }
            "s000300088" => {
                return Self::follow_up(&mut self.spins, now, 80.0..=460.0);
            }
            "s000304005" => {
                // These also sound in a tight group at launch. Only the late group is the chase.
                return Self::follow_up(&mut self.butterflies, now, 360.0..=930.0);
            }
            "z100000103" | "z200000101" => {
                return Self::follow_up(&mut self.tap_hits, now, 0.0..=750.0);
            }
            _ => {}
        }
        None
    }

    fn confirm_tap_launch(&mut self, now: f64) {
        // A tap clip alone can be interrupted, and the unqualified launch sound is shared.
        if self.tap_at.take().is_some_and(|at| (0.0..=180.0).contains(&(now - at))) {
            self.tap_hits.retain(|release| now - release.at <= 750.0);
            self.tap_hits.push_back(ShurikenFollowUp { at: now, effect: "prosthetic.shuriken.tap.hit" });
        }
    }

    fn release(&mut self, tool: Shuriken, now: f64, window: std::ops::RangeInclusive<f64>, allow_tap: bool) -> Option<bool> {
        if self.cast.as_ref().is_some_and(|cast| {
            cast.tool == tool && (allow_tap || !cast.tap) && window.contains(&(now - cast.at))
        }) {
            return self.cast.take().map(|cast| cast.tap);
        }
        None
    }

    fn follow_up(releases: &mut VecDeque<ShurikenFollowUp>, now: f64, window: std::ops::RangeInclusive<f64>) -> Option<&'static str> {
        releases.retain(|release| now - release.at <= *window.end());
        let index = releases.iter().position(|release| window.contains(&(now - release.at)))?;
        releases.remove(index).map(|release| release.effect)
    }
}

#[derive(Default)]
struct SoundCues {
    axe: Option<PendingAxe>,
    whistle_tap: Option<(Whistle, f64)>,
    whistle_echoes: VecDeque<(Whistle, f64)>,
    pending: Option<(ItemUse, f64)>,
    firecrackers: VecDeque<PendingFirecracker>,
    umbrella_at: Option<f64>,
    spear: Option<(SpearMove, f64)>,
    raven: Option<(RavenCue, f64)>,
    shuriken: ShurikenCues,
}

impl SoundCues {
    fn route<'a>(&mut self, name: &'a str, now_ms: f64) -> &'a str {
        if let Some(cast) = PendingFirecracker::from_cast(name, now_ms) {
            self.firecrackers.retain(|pending| now_ms - pending.at <= pending.latest_ms);
            self.firecrackers.push_back(cast);
            return name;
        }
        if let Some(effect) = self.shuriken.route(name, now_ms) {
            return effect;
        }
        match name {
            "prosthetic.axe.swing" => self.axe = None,
            "prosthetic.axe.upgrade.windup" | "prosthetic.axe.sparking.windup" | "prosthetic.axe.lazulite.windup" => {
                let blast = match name {
                    "prosthetic.axe.sparking.windup" => Some("prosthetic.axe.blast"),
                    "prosthetic.axe.lazulite.windup" => Some("prosthetic.axe.lazulite.blast"),
                    _ => None,
                };
                self.axe = Some(PendingAxe {
                    started_at: now_ms,
                    blast,
                    spun_at: None,
                });
                return "prosthetic.axe.swing";
            }
            "c000004321" => {
                if let Some(axe) = &mut self.axe {
                    if axe.spun_at.is_none() && (900.0..=1950.0).contains(&(now_ms - axe.started_at)) {
                        axe.spun_at = Some(now_ms);
                        return "prosthetic.axe.spin";
                    }
                }
            }
            "c000004331" => {
                // Taps use this cue too. Only a recorded first spin opens the second one.
                if let Some(axe) = &mut self.axe {
                    if axe.spun_at.is_some_and(|at| (750.0..=1350.0).contains(&(now_ms - at))) {
                        axe.spun_at = None;
                        return "prosthetic.axe.spin";
                    }
                }
            }
            "s000300155" => {
                let blast = self.axe.as_ref()
                    .filter(|axe| (950.0..=3500.0).contains(&(now_ms - axe.started_at)))
                    .and_then(|axe| axe.blast);
                if let Some(blast) = blast {
                    self.axe = None;
                    return blast;
                }
            }
            "prosthetic.whistle.cast" => self.whistle_tap = None,
            "prosthetic.whistle.mountain.tap_start" => self.whistle_tap = Some((Whistle::MountainEcho, now_ms)),
            "prosthetic.whistle.malcontent.tap_start" => self.whistle_tap = Some((Whistle::Malcontent, now_ms)),
            "prosthetic.whistle.mountain.echo_armed" => self.arm_whistle_echo(Whistle::MountainEcho, now_ms),
            "prosthetic.whistle.malcontent.echo_armed" => self.arm_whistle_echo(Whistle::Malcontent, now_ms),
            "s000300200" | "s000300201" => return self.route_whistle(Whistle::MountainEcho, name, now_ms),
            "s000304200" | "s000304201" => return self.route_whistle(Whistle::Malcontent, name, now_ms),
            "prosthetic.umbrella.open" => self.umbrella_at = Some(now_ms),
            "prosthetic.spear.flame.prepare" | "prosthetic.spear.cleave.prepare" => {
                let flame = name == "prosthetic.spear.flame.prepare";
                self.spear = Some((SpearMove::Preparing { flame }, now_ms));
            }
            "prosthetic.spear.sweep.thrust_start" | "prosthetic.spear.flame.thrust_start" => {
                self.spear = Some((SpearMove::Thrusting, now_ms));
            }
            "prosthetic.spear.charge.ready" => self.spear = Some((SpearMove::Charging, now_ms)),
            "prosthetic.mist_raven.windup" | "prosthetic.mist_raven.great.windup" => {
                let fire = name == "prosthetic.mist_raven.great.windup";
                self.raven = Some((RavenCue::Windup { fire }, now_ms));
            }
            "s000303020" => {
                if let Some((RavenCue::Windup { fire }, at)) = self.raven {
                    if (200.0..=550.0).contains(&(now_ms - at)) {
                        self.raven = fire.then_some((RavenCue::Fire, now_ms));
                        return "prosthetic.mist_raven";
                    }
                }
            }
            "s000304056" => {
                // Great Feather plays three fire sounds about 100 ms apart. Use the first.
                if let Some((RavenCue::Fire, at)) = self.raven {
                    if (290.0..=570.0).contains(&(now_ms - at)) {
                        self.raven = None;
                        return "prosthetic.mist_raven.fire.cue";
                    }
                }
            }
            "s000300071" | "s000300075" | "s000304020" => {
                self.firecrackers.retain(|cast| now_ms - cast.at <= cast.latest_ms);
                let index = self.firecrackers.iter().position(|cast| {
                    name == cast.sound && (cast.earliest_ms..=cast.latest_ms).contains(&(now_ms - cast.at))
                });
                if let Some(cast) = index.and_then(|i| self.firecrackers.remove(i)) {
                    return cast.effect;
                }
            }
            "c000004072" => {
                if self.umbrella_at.take().is_some_and(|at| (200.0..=650.0).contains(&(now_ms - at))) {
                    return "prosthetic.umbrella";
                }
            }
            "c000004053" => {
                if let Some((SpearMove::Thrusting, at)) = self.spear {
                    if (250.0..=650.0).contains(&(now_ms - at)) {
                        self.spear = None;
                        return "prosthetic.spear.thrust";
                    }
                }
                if let Some((SpearMove::Charging, at)) = self.spear {
                    if (220.0..=540.0).contains(&(now_ms - at)) {
                        self.spear = None;
                        return "prosthetic.spear.charge";
                    }
                }
            }
            "c000004056" => {
                if let Some((SpearMove::Preparing { flame }, at)) = self.spear {
                    if (650.0..=1500.0).contains(&(now_ms - at)) {
                        self.spear = None;
                        return if flame { "prosthetic.spear.flame.sweep" } else { "prosthetic.spear.cleave.sweep" };
                    }
                }
            }
            "item.dousing_powder.start" => self.pending = Some((ItemUse::Powder, now_ms)),
            "item.ceramic_shard.start" => self.pending = Some((ItemUse::CeramicShard, now_ms)),
            "item.gourd.start" | "item.pellet.start" | "item.gachiin.start" => self.pending = None,
            "s000300042" => {
                if let Some((ItemUse::Powder, at)) = self.pending {
                    self.pending = None;
                    if (0.0..=1450.0).contains(&(now_ms - at)) {
                        return "item.dousing_powder.used";
                    }
                }
            }
            "c228004001" => {
                if let Some((ItemUse::CeramicShard, at)) = self.pending {
                    self.pending = None;
                    if (0.0..=900.0).contains(&(now_ms - at)) {
                        return "item.ceramic_shard.thrown";
                    }
                }
                self.shuriken.confirm_tap_launch(now_ms);
            }
            _ => {}
        }
        name
    }

    fn arm_whistle_echo(&mut self, whistle: Whistle, now_ms: f64) {
        self.whistle_echoes.retain(|&(_, at)| now_ms - at <= WHISTLE_ECHO_MAX_MS);
        self.whistle_echoes.push_back((whistle, now_ms));
    }

    fn route_whistle<'a>(&mut self, whistle: Whistle, name: &'a str, now_ms: f64) -> &'a str {
        if self.whistle_tap.is_some_and(|(tap, at)| tap == whistle && (0.0..=1100.0).contains(&(now_ms - at))) {
            return match whistle {
                Whistle::MountainEcho => "prosthetic.whistle.mountain.tap",
                Whistle::Malcontent => "prosthetic.whistle.malcontent.tap",
            };
        }

        // Both near cues of a held use end in 200. The distant cue ends in 201.
        if name.ends_with("201") {
            self.whistle_echoes.retain(|&(_, at)| now_ms - at <= WHISTLE_ECHO_MAX_MS);
            let index = self.whistle_echoes.iter().position(|&(pending, at)| {
                pending == whistle && (WHISTLE_ECHO_MIN_MS..=WHISTLE_ECHO_MAX_MS).contains(&(now_ms - at))
            });
            if let Some(i) = index {
                self.whistle_echoes.remove(i);
                return match whistle {
                    Whistle::MountainEcho => "prosthetic.whistle.mountain.echo",
                    Whistle::Malcontent => "prosthetic.whistle.malcontent.echo",
                };
            }
        }
        name
    }
}

/// What the DLL last said about the game's state (M datagrams).
#[derive(Default)]
struct Link {
    /// Time of the last usable report; 0 = none since the start or since it said "off".
    at: i64,
    ready: [Ready; 2], // [right, left]
    text: String,
}

/// The DLL reports at least every 250 ms.
const LINK_LOST_MS: f64 = 1500.0;

impl Link {
    /// `p` are the fields after "M <qpc>". Returns true if anything changed.
    fn take<'a>(&mut self, mut p: impl Iterator<Item = &'a str>, now: i64) -> bool {
        let sign = |s: Option<&str>| match s {
            Some("1") => Ready::Yes,
            Some("0") => Ready::No,
            _ => Ready::Unknown,
        };
        let (phase, l, r) = (p.next().unwrap_or(""), sign(p.next()), sign(p.next()));
        (self.at, self.ready) = match phase {
            "play" => (now, [r, l]),
            "idle" => (now, [Ready::No; 2]),
            _ => (0, [Ready::Unknown; 2]),
        };
        let text = format!("{phase} L2={l:?} R2={r:?} {}", p.next().unwrap_or(""));
        let changed = text != self.text;
        self.text = text;
        changed
    }

    /// A number from the details, e.g. `emblems=12`.
    fn number(&self, key: &str) -> Option<i32> {
        self.text.split(' ').find_map(|w| w.strip_prefix(key)).and_then(|v| v.parse().ok())
    }

    fn r2_profile(&self, now: i64) -> Option<i32> {
        if self.at == 0 || ms(now - self.at) >= LINK_LOST_MS || !self.text.starts_with("play ") {
            return None;
        }
        match self.number("tool=")? {
            71000..=71999 => Some(71),
            73000 | 73100 | 73200 | 73300 => Some(73),
            76000..=76999 => Some(76),
            77000 | 77100 | 77200 => Some(77),
            79000 | 79100 | 79200 => Some(79),
            _ => None,
        }
    }

    /// A link that worked and then fell silent means the game closed: release the triggers.
    fn ready(&self, now: i64) -> [Ready; 2] {
        if self.at != 0 && ms(now - self.at) > LINK_LOST_MS {
            [Ready::No; 2]
        } else {
            self.ready
        }
    }
}

fn button_names(b: u32) -> Vec<&'static str> {
    let mut v = vec![];
    // D-pad is an 8-way hat in the low nibble of the first byte (8 = neutral).
    match b & 15 {
        0 => v.push("up"),
        1 => v.extend(["up", "right"]),
        2 => v.push("right"),
        3 => v.extend(["right", "down"]),
        4 => v.push("down"),
        5 => v.extend(["down", "left"]),
        6 => v.push("left"),
        7 => v.extend(["left", "up"]),
        _ => {}
    }
    for (bit, name) in [(0x10u32, "square"), (0x20, "cross"), (0x40, "circle"), (0x80, "triangle"), (0x100, "l1"), (0x200, "r1"), (0x400, "l2"), (0x800, "r2"), (0x4000, "l3"), (0x8000, "r3")] {
        if b & bit != 0 {
            v.push(name);
        }
    }
    v
}

impl Engine {
    /// Connect whatever is not connected. Cheap when there is nothing to find.
    fn connect(&mut self) -> (Result<()>, Result<()>) {
        let (mut p, mut s) = (Ok(()), Ok(()));
        if !self.pad.as_ref().is_some_and(|p| p.alive()) {
            self.pad = None;
            self.trig.forget();
            let tx = self.buttons.clone();
            match hid::Pad::watch_triggers(
                move |b| {
                    let _ = tx.send((qpc(), b));
                },
                Some(self.trig.clone()),
            ) {
                Ok(pad) => {
                    self.pad = Some(pad);
                    self.last_spk_route = 0;
                }
                Err(e) => p = Err(e),
            }
        }
        if !self.stream.as_ref().is_some_and(|s| s.alive()) {
            self.stream = None;
            match audio::Stream::open(audio::Mode::SharedRawLow) {
                Ok(x) => self.stream = Some(x),
                Err(e) => s = Err(e),
            }
        }
        (p, s)
    }

    /// Settings changed: hand them to the parts that keep their own copy.
    fn apply_settings(&self) {
        audio::set_speaker_gain(self.cfg.speaker_volume);
        self.apply_triggers();
    }

    /// Hand the current settings to the trigger controller.
    fn apply_triggers(&self) {
        let mut sides = [Side::default(), Side::default()]; // [right, left]
        for t in &self.cfg.triggers {
            let base = match (t.right, t.mode.as_str(), t.strength, self.r2_profile) {
                (true, "weapon", 1..=8, Some(71)) => trigger::weapon(3, 7, t.firecracker_strength),
                (true, "weapon", 1..=8, Some(73)) => trigger::feedback_ramp(2, t.axe_strength),
                (true, "weapon", 1..=8, Some(76)) => trigger::feedback(2, t.umbrella_strength),
                (true, "weapon", 1..=8, Some(77)) => trigger::feedback_ramp(2, t.divine_strength),
                (true, "weapon", 1..=8, Some(79)) => trigger::feedback_ramp(2, t.whistle_strength),
                _ => trigger::build(&t.mode, t.start, t.end, t.strength, t.kick_freq),
            };
            sides[if t.right { 0 } else { 1 }] = Side { enabled: t.enabled, when: t.when, base, threshold: t.threshold };
        }
        self.trig.configure(sides[0], sides[1]);
    }

    fn kick_trigger(&mut self, t: &Trigger) {
        let now = qpc();
        if !t.after.is_empty() && !self.heard.get(&t.after).map_or(false, |h| ms(now - h) <= t.after_ms) {
            return;
        }
        let b = trigger::build(&t.kick_mode, t.start, t.end, t.kick_strength, t.kick_freq);
        self.trig.kick(t.right, b, now + (t.kick_ms / 1000.0 * qpf()) as i64);
    }

    /// Adaptive triggers stay on while the game is sending events; 10 s of silence means it closed.
    fn service_triggers(&mut self) {
        let now = qpc();
        let profile = self.link.r2_profile(now);
        if profile != self.r2_profile {
            self.r2_profile = profile;
            self.apply_triggers();
        }
        let active = self.last_packet != 0 && ms(now - self.last_packet) < 10_000.0;
        self.trig.game_active.store(active, SeqCst);
        self.trig.set_ready(self.link.ready(now));
    }

    fn button_ok(&self, name: &str, within: f64, now: i64) -> bool {
        name.is_empty() || self.pressed.get(name).map_or(false, |t| ms(now - t) <= within)
    }

    /// Which recording to play for this hit.
    fn pick_sample(&mut self) -> usize {
        let n = audio::SAMPLE.get().map(|v| v.len()).unwrap_or(0);
        if n == 0 {
            return 0;
        }
        let k = match self.cfg.speaker_mode {
            SampleMode::Single => 0,
            SampleMode::Alternate => self.next_sample % n.min(2),
            SampleMode::Random5 => {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                let k = (self.rng % n as u64) as usize;
                if n > 1 && k == self.next_sample { (k + 1) % n } else { k }
            }
        };
        self.next_sample = match self.cfg.speaker_mode {
            SampleMode::Random5 => k,
            _ => self.next_sample + 1,
        };
        k
    }

    fn fire(&mut self, i: usize) {
        let e = self.cfg.effects[i].clone();
        self.fired.insert(e.label.clone(), qpc());
        if self.console {
            println!("  {}", e.label);
        }
        if e.pattern == 0 {
            return;
        }
        self.fired_count += 1;
        self.recent.push_back((self.fired_count, qpc(), e.label.clone()));
        if self.recent.len() > 40 {
            self.recent.pop_front();
        }
        if e.strength <= 0.0 {
            return;
        }
        self.play(e.pattern, e.strength, e.alternate, e.priority);
        // Without a recording there is no speaker sound: the synthesised clang is only a test tone.
        if e.speaker && self.cfg.speaker {
            self.play_speaker(self.cfg.speaker_delay_ms);
        }
    }

    fn play_speaker(&mut self, delay_ms: f64) {
        if audio::SAMPLE.get().map_or(0, |v| v.len()) > 0 {
            let k = self.pick_sample();
            if let Some(s) = &self.stream {
                s.trigger_speaker_delayed(audio::P_SPK_SAMPLE + k as u32, (delay_ms * 48.0) as u32);
            }
        }
    }

    fn play(&mut self, pattern: u32, strength: f32, alternate: bool, priority: i32) {
        let gain = strength * self.cfg.master as f32;
        if gain <= 0.0 {
            return;
        }
        // Queue the audio first: the pulse only reaches the actuators ~100 ms later, so there
        // is time to take the pad out of rumble mode afterwards. Rumble mode mutes audio haptics.
        let mut pat = pattern;
        if alternate && pat == audio::P_STEP {
            self.foot_left = !self.foot_left;
            pat = if self.foot_left { audio::P_STEP_L } else { audio::P_STEP_R };
        }
        if let Some(s) = &self.stream {
            s.trigger_gain(pat, gain);
        }
        if pat != audio::P_DIVINE_GUST {
            self.playing = (priority, qpc() + (audio::duration_ms(pat) / 1000.0 * qpf()) as i64);
        }
        if (audio::P_DB_STAB..=audio::P_DB_END).contains(&pattern) {
            self.hold_until = qpc() + (0.7 * qpf()) as i64;
        }
        if let Some(p) = &self.pad {
            let _ = p.write_flags(0x00);
            self.last_neutral = qpc();
        }
    }

    /// Returns the label of the effect that fired, if any.
    fn on_event(&mut self, name: &str) -> Option<String> {
        let now = qpc();
        let routed = self.sound_cues.route(name, ms(now));
        if name == "s000303020" && routed == "prosthetic.mist_raven" {
            self.raven_travel = Some(RavenTravel {
                blink_at: now,
                directed: self.pad.as_ref().is_some_and(hid::Pad::left_stick_active),
                motion_started: false,
                fire_pending: false,
            });
        }
        if routed == "prosthetic.mist_raven.fire.cue" {
            if let Some(travel) = &mut self.raven_travel {
                travel.fire_pending = true;
            }
            return None;
        }
        let name = routed;
        let (cur_prio, cur_end) = self.playing;
        let hit = self.cfg.effects.iter().position(|e| {
            e.enabled
                && (e.pattern == 0 || e.priority >= cur_prio || now >= cur_end)
                && e.matches(name)
                && self.button_ok(&e.needs_button, e.button_ms, now)
                && self.fired.get(&e.label).map_or(true, |t| ms(now - t) >= e.min_gap_ms)
                && (e.after.is_empty() || self.heard.get(&e.after).map_or(false, |t| ms(now - t) <= e.after_ms))
                && !e.quiet(&self.heard, now, ms)
        });
        if self.cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name) || self.cfg.triggers.iter().any(|t| t.after == name) {
            self.heard.insert(name.to_string(), now);
        }
        for t in self.cfg.triggers.clone() {
            if t.enabled && !t.event.is_empty() && t.event == name {
                self.kick_trigger(&t);
            }
        }
        let i = hit?;
        self.fire(i);
        Some(self.cfg.effects[i].label.clone())
    }
}

/// Load the recordings used by the speaker. Candidates 1 and 2 are the alternating pair.
/// Looked for next to the program (and one folder up), whatever the working directory is.
fn load_samples() {
    let mut roots: Vec<PathBuf> = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        roots.push(d.join("assets"));
        roots.push(d.join("..").join("assets"));
    }
    roots.push("../assets".into());
    roots.push("assets".into());
    let read = |f: &str| roots.iter().find_map(|r| crate::read_wav_mono16(&r.join(f).to_string_lossy()));
    let mut pool: Vec<Vec<f32>> = (1..=5).filter_map(|k| read(&format!("candidates/deflect_{k}.wav"))).collect();
    if pool.is_empty() {
        pool.extend(read("deflect.wav"));
    }
    if !pool.is_empty() {
        let _ = audio::SAMPLE.set(pool);
    }
}

/// Command line companion.
pub fn run() -> Result<()> {
    let arg = |n: usize| std::env::args().nth(n);
    let opts = Options {
        log: Some(arg(2).unwrap_or_else(|| "companion.tsv".into()).into()),
        secs: arg(3).and_then(|s| s.parse().ok()).unwrap_or(3600),
        quiet: arg(4).as_deref() == Some("nospk"),
        wait: false,
        console: true,
    };
    let (_keep, rx) = std::sync::mpsc::channel();
    engine(opts, rx, &Arc::new(Mutex::new(Status::default())))
}

type Packets = Receiver<(i64, String)>;

fn listen() -> std::io::Result<Packets> {
    let sock = std::net::UdpSocket::bind(("127.0.0.1", PORT))?;
    // Receive on a dedicated thread with a blocking, timeout-free call. Winsock warns that a receive
    // that times out may lose a datagram arriving at that moment; that is how events used to go
    // missing (3 of 25,853). The main loop only reads the queue, so slow work never blocks receiving.
    let (net_tx, net_rx) = std::sync::mpsc::channel::<(i64, String)>();
    std::thread::spawn(move || {
        let mut b = [0u8; 512];
        loop {
            match sock.recv_from(&mut b) {
                Ok((n, from)) if from.ip().is_loopback() => {
                    if net_tx.send((qpc(), String::from_utf8_lossy(&b[..n]).into_owned())).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    });
    Ok(net_rx)
}

fn engine(opts: Options, cmds: Receiver<Cmd>, status: &Arc<Mutex<Status>>) -> Result<()> {
    let say = |s: String| {
        if opts.console {
            println!("{s}");
        }
    };
    load_samples();
    let mut cfg = Config::load();
    if opts.quiet {
        cfg.speaker = false;
    }
    let mut net = listen();
    if let (Err(e), false) = (&net, opts.wait) {
        return Err(Error::new(E_FAIL, format!("UDP port {PORT} in use ({e}): is another companion running?")));
    }
    let mut f: Box<dyn Write> = match &opts.log {
        Some(p) => match std::fs::File::create(p) {
            Ok(x) => Box::new(std::io::BufWriter::new(x)),
            Err(e) if !opts.wait => return Err(Error::new(E_FAIL, format!("cannot create {}: {e}", p.display()))),
            Err(_) => Box::new(std::io::sink()),
        },
        None => Box::new(std::io::sink()),
    };
    writeln!(f, "# companion qpf={} qpc={}", qpf(), qpc()).ok();

    let (tx, rx) = std::sync::mpsc::channel::<(i64, u32)>();
    let trig_ctl = Arc::new(TriggerCtl::new((2.0 * qpf()) as i64)); // re-send resting effects every 2 s
    let mut e = Engine { stream: None, pad: None, console: opts.console, recent: VecDeque::new(), fired_count: 0, buttons: tx, cfg, last_neutral: 0, hold_until: 0, last_spk_route: 0, next_sample: 0, rng: qpc() as u64 | 1, fired: HashMap::new(), heard: HashMap::new(), pressed: HashMap::new(), playing: (0, 0), foot_left: false, trig: trig_ctl, last_packet: 0, link: Link::default(), r2_profile: None, sound_cues: SoundCues::default(), raven_travel: None };
    e.apply_settings();
    let (p, s) = e.connect();
    if let Err(err) = p {
        writeln!(f, "# pad unavailable: {err}").ok();
        say(format!("手柄 HID 打不开：{err}"));
    }
    if let Err(err) = s {
        say(format!("触觉音频打不开：{err}"));
        if !opts.wait {
            return Err(err);
        }
    }
    let desc = e.stream.as_ref().map_or("none".into(), |s| s.desc.clone());
    if opts.console {
        println!("触觉通道就绪：{desc}");
        println!("手柄按键：{}", if e.pad.is_some() { "可读" } else { "不可读" });
        println!("{}", e.cfg.describe());
        if e.cfg.speaker && audio::SAMPLE.get().map_or(true, |v| v.is_empty()) {
            println!("没有弹刀录音，手柄扬声器不发声。想要原声，运行 record-sound.cmd 录自己的游戏声音。");
        }
        for x in e.cfg.effects.iter().filter(|x| x.enabled && x.pattern != 0) {
            let p = PATTERNS.iter().find(|p| p.1 == x.pattern).map_or("?", |p| p.0);
            println!("  - {}  波形 {}  强度 {:.2}{}", x.label, p, x.strength, if x.speaker { "  +扬声器" } else { "" });
        }
        println!("设置文件：{}", e.cfg.path.display());
        println!("等待游戏事件……（保持这个程序在运行）");
    }
    writeln!(f, "# stream {desc} pad {}", e.pad.is_some()).ok();
    let mut prev_buttons: u32 = 8;
    let (t0, mut got) = (qpc(), 0u64);
    let (mut last_flush, mut last_cfg, mut last_conn) = (qpc(), qpc(), qpc());
    let mut stop = false;
    while !stop && ms(qpc() - t0) < opts.secs as f64 * 1000.0 {
        let packet = match &net {
            Ok(n) => n.recv_timeout(Duration::from_millis(20)).ok(),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
                None
            }
        };
        if let Some((now, line)) = packet {
            let mut p = line.split('\t');
            let kind = p.next();
            if kind == Some("M") {
                p.next();
                let first = e.link.text.is_empty();
                if e.link.take(p, now) {
                    writeln!(f, "{now}\tM\t{}", e.link.text).ok();
                }
                if e.link.at != 0 {
                    e.last_packet = now;
                }
                if !e.link.text.starts_with("play ") {
                    e.sound_cues = SoundCues::default();
                    e.raven_travel = None;
                }
                if first {
                    say((if e.link.at != 0 { "已读到游戏状态：扳机只在能用时有阻力" } else { "这个游戏版本读不到状态：扳机一直有阻力" }).into());
                }
            } else if kind == Some("A") {
                let sent = p.next().and_then(|t| t.parse::<i64>().ok());
                if let (Some(sent), Some(name)) = (sent, p.next()) {
                    let age = ms(now - sent);
                    if matches!(name,
                        "prosthetic.firecracker" | "prosthetic.umbrella" | "prosthetic.axe.swing"
                        | "prosthetic.axe.upgrade.windup" | "prosthetic.axe.sparking.windup" | "prosthetic.axe.lazulite.windup"
                        | "prosthetic.firecracker.cast" | "prosthetic.umbrella.open"
                        | "prosthetic.firecracker.spring.cast" | "prosthetic.firecracker.long.cast"
                        | "prosthetic.firecracker.purple.cast"
                        | "prosthetic.axe.contact" | "prosthetic.flame_vent" | "prosthetic.sacred_flame" | "prosthetic.mist_raven"
                        | "prosthetic.mist_raven.windup" | "prosthetic.mist_raven.great.windup"
                        | "prosthetic.shuriken.spin.windup" | "prosthetic.shuriken.kunai.windup"
                        | "prosthetic.shuriken.sen.windup" | "prosthetic.shuriken.tap"
                        | "prosthetic.spear.thrust" | "prosthetic.spear.impact"
                        | "prosthetic.spear.flame.prepare" | "prosthetic.spear.flame.thrust_start"
                        | "prosthetic.spear.cleave.prepare" | "prosthetic.spear.sweep.thrust_start"
                        | "prosthetic.spear.charge.ready"
                        | "prosthetic.spear.pull" | "prosthetic.spear.grab"
                        | "prosthetic.sabimaru.swing" | "prosthetic.sabimaru.contact"
                        | "prosthetic.sabimaru.finisher_swing" | "prosthetic.sabimaru.finisher_contact"
                        | "prosthetic.divine.charge" | "prosthetic.divine.cast" | "prosthetic.whistle.cast"
                        | "prosthetic.whistle.mountain.tap_start" | "prosthetic.whistle.malcontent.tap_start"
                        | "prosthetic.whistle.mountain.echo_armed" | "prosthetic.whistle.malcontent.echo_armed"
                        | "prosthetic.upgrade.activate"
                        | "item.gourd.start" | "item.dousing_powder.start" | "item.ceramic_shard.start"
                        | "item.pellet.start" | "item.gachiin.start"
                    ) && (0.0..=250.0).contains(&age) {
                        let label = e.on_event(name).unwrap_or_default();
                        writeln!(f, "{now}\tA\t{name}\t{age:.2}\t{label}").ok();
                    }
                }
            } else if kind == Some("S") {
                let (t, name) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
                let sent: i64 = t.parse().unwrap_or(now);
                e.last_packet = now;
                let label = e.on_event(name).unwrap_or_default();
                got += 1;
                if got == 1 {
                    say(format!("已收到第一个游戏事件：{name}"));
                }
                writeln!(f, "{now}\tS\t{name}\t{:.2}\t{label}\t{:.2}", ms(now - sent), p.next().unwrap_or("0").parse::<f64>().unwrap_or(0.0)).ok();
            }
        }
        if let Some(travel) = &mut e.raven_travel {
            let now = qpc();
            let elapsed = ms(now - travel.blink_at);
            let stick_active = e.pad.as_ref().is_some_and(hid::Pad::left_stick_active);
            let action = travel.sample(elapsed, stick_active);
            if elapsed > RavenTravel::EXPIRE_MS {
                e.raven_travel = None;
            }
            if let Some(name) = action {
                let label = e.on_event(name).unwrap_or_default();
                writeln!(f, "{now}\tA\t{name}\t0.00\t{label}").ok();
            }
        }
        while let Ok(c) = cmds.try_recv() {
            match c {
                Cmd::Reload => {
                    e.cfg.invalidate();
                    last_cfg = 0;
                }
                Cmd::Play { pattern, strength, alternate } => {
                    writeln!(f, "{}\tPLAY\t{pattern}\t{strength:.2}", qpc()).ok();
                    e.play(pattern, strength, alternate, 9);
                }
                Cmd::Speaker => e.play_speaker(0.0),
                Cmd::TryTrigger { right } => e.trig.try_until(right, qpc() + qpf() as i64),
                Cmd::Kick { right } => {
                    e.trig.try_until(right, qpc() + qpf() as i64);
                    for t in e.cfg.triggers.clone().iter().filter(|t| t.right == right) {
                        let b = trigger::build(&t.kick_mode, t.start, t.end, t.kick_strength, t.kick_freq);
                        e.trig.kick(right, b, qpc() + (t.kick_ms / 1000.0 * qpf()) as i64);
                    }
                }
                Cmd::Stop => stop = true,
            }
        }
        if qpc() < e.hold_until && ms(qpc() - e.last_neutral) > 40.0 {
            if let Some(p) = &e.pad {
                let _ = p.write_flags(0x00);
            }
            e.last_neutral = qpc();
        }
        if e.cfg.speaker && ms(qpc() - e.last_spk_route) > 5000.0 {
            // Re-assert the routing: reconnects and other tools can reset it.
            if let Some(p) = &e.pad {
                let _ = p.speaker_on(0x64, 2);
            }
            e.last_spk_route = qpc();
        }
        if ms(qpc() - last_cfg) > 1000.0 {
            if e.cfg.reload() {
                if opts.quiet {
                    e.cfg.speaker = false;
                }
                e.apply_settings();
                say(format!("已应用新设置：{}", e.cfg.describe()));
            }
            last_cfg = qpc();
        }
        if ms(qpc() - last_conn) > 1000.0 {
            let had = (e.pad.is_some(), e.stream.is_some());
            if opts.wait {
                let _ = e.connect();
            }
            let has = (e.pad.is_some(), e.stream.is_some());
            if had != has {
                writeln!(f, "# controller pad={} audio={}", has.0, has.1).ok();
            }
            if net.is_err() {
                net = listen();
            }
            last_conn = qpc();
        }
        e.service_triggers();
        while let Ok((t, b)) = rx.try_recv() {
            let (now_names, was) = (button_names(b), button_names(prev_buttons));
            for n in now_names.iter().filter(|n| !was.contains(n)) {
                e.pressed.insert(n, t);
            }
            prev_buttons = b;
            writeln!(f, "{t}\tBTN\t{b:06X}\t\t\t").ok();
        }
        if let Ok(mut s) = status.try_lock() {
            let now = qpc();
            s.pad = e.pad.as_ref().is_some_and(|p| p.alive());
            s.audio = e.stream.as_ref().is_some_and(|s| s.alive());
            s.port_busy = net.is_err();
            s.game = e.last_packet != 0 && ms(now - e.last_packet) < 5000.0;
            s.state_known = e.link.at != 0 && ms(now - e.link.at) < LINK_LOST_MS;
            s.in_play = s.state_known && e.link.text.starts_with("play");
            s.ready = e.link.ready(now);
            (s.tool, s.cost, s.emblems) = (e.link.number("tool="), e.link.number("cost="), e.link.number("emblems="));
            s.samples = audio::SAMPLE.get().map_or(0, |v| v.len());
            s.events = got;
            if s.recent.back().map(|r| r.0) != e.recent.back().map(|r| r.0) {
                s.recent = e.recent.clone();
            }
        }
        if ms(qpc() - last_flush) > 500.0 {
            let _ = f.flush();
            last_flush = qpc();
        }
    }
    let _ = f.flush();
    // Leave the controller as it was found. The report loop may still be about to write, so it is
    // told first, and the last word is ours.
    e.trig.game_active.store(false, SeqCst);
    e.trig.try_until(true, 0);
    e.trig.try_until(false, 0);
    std::thread::sleep(Duration::from_millis(40));
    if let Some(p) = &e.pad {
        let _ = p.write_triggers(Some(trigger::OFF), Some(trigger::OFF));
    }
    say(format!("结束，共收到 {got} 个事件"));
    Ok(())
}

/// Offline check: which labels would the recorded log have produced, and when? (no sound, no pad)
pub fn replay() {
    let path = std::env::args().nth(2).expect("log path");
    let text = std::fs::read_to_string(&path).expect("read log");
    let cfg = Config::load();
    let mut sound_cues = SoundCues::default();
    let mut fired: HashMap<String, f64> = HashMap::new();
    let mut heard: HashMap<String, f64> = HashMap::new();
    let qpc_header = text.lines().next().and_then(|line| line.strip_prefix("# companion qpf="))
        .and_then(|line| line.split_once(" qpc="))
        .and_then(|(freq, start)| Some((freq.parse::<f64>().ok()?, start.parse::<i64>().ok()?)))
        .filter(|(freq, _)| freq.is_finite() && *freq > 0.0);
    for l in text.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = l.split('\t').collect();
        let &[at, kind, name, ..] = c.as_slice() else { continue };
        let t = match (qpc_header, kind) {
            (None, "START") => at.parse::<f64>().ok(),
            (Some((freq, start)), "S" | "A") => at.parse::<i64>().ok().map(|at| at.saturating_sub(start) as f64 * 1000.0 / freq),
            _ => None,
        };
        if kind == "M" && !name.starts_with("play ") {
            sound_cues = SoundCues::default();
        }
        let Some(t) = t else { continue };
        let name = sound_cues.route(name, t);
        if let Some(e) = cfg.effects.iter().find(|e| {
            e.enabled
                && e.matches(name)
                && e.needs_button.is_empty()
                && fired.get(&e.label).map_or(true, |f| t - f >= e.min_gap_ms)
                && (e.after.is_empty() || heard.get(&e.after).map_or(false, |h| t - h <= e.after_ms))
                && !(e.quiet_after.len() > 0 && e.quiet_ms > 0.0 && heard.get(&e.quiet_after).is_some_and(|h| t - h <= e.quiet_ms))
        }) {
            fired.insert(e.label.clone(), t);
            println!("{:.1}\t{}", t / 1000.0, e.label);
        }
        if cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name) {
            heard.insert(name.into(), t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{button_names, Link, Ready};
    use crate::qpf;

    fn take(l: &mut Link, s: &str, now: i64) -> bool {
        l.take(s.split('\t'), now)
    }

    #[test]
    fn the_shared_item_sound_follows_each_use_and_keeps_the_old_fallback() {
        let mut items = super::SoundCues::default();
        let sound = "s000300042";
        assert_eq!(items.route(sound, 0.0), sound);
        items.route("item.dousing_powder.start", 100.0);
        assert_eq!(items.route(sound, 1150.0), "item.dousing_powder.used");
        items.route("item.dousing_powder.start", 2000.0);
        assert_eq!(items.route(sound, 3050.0), "item.dousing_powder.used");
        assert_eq!(items.route(sound, 3100.0), sound, "the marker is consumed");
        items.route("item.dousing_powder.start", 4000.0);
        items.route("item.gourd.start", 4500.0);
        assert_eq!(items.route(sound, 5250.0), sound, "gourd supersedes an interrupted use");
        items.route("item.dousing_powder.start", 6000.0);
        assert_eq!(items.route(sound, 7500.0), sound, "stale marker");
    }

    #[test]
    fn ceramic_shards_do_not_fire_the_shuriken_event() {
        let mut items = super::SoundCues::default();
        let sound = "c228004001";
        assert_eq!(items.route(sound, 0.0), sound, "regular shuriken");
        items.route("item.ceramic_shard.start", 100.0);
        assert_eq!(items.route("s000300042", 220.0), "s000300042", "unrelated cue keeps the marker");
        assert_eq!(items.route(sound, 650.0), "item.ceramic_shard.thrown");
        assert_eq!(items.route(sound, 680.0), sound, "each throw consumes its marker");
        items.route("item.ceramic_shard.start", 1000.0);
        items.route("item.pellet.start", 1300.0);
        assert_eq!(items.route(sound, 1450.0), sound, "the next item supersedes an interrupted throw");
    }

    #[test]
    fn firecracker_and_umbrella_play_once_on_their_own_sound() {
        let mut cues = super::SoundCues::default();
        assert_eq!(cues.route("s000300001", 0.0), "s000300001");
        cues.route("prosthetic.firecracker.cast", 100.0);
        assert_eq!(cues.route("s000300001", 145.0), "s000300001", "throw cue");
        assert_eq!(cues.route("s000300071", 420.0), "prosthetic.firecracker");
        assert_eq!(cues.route("s000300071", 475.0), "s000300071", "duplicate pop");
        cues.route("prosthetic.umbrella.open", 1000.0);
        assert_eq!(cues.route("c000004070", 1050.0), "c000004070");
        assert_eq!(cues.route("c000004071", 1080.0), "c000004071", "the canopy is still opening");
        assert_eq!(cues.route("c000004072", 1380.0), "prosthetic.umbrella");
        assert_eq!(cues.route("c000004072", 1390.0), "c000004072");
    }

    #[test]
    fn firecracker_variants_use_their_own_pop_and_pending_time() {
        let mut cues = super::SoundCues::default();
        cues.route("prosthetic.firecracker.spring.cast", 100.0);
        assert_eq!(cues.route("s000300071", 480.0), "prosthetic.firecracker.spring");
        cues.route("prosthetic.firecracker.long.cast", 1000.0);
        assert_eq!(cues.route("s000300071", 1300.0), "s000300071");
        assert_eq!(cues.route("s000300075", 1350.0), "prosthetic.firecracker.long");
        cues.route("prosthetic.firecracker.purple.cast", 2000.0);
        cues.route("prosthetic.firecracker.purple.cast", 3050.0);
        assert_eq!(cues.route("s000304020", 3300.0), "prosthetic.firecracker.purple");
        assert_eq!(cues.route("s000304020", 3430.0), "s000304020", "first blast continues");
        assert_eq!(cues.route("s000304020", 4350.0), "prosthetic.firecracker.purple");
    }

    #[test]
    fn axe_spins_and_blasts_follow_their_own_cues() {
        let mut cues = super::SoundCues::default();
        cues.route("prosthetic.axe.swing", 100.0);
        assert_eq!(cues.route("c000004321", 1385.0), "c000004321");
        assert_eq!(cues.route("c000004331", 2400.0), "c000004331");

        assert_eq!(cues.route("prosthetic.axe.upgrade.windup", 3000.0), "prosthetic.axe.swing");
        assert_eq!(cues.route("c000004321", 4285.0), "prosthetic.axe.spin");
        assert_eq!(cues.route("c000004331", 5300.0), "prosthetic.axe.spin");
        assert_eq!(cues.route("c000004331", 5320.0), "c000004331");
        assert_eq!(cues.route("s000300155", 5650.0), "s000300155");

        assert_eq!(cues.route("prosthetic.axe.sparking.windup", 6000.0), "prosthetic.axe.swing");
        assert_eq!(cues.route("c000004331", 7165.0), "c000004331", "tap");
        assert_eq!(cues.route("s000300155", 7330.0), "prosthetic.axe.blast");
        assert_eq!(cues.route("s000300155", 7370.0), "s000300155");

        cues.route("prosthetic.axe.sparking.windup", 8000.0);
        assert_eq!(cues.route("c000004321", 9285.0), "prosthetic.axe.spin");
        assert_eq!(cues.route("c000004331", 10300.0), "prosthetic.axe.spin");
        assert_eq!(cues.route("s000300155", 10620.0), "prosthetic.axe.blast");
        cues.route("prosthetic.axe.sparking.windup", 11000.0);
        assert_eq!(cues.route("s000300155", 14600.0), "s000300155", "expired");

        assert_eq!(cues.route("prosthetic.axe.lazulite.windup", 15000.0), "prosthetic.axe.swing");
        assert_eq!(cues.route("c000004321", 16285.0), "prosthetic.axe.spin");
        assert_eq!(cues.route("c000004331", 17300.0), "prosthetic.axe.spin");
        assert_eq!(cues.route("s000300155", 17645.0), "prosthetic.axe.lazulite.blast");
        assert_eq!(cues.route("s000300158", 17646.0), "s000300158", "simultaneous extra sound");
        assert_eq!(cues.route("s000300155", 17648.0), "s000300155", "duplicate");
        cues.route("prosthetic.axe.lazulite.windup", 18500.0);
        assert_eq!(cues.route("c000004331", 19665.0), "c000004331", "tap");
        assert_eq!(cues.route("s000300155", 19845.0), "prosthetic.axe.lazulite.blast");
    }

    #[test]
    fn shuriken_tap_impact_requires_a_confirmed_shot_and_enemy_contact() {
        let mut cues = super::SoundCues::default();
        assert_eq!(cues.route("z100000103", 100.0), "z100000103");
        cues.route("prosthetic.shuriken.tap", 300.0);
        assert_eq!(cues.route("z200000101", 320.0), "z200000101", "no launch yet");
        assert_eq!(cues.route("c228004001", 340.0), "c228004001");
        assert_eq!(cues.route("z000000030", 450.0), "z000000030", "scenery is not an enemy");
        assert_eq!(cues.route("z200000101", 630.0), "prosthetic.shuriken.tap.hit");
        assert_eq!(cues.route("z100000103", 640.0), "z100000103", "one impact per shot");

        cues.route("prosthetic.shuriken.tap", 1200.0);
        cues.route("c228004001", 1240.0);
        assert_eq!(cues.route("z100000103", 1995.0), "z100000103", "the projectile window expired");

        cues.route("prosthetic.shuriken.tap", 2600.0);
        cues.route("item.ceramic_shard.start", 2630.0);
        assert_eq!(cues.route("c228004001", 2725.0), "item.ceramic_shard.thrown");
        assert_eq!(cues.route("z100000103", 2900.0), "z100000103");
    }

    #[test]
    fn shuriken_taps_charges_and_follow_up_sounds_route_separately() {
        let mut cues = super::SoundCues::default();
        cues.route("prosthetic.shuriken.spin.windup", 100.0);
        cues.route("prosthetic.shuriken.tap", 420.0);
        assert_eq!(cues.route("c228004001", 452.0), "c228004001");
        assert_eq!(cues.route("c000004043", 730.0), "c000004043");
        assert_eq!(cues.route("s000300088", 890.0), "s000300088");

        cues.route("prosthetic.shuriken.spin.windup", 2000.0);
        assert_eq!(cues.route("c000004043", 2635.0), "prosthetic.shuriken.charge");
        assert_eq!(cues.route("s000300088", 2795.0), "prosthetic.shuriken.spin.hit");
        assert_eq!(cues.route("s000300088", 2970.0), "s000300088");

        cues.route("prosthetic.shuriken.kunai.windup", 4000.0);
        assert_eq!(cues.route("s100304010", 4620.0), "prosthetic.shuriken.kunai.release");
        assert_eq!(cues.route("s000304005", 4724.0), "s000304005");
        cues.route("prosthetic.shuriken.sen.windup", 4850.0);
        assert_eq!(cues.route("s000304005", 5248.0), "prosthetic.shuriken.kunai.butterflies.charge");
        assert_eq!(cues.route("s000304005", 5249.0), "s000304005");
        assert_eq!(cues.route("c000004105", 5490.0), "prosthetic.shuriken.sen.release");

        cues.route("prosthetic.shuriken.kunai.windup", 7000.0);
        cues.route("prosthetic.shuriken.tap", 7319.0);
        assert_eq!(cues.route("s100304010", 7390.0), "s100304010");
        assert_eq!(cues.route("s000304005", 7910.0), "prosthetic.shuriken.kunai.butterflies");
    }

    #[test]
    fn raven_travel_and_fire_follow_the_directed_timeline() {
        use super::RavenTravel;
        let state = || RavenTravel { blink_at: 0, directed: false, motion_started: false, fire_pending: true };
        let mut stationary = state();
        assert_eq!(stationary.sample(389.0, false), None);
        assert_eq!(stationary.sample(401.0, true), Some("prosthetic.mist_raven.jump"), "late stick input does not turn a stationary blink into travel");
        assert_eq!(stationary.sample(420.0, false), None);
        assert_eq!(stationary.sample(1299.0, false), None);
        assert_eq!(stationary.sample(1300.0, false), Some("prosthetic.mist_raven.fire"));
        assert_eq!(stationary.sample(1315.0, false), None);

        let mut plain_raven = state();
        plain_raven.fire_pending = false;
        assert_eq!(plain_raven.sample(407.0, false), Some("prosthetic.mist_raven.jump"));
        assert_eq!(plain_raven.sample(1300.0, false), None);

        let mut directed = state();
        assert_eq!(directed.sample(385.0, true), None);
        assert_eq!(directed.sample(405.0, false), Some("prosthetic.mist_raven.travel"));
        assert_eq!(directed.sample(429.0, false), None);
        assert_eq!(directed.sample(1200.0, false), None);
        assert_eq!(directed.sample(1299.0, false), None);
        assert_eq!(directed.sample(1300.0, false), Some("prosthetic.mist_raven.fire"));
        assert_eq!(directed.sample(1315.0, false), None);
        let mut stale = state();
        assert_eq!(stale.sample(1450.0, false), None);
    }

    #[test]
    fn mist_ravens_follow_the_blink_and_only_great_feather_arms_one_fire_burst() {
        let mut cues = super::SoundCues::default();
        assert_eq!(cues.route("s000303020", 100.0), "s000303020");
        cues.route("prosthetic.mist_raven.windup", 200.0);
        assert_eq!(cues.route("s000303020", 526.0), "prosthetic.mist_raven");
        assert_eq!(cues.route("s000303020", 540.0), "s000303020");
        assert_eq!(cues.route("s000304056", 930.0), "s000304056");

        cues.route("prosthetic.mist_raven.great.windup", 2000.0);
        assert_eq!(cues.route("s000304056", 2150.0), "s000304056");
        assert_eq!(cues.route("s000303020", 2330.0), "prosthetic.mist_raven");
        assert_eq!(cues.route("s000304056", 2400.0), "s000304056");
        assert_eq!(cues.route("s000304056", 2720.0), "prosthetic.mist_raven.fire.cue");
        assert_eq!(cues.route("s000304056", 2824.0), "s000304056");
        assert_eq!(cues.route("s000304056", 2929.0), "s000304056");
        cues.route("prosthetic.mist_raven.great.windup", 4000.0);
        assert_eq!(cues.route("s000303020", 4560.0), "s000303020");
        assert_eq!(cues.route("s000304056", 4950.0), "s000304056");
    }

    #[test]
    fn flame_spear_distinguishes_a_tap_from_a_held_sweep() {
        let mut cues = super::SoundCues::default();
        cues.route("prosthetic.spear.flame.prepare", 100.0);
        assert_eq!(cues.route("c000004053", 130.0), "c000004053", "wind-up");
        cues.route("prosthetic.spear.flame.thrust_start", 300.0);
        assert_eq!(cues.route("c000004053", 700.0), "prosthetic.spear.thrust");
        assert_eq!(cues.route("c000004056", 1150.0), "c000004056", "tap consumes the marker");
        cues.route("prosthetic.spear.flame.prepare", 2000.0);
        assert_eq!(cues.route("c000004056", 3055.0), "prosthetic.spear.flame.sweep");
        assert_eq!(cues.route("c000004056", 3090.0), "c000004056");
        cues.route("prosthetic.spear.cleave.prepare", 4000.0);
        assert_eq!(cues.route("c000004056", 5060.0), "prosthetic.spear.cleave.sweep");
        cues.route("prosthetic.spear.charge.ready", 6000.0);
        assert_eq!(cues.route("c000004053", 6050.0), "c000004053");
        assert_eq!(cues.route("c000004053", 6340.0), "prosthetic.spear.charge");
        assert_eq!(cues.route("c000004053", 6350.0), "c000004053");
    }

    #[test]
    fn upgraded_whistle_taps_follow_both_sounds() {
        let mut cues = super::SoundCues::default();
        cues.route("prosthetic.whistle.mountain.tap_start", 100.0);
        assert_eq!(cues.route("s000300201", 420.0), "prosthetic.whistle.mountain.tap");
        assert_eq!(cues.route("s000300200", 940.0), "prosthetic.whistle.mountain.tap");
        assert_eq!(cues.route("s000304201", 950.0), "s000304201");
        assert_eq!(cues.route("s000300200", 1300.0), "s000300200");

        cues.route("prosthetic.whistle.malcontent.tap_start", 1500.0);
        assert_eq!(cues.route("s000304201", 1820.0), "prosthetic.whistle.malcontent.tap");
        assert_eq!(cues.route("s000304200", 2340.0), "prosthetic.whistle.malcontent.tap");
        cues.route("prosthetic.whistle.mountain.tap_start", 2400.0);
        cues.route("prosthetic.whistle.cast", 2600.0);
        assert_eq!(cues.route("s000300201", 2920.0), "s000300201");
    }

    #[test]
    fn upgraded_whistle_holds_play_one_matching_echo_in_its_window() {
        let mut cues = super::SoundCues::default();
        cues.route("prosthetic.whistle.mountain.echo_armed", 100.0);
        assert_eq!(cues.route("s000300200", 145.0), "s000300200");
        assert_eq!(cues.route("s000300201", 200.0), "s000300201");
        cues.route("prosthetic.whistle.malcontent.echo_armed", 3000.0);
        assert_eq!(cues.route("s000304200", 3045.0), "s000304200");
        assert_eq!(cues.route("s000304201", 5125.0), "s000304201");
        assert_eq!(cues.route("s000300200", 5126.0), "s000300200");
        assert_eq!(cues.route("s000300201", 5127.0), "prosthetic.whistle.mountain.echo");
        assert_eq!(cues.route("s000300201", 5140.0), "s000300201");
        assert_eq!(cues.route("s000304201", 8045.0), "prosthetic.whistle.malcontent.echo");
        cues.route("prosthetic.whistle.malcontent.echo_armed", 9000.0);
        assert_eq!(cues.route("s000304201", 14600.0), "s000304201");
    }

    #[test]
    fn state_reports() {
        let sec = qpf() as i64;
        let mut l = Link::default();
        assert_eq!(l.ready(100 * sec), [Ready::Unknown; 2], "an old DLL never reports: rest as before");
        assert!(take(&mut l, "play\t1\t0\ttool=70000", 100 * sec));
        assert_eq!(l.ready(100 * sec), [Ready::No, Ready::Yes]);
        assert!(!take(&mut l, "play\t1\t0\ttool=70000", 101 * sec), "a repeat is no change");
        assert!(take(&mut l, "play\t?\t1\t", 101 * sec));
        assert_eq!(l.ready(102 * sec), [Ready::Yes, Ready::Unknown]);
        assert_eq!(l.ready(103 * sec), [Ready::No; 2], "silence: the game closed");
        take(&mut l, "play\t1\t1\ttool=70000 cost=1 emblems=12 slot=290 handle=b00003e8", 103 * sec);
        assert_eq!((l.number("tool="), l.number("cost="), l.number("emblems=")), (Some(70000), Some(1), Some(12)));
        take(&mut l, "play\t1\t?\ttool=? cost=? emblems=?", 103 * sec);
        assert_eq!(l.number("emblems="), None);
        take(&mut l, "play\t1\t1\ttool=71200", 103 * sec);
        assert_eq!(l.r2_profile(104 * sec), Some(71));
        assert_eq!(l.r2_profile(105 * sec), None);
        for id in [73000, 73100, 73200, 73300] {
            take(&mut l, &format!("play\t1\t1\ttool={id}"), 103 * sec);
            assert_eq!(l.r2_profile(104 * sec), Some(73));
        }
        take(&mut l, "play\t1\t1\ttool=76300", 104 * sec);
        assert_eq!(l.r2_profile(104 * sec), Some(76));
        for id in [79000, 79100, 79200] {
            take(&mut l, &format!("play\t1\t1\ttool={id}"), 103 * sec);
            assert_eq!(l.r2_profile(104 * sec), Some(79));
        }
        take(&mut l, "idle\t0\t0\t", 104 * sec);
        assert_eq!(l.r2_profile(104 * sec), None);
        assert_eq!(l.ready(104 * sec), [Ready::No; 2]);
        take(&mut l, "off\t?\t?\t", 105 * sec);
        assert_eq!(l.ready(200 * sec), [Ready::Unknown; 2], "an unknown build is not a closed game");
        for bad in ["", "play", "play\t1", "\t\t\t", "x\t1\t1"] {
            take(&mut l, bad, 300 * sec);
            assert!(!l.ready(300 * sec).contains(&Ready::No), "{bad:?}");
        }
    }

    #[test]
    fn hat_and_buttons() {
        assert_eq!(button_names(8), Vec::<&str>::new()); // neutral hat, nothing pressed
        assert_eq!(button_names(0), vec!["up"]);
        assert_eq!(button_names(1), vec!["up", "right"]);
        assert_eq!(button_names(5), vec!["down", "left"]);
        assert_eq!(button_names(7), vec!["left", "up"]);
        assert_eq!(button_names(8 | 0x40), vec!["circle"]);
        assert_eq!(button_names(8 | 0x100 | 0x800), vec!["l1", "r2"]);
    }
}
