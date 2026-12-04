// SPDX-License-Identifier: GPL-3.0-or-later

//! Companion process: receives sound events from the in-game DLL over loopback UDP,
//! plays haptics, keeps the pad out of rumble mode, and records button edges.
//! It lives outside the game because Steam hides the controller inside it.
//! What each event does is data (companion.cfg), see config.rs.

use crate::config::{Config, Effect, SampleMode, Trigger, PATTERNS};
use crate::playtrace::PlaybackTrace;
use crate::quickitems::{self, QuickItemCues};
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
    trace: Option<PlaybackTrace>,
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
    rules: RuleHistory,
    playing: Playing,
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

#[derive(Default)]
struct Playing {
    pattern: u32,
    priority: i32,
    started_at: i64,
    ends_at: i64,
}

impl Playing {
    fn blocks(&self, pattern: u32, priority: i32, now: i64) -> bool {
        if pattern == 0 || priority >= self.priority || now >= self.ends_at {
            return false;
        }
        // After 200 ms the unscaled landing envelope is below 3.4% of full scale.
        // Allow a real footstep at its own time rather than losing it to that quiet tail.
        !(self.pattern == audio::P_LAND && matches!(pattern, audio::P_STEP | audio::P_STEP_L | audio::P_STEP_R)
            && ms(now - self.started_at) >= 200.0)
    }
}

#[derive(Clone, Copy)]
enum FootstepSide {
    Legacy,
    Left,
    Right,
    Unknown,
}

impl FootstepSide {
    fn from_packet(value: Option<&str>) -> Self {
        match value {
            Some("L") => Self::Left,
            Some("R") => Self::Right,
            Some("?") => Self::Unknown,
            _ => Self::Legacy,
        }
    }

    fn annotation(self) -> &'static str {
        match self {
            Self::Left => "\tfoot=L",
            Self::Right => "\tfoot=R",
            Self::Unknown => "\tfoot=?",
            Self::Legacy => "",
        }
    }

    fn pattern(self, previous_left: &mut bool) -> u32 {
        let left = match self {
            Self::Left => true,
            Self::Right => false,
            Self::Unknown => return audio::P_STEP,
            Self::Legacy => !*previous_left,
        };
        *previous_left = left;
        if left { audio::P_STEP_L } else { audio::P_STEP_R }
    }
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

struct KunaiShot {
    at: f64,
    charged: bool,
    launch_cues: u8,
}

const PHANTOM_KUNAI: i32 = 70300;
const BUTTERFLY_CHASE_MS: std::ops::RangeInclusive<f64> = 360.0..=930.0;
const KUNAI_CHARGE_CUES: u8 = 5;

#[derive(Default)]
struct ShurikenCues {
    cast: Option<ShurikenCast>,
    tap_at: Option<f64>,
    tap_hits: VecDeque<ShurikenFollowUp>,
    spins: VecDeque<ShurikenFollowUp>,
    kunai: VecDeque<KunaiShot>,
}

impl ShurikenCues {
    fn route(&mut self, name: &str, now: f64, kunai_equipped: bool) -> Option<&'static str> {
        let windup = match name {
            "prosthetic.shuriken.spin.windup" => Some(Shuriken::Spinning),
            "prosthetic.shuriken.kunai.windup" => Some(Shuriken::Kunai),
            "prosthetic.shuriken.sen.windup" => Some(Shuriken::Sen),
            _ => None,
        };
        if let Some(tool) = windup {
            self.cast = Some(ShurikenCast { tool, at: now, tap: false });
            self.spins.retain(|release| now - release.at <= 460.0);
            self.kunai.retain(|shot| now - shot.at <= *BUTTERFLY_CHASE_MS.end());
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
                return self.kunai_launch(now, kunai_equipped);
            }
            "c000004105" => {
                self.release(Shuriken::Sen, now, 500.0..=870.0, false)?;
                return Some("prosthetic.shuriken.sen.release");
            }
            "s000300088" => {
                return Self::follow_up(&mut self.spins, now, 80.0..=460.0);
            }
            "s000304005" => {
                return self.kunai_butterfly(now);
            }
            "z100000103" | "z200000101" => {
                return Self::follow_up(&mut self.tap_hits, now, 0.0..=750.0);
            }
            _ => {}
        }
        None
    }

    fn kunai_launch(&mut self, now: f64, equipped: bool) -> Option<&'static str> {
        self.kunai.retain(|shot| now - shot.at <= *BUTTERFLY_CHASE_MS.end());
        if self.kunai.back().is_some_and(|shot| (0.0..=200.0).contains(&(now - shot.at))) {
            return None;
        }
        let tap = self.release(Shuriken::Kunai, now, 275.0..=870.0, true);
        if tap.is_none() && !equipped {
            return None;
        }
        let charged = tap == Some(false);
        self.kunai.push_back(KunaiShot { at: now, charged, launch_cues: 0 });
        charged.then_some("prosthetic.shuriken.kunai.release")
    }

    fn kunai_butterfly(&mut self, now: f64) -> Option<&'static str> {
        self.kunai.retain(|shot| now - shot.at <= *BUTTERFLY_CHASE_MS.end());
        if let Some(shot) = self.kunai.back_mut().filter(|shot| (0.0..=200.0).contains(&(now - shot.at))) {
            // Recorded taps emit three launch cues; charges emit seven. The burst also covers
            // charges started while moving that never reported the usual windup clip.
            shot.launch_cues = shot.launch_cues.saturating_add(1);
            if !shot.charged && shot.launch_cues >= KUNAI_CHARGE_CUES {
                shot.charged = true;
                return Some("prosthetic.shuriken.kunai.release");
            }
            return None;
        }
        let index = self.kunai.iter().position(|shot| BUTTERFLY_CHASE_MS.contains(&(now - shot.at)))?;
        let shot = self.kunai.remove(index)?;
        Some(if shot.charged {
            "prosthetic.shuriken.kunai.butterflies.charge"
        } else {
            "prosthetic.shuriken.kunai.butterflies"
        })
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

const ALT_LANDING: &str = "movement.land.alternate";
const DUPLICATE_LANDING: &str = "movement.land.duplicate";
const FALL_LANDING: &str = "movement.land.fall";
const CONTACT_LANDING: &str = "movement.land.contact";

#[derive(Default)]
struct EventButtons {
    up: Option<f64>,
    jump: Option<(i64, bool)>, // Cross edge, sprinting when it was pressed
    dodge: bool,
}

#[derive(Default)]
struct JumpCues {
    physics_contact: bool,
    last_press: Option<i64>,
    airborne: Option<(f64, bool)>,
    alternate_landing: Option<f64>,
    landing_sound: Option<f64>,
}

impl JumpCues {
    fn observe_state(&mut self, state: &str) {
        self.physics_contact = Link::number_in(state, "landing=") == Some(1);
        if self.physics_contact {
            self.airborne = None;
        }
    }

    fn blocks_landing_sound(&self, effect: &Effect, name: &str) -> bool {
        self.physics_contact && effect.label == "落地" && name.starts_with("c0000130")
    }

    fn route(&mut self, name: &str, at: f64, buttons: &EventButtons) -> Option<&'static str> {
        let recent = |landing: Option<f64>| landing.is_some_and(|land| (0.0..=250.0).contains(&(at - land)));
        if name == CONTACT_LANDING {
            let alternate = self.alternate_landing.take();
            let sound = self.landing_sound.take();
            return Some(if recent(alternate) || recent(sound) { DUPLICATE_LANDING } else { ALT_LANDING });
        }
        // Older DLLs have no contact signal. Only those sessions infer landing from sound.
        if self.physics_contact {
            return None;
        }
        if name == FALL_LANDING {
            self.airborne = None;
            if recent(self.alternate_landing) || recent(self.landing_sound) {
                return Some(DUPLICATE_LANDING);
            }
            self.alternate_landing = Some(at);
            return Some(ALT_LANDING);
        }
        if name.starts_with("c0000130") {
            self.airborne = None;
            if recent(self.alternate_landing) {
                return Some(DUPLICATE_LANDING);
            }
            self.landing_sound = Some(at);
            return None;
        }
        if let Some((press, sprinting)) = buttons.jump.filter(|(press, _)| self.last_press != Some(*press)) {
            self.last_press = Some(press);
            self.airborne = Some((at, sprinting));
            self.alternate_landing = None;
            return None;
        }
        let (started, sprinting) = self.airborne?;
        let elapsed = at - started;
        if elapsed > 1300.0 {
            self.airborne = None;
            return None;
        }
        // The standing contact cue can also accompany an item animation. Require a takeoff.
        let standing_land = name.starts_with("c0000030") && (600.0..=1300.0).contains(&elapsed);
        let sprint_land = sprinting && name == "c000006502" && !buttons.dodge && (650.0..=1200.0).contains(&elapsed);
        if standing_land || sprint_land {
            self.airborne = None;
            self.alternate_landing = Some(at);
            return Some(ALT_LANDING);
        }
        None
    }
}

#[derive(Default)]
struct SoundCues {
    enemy_clash_at: Option<f64>,
    axe: Option<PendingAxe>,
    whistle_tap: Option<(Whistle, f64)>,
    whistle_echoes: VecDeque<(Whistle, f64)>,
    items: QuickItemCues,
    firecrackers: VecDeque<PendingFirecracker>,
    umbrella_at: Option<f64>,
    spear: Option<(SpearMove, f64)>,
    raven: Option<(RavenCue, f64)>,
    shuriken: ShurikenCues,
    jump: JumpCues,
}

impl SoundCues {
    fn route_event<'a>(&mut self, name: &'a str, at: f64, buttons: EventButtons, kunai_equipped: bool) -> &'a str {
        if let Some(generic) = quickitems::generic_cue(name) {
            return if self.items.blocks_generic(at, buttons.up) { quickitems::GENERIC_BLOCKED } else { generic };
        }
        if let Some(landing) = self.jump.route(name, at, &buttons) {
            return landing;
        }
        self.route_sound(name, at, kunai_equipped)
    }

    #[cfg(test)]
    fn route<'a>(&mut self, name: &'a str, at: f64) -> &'a str {
        self.route_sound(name, at, false)
    }

    fn route_sound<'a>(&mut self, name: &'a str, now_ms: f64, kunai_equipped: bool) -> &'a str {
        if let Some(effect) = self.items.route(name, now_ms) {
            return effect;
        }
        if let Some(cast) = PendingFirecracker::from_cast(name, now_ms) {
            self.firecrackers.retain(|pending| now_ms - pending.at <= pending.latest_ms);
            self.firecrackers.push_back(cast);
            return name;
        }
        if let Some(effect) = self.shuriken.route(name, now_ms, kunai_equipped) {
            return effect;
        }
        match name {
            "z199999980" => self.enemy_clash_at = Some(now_ms),
            "z999999980" => self.enemy_clash_at = None,
            "s000030202" if self.enemy_clash_at.is_some_and(|t| (0.0..=100.0).contains(&(now_ms - t))) => {
                return "combat.enemy_deflect";
            }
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
            "c228004001" => self.shuriken.confirm_tap_launch(now_ms),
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
        Self::number_in(&self.text, key)
    }

    fn number_in(state: &str, key: &str) -> Option<i32> {
        state.split(' ').find_map(|w| w.strip_prefix(key)).and_then(|v| v.parse().ok())
    }

    fn active_tool(&self, now: i64) -> Option<i32> {
        if self.at == 0 || ms(now - self.at) >= LINK_LOST_MS || !self.text.starts_with("play ") {
            return None;
        }
        self.number("tool=")
    }

    fn r2_profile(&self, now: i64) -> Option<i32> {
        match self.active_tool(now)? {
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

struct ButtonHistory {
    previous: u32,
    pressed: HashMap<&'static str, i64>,
    observed: bool,
    /// The last Cross edge made while Circle was already held, and when that hold began.
    sprint_jump: Option<(i64, i64)>,
}

impl Default for ButtonHistory {
    fn default() -> Self {
        Self { previous: 8, pressed: HashMap::new(), observed: false, sprint_jump: None }
    }
}

impl ButtonHistory {
    fn update(&mut self, buttons: u32, at: i64) -> bool {
        let (now, was) = (button_names(buttons), button_names(self.previous));
        for name in now.iter().filter(|name| !was.contains(name)) {
            self.pressed.insert(name, at);
        }
        if now.contains(&"cross") && !was.contains(&"cross") {
            self.sprint_jump = self.pressed.get("circle").filter(|_| was.contains(&"circle"))
                .map(|circle| (at, *circle));
        }
        self.previous = buttons;
        self.observed = true;
        now.contains(&"up") && !was.contains(&"up")
    }

    fn sprint_jump_at(&self, at: i64, to_ms: impl Fn(i64) -> f64) -> bool {
        self.sprint_jump.is_some_and(|(cross, circle)| {
            to_ms(cross - circle) >= 400.0 && (0.0..=500.0).contains(&to_ms(at - cross))
        })
    }

    fn for_event(&self, name: &str, at: i64, to_ms: impl Fn(i64) -> f64) -> EventButtons {
        if quickitems::generic_cue(name).is_some() {
            return EventButtons { up: self.pressed.get("up").copied().map(to_ms), ..EventButtons::default() };
        }
        if !matches!(name, "c000006502" | "c000006503") {
            return EventButtons::default();
        }
        let circle = self.pressed.get("circle").filter(|press| (0.0..=400.0).contains(&to_ms(at - **press)));
        let sprinting = self.sprint_jump_at(at, &to_ms);
        let jump = self.pressed.get("cross").copied().filter(|cross| {
            (0.0..=550.0).contains(&to_ms(at - cross)) && (name != "c000006503" || sprinting)
                && !circle.is_some_and(|press| *press >= *cross)
        }).map(|cross| (cross, sprinting));
        EventButtons { jump, dodge: circle.is_some(), ..EventButtons::default() }
    }
}

#[derive(Default)]
struct RuleHistory {
    fired: HashMap<String, i64>,
    heard: HashMap<String, i64>,
    buttons: ButtonHistory,
    generic_item_feedback: Option<i64>,
    deathblow: LongDeathblow,
    deathblow_action: DeathblowAction,
    puppeteer_at: Option<f64>,
    sword_swing_at: Option<f64>,
    contact: PlayerContact,
    emblems: Option<i32>,
}

#[derive(Default)]
struct PlayerContact {
    last_report: Option<f64>,
    pending: VecDeque<f64>,
}

impl PlayerContact {
    const MATCH_MS: f64 = 120.0;

    fn observe(&mut self, name: &str, at: f64) -> bool {
        if self.last_report.is_some_and(|last| at < last) {
            return false;
        }
        match name {
            "off" => *self = Self::default(),
            "reset" | "ready" | "edge" => {
                self.last_report = Some(at);
                self.pending.retain(|edge| at - edge <= Self::MATCH_MS && name != "reset");
                if name == "edge" && self.pending.back() != Some(&at) {
                    self.pending.push_back(at);
                }
            }
            _ => return false,
        }
        true
    }

    fn claim(&mut self, at: f64) -> Option<bool> {
        self.last_report.filter(|last| (-10.0..=500.0).contains(&(at - last)))?;
        self.pending.retain(|edge| at - edge <= Self::MATCH_MS);
        Some(self.pending.iter().position(|edge| (-10.0..=Self::MATCH_MS).contains(&(at - edge)))
            .and_then(|i| self.pending.remove(i)).is_some())
    }
}

const DEATHBLOW_START: &str = "c999999991";
const DEATHBLOW_STAB: &str = "s000229500";
const DEATHBLOW_RIP: &str = "s000220500";
const DEATHBLOW_END: &str = "s000300051";
const NORMAL_DEATHBLOW_MS: f64 = 2600.0;
// Bystander contacts continued through 64.7 seconds in the latest playtest.
const PUPPETEER_CONTACT_WINDOW_MS: f64 = 75_000.0;

const BACKSTAB_CLIP: i32 = 200510200;
const PLUNGE_CLIP: i32 = 200510310;
const DEATHBLOW_DUPLICATE: &str = "combat.deathblow.duplicate";

#[derive(Default, PartialEq, PartialOrd)]
enum DeathblowPhase {
    #[default]
    Started,
    Cutting,
    Stabbed,
    Blade,
    Withdrawn,
}

#[derive(Default)]
struct DeathblowAction {
    clip: i32,
    phase: DeathblowPhase,
    finished: bool,
    follow_up: bool,
    confirmed: bool,
    ninjutsu_tracking: bool,
}

impl DeathblowAction {
    fn observe(&mut self, clip: i32) -> bool {
        if self.clip == clip {
            return false;
        }
        let ended = self.clip != 0 && clip == 0;
        *self = Self { clip, ..Self::default() };
        ended
    }

    fn route<'a>(&mut self, name: &'a str) -> Option<&'a str> {
        use DeathblowPhase::*;
        self.confirmed = false;
        if self.ninjutsu_tracking && self.clip == 200510220 && name == "c000004181" && !self.finished {
            self.finished = true;
            return Some("combat.puppeteer");
        }
        if self.follow_up || !matches!(self.clip, 200510000 | BACKSTAB_CLIP | PLUNGE_CLIP | 200512500) {
            return None;
        }
        let plunge = self.clip == PLUNGE_CLIP;
        let routed = match name {
            "c999999990" => {
                self.follow_up = true;
                return None;
            }
            "c000004310" if plunge && self.phase == Started => {
                self.phase = Cutting;
                name
            }
            DEATHBLOW_STAB | DEATHBLOW_RIP if plunge && self.phase == Cutting => {
                self.phase = Stabbed;
                "combat.plunge.impact"
            }
            DEATHBLOW_STAB if !plunge && self.phase == Started => {
                self.phase = Stabbed;
                DEATHBLOW_STAB
            }
            "c000004172" if self.phase == Stabbed && self.clip == BACKSTAB_CLIP => {
                self.phase = Withdrawn;
                DEATHBLOW_RIP
            }
            "c000004172" if self.phase == Stabbed && plunge => {
                self.phase = Blade;
                name
            }
            DEATHBLOW_RIP if self.phase == Blade || (!plunge && self.phase == Stabbed) => {
                self.phase = Withdrawn;
                DEATHBLOW_RIP
            }
            DEATHBLOW_END if self.phase >= Stabbed && !self.finished => {
                self.finished = true;
                DEATHBLOW_END
            }
            DEATHBLOW_STAB | DEATHBLOW_RIP | DEATHBLOW_END => DEATHBLOW_DUPLICATE,
            "c000004172" => name,
            _ => return None,
        };
        self.confirmed = matches!(routed, DEATHBLOW_STAB | DEATHBLOW_RIP | DEATHBLOW_END);
        Some(routed)
    }
}

// Some long animations play the same blade-out sound twice, each with its own
// preceding blade motion. Other actions also use that sound by itself.
#[derive(Default)]
struct LongDeathblow {
    start: Option<f64>,
    special: bool,
    blade: Option<f64>,
    plunge: Plunge,
    rear_stab: bool,
    early_rip: bool,
    ninjutsu_start: Option<f64>,
    ninjutsu_spend: Option<(f64, &'static str)>,
    puppet_cast: Option<f64>,
}

#[derive(Default, PartialEq)]
enum Plunge {
    #[default]
    None,
    Falling,
    Cutting,
    Landed,
}

impl LongDeathblow {
    fn route<'a>(&mut self, name: &'a str, at: f64) -> (&'a str, bool) {
        if name == DEATHBLOW_START {
            *self = Self { start: Some(at), ..Self::default() };
            return (name, false);
        }
        let Some(start) = self.start else { return (name, false) };
        let elapsed = at - start;
        if elapsed > 4600.0 {
            *self = Self::default();
            return (name, false);
        }
        match name {
            "s000229500" if (850.0..=930.0).contains(&elapsed) => self.rear_stab = true,
            // The follow-up has its own confirmation sounds. Its initial stab can use
            // either timing, so the ordinary rear-withdrawal gate does not apply here.
            "c999999990" if (850.0..=1800.0).contains(&elapsed) => {
                self.ninjutsu_start = Some(at);
                if let Some(effect) = self.ninjutsu_preview() {
                    return (effect, false);
                }
            }
            "combat.ninjutsu.check" => {
                if let Some(effect) = self.ninjutsu_preview() {
                    return (effect, false);
                }
            }
            "s000300102" if self.ninjutsu_start.is_some_and(|t| (0.0..=100.0).contains(&(at - t))) => self.puppet_cast = Some(at),
            "c000004181" if self.puppet_cast.is_some_and(|t| (550.0..=850.0).contains(&(at - t))) => {
                self.puppet_cast = None;
                self.ninjutsu_start = None;
                return ("combat.puppeteer", false);
            }
            "c000004172" if self.rear_stab && self.ninjutsu_start.is_none() && self.puppet_cast.is_none()
                && !self.early_rip && (1430.0..=1560.0).contains(&elapsed) => {
                self.early_rip = true;
                return (DEATHBLOW_RIP, false);
            }
            DEATHBLOW_RIP if self.early_rip && (1430.0..=NORMAL_DEATHBLOW_MS).contains(&elapsed) => {
                return ("combat.deathblow.rip_duplicate", false);
            }
            "s000310262" if (0.0..=NORMAL_DEATHBLOW_MS).contains(&elapsed) => self.special = true,
            "c000006001" if (300.0..=680.0).contains(&elapsed) => self.plunge = Plunge::Falling,
            "c000004310" if self.plunge == Plunge::Falling && (850.0..=1250.0).contains(&elapsed) => self.plunge = Plunge::Cutting,
            // Plunging contact can use either blade sound. The preceding motion distinguishes
            // it from a standing stab and from the later withdrawal.
            "s000229500" | DEATHBLOW_RIP if matches!(self.plunge, Plunge::Cutting | Plunge::Landed) && (1200.0..=1600.0).contains(&elapsed) => {
                self.plunge = Plunge::Landed;
                return ("combat.plunge.impact", false);
            }
            "c000004172" if self.plunge == Plunge::Landed && (2450.0..=3050.0).contains(&elapsed) => self.blade = Some(at),
            "c000004172" | "c000004174" if self.special && elapsed >= 0.0 => self.blade = Some(at),
            DEATHBLOW_RIP => {
                let blade = self.blade.take();
                let late_rip = elapsed > NORMAL_DEATHBLOW_MS && blade.is_some_and(|t| (0.0..=220.0).contains(&(at - t)));
                return (name, late_rip);
            }
            _ => {}
        }
        (name, false)
    }

    fn ninjutsu_preview(&mut self) -> Option<&'static str> {
        let start = self.ninjutsu_start?;
        let (spent, effect) = self.ninjutsu_spend?;
        if !(-300.0..=500.0).contains(&(spent - start)) {
            return None;
        }
        self.ninjutsu_start = None;
        self.ninjutsu_spend = None;
        self.puppet_cast = None;
        Some(effect)
    }
}

impl RuleHistory {
    fn leave_world(&mut self) {
        self.deathblow = LongDeathblow::default();
        self.deathblow_action = DeathblowAction::default();
        self.puppeteer_at = None;
        self.sword_swing_at = None;
        self.contact = PlayerContact::default();
        self.emblems = None;
        self.heard.remove(DEATHBLOW_START);
        self.generic_item_feedback = None;
    }

    fn observe_combat_state(&mut self, state: &str, at: f64) -> Option<&'static str> {
        let clip = Link::number_in(state, "db=").unwrap_or(0);
        let changed = self.deathblow_action.clip != clip;
        if self.deathblow_action.observe(clip) {
            self.deathblow = LongDeathblow::default();
            self.heard.remove(DEATHBLOW_START);
        }
        self.deathblow_action.ninjutsu_tracking = Link::number_in(state, "db_ninjutsu=") == Some(1);
        if !self.deathblow_action.ninjutsu_tracking {
            return self.observe_emblems(Link::number_in(state, "emblems="), at).then_some("combat.ninjutsu.check");
        }
        match (changed, clip) {
            (true, 200510210) => Some("combat.bloodsmoke"),
            (true, 200510230) => Some("combat.bestowal"),
            _ => None,
        }
    }

    fn observe_emblems(&mut self, current: Option<i32>, at: f64) -> bool {
        let previous = std::mem::replace(&mut self.emblems, current);
        let effect = match previous.zip(current).map(|(before, after)| before.saturating_sub(after)) {
            Some(6) => "combat.bloodsmoke",
            Some(7) => "combat.bestowal",
            _ => return false,
        };
        self.deathblow.ninjutsu_spend = Some((at, effect));
        true
    }

    fn combat_event<'a>(&mut self, name: &'a str, at: i64, to_ms: impl Fn(i64) -> f64) -> (&'a str, bool) {
        let now = to_ms(at);
        let scoped = self.deathblow_action.route(name);
        let (legacy, late_rip) = self.deathblow.route(name, now);
        let legacy = if self.deathblow_action.ninjutsu_tracking
            && matches!(legacy, "combat.bloodsmoke" | "combat.bestowal" | "combat.puppeteer")
        {
            name
        } else {
            legacy
        };
        let (name, late_rip) = scoped.map_or((legacy, late_rip), |routed| (routed, false));
        if name == "combat.puppeteer" {
            self.puppeteer_at = Some(now);
        }
        if name.starts_with("c0000042") || name.starts_with("c0000043") {
            self.sword_swing_at = Some(now);
        }
        // Outside Puppeteer fights, leave the established combat and prosthetic routes intact.
        if matches!(name, "z100000103" | "z200000101" | "combat.enemy_deflect")
            && self.puppeteer_at.is_some_and(|t| (0.0..=PUPPETEER_CONTACT_WINDOW_MS).contains(&(now - t)))
        {
            if let Some(player_contact) = self.contact.claim(now) {
                return (if player_contact { name } else { "combat.unattributed_contact" }, false);
            }
            if !self.buttons.observed {
                return (name, late_rip);
            }
            let swing = self.sword_swing_at.is_some_and(|t| (0.0..=400.0).contains(&(now - t)));
            let pressed = |button, window: std::ops::RangeInclusive<f64>| self.buttons.pressed.get(button)
                .is_some_and(|t| window.contains(&to_ms(at - t)));
            if !swing && self.buttons.previous & 0x0a00 == 0
                && !pressed("r1", 150.0..=850.0) && !pressed("r2", 0.0..=1400.0)
            {
                return ("combat.unattributed_contact", false);
            }
        }
        (name, late_rip)
    }

    fn record_fire(&mut self, effect: &Effect, at: i64) {
        self.fired.insert(effect.label.clone(), at);
        if effect.label == GENERIC_ITEM_LABEL && effect.pattern != 0 && effect.strength > 0.0 {
            self.generic_item_feedback = Some(at);
        }
    }

    fn generic_item_already_fired(&self, at: i64, to_ms: impl Fn(i64) -> f64) -> bool {
        let Some(press) = self.buttons.pressed.get("up") else { return false };
        // A raw release can still match a legacy effect when the action marker was absent.
        // Keep one feedback for this press if its generic cue already played.
        (0.0..=quickitems::REPORT_MS).contains(&to_ms(at - press))
            && self.generic_item_feedback.is_some_and(|fired| (*press..=at).contains(&fired))
    }

    fn matches_event(&self, effect: &Effect, name: &str, at: i64, to_ms: impl Fn(i64) -> f64) -> bool {
        if matches!((name, effect.label.as_str()), ("s000300042", "喝葫芦") | ("s000300043", "药丸") | ("s000310061", "月影糖"))
            && self.generic_item_already_fired(at, &to_ms)
        {
            return false;
        }
        effect.matches(name)
            || (name == ALT_LANDING && effect.label == "落地" && effect.matches("c000013030"))
            || (name == "c000006503" && effect.label == "跳跃" && effect.matches("c000006502")
                && self.buttons.sprint_jump_at(at, to_ms))
    }

    /// The reason a matching rule is ineligible, before playback priority is considered.
    fn blocked(&self, effect: &Effect, now: i64, to_ms: impl Fn(i64) -> f64, input: bool, late_rip: bool) -> Option<&'static str> {
        if !effect.enabled {
            return Some("disabled");
        }
        if !effect.needs_button.is_empty() {
            if !input {
                return Some("insufficient-input");
            }
            let recent = self.buttons.pressed.get(effect.needs_button.as_str())
                .is_some_and(|at| (0.0..=effect.button_ms).contains(&to_ms(now - at)));
            if !recent {
                return Some("no-recent-press");
            }
        }
        if self.fired.get(&effect.label).is_some_and(|at| to_ms(now - at) < effect.min_gap_ms) {
            return Some("cooldown");
        }
        if !effect.after.is_empty() {
            let recent = self.heard.get(&effect.after).is_some_and(|at| to_ms(now - at) <= effect.after_ms);
            // Preserve the old rip slider, presets and explicit custom timing windows.
            let default_deathblow = effect.after == DEATHBLOW_START && effect.after_ms == NORMAL_DEATHBLOW_MS;
            let extended = default_deathblow && ((late_rip && effect.label == "忍杀·拔刀")
                || (self.deathblow_action.confirmed && matches!(effect.label.as_str(), "忍杀·刺入" | "忍杀·拔刀" | "忍杀·终结")));
            if !recent && !extended {
                return Some("missing-prerequisite");
            }
        }
        if effect.quiet(&self.heard, now, to_ms) {
            return Some("quiet-window");
        }
        None
    }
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
            match audio::Stream::open_traced(audio::Mode::SharedRawLow, self.trace.as_ref().map(PlaybackTrace::audio)) {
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
        if !t.after.is_empty() && !self.rules.heard.get(&t.after).map_or(false, |h| ms(now - h) <= t.after_ms) {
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

    fn fire(&mut self, i: usize, at: i64, trace_id: u32, foot: FootstepSide) {
        let e = self.cfg.effects[i].clone();
        self.rules.record_fire(&e, at);
        if self.console {
            println!("  {}", e.label);
        }
        if e.pattern == 0 {
            if let Some(trace) = &mut self.trace {
                trace.dispatch(trace_id, "log-only", e.pattern);
            }
            return;
        }
        self.fired_count += 1;
        self.recent.push_back((self.fired_count, qpc(), e.label.clone()));
        if self.recent.len() > 40 {
            self.recent.pop_front();
        }
        if e.strength <= 0.0 {
            if let Some(trace) = &mut self.trace {
                trace.dispatch(trace_id, "zero-gain", e.pattern);
            }
            return;
        }
        self.play(e.pattern, e.strength, e.alternate, e.priority, trace_id, foot);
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

    fn play(&mut self, pattern: u32, strength: f32, alternate: bool, priority: i32, trace_id: u32, foot: FootstepSide) {
        let gain = strength * self.cfg.master as f32;
        if gain <= 0.0 {
            if let Some(trace) = &mut self.trace {
                trace.dispatch(trace_id, "zero-gain", pattern);
            }
            return;
        }
        // Queue the audio first: the pulse only reaches the actuators ~100 ms later, so there
        // is time to take the pad out of rumble mode afterwards. Rumble mode mutes audio haptics.
        let pat = if alternate && pattern == audio::P_STEP { foot.pattern(&mut self.foot_left) } else { pattern };
        if let Some(trace) = &mut self.trace {
            trace.dispatch(trace_id, if self.stream.is_some() { "dispatched" } else { "no-stream" }, pat);
        }
        if let Some(s) = &self.stream {
            s.trigger_traced_gain(pat, gain, trace_id);
        }
        if pat != audio::P_DIVINE_GUST {
            let started_at = qpc();
            self.playing = Playing {
                pattern: pat,
                priority,
                started_at,
                ends_at: started_at + (audio::duration_ms(pat) / 1000.0 * qpf()) as i64,
            };
        }
        if matches!(pattern, audio::P_PUPPETEER | audio::P_BLOODSMOKE | audio::P_BESTOWAL) {
            self.hold_until = self.playing.ends_at;
        } else if (audio::P_DB_STAB..=audio::P_DB_END).contains(&pattern) {
            self.hold_until = qpc() + (0.7 * qpf()) as i64;
        }
        if let Some(p) = &self.pad {
            let _ = p.write_flags(0x00);
            self.last_neutral = qpc();
        }
    }

    /// Returns the label of the effect that fired, if any.
    fn on_event(&mut self, raw: &str, at: i64, source_at: i64, foot: FootstepSide) -> Option<String> {
        let now = qpc();
        let buttons = self.rules.buttons.for_event(raw, at, ms);
        let kunai_equipped = self.link.active_tool(now) == Some(PHANTOM_KUNAI);
        let at_ms = ms(at);
        let routed = self.sound_cues.route_event(raw, at_ms, buttons, kunai_equipped);
        if matches!(routed, quickitems::GENERIC_BLOCKED | quickitems::RELEASE_IGNORED | DUPLICATE_LANDING) {
            if let Some(trace) = &mut self.trace {
                trace.event(source_at, at, raw, routed, "", "route-suppressed");
            }
            return None;
        }
        if raw == "s000303020" && routed == "prosthetic.mist_raven" {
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
            if let Some(trace) = &mut self.trace {
                trace.event(source_at, at, raw, routed, "", "deferred");
            }
            return None;
        }
        let (name, late_rip) = self.rules.combat_event(routed, at, ms);
        let mut rejected = None;
        let hit = self.cfg.effects.iter().position(|e| {
            if !self.rules.matches_event(e, name, at, ms) {
                return false;
            }
            let blocked = if self.sound_cues.jump.blocks_landing_sound(e, name) {
                Some("landing-sound-suppressed")
            } else if self.playing.blocks(e.pattern, e.priority, now) {
                Some("priority")
            } else {
                self.rules.blocked(e, at, ms, true, late_rip)
            };
            if let Some(reason) = blocked {
                rejected.get_or_insert((e.label.as_str(), reason));
            }
            blocked.is_none()
        });
        let trace_id = self.trace.as_mut().map_or(0, |trace| {
            let (effect, decision) = hit.map(|i| (self.cfg.effects[i].label.as_str(), "selected"))
                .or(rejected).unwrap_or(("", "no-rule"));
            trace.event(source_at, at, raw, name, effect, decision)
        });
        if self.cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name) || self.cfg.triggers.iter().any(|t| t.after == name) {
            self.rules.heard.insert(name.to_string(), at);
        }
        for t in self.cfg.triggers.clone() {
            if t.enabled && !t.event.is_empty() && t.event == name {
                self.kick_trigger(&t);
            }
        }
        let i = hit?;
        self.fire(i, at, trace_id, foot);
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

struct GameSound {
    at: i64,
    sent: i64,
    name: String,
    age_ms: f64,
    distance: f64,
    foot: FootstepSide,
}

impl GameSound {
    fn log(&self, out: &mut impl Write, label: &str) {
        let _ = writeln!(out, "{}\tS\t{}\t{:.2}\t{label}\t{:.2}{}", self.at, self.name, self.age_ms, self.distance, self.foot.annotation());
    }

    fn apply(&self, engine: &mut Engine, out: &mut impl Write) {
        self.log(out, &engine.on_event(&self.name, self.at, self.sent, self.foot).unwrap_or_default());
    }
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
    let trace = if std::env::var_os("SDS_PLAYBACK_TRACE").is_some_and(|v| v == "1") {
        let path = opts.log.as_deref().unwrap_or(std::path::Path::new("session.tsv")).with_file_name("playback.tsv");
        match PlaybackTrace::open(&path) {
            Ok(trace) => Some(trace),
            Err(err) => {
                let _ = writeln!(f, "# playback trace unavailable: {err}");
                None
            }
        }
    } else {
        None
    };

    let (tx, rx) = std::sync::mpsc::channel::<(i64, u32)>();
    let trig_ctl = Arc::new(TriggerCtl::new((2.0 * qpf()) as i64)); // re-send resting effects every 2 s
    let mut e = Engine { stream: None, trace, pad: None, console: opts.console, recent: VecDeque::new(), fired_count: 0, buttons: tx, cfg, last_neutral: 0, hold_until: 0, last_spk_route: 0, next_sample: 0, rng: qpc() as u64 | 1, rules: RuleHistory::default(), playing: Playing::default(), foot_left: false, trig: trig_ctl, last_packet: 0, link: Link::default(), r2_profile: None, sound_cues: SoundCues::default(), raven_travel: None };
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
    let (t0, mut got) = (qpc(), 0u64);
    let (mut last_flush, mut last_cfg, mut last_conn) = (qpc(), qpc(), qpc());
    let mut pending_item_sounds: VecDeque<GameSound> = VecDeque::new();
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
                let sent = p.next().and_then(|t| t.parse::<i64>().ok()).unwrap_or(now);
                let first = e.link.text.is_empty();
                let was_playing = e.link.text.starts_with("play ");
                if e.link.take(p, now) {
                    writeln!(f, "{now}\tM\t{}", e.link.text).ok();
                }
                if e.link.at != 0 {
                    e.last_packet = now;
                }
                if e.link.text.starts_with("play ") {
                    e.sound_cues.jump.observe_state(&e.link.text);
                    if let Some(cue) = e.rules.observe_combat_state(&e.link.text, ms(now)) {
                        e.on_event(cue, now, sent, FootstepSide::Legacy);
                    }
                } else {
                    if was_playing {
                        for sound in pending_item_sounds.drain(..) {
                            sound.log(&mut f, "");
                        }
                        e.rules.leave_world();
                    }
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
                    if quickitems::item_start(name).is_some() || matches!(name,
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
                        | "prosthetic.upgrade.activate" | "item.cancel" | FALL_LANDING | CONTACT_LANDING
                    ) {
                        if (0.0..=250.0).contains(&age) {
                            let label = e.on_event(name, now, sent, FootstepSide::Legacy).unwrap_or_default();
                            writeln!(f, "{now}\tA\t{name}\t{age:.2}\t{label}").ok();
                        } else if let Some(trace) = &mut e.trace {
                            trace.event(sent, now, name, name, "", "out-of-date");
                        }
                    }
                }
            } else if kind == Some("C") {
                if let (Some(sent), Some(contact)) = (p.next().and_then(|t| t.parse::<i64>().ok()), p.next()) {
                    if (-10.0..=250.0).contains(&ms(now - sent)) && e.rules.contact.observe(contact, ms(sent)) {
                        writeln!(f, "{sent}\tC\t{contact}").ok();
                    }
                }
            } else if kind == Some("S") {
                let (t, name) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
                let sent: i64 = t.parse().unwrap_or(now);
                e.last_packet = now;
                let sound = GameSound {
                    at: now,
                    sent,
                    name: name.into(),
                    age_ms: ms(now - sent),
                    distance: p.next().unwrap_or("0").parse().unwrap_or(0.0),
                    foot: FootstepSide::from_packet(p.nth(1)),
                };
                let can_get_item_start = e.link.text.starts_with("play ") && ms(now - e.link.at) < LINK_LOST_MS;
                if can_get_item_start && quickitems::generic_cue(name).is_some() {
                    // The animation marker and the sound have independent senders. Give the
                    // marker time to arrive before emitting the otherwise unchanged fallback.
                    pending_item_sounds.push_back(sound);
                } else {
                    sound.apply(&mut e, &mut f);
                }
                got += 1;
                if got == 1 {
                    say(format!("已收到第一个游戏事件：{name}"));
                }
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
                let label = e.on_event(name, now, now, FootstepSide::Legacy).unwrap_or_default();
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
                    let now = qpc();
                    let id = e.trace.as_mut().map_or(0, |trace| trace.event(now, now, "ui.preview", "ui.preview", "", "selected"));
                    e.play(pattern, strength, alternate, 9, id, FootstepSide::Legacy);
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
            e.rules.buttons.update(b, t);
            writeln!(f, "{t}\tBTN\t{b:06X}\t\t\t").ok();
        }
        let now = qpc();
        while pending_item_sounds.front().is_some_and(|sound| ms(now - sound.at) >= quickitems::FALLBACK_GRACE_MS) {
            pending_item_sounds.pop_front().unwrap().apply(&mut e, &mut f);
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
            if let Some(trace) = &mut e.trace {
                trace.flush();
            }
            last_flush = qpc();
        }
    }
    for sound in pending_item_sounds {
        sound.log(&mut f, "");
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
    if let Some(trace) = &mut e.trace {
        drop(e.stream.take());
        trace.flush();
    }
    say(format!("结束，共收到 {got} 个事件"));
    Ok(())
}

/// Offline check: which labels would the recorded log have produced, and when? (no sound, no pad)
pub fn replay() {
    let path = std::env::args().nth(2).expect("log path");
    let text = std::fs::read_to_string(&path).expect("read log");
    let cfg = Config::load();
    replay_log(&text, &cfg, &mut std::io::stdout().lock()).expect("write replay");
}

const GENERIC_ITEM_LABEL: &str = "使用道具";
// The association window for diagnostics only. SoundCues and the rule gates still decide selection.
const ITEM_PRESS_LINK_MS: f64 = 100.0;

struct ReplayItem {
    anchor: f64,
    start: Option<(f64, &'static quickitems::Item)>,
    up: Option<f64>,
    input: bool,
    generic: Vec<String>,
    specific: Vec<String>,
}

impl ReplayItem {
    fn new(anchor: f64, input: bool) -> Self {
        Self { anchor, input, start: None, up: None, generic: vec![], specific: vec![] }
    }

    fn time(&self) -> f64 {
        self.start.map_or(self.anchor, |(at, _)| at)
    }

    fn report(self, out: &mut impl Write) -> std::io::Result<()> {
        if self.start.is_none() && self.generic.is_empty() {
            return Ok(());
        }
        let label = self.start.map_or("unknown", |(_, item)| item.label);
        let up = match self.up {
            Some(t) => format!("{:.3}s", t / 1000.0),
            None if self.input => "no-linked-press".into(),
            None => "insufficient-input".into(),
        };
        let specific = match self.start {
            Some((_, item)) if item.event.is_none() => "empty",
            Some(_) => "no-release-cue",
            None => "unknown-item",
        };
        writeln!(out, "{:.3}\titem\t{label}\tup={up}\tgeneric={}\tspecific={}", self.time() / 1000.0,
            if self.generic.is_empty() { "no-cue".into() } else { self.generic.join(", ") },
            if self.specific.is_empty() { specific.into() } else { self.specific.join(", ") })
    }
}

fn replay_log(text: &str, cfg: &Config, out: &mut impl Write) -> std::io::Result<()> {
    let mut sound_cues = SoundCues::default();
    let mut rules = RuleHistory::default();
    let mut item: Option<ReplayItem> = None;
    let mut found_buttons = false;
    let mut left_play = None;
    let mut in_play = false;
    let mut kunai_equipped = false;
    let qpc_header = text.lines().next().and_then(|line| line.strip_prefix("# companion qpf="))
        .and_then(|line| line.split_once(" qpc="))
        .and_then(|(freq, start)| Some((freq.parse::<f64>().ok()?, start.parse::<i64>().ok()?)))
        .filter(|(freq, _)| freq.is_finite() && *freq > 0.0);
    let to_ms = |ticks: i64| ticks as f64 * 1000.0 / qpc_header.map_or(1_000_000.0, |(freq, _)| freq);
    // The companion records in processing order. A BTN row can carry an older timestamp than
    // the preceding sound because the engine drains the input queue after processing UDP.
    for line in text.lines() {
        if line.starts_with("# controller pad=false") {
            rules.buttons = ButtonHistory::default();
            rules.generic_item_feedback = None;
            if let Some(previous) = item.take() {
                previous.report(out)?;
            }
        }
        let mut fields = line.split('\t');
        let (Some(at), Some(kind), Some(mut raw)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if kind == "START" && line.ends_with(" routed=movement.step.takeoff") {
            raw = "movement.step.takeoff";
        }
        if kind == "M" {
            let was_playing = std::mem::replace(&mut in_play, raw.starts_with("play "));
            kunai_equipped = in_play && Link::number_in(raw, "tool=") == Some(PHANTOM_KUNAI);
            left_play = None;
            if !in_play {
                left_play = qpc_header.and_then(|(_, start)| at.parse::<i64>().ok().map(|at| at.saturating_sub(start)));
                sound_cues = SoundCues::default();
                if was_playing {
                    rules.leave_world();
                }
                if let Some(previous) = item.take() {
                    previous.report(out)?;
                }
                continue;
            }
            sound_cues.jump.observe_state(raw);
            let Some(ticks) = qpc_header.and_then(|(_, start)| at.parse::<i64>().ok().map(|at| at.saturating_sub(start))) else { continue };
            let Some(cue) = rules.observe_combat_state(raw, to_ms(ticks)) else { continue };
            raw = cue;
        }
        let at = match (qpc_header, kind) {
            (None, "START") => at.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| (v * 1000.0).round() as i64),
            (Some((_, start)), "S" | "A" | "BTN" | "C" | "M") => at.parse::<i64>().ok().map(|at| at.saturating_sub(start)),
            _ => None,
        };
        let Some(at) = at else { continue };
        let t = to_ms(at);
        if kind == "C" {
            rules.contact.observe(raw, t);
            continue;
        }
        if item.as_ref().is_some_and(|use_| t - use_.time() > quickitems::REPORT_MS) {
            item.take().unwrap().report(out)?;
        }
        if kind == "BTN" {
            if let Ok(buttons) = u32::from_str_radix(raw, 16) {
                found_buttons = true;
                if rules.buttons.update(buttons, at) {
                    let attach = item.as_ref().is_some_and(|use_| use_.start.is_some() && use_.up.is_none()
                        && (t - use_.anchor).abs() <= ITEM_PRESS_LINK_MS);
                    if !attach {
                        if let Some(previous) = item.replace(ReplayItem::new(t, true)) {
                            previous.report(out)?;
                        }
                    }
                    let use_ = item.as_mut().unwrap();
                    use_.input = true;
                    use_.up = Some(t);
                }
            }
            continue;
        }
        if let Some(started) = quickitems::item_start(raw) {
            let attach = item.as_ref().is_some_and(|use_| use_.start.is_none()
                && use_.up.is_some_and(|up| (t - up).abs() <= ITEM_PRESS_LINK_MS));
            if !attach {
                if let Some(previous) = item.replace(ReplayItem::new(t, rules.buttons.observed)) {
                    previous.report(out)?;
                }
            }
            item.as_mut().unwrap().start = Some((t, started));
        }

        let generic = quickitems::generic_cue(raw).is_some();
        let name = if generic && left_play.is_some_and(|cutoff| at < cutoff) {
            quickitems::GENERIC_BLOCKED
        } else {
            sound_cues.route_event(raw, t, rules.buttons.for_event(raw, at, to_ms), kunai_equipped)
        };
        let (name, late_rip) = rules.combat_event(name, at, to_ms);
        let blocked = |effect: &Effect| rules.blocked(effect, at, to_ms, rules.buttons.observed, late_rip);
        let selected = cfg.effects.iter().find(|e| {
            !matches!(name, quickitems::GENERIC_BLOCKED | quickitems::RELEASE_IGNORED | DUPLICATE_LANDING)
                && !sound_cues.jump.blocks_landing_sound(e, name)
                && rules.matches_event(e, name, at, to_ms) && blocked(e).is_none()
        });
        let recorded = fields.nth(1); // Optional label written by the live companion after the age column.
        let decision = |label: &str, cue: &str| {
            let status = if name == quickitems::GENERIC_BLOCKED {
                "suppressed"
            } else {
                match cfg.effects.iter().find(|e| e.label == label && e.matches(name)) {
                    Some(effect) if !rules.matches_event(effect, name, at, to_ms) => "suppressed",
                    Some(effect) => blocked(effect).unwrap_or_else(|| {
                        if selected.is_some_and(|picked| std::ptr::eq(picked, effect)) { "selected" } else { "shadowed" }
                    }),
                    None => "rule-not-configured",
                }
            };
            let live = match (qpc_header, recorded) {
                (Some(_), Some("")) => " recorded=none".to_string(),
                (Some(_), Some(label)) => format!(" recorded={label}"),
                _ => String::new(),
            };
            format!("{status}@{:.3}s({cue}{live})", t / 1000.0)
        };
        if generic {
            let result = decision(GENERIC_ITEM_LABEL, raw);
            if let Some(use_) = &mut item {
                use_.generic.push(result);
            } else {
                let mut standalone = ReplayItem::new(t, rules.buttons.observed);
                standalone.generic.push(result);
                standalone.report(out)?;
            }
        }
        if let Some(use_) = &mut item {
            if let Some((_, started)) = use_.start.filter(|(_, started)| started.event == Some(name)) {
                use_.specific.push(decision(started.label, name));
            }
        }
        if let Some(e) = selected {
            rules.record_fire(e, at);
            writeln!(out, "{:.1}\t{}", t / 1000.0, e.label)?;
        }
        if cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name) {
            rules.heard.insert(name.into(), at);
        }
    }
    if let Some(previous) = item {
        previous.report(out)?;
    }
    if !found_buttons {
        writeln!(out, "# item replay: insufficient-input (no valid BTN records)")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{button_names, Link, Ready};
    use crate::qpf;

    fn replay_text(log: &str) -> String {
        let mut output = Vec::new();
        super::replay_log(log, &super::Config::parse(crate::config::DEFAULT), &mut output).unwrap();
        String::from_utf8(output).unwrap()
    }

    #[test]
    fn puppeteer_filters_bystander_contacts_without_muting_player_combat() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1100\tS\tcombat.puppeteer\n",
            "2200\tS\tz100000103\n",
            "2500\tS\tz200000101\n",
            "3000\tS\tz199999980\n",
            "3035\tS\ts000030202\n",
            "4000\tS\tz999999980\n",
            "4035\tS\ts000030202\n",
            "4500\tS\tc000004200\n",
            "4600\tS\tz100000103\n",
            "5000\tBTN\t000208\n",
            "5110\tBTN\t000008\n",
            "5500\tS\tz199999980\n",
            "5535\tS\ts000030202\n",
            "62183\tS\tz100000103\n", // first bystander contact in the latest playtest
            "70159\tS\tc000004200\n",
            "70259\tS\tz200000101\n",
            "77100\tS\tz200000101\n",
        );
        let output = replay_text(log);
        for (label, count) in [("砍中", 1), ("被防住", 2), ("被敌人弹开", 1), ("弹刀", 1)] {
            assert_eq!(output.lines().filter(|line| line.ends_with(&format!("\t{label}"))).count(), count, "{output}");
        }
        let no_pad = replay_text(&log.replace("\tBTN\t", "\tNOBTN\t"));
        assert_eq!(no_pad.matches("\t砍中\n").count(), 3);
    }

    #[test]
    fn fresh_player_contact_overrides_input_and_can_only_match_once() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tS\tcombat.puppeteer\n",
            "1100\tBTN\t000208\n",
            "1200\tBTN\t000008\n",
            "1300\tC\treset\n",
            "1400\tS\tz200000101\n", // recent R1, but no contact
            "1450\tC\tedge\n",
            "1470\tS\tz100000103\n",
            "1510\tS\tz200000101\n", // same contact cannot explain both sounds
            "1900\tBTN\t000208\n",
            "1950\tBTN\t000008\n",
            "2200\tS\tz200000101\n", // stale sampler, original input fallback
        );
        let output = replay_text(log);
        assert_eq!(output.lines().filter(|l| l.ends_with("砍中") || l.ends_with("被防住")).collect::<Vec<_>>(),
            ["0.5\t砍中", "1.2\t被防住"]);
    }

    #[test]
    fn ninjutsu_previews_match_the_cost_on_either_side_of_the_follow_up() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tM\tplay L2=No R2=Yes emblems=20\n",
            "1000\tS\tc999999991\n",
            "2100\tM\tplay L2=No R2=Yes emblems=14\n",
            "2150\tS\tc999999990\n",
            "2185\tS\ts000300102\n",
            "2885\tS\tc000004181\n",
            "5000\tS\tc999999991\n",
            "6100\tS\tc999999990\n",
            "6135\tS\ts000300102\n",
            "6200\tM\tplay L2=No R2=Yes emblems=7\n",
            "6835\tS\tc000004181\n",
            "9500\tM\tplay L2=No R2=Yes emblems=0\n",
        );
        let output = replay_text(log);
        let casts: Vec<_> = output.lines().filter(|line| line.ends_with("·施术")).collect();
        assert_eq!(casts, ["1.1\t血烟术·施术", "5.2\t血刀术·施术"]);
    }

    #[test]
    fn tracked_ninjutsu_uses_the_clip_and_only_fires_once_per_cast() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tM\tplay db=200510200 db_ninjutsu=1 emblems=20\n",
            "1000\tS\tc999999991\n",
            "2000\tM\tplay db=200510200 db_ninjutsu=1 emblems=14\n",
            "2100\tS\tc999999990\n",
            "2200\tM\tplay db=200510210 db_ninjutsu=1 emblems=14\n",
            "2300\tM\tplay db=200510210 db_ninjutsu=1 emblems=15\n",
            "4800\tM\tplay db=0 db_ninjutsu=1 emblems=15\n",
            "5000\tM\tplay db=200510200 db_ninjutsu=1 emblems=15\n",
            "5000\tS\tc999999991\n",
            "6200\tM\tplay db=200510230 db_ninjutsu=1 emblems=15\n",
            "6210\tS\tc999999990\n",
            "6250\tM\tplay db=200510230 db_ninjutsu=1 emblems=8\n",
            "9000\tM\tplay db=0 db_ninjutsu=1 emblems=8\n",
            "9100\tS\tc000004181\n",
            "10000\tM\tplay db=200510220 db_ninjutsu=1 emblems=8\n",
            "10800\tS\tc000004181\n",
            "10900\tS\tc000004181\n",
        );
        let output = replay_text(log);
        let casts: Vec<_> = output.lines().filter(|line| line.ends_with("·施术")).collect();
        assert_eq!(casts, ["1.2\t血烟术·施术", "5.2\t血刀术·施术", "9.8\t傀儡术·施术"]);
    }

    #[test]
    fn rear_deathblow_withdrawal_and_puppeteer_follow_different_cues() {
        let opening = "0\tSTART\tc999999991\n872\tSTART\ts000229500\n";
        let ordinary = replay_text(&format!("{opening}1497\tSTART\tc000004172\n2334\tSTART\ts000220500\n"));
        assert!(ordinary.contains("1.5\t忍杀·拔刀"));
        assert_eq!(ordinary.matches("忍杀·拔刀").count(), 1);
        let cast = "1050\tSTART\tc999999990\n1085\tSTART\ts000300102\n";
        let ending = "1785\tSTART\tc000004181\n1800\tSTART\tc000004181\n2373\tSTART\tc000004180\n2513\tSTART\tc000004180\n3210\tSTART\tc000004172\n";
        let special = replay_text(&format!("{opening}{cast}{ending}"));
        assert!(special.contains("1.8\t傀儡术·施术"));
        assert_eq!(special.matches("傀儡术·施术").count(), 1);
        assert!(!special.contains("忍杀·拔刀"));
        let faster_stab = opening.replace("872", "837");
        assert_eq!(replay_text(&format!("{faster_stab}{cast}{ending}")).matches("傀儡术·施术").count(), 1);
        assert!(!replay_text(&format!("{cast}{ending}")).contains("傀儡术·施术"));
        assert!(!replay_text(&format!("{opening}{ending}")).contains("傀儡术·施术"));
    }

    #[test]
    fn shared_deflect_sound_follows_the_last_contact_and_preserves_the_player_fallback() {
        let log = concat!(
            "100\tSTART\tz199999980\n135\tSTART\ts000030202\n138\tSTART\ts000030202\n",
            "300\tSTART\tz199999980\n310\tSTART\tz999999980\n345\tSTART\ts000030202\n",
            "500\tSTART\tz200000101\n",
            "700\tSTART\tz199999980\n850\tSTART\ts000030202\n",
        );
        let output = replay_text(log);
        let hits: Vec<_> = output.lines().filter_map(|l| l.split_once('\t'))
            .filter(|(_, label)| ["被敌人弹开", "弹刀", "被防住"].contains(label)).map(|(_, label)| label).collect();
        assert_eq!(hits, ["被敌人弹开", "弹刀", "被防住", "弹刀"]);
        let mut cfg = super::Config::parse(crate::config::DEFAULT);
        let enemy = cfg.effects.iter_mut().find(|e| e.label == "被敌人弹开").unwrap();
        assert!(!enemy.speaker);
        enemy.enabled = false;
        let mut out = Vec::new();
        super::replay_log(log, &cfg, &mut out).unwrap();
        let output = String::from_utf8(out).unwrap();
        assert_eq!(output.matches("\t弹刀\n").count(), 2);
        assert!(!output.contains("被敌人弹开"));
    }

    #[test]
    fn plunging_contact_and_withdrawal_each_play_once_on_their_own_sound() {
        let log = concat!(
            "0\tSTART\tc999999991\n490\tSTART\tc000006001\n1116\tSTART\tc000004310\n",
            "1393\tSTART\ts000220500\n1393.4\tSTART\ts000220500\n",
            "2752\tSTART\tc000004172\n2752.2\tSTART\ts000220500\n2752.6\tSTART\ts000220500\n",
        );
        let labels = |s: &str| replay_text(s).lines().filter(|l| l.contains("忍杀·") && !l.contains("起手"))
            .map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(labels(log), ["1.4\t忍杀·落下刺入", "2.8\t忍杀·拔刀"]);
        let alternate = log.replace("1393\tSTART\ts000220500", "1359\tSTART\ts000229500");
        assert_eq!(labels(&alternate), ["1.4\t忍杀·落下刺入", "2.8\t忍杀·拔刀"]);
        assert_eq!(labels(&log.replace("c000006001", "unrelated")), ["1.4\t忍杀·拔刀"]);
        assert_eq!(labels(&log.replace("c000004310", "unrelated")), ["1.4\t忍杀·拔刀"]);
        assert_eq!(labels(&log.replace("c000004172", "unrelated")), ["1.4\t忍杀·落下刺入"]);
        assert!(labels(&log.replace("c999999991", "unrelated")).is_empty());
    }

    #[test]
    fn late_deathblow_rips_follow_each_blade_motion_and_share_the_existing_setting() {
        let log = concat!(
            "0\tSTART\tc999999991\n",
            "680\tSTART\ts000229500\n",
            "775\tSTART\ts000310262\n",
            "1993\tSTART\tc000004172\n",
            "2060\tSTART\ts000220500\n",
            "3500\tSTART\tc000004174\n",
            "3634\tSTART\ts000220500\n",
            "3700\tSTART\ts000220500\n",
            "3820\tSTART\ts000220500\n",
            "4000\tSTART\ts000300051\n",
        );
        let output = replay_text(log);
        let rips: Vec<_> = output.lines().filter(|line| line.ends_with("忍杀·拔刀")).collect();
        assert_eq!(rips, ["2.1\t忍杀·拔刀", "3.6\t忍杀·拔刀"]);
        assert!(!output.contains("忍杀·终结"));
        for (enabled, window, expected) in [(false, 2600.0, 0), (true, 2100.0, 1)] {
            let mut cfg = super::Config::parse(crate::config::DEFAULT);
            let rip = cfg.effects.iter_mut().find(|e| e.label == "忍杀·拔刀").unwrap();
            rip.enabled = enabled;
            rip.after_ms = window;
            let mut out = Vec::new();
            super::replay_log(log, &cfg, &mut out).unwrap();
            assert_eq!(String::from_utf8(out).unwrap().matches("忍杀·拔刀").count(), expected);
        }
    }

    #[test]
    fn a_late_rip_requires_all_three_cues_in_the_same_deathblow() {
        let log = |middle: &str, end: &str| format!(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tM\tplay L2=No R2=Yes\n",
            "1100\tS\tc999999991\n",
            "{}{}",
        ), middle, end);
        let special = "3190\tS\ts000310262\n";
        let blade_rip = "4200\tS\tc000004172\n4270\tS\ts000220500\n";
        assert!(replay_text(&log(special, blade_rip)).contains("3.3\t忍杀·拔刀"));
        for (middle, end) in [
            ("", blade_rip),
            (special, "4270\tS\ts000220500\n"),
            (special, "3920\tS\tc000004172\n4270\tS\ts000220500\n"),
            (special, "5800\tS\tc000004172\n5870\tS\ts000220500\n"),
            (special, "3300\tM\tidle L2=No R2=No\n4200\tS\tc000004172\n4270\tS\ts000220500\n"),
            (special, "3500\tS\tc999999991\n6600\tS\tc000004172\n6670\tS\ts000220500\n"),
        ] {
            assert!(!replay_text(&log(middle, end)).contains("忍杀·拔刀"));
        }
    }

    #[test]
    fn replay_checks_the_up_edge_and_cooldown_for_unidentified_items() {
        let output = replay_text(concat!(
            "# companion qpf=2000 qpc=20000\n",
            "20000\tBTN\t000008\n",
            "20200\tBTN\t000001\n", // diagonal up-right
            "20260\tBTN\t000007\n", // up is still held as the hat goes to up-left
            "20300\tS\tc000008100\t0.10\t使用道具\n",
            "21400\tS\tc000008100\t0.10\t\n", // exactly 600 ms after the press
            "21402\tS\tc000008100\n", // outside the window even though up is held
            "24000\tBTN\t000008\n",
            "24100\tBTN\t000000\n",
            "24120\tS\tc000006506\n",
        ));
        assert!(output.contains("up=0.100s\tgeneric=selected@0.150s(c000008100 recorded=使用道具)"));
        assert!(output.contains("cooldown@0.700s(c000008100 recorded=none)"));
        assert!(output.contains("no-recent-press@0.701s(c000008100)"));
        assert!(output.contains("generic=selected@2.060s(c000006506)"));
    }

    #[test]
    fn replay_uses_the_sprint_takeoff_cue_only_after_a_jump_during_a_circle_hold() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1100\tBTN\t000048\n",
            "1900\tBTN\t000068\n", // Cross after holding Circle for 800 ms
            "2070\tBTN\t000008\n", // may release Circle before the takeoff cue
            "2211\tS\tc000006503\n",
            "3182\tS\tc000006502\n", // the later shared sound marks the sprint landing
            "3600\tS\tc000006503\n", // another sound without a new Cross edge
            "3800\tBTN\t000028\n", // an ordinary jump still uses the shared cue
            "4040\tS\tc000006502\n",
        ));
        let labels: Vec<_> = output.lines().filter(|line| !line.contains("\titem\t")).collect();
        assert_eq!(labels, ["1.2\t跳跃", "2.2\t落地", "3.0\t跳跃"]);
    }

    #[test]
    fn replay_pairs_the_standing_landing_and_keeps_the_original_contact_cue() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1030\tS\tc000003030\n", // also used outside jumps
            "1100\tBTN\t000028\n",
            "1210\tBTN\t000008\n",
            "1347\tS\tc000006502\n",
            "2184\tS\tc000003030\n",
            "2340\tS\tc000013030\n", // duplicate contact on the same jump
            "2800\tS\tc000013030\n", // the original independent landing cue still works
        );
        let mut cfg = super::Config::parse(crate::config::DEFAULT);
        for effect in &mut cfg.effects {
            if effect.label == "跳跃" {
                effect.enabled = false;
            } else if effect.label == "落地" {
                effect.min_gap_ms = 0.0;
            }
        }
        let mut out = Vec::new();
        super::replay_log(log, &cfg, &mut out).unwrap();
        let output = String::from_utf8(out).unwrap();
        assert_eq!(output.lines().collect::<Vec<_>>(), ["1.2\t落地", "1.8\t落地"]);
    }

    #[test]
    fn replay_skips_takeoff_sounds_and_keeps_the_first_step_after_landing() {
        let session = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1100\tS\tmovement.step.takeoff\n",
            "1200\tS\tmovement.step.takeoff\n",
            "2050\tS\tc000013030\n",
            "2260\tS\tc000002030\n",
        );
        let game_log = concat!(
            "100\tSTART\tc000002030\t\t\t\t\t\t\tres=0 tid=1 ev=1 routed=movement.step.takeoff\n",
            "200\tSTART\tc000002030\t\t\t\t\t\t\tres=0 tid=1 ev=1 routed=movement.step.takeoff\n",
            "1050\tSTART\tc000013030\n",
            "1260\tSTART\tc000002030\n",
        );
        for log in [session, game_log] {
            let output = replay_text(log);
            let effects: Vec<_> = output.lines().filter(|line| !line.starts_with('#')).collect();
            assert_eq!(effects, ["1.1\t落地", "1.3\t脚步"]);
        }
    }

    #[test]
    fn confirmed_footsteps_route_to_the_same_grip_even_when_a_step_was_missed() {
        use super::{audio, FootstepSide};
        let mut previous_left = true;
        for (field, pattern) in [
            (Some("R"), audio::P_STEP_R),
            (Some("R"), audio::P_STEP_R),
            (Some("?"), audio::P_STEP),
            (Some("L"), audio::P_STEP_L),
            (None, audio::P_STEP_R),
            (None, audio::P_STEP_L),
        ] {
            assert_eq!(FootstepSide::from_packet(field).pattern(&mut previous_left), pattern);
        }
    }

    #[test]
    fn a_footstep_can_cut_only_the_quiet_tail_of_a_landing() {
        let ticks = |millis| (millis * crate::qpf() / 1000.0) as i64;
        let landing = super::Playing {
            pattern: crate::audio::P_LAND,
            priority: 1,
            started_at: ticks(1000.0),
            ends_at: ticks(1241.0),
        };
        let step = crate::audio::P_STEP;
        assert!(landing.blocks(step, 0, ticks(1199.0)));
        assert!(!landing.blocks(step, 0, ticks(1201.0)));
        for first_step in [1235.24, 1239.31, 1240.93, 1237.06] {
            assert!(!landing.blocks(step, 0, ticks(first_step)));
        }
        assert!(landing.blocks(crate::audio::P_TAP1, 0, ticks(1239.0)));
        let hit = super::Playing { pattern: crate::audio::P_HIT, ..landing };
        assert!(hit.blocks(step, 0, ticks(1239.0)));
        assert!(!hit.blocks(step, 0, ticks(1242.0)));
    }

    #[test]
    fn old_flame_hit_settings_do_not_add_a_second_pulse() {
        let legacy_cfg = format!("{}\n[effect:吹火筒·命中]\nevent = s000007900, s000003013\nafter = prosthetic.flame_vent\npattern = flame_hit\nenabled = yes\n", crate::config::DEFAULT);
        let cfg = super::Config::parse(&legacy_cfg);
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1500\tA\tprosthetic.flame_vent\n",
            "1541\tS\ts000007900\n",
            "1543\tS\ts000003013\n",
            "2000\tA\tprosthetic.sacred_flame\n",
            "2072\tS\tc999999994\n",
            "2073\tS\tc101208100\n",
            "2500\tA\tprosthetic.flame_vent\n",
        );
        let mut out = Vec::new();
        super::replay_log(log, &cfg, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().collect::<Vec<_>>(), [
            "0.5\t吹火筒·喷射", "1.0\t琉璃之净火·喷射", "1.5\t吹火筒·喷射",
        ]);
    }

    #[test]
    fn known_deathblow_phases_follow_the_action_instead_of_its_age() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1050\tM\tplay L2=No R2=No db=200510200\n",
            "1100\tS\tc999999991\n",
            "3100\tS\ts000229500\n",
            "3200\tS\ts000229500\n",
            "5300\tS\tc000004172\n",
            "5600\tS\ts000220500\n",
            "5900\tS\ts000300051\n",
            "6200\tM\tplay L2=No R2=No db=0\n",
            "6250\tS\ts000220500\n",
        );
        let output = replay_text(log);
        let stages: Vec<_> = output.lines().filter(|line| line.contains("忍杀·") && !line.ends_with("忍杀·起手")).collect();
        assert_eq!(stages, ["2.1\t忍杀·刺入", "4.3\t忍杀·拔刀", "4.9\t忍杀·终结"]);
    }

    #[test]
    fn known_plunge_uses_its_swing_and_withdrawal_cues_after_a_long_fall() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1050\tM\tplay L2=No R2=No db=200510310\n",
            "1100\tS\tc999999991\n",
            "4000\tS\ts000220500\n",
            "4300\tS\tc000004310\n",
            "4500\tS\ts000220500\n",
            "4501\tS\ts000229500\n",
            "7300\tS\tc000004172\n",
            "7301\tS\ts000220500\n",
            "7302\tS\ts000220500\n",
            "8000\tM\tplay L2=No R2=No db=0\n",
        );
        let output = replay_text(log);
        let stages: Vec<_> = output.lines().filter(|line| line.contains("忍杀·") && !line.ends_with("忍杀·起手")).collect();
        assert_eq!(stages, ["3.5\t忍杀·落下刺入", "6.3\t忍杀·拔刀"]);
    }

    #[test]
    fn replay_uses_passive_landings_with_or_without_sound_and_never_twice() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1400\tA\tmovement.land.fall\n", // silent drop
            "2200\tA\tmovement.land.fall\n",
            "2310\tS\tc000013030\n", // the same impact after its memory event
            "3000\tS\tc000013030\n",
            "3040\tA\tmovement.land.fall\n", // the same impact before its memory event
            "3400\tS\tc000003030\n", // a shared cue with neither a jump nor a memory event
        );
        let mut cfg = super::Config::parse(crate::config::DEFAULT);
        cfg.effects.iter_mut().find(|effect| effect.label == "落地").unwrap().min_gap_ms = 0.0;
        let mut out = Vec::new();
        super::replay_log(log, &cfg, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap().lines().collect::<Vec<_>>(), ["0.4\t落地", "1.2\t落地", "2.0\t落地"]);
    }

    #[test]
    fn replay_keeps_the_contact_sound_at_the_end_of_a_longer_jump() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1400\tBTN\t000028\n",
            "1500\tBTN\t000008\n",
            "1630\tS\tc000006502\n",
            "2882\tS\tc000003030\n",
            "3200\tS\tc000003030\n",
        ));
        assert_eq!(output.lines().collect::<Vec<_>>(), ["0.6\t跳跃", "1.9\t落地"]);
    }

    #[test]
    fn replay_uses_physics_as_the_only_landing_source_when_advertised() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1100\tM\tplay L2=No R2=No landing=1\n",
            "1200\tBTN\t000028\n",
            "1300\tBTN\t000008\n",
            "1430\tS\tc000006502\n",
            "2290\tS\tc000003030\n", // a sound that the legacy window would have accepted
            "4850\tS\tc000013030\n",
            "4960\tA\tmovement.land.contact\n",
            "5490\tA\tmovement.land.contact\n", // separate drop without a jump button or sound
            "5560\tS\tc000013030\n",
            "5700\tM\tidle L2=No R2=No\n",
            "6000\tM\tplay L2=No R2=No\n", // older DLL still has the sound fallback
            "6300\tS\tc000013030\n",
        ));
        assert_eq!(output.lines().collect::<Vec<_>>(), ["0.4\t跳跃", "4.0\t落地", "4.5\t落地", "5.3\t落地"]);
    }

    #[test]
    fn a_fresh_dodge_at_the_end_of_a_sprint_jump_keeps_its_effect() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000048\n",
            "1700\tBTN\t000068\n",
            "1800\tBTN\t000048\n",
            "2011\tS\tc000006503\n",
            "2800\tBTN\t000008\n",
            "2910\tBTN\t000048\n",
            "2960\tS\tc000006502\n",
        ));
        assert_eq!(output.lines().collect::<Vec<_>>(), ["1.0\t跳跃", "2.0\t闪避"]);
    }

    #[test]
    fn replay_reports_suppression_for_a_cue_queued_before_the_marker() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1100\tBTN\t000000\n",
            "1160\tA\titem.dousing_powder.start\n",
            "1130\tS\tc000008100\t0.10\t使用道具\n",
            "2610\tS\ts000300042\n", // exactly 1450 ms from the powder start
        ));
        assert!(output.contains("灭火粉\tup=0.100s\tgeneric=suppressed@0.130s(c000008100 recorded=使用道具)\tspecific=selected@1.610s(item.dousing_powder.used)"));
    }

    #[test]
    fn disabling_a_known_feedback_cannot_reenable_the_generic_rule() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1100\tBTN\t000000\n",
            "1120\tA\titem.ungo.start\n",
            "1450\tS\tc000006506\n",
            "2240\tS\ts000310051\n",
            "2270\tS\ts000310051\n",
        );
        let mut cfg = super::Config::parse(crate::config::DEFAULT);
        cfg.effects.iter_mut().find(|e| e.label == "月影糖").unwrap().enabled = false;
        let mut out = Vec::new();
        super::replay_log(log, &cfg, &mut out).unwrap();
        let output = String::from_utf8(out).unwrap();
        assert!(output.contains("generic=suppressed@0.450s(c000006506)\tspecific=disabled@1.240s(s000310061)"));
        assert!(!output.lines().any(|line| line.ends_with("\t使用道具") || line.ends_with("\t月影糖")));
    }

    #[test]
    fn a_generic_feedback_blocks_the_raw_dedicated_fallback_for_the_same_press() {
        let log = concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tM\tplay L2=No R2=Yes tool=70300\n",
            "1100\tBTN\t000000\n",
            "1168\tBTN\t000008\n",
            "1286\tS\tc000008100\n",
            "1748\tBTN\t000002\n", // switching slots doesn't press Up again
            "1816\tBTN\t000008\n",
            "2229\tS\ts000300042\n", // raw release after a missing action marker
            "3100\tBTN\t000000\n",
            "3200\tBTN\t000008\n",
            "3840\tS\ts000300042\n", // a distinct use can still use the raw sound
        );
        let output = replay_text(log);
        let labels: Vec<_> = output.lines().filter(|line| !line.contains("\titem\t")).collect();
        assert_eq!(labels, ["0.3\t使用道具", "2.8\t喝葫芦"]);

        let mut cfg = super::Config::parse(crate::config::DEFAULT);
        cfg.effects.iter_mut().find(|e| e.label == super::GENERIC_ITEM_LABEL).unwrap().strength = 0.0;
        let mut out = Vec::new();
        super::replay_log(log, &cfg, &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("1.2\t喝葫芦\n"));
    }

    #[test]
    fn replay_does_not_join_items_across_idle() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1000\tBTN\t000008\n",
            "1050\tA\titem.ceramic_shard.start\n",
            "1060\tS\tc000006505\n",
            "1040\tBTN\t000000\n", // read by the engine after the cue
            "1100\tM\tidle L2=No R2=No\n",
            "1200\tS\tc228004001\n", // the shard marker was cleared
        ));
        assert!(output.contains("陶片\tup=0.040s\tgeneric=suppressed@0.060s(c000006505)\tspecific=no-release-cue"));
        assert!(output.contains("0.2\t手里剑·射出\n"));
    }

    #[test]
    fn replay_marks_missing_buttons_in_both_log_formats() {
        let output = replay_text(concat!(
            "# companion qpf=1000 qpc=1000\n",
            "1010\tBTN\tbad-data\n",
            "1100\tA\titem.pellet.start\n",
            "1200\tS\tc000008100\n",
            "1900\tS\ts000300043\n",
        ));
        assert!(output.contains("药丸\tup=insufficient-input\tgeneric=suppressed@0.200s(c000008100)\tspecific=selected@0.900s(s000300043)"));
        assert!(output.contains("# item replay: insufficient-input (no valid BTN records)"));

        let output = replay_text(concat!("# sekiro logger\n", "100.00\tSTART\tc000006505\n", "800.00\tSTART\ts000310061\n"));
        assert!(output.contains("unknown\tup=insufficient-input\tgeneric=insufficient-input@0.100s(c000006505)\tspecific=unknown-item"));
        assert!(output.contains("0.8\t月影糖\n"));
        assert!(output.contains("# item replay: insufficient-input (no valid BTN records)"));
    }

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
        assert_eq!(items.route(sound, 3100.0), crate::quickitems::RELEASE_IGNORED, "a duplicate cannot fall through to gourd");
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
        assert_eq!(items.route(sound, 680.0), crate::quickitems::RELEASE_IGNORED, "a duplicate cannot fall through to shuriken");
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
        assert_eq!(cues.route("c228004001", 3175.0), "item.ceramic_shard.thrown");
        assert_eq!(cues.route("z100000103", 3350.0), "z100000103");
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
    fn kunai_launch_bursts_recover_charged_chases_without_a_windup_marker() {
        let mut cues = super::SoundCues::default();
        let buttons = super::EventButtons::default;
        let launch = "s100304010";
        let butterfly = "s000304005";
        assert_eq!(cues.route_event(launch, 100.0, buttons(), false), launch);
        assert_eq!(cues.route_event(butterfly, 600.0, buttons(), true), butterfly, "a loose late cue cannot arm a chase");

        assert_eq!(cues.route_event(launch, 1000.0, buttons(), true), launch);
        assert_eq!(cues.route_event(launch, 1001.0, buttons(), true), launch, "duplicate launch does not arm a second shot");
        for offset in 0..7 {
            let expected = if offset == 4 { "prosthetic.shuriken.kunai.release" } else { butterfly };
            assert_eq!(cues.route_event(butterfly, 1035.0 + offset as f64 / 10.0, buttons(), true), expected);
        }
        assert_eq!(cues.route_event(butterfly, 1557.0, buttons(), false), "prosthetic.shuriken.kunai.butterflies.charge");
        assert_eq!(cues.route_event(butterfly, 1560.0, buttons(), false), butterfly);

        assert_eq!(cues.route_event(launch, 3000.0, buttons(), true), launch);
        for offset in 0..3 {
            assert_eq!(cues.route_event(butterfly, 3035.0 + offset as f64 / 10.0, buttons(), true), butterfly);
        }
        assert_eq!(cues.route_event(butterfly, 3523.0, buttons(), true), "prosthetic.shuriken.kunai.butterflies");
        assert_eq!(cues.route_event(butterfly, 3524.0, buttons(), true), butterfly);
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
