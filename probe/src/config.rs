// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings file (companion.cfg, INI style, UTF-8). One section per haptic effect, so a later
//! tuning UI can read and write the same file. Re-read automatically when it changes.

use crate::audio;
use crate::trigctl::When;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SampleMode {
    Alternate,
    Random5,
    Single,
}

#[derive(Clone, Debug)]
pub struct Effect {
    pub label: String,
    /// FMOD event names that mark this action in the game (comma separated in the file).
    pub events: Vec<String>,
    pub pattern: u32, // 0 = log only
    pub strength: f32,
    pub enabled: bool,
    /// Also play the controller speaker sound.
    pub speaker: bool,
    /// Only fire within this many ms after the named event (empty = always).
    pub after: String,
    pub after_ms: f64,
    /// Only fire if this button was pressed at most `button_ms` ago ("" = no button needed).
    pub needs_button: String,
    pub button_ms: f64,
    pub min_gap_ms: f64,
    /// Higher wins: an effect never interrupts one of higher priority that is still playing.
    pub priority: i32,
    /// Stay silent for `quiet_ms` after this event ("" = never).
    pub quiet_after: String,
    pub quiet_ms: f64,
    /// Alternate the left and right actuator on each repeat (footsteps).
    pub alternate: bool,
}

/// Adaptive trigger (L2 or R2): a resting effect, plus a short "kick" on a game event.
#[derive(Clone, Debug, PartialEq)]
pub struct Trigger {
    pub right: bool,
    pub enabled: bool,
    pub mode: String,
    pub start: u8,
    pub end: u8,
    pub strength: u8,
    pub firecracker_strength: u8,
    pub umbrella_strength: u8,
    pub axe_strength: u8,
    pub divine_strength: u8,
    pub whistle_strength: u8,
    pub event: String,
    /// The kick only counts within `after_ms` of this earlier event (empty = always).
    pub after: String,
    pub after_ms: f64,
    /// When the resting effect is active (see trigctl.rs), and the pull depth that counts as pulling.
    pub when: When,
    pub threshold: u8,
    pub kick_mode: String,
    pub kick_strength: u8,
    pub kick_freq: u8,
    pub kick_ms: f64,
}

#[derive(Clone)]
pub struct Config {
    pub effects: Vec<Effect>,
    pub triggers: Vec<Trigger>,
    pub speaker: bool,
    pub speaker_mode: SampleMode,
    pub speaker_delay_ms: f64,
    pub speaker_volume: f64,
    /// Multiplies every haptic effect; the individual strengths stay as they are.
    pub master: f64,
    pub path: PathBuf,
    seen: Option<SystemTime>,
}

/// Named waveforms usable in `pattern = ...`.
pub const PATTERNS: &[(&str, u32)] = &[
    ("none", 0),
    ("deflect", audio::P_DEFLECT),
    ("deflect_old", audio::P_DEFLECT_OLD),
    ("deflect_taps", audio::P_DEFLECT2),
    ("block", audio::P_BLOCK),
    ("block_short", audio::P_BLOCK2),
    ("slash", audio::P_SLASH),
    ("slash_heavy", audio::P_SLASH2),
    ("clash", audio::P_CLASH),
    ("enemy_deflect", audio::P_ENEMY_DEFLECT),
    ("deathblow_stab", audio::P_DB_STAB),
    ("deathblow_rip", audio::P_DB_RIP),
    ("puppeteer", audio::P_PUPPETEER),
    ("bloodsmoke", audio::P_BLOODSMOKE),
    ("bestowal", audio::P_BESTOWAL),
    ("deathblow_end", audio::P_DB_END),
    ("dodge", audio::P_DODGE),
    ("hit", audio::P_HIT),
    ("mikiri", audio::P_MIKIRI),
    ("grapple_shoot", audio::P_GRAPPLE_SHOOT),
    ("grapple_land", audio::P_GRAPPLE_LAND),
    ("prosthetic", audio::P_PROSTHETIC),
    ("prosthetic_hit", audio::P_PROSTHETIC_HIT),
    ("axe_swing", audio::P_AXE_SWING),
    ("axe_contact", audio::P_AXE_CONTACT),
    ("axe_spin", audio::P_AXE_SPIN),
    ("axe_blast", audio::P_AXE_BLAST),
    ("flame_vent", audio::P_FLAME_VENT),
    ("flame_hit", audio::P_FLAME_HIT),
    ("spear_thrust", audio::P_SPEAR_THRUST),
    ("spear_pull", audio::P_SPEAR_PULL),
    ("spear_grab", audio::P_SPEAR_GRAB),
    ("spear_impact", audio::P_SPEAR_IMPACT),
    ("spear_charge", audio::P_SPEAR_CHARGE),
    ("spear_sweep", audio::P_SPEAR_SWEEP),
    ("mist_raven", audio::P_MIST_RAVEN),
    ("mist_raven_fire", audio::P_MIST_RAVEN_FIRE),
    ("mist_raven_travel", audio::P_MIST_RAVEN_TRAVEL),
    ("mist_raven_jump", audio::P_MIST_RAVEN_JUMP),
    ("shuriken_charge", audio::P_SHURIKEN_CHARGE),
    ("shuriken_spin", audio::P_SHURIKEN_SPIN),
    ("shuriken_tap_hit", audio::P_SHURIKEN_TAP_HIT),
    ("kunai_release", audio::P_KUNAI_RELEASE),
    ("kunai_butterflies", audio::P_KUNAI_BUTTERFLIES),
    ("kunai_butterflies_charge", audio::P_KUNAI_BUTTERFLIES_CHARGE),
    ("sen_release", audio::P_SEN_RELEASE),
    ("sabimaru_swing", audio::P_SABIMARU_SWING),
    ("sabimaru_contact", audio::P_SABIMARU_CONTACT),
    ("sabimaru_finish", audio::P_SABIMARU_FINISH),
    ("divine_charge", audio::P_DIVINE_CHARGE),
    ("divine_gust", audio::P_DIVINE_GUST),
    ("divine_turn", audio::P_DIVINE_TURN),
    ("whistle", audio::P_WHISTLE),
    ("whistle_echo", audio::P_WHISTLE_ECHO),
    ("dousing_powder", audio::P_DOUSING_POWDER),
    ("firecracker", audio::P_FIRECRACKER),
    ("spring_firecracker", audio::P_FIRECRACKER_SPRING),
    ("long_spark", audio::P_FIRECRACKER_LONG),
    ("purple_fume", audio::P_FIRECRACKER_PURPLE),
    ("umbrella_open", audio::P_UMBRELLA_OPEN),
    ("flame_spear_sweep", audio::P_FLAME_SPEAR_SWEEP),
    ("sacred_flame", audio::P_SACRED_FLAME),
    ("heal", audio::P_HEAL),
    ("item", audio::P_ITEM),
    ("step", audio::P_STEP),
    ("land", audio::P_LAND),
    ("lightning", audio::P_LIGHTNING),
    ("tap", audio::P_TAP1),
    ("double_tap", audio::P_TAP2),
    ("buzz", audio::P_BUZZ),
];

pub const DEFAULT: &str = include_str!("default.cfg");

/// Wolf himself was hit (flesh). Checked against the memory log: 22 of 22 with a hit on him.
pub const PLAYER_HIT: &str = "s000220101";
const QUIET_MS: f64 = 1200.0;
pub(crate) const RETIRED_FLAME_HIT: &str = "吹火筒·命中";

/// Default `[effect:...]` / `[trigger:...]` sections, with the comment lines above them, that the
/// file does not have yet. Everything the user already has is left alone.
fn missing_sections(have: &str) -> String {
    let headers: std::collections::HashSet<_> = have.lines()
        .map(|line| line.split('#').next().unwrap_or("").trim_start_matches('\u{feff}').trim())
        .filter(|line| line.starts_with('['))
        .collect();
    let mut out = String::new();
    let mut pending = String::new();
    let mut cur = String::new();
    let mut keep = false;
    for line in DEFAULT.lines() {
        let is_header = line.starts_with("[effect:") || line.starts_with("[trigger:");
        if is_header {
            if keep {
                out.push_str(&cur);
            }
            keep = !headers.contains(line.trim());
            cur = format!("{pending}{line}\n");
            pending.clear();
        } else if !cur.is_empty() {
            // Comments and blanks after a section belong to the next one.
            if line.starts_with('#') || line.trim().is_empty() {
                pending.push_str(line);
                pending.push('\n');
            } else {
                cur.push_str(line);
                cur.push('\n');
            }
        }
    }
    if keep {
        out.push_str(&cur);
    }
    out
}

fn pattern_id(name: &str) -> u32 {
    PATTERNS.iter().find(|p| p.0 == name).map_or(0, |p| p.1)
}

impl Effect {
    /// `c0000020*` style names match any suffix.
    /// Should it stay silent now, given when each event was last heard?
    pub fn quiet(&self, heard: &std::collections::HashMap<String, i64>, now: i64, ms: impl Fn(i64) -> f64) -> bool {
        !self.quiet_after.is_empty() && self.quiet_ms > 0.0 && heard.get(&self.quiet_after).is_some_and(|t| ms(now - t) <= self.quiet_ms)
    }

    pub fn matches(&self, name: &str) -> bool {
        self.events.iter().any(|x| match x.strip_suffix('*') {
            Some(p) => name.starts_with(p),
            None => x == name,
        })
    }
}

impl Config {
    /// companion.cfg next to the program.
    pub fn default_path() -> PathBuf {
        std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("companion.cfg"))).unwrap_or_else(|| "companion.cfg".into())
    }

    fn empty(path: PathBuf) -> Config {
        Config { effects: vec![], triggers: vec![], speaker: true, speaker_mode: SampleMode::Alternate, speaker_delay_ms: 200.0, speaker_volume: 1.0, master: 1.0, path, seen: None }
    }

    /// Settings from text, without touching any file.
    pub fn parse(text: &str) -> Config {
        let mut c = Config::empty(PathBuf::new());
        c.apply(text);
        c
    }

    /// Back up only when appending sections. A failed backup leaves the old file intact.
    pub fn prepare(path: &Path) -> std::io::Result<()> {
        use crate::cfgfile::save_atomic;
        let have = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return save_atomic(path, DEFAULT),
            Err(e) => return Err(e),
        };
        let mut add = missing_sections(&have);
        if add.is_empty() {
            return Ok(());
        }
        if have.trim().is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "empty configuration"));
        }
        let eol = if have.contains("\r\n") { "\r\n" } else { "\n" };
        if eol == "\r\n" {
            add = add.replace('\n', eol);
        }
        save_atomic(&path.with_extension("cfg.bak"), &have)?;
        if std::fs::read_to_string(path)? != have {
            return Err(std::io::Error::other("configuration changed during upgrade"));
        }
        let separator = if have.ends_with('\n') { "" } else { eol };
        save_atomic(path, &format!("{have}{separator}{eol}{add}"))
    }

    pub fn load() -> Config {
        let path = Config::default_path();
        if let Err(error) = Self::prepare(&path) {
            eprintln!("Could not update companion.cfg: {error}");
        }
        let mut c = Config::empty(path);
        c.reload();
        c
    }

    /// Read the file again at the next `reload`, even if its time stamp did not change.
    pub fn invalidate(&mut self) {
        self.seen = None;
    }

    /// Re-read when the file changed on disk. Returns true if it was (re)applied.
    pub fn reload(&mut self) -> bool {
        let stamp = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        if stamp.is_none() || stamp == self.seen {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&self.path) else { return false };
        if text.trim().is_empty() {
            return false;
        }
        self.seen = stamp;
        self.apply(&text);
        true
    }

    fn apply(&mut self, text: &str) {
        let mut effects: Vec<Effect> = vec![];
        let mut triggers: Vec<Trigger> = vec![];
        (self.master, self.speaker_volume) = (1.0, 1.0);
        let mut section = String::new();
        for raw in text.lines() {
            // Everything after '#' is a comment; labels may be Chinese.
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                section = name.trim().to_string();
                if let Some(label) = section.strip_prefix("effect:") {
                    effects.push(Effect {
                        label: label.trim().into(),
                        events: vec![],
                        pattern: 0,
                        strength: 1.0,
                        enabled: true,
                        speaker: false,
                        after: String::new(),
                        after_ms: 2600.0,
                        needs_button: String::new(),
                        button_ms: 600.0,
                        min_gap_ms: 100.0,
                        priority: 1,
                        alternate: false,
                        quiet_after: String::new(),
                        quiet_ms: -1.0,
                    });
                } else if let Some(side) = section.strip_prefix("trigger:") {
                    triggers.push(Trigger {
                        right: side.trim().eq_ignore_ascii_case("R2"),
                        enabled: true,
                        mode: "off".into(),
                        start: 2,
                        end: 6,
                        strength: 0,
                        firecracker_strength: 4,
                        umbrella_strength: 3,
                        axe_strength: 5,
                        divine_strength: 4,
                        whistle_strength: 4,
                        event: String::new(),
                        after: String::new(),
                        after_ms: 900.0,
                        when: When::Always,
                        threshold: 12,
                        kick_mode: "off".into(),
                        kick_strength: 0,
                        kick_freq: 0,
                        kick_ms: 0.0,
                    });
                }
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            let num = v.parse::<f64>().ok();
            let byte = |d: u8, hi: u8| num.map_or(d, |x| x.clamp(0.0, hi as f64) as u8);
            if section.starts_with("effect:") {
                let Some(e) = effects.last_mut() else { continue };
                match k {
                    "event" => e.events = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                    "pattern" => e.pattern = pattern_id(v),
                    "strength" => e.strength = num.unwrap_or(1.0).clamp(0.0, 3.0) as f32,
                    "enabled" => e.enabled = v != "no",
                    "speaker" => e.speaker = v == "yes",
                    "after" => e.after = v.into(),
                    "after_ms" => e.after_ms = num.unwrap_or(2600.0),
                    "needs_button" => e.needs_button = v.to_lowercase(),
                    "button_ms" => e.button_ms = num.unwrap_or(600.0),
                    "min_gap_ms" => e.min_gap_ms = num.unwrap_or(100.0),
                    "priority" => e.priority = num.unwrap_or(1.0) as i32,
                    "quiet_after" => e.quiet_after = v.into(),
                    "quiet_ms" => e.quiet_ms = num.unwrap_or(0.0).clamp(0.0, 10_000.0),
                    "alternate" => e.alternate = v == "yes",
                    _ => {}
                }
            } else if section.starts_with("trigger:") {
                let Some(t) = triggers.last_mut() else { continue };
                match k {
                    "enabled" => t.enabled = v != "no",
                    "mode" => t.mode = v.to_lowercase(),
                    "start" => t.start = byte(2, 9),
                    "end" => t.end = byte(6, 8),
                    "strength" => t.strength = byte(0, 8),
                    "firecracker_strength" => t.firecracker_strength = byte(4, 8),
                    "umbrella_strength" => t.umbrella_strength = byte(3, 8),
                    "axe_strength" => t.axe_strength = byte(5, 8),
                    "divine_strength" => t.divine_strength = byte(4, 8),
                    "whistle_strength" => t.whistle_strength = byte(4, 8),
                    "event" => t.event = v.into(),
                    "after" => t.after = v.into(),
                    "after_ms" => t.after_ms = num.unwrap_or(900.0),
                    "when" => {
                        t.when = match v.to_lowercase().as_str() {
                            "pulled" => When::Pulled,
                            "event" => When::Event,
                            "ready" => When::Ready,
                            _ => When::Always,
                        }
                    }
                    "threshold" => t.threshold = byte(12, 255),
                    "kick_mode" => t.kick_mode = v.to_lowercase(),
                    "kick_strength" => t.kick_strength = byte(0, 8),
                    "kick_freq" => t.kick_freq = byte(0, 255),
                    "kick_ms" => t.kick_ms = num.unwrap_or(150.0).clamp(0.0, 2000.0),
                    _ => {}
                }
            } else if section == "general" {
                if k == "master" {
                    self.master = num.unwrap_or(1.0).clamp(0.0, 2.0);
                }
            } else if section == "speaker" {
                match k {
                    "enabled" => self.speaker = v != "no",
                    "mode" => {
                        self.speaker_mode = match v {
                            "random5" => SampleMode::Random5,
                            "single" => SampleMode::Single,
                            _ => SampleMode::Alternate,
                        }
                    }
                    "delay_ms" => self.speaker_delay_ms = num.unwrap_or(200.0).clamp(0.0, 1000.0),
                    "volume" => self.speaker_volume = num.unwrap_or(1.0).clamp(0.0, 3.0),
                    _ => {}
                }
            }
        }
        // Ignore the retired stock effect in older settings without rewriting the file.
        effects.retain(|effect| effect.label != RETIRED_FLAME_HIT);
        for e in &mut effects {
            // The game's own vibration (when Wolf is hit) goes through another mode of the
            // controller, and every effect we play switches it back to ours, cutting the hit short.
            // Light effects (priority 0, such as footsteps while he staggers back) keep away from it,
            // also in settings files written before this rule existed.
            if e.quiet_after.is_empty() && e.quiet_ms < 0.0 && e.priority <= 0 {
                e.quiet_after = PLAYER_HIT.into();
            }
            if e.quiet_ms < 0.0 {
                e.quiet_ms = QUIET_MS;
            }
        }
        // A broken edit must never leave the player with no effects at all.
        if !effects.is_empty() {
            self.effects = effects;
            self.triggers = triggers;
        }
    }

    pub fn describe(&self) -> String {
        let n = audio::SAMPLE.get().map(|v| v.len()).unwrap_or(0);
        let on = self.effects.iter().filter(|e| e.enabled && e.pattern != 0).count();
        let tr = self.triggers.iter().filter(|t| t.enabled && t.mode != "off").count();
        format!(
            "触感 {on} 种；自适应扳机 {tr} 个；扬声器 {}，音效 {}，延后 {:.0} 毫秒，原声 {n} 段",
            if self.speaker { "开" } else { "关" },
            match self.speaker_mode {
                SampleMode::Alternate => "1/2 轮换",
                SampleMode::Random5 => "5 段随机",
                SampleMode::Single => "只用第 1 段",
            },
            self.speaker_delay_ms
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_is_atomic_recoverable_and_idempotent() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("sds-migrate-{}-{}", std::process::id(), crate::qpc()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("companion.cfg");
        let backup = dir.join("companion.cfg.bak");
        Config::prepare(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), DEFAULT);
        assert!(!backup.exists());
        let old = "# [effect:脚步]\r\n[general]\r\nmaster = 1.55\r\ncustom = a  \r\n[effect:弹刀] # keep\r\nstrength = 2.1  ";
        fs::write(&path, old).unwrap();
        // A path conflict prevents the backup and must prevent the migration too.
        fs::create_dir(&backup).unwrap();
        assert!(Config::prepare(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), old);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir(&backup).unwrap();
        Config::prepare(&path).unwrap();
        let new = fs::read_to_string(&path).unwrap();
        assert!(new.starts_with(old));
        assert!(new.contains("\r\n[effect:脚步]\r\n"));
        assert_eq!(new.matches("[effect:弹刀]").count(), 1);
        assert_eq!(Config::parse(&new).master, 1.55);
        Config::prepare(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), new);
        assert_eq!(fs::read_to_string(&backup).unwrap(), old);
        for incomplete in [&b"  "[..], &[0xffu8, 0xfe]] {
            fs::write(&path, incomplete).unwrap();
            assert!(Config::prepare(&path).is_err());
            assert_eq!(fs::read(&path).unwrap(), incomplete);
            assert_eq!(fs::read_to_string(&backup).unwrap(), old);
        }
        fs::remove_file(backup).unwrap();
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn wildcard_events() {
        let mut c = Config::parse(DEFAULT);
        assert_eq!((c.master, c.speaker_volume), (1.0, 1.0));
        let step = c.effects.iter().find(|e| e.label == "脚步").expect("footstep section");
        assert!(step.matches("c000002013") && step.matches("c000001030"));
        assert!(!step.matches("c000002113") && !step.matches("c000001113")); // cloth, not feet
        assert!(!step.matches("s000030202"));
        assert!(step.alternate && step.priority == 0);
        let land = c.effects.iter().find(|e| e.label == "落地").unwrap();
        assert!(land.matches("c000013030") && !land.matches("c000003013"));
        let guarded = c.effects.iter().find(|e| e.label == "被防住").expect("guarded-hit section");
        assert!(guarded.matches("z200000101") && !guarded.matches("z100000101") && !guarded.matches("z100000103"));
        assert_eq!(guarded.pattern, audio::P_CLASH);
        let d = c.effects.iter().find(|e| e.label == "弹刀").unwrap();
        assert!(d.matches("s000030202") && !d.matches("s000030203") && d.priority == 1);
        // every effect refers to a known waveform (a typo would silently become "none")
        for e in &c.effects {
            assert!(e.pattern != 0 || e.label.contains("起手") || e.label.contains("命中"), "{} has no pattern", e.label);
        }
        assert!(c.triggers.len() == 2);
        assert!(c.triggers.iter().all(|t| t.when == When::Ready));
        // Files written by earlier versions keep doing what they did.
        c.apply(&DEFAULT.replace("when = ready", "when = always"));
        assert!(c.triggers.iter().all(|t| t.when == When::Always));
    }

    #[test]
    fn an_older_settings_file_gains_the_new_section_and_keeps_its_values() {
        let i = DEFAULT.find("# 被防住").unwrap();
        let j = DEFAULT[i..].find("[effect:忍杀·刺入]").unwrap() + i;
        let old = format!("{}{}", &DEFAULT[..i], &DEFAULT[j..]).replace("strength = 0.4", "strength = 1.7");
        let add = missing_sections(&old);
        assert!(add.contains("[effect:被防住]") && add.matches('[').count() == 1, "{add}");
        assert!(!add.contains("1.7") && !add.contains("0.4"));
        assert!(missing_sections(DEFAULT).is_empty());
    }

    #[test]
    fn light_effects_keep_quiet_after_a_hit_even_in_old_files() {
        let step = |text: &str| Config::parse(text).effects.into_iter().find(|e| e.label == "脚步").unwrap();
        let d = step(DEFAULT);
        assert_eq!((d.quiet_after.as_str(), d.quiet_ms), (PLAYER_HIT, 1200.0));
        // A file from 0.2.0 has neither key: the rule still applies.
        let old = DEFAULT.replace("quiet_after = s000220101\n", "").replace("quiet_ms = 1200\n", "");
        assert!(!old.contains("quiet_after = ") && !old.contains("quiet_ms = "));
        assert_eq!((step(&old).quiet_after.as_str(), step(&old).quiet_ms), (PLAYER_HIT, 1200.0));
        // Switched off by hand, or set longer.
        assert_eq!(step(&DEFAULT.replace("quiet_ms = 1200", "quiet_ms = 0")).quiet_ms, 0.0);
        assert_eq!(step(&DEFAULT.replace("quiet_ms = 1200", "quiet_ms = 2500")).quiet_ms, 2500.0);
        // Effects that matter are never silenced by default.
        let c = Config::parse(DEFAULT);
        assert!(c.effects.iter().filter(|e| e.priority >= 1).all(|e| e.quiet_after.is_empty()));
    }

    #[test]
    fn quiet_window() {
        let e = Config::parse(DEFAULT).effects.into_iter().find(|e| e.label == "脚步").unwrap();
        let ms = |t: i64| t as f64;
        let mut heard = std::collections::HashMap::new();
        assert!(!e.quiet(&heard, 5000, ms));
        heard.insert(PLAYER_HIT.to_string(), 1000);
        assert!(e.quiet(&heard, 1035, ms), "the step 35 ms after the hit");
        assert!(e.quiet(&heard, 2200, ms));
        assert!(!e.quiet(&heard, 2201, ms));
    }

    #[test]
    fn step_is_quick_and_light_enough_to_repeat() {
        // Sprinting gives a step about every 170 ms; each tick must be over well before the next.
        assert!(audio::duration_ms(audio::P_STEP) < 100.0);
        assert!(audio::duration_ms(audio::P_DEFLECT) > 500.0);
    }
}
