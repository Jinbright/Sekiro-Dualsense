// SPDX-License-Identifier: GPL-3.0-or-later

//! Settings file (companion.cfg, INI style, UTF-8). One section per haptic effect, so a later
//! tuning UI can read and write the same file. Re-read automatically when it changes.

use crate::audio;
use crate::trigctl::When;
use std::path::PathBuf;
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
    ("deathblow_stab", audio::P_DB_STAB),
    ("deathblow_rip", audio::P_DB_RIP),
    ("deathblow_end", audio::P_DB_END),
    ("dodge", audio::P_DODGE),
    ("hit", audio::P_HIT),
    ("mikiri", audio::P_MIKIRI),
    ("grapple_shoot", audio::P_GRAPPLE_SHOOT),
    ("grapple_land", audio::P_GRAPPLE_LAND),
    ("prosthetic", audio::P_PROSTHETIC),
    ("prosthetic_hit", audio::P_PROSTHETIC_HIT),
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

/// Default `[effect:...]` / `[trigger:...]` sections, with the comment lines above them, that the
/// file does not have yet. Everything the user already has is left alone.
fn missing_sections(have: &str) -> String {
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
            keep = !have.contains(line.trim());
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

    pub fn load() -> Config {
        let path = Config::default_path();
        // New sections shipped with an update are appended; the user's own values are never changed.
        match std::fs::read_to_string(&path) {
            Ok(have) => {
                let add = missing_sections(&have);
                if !add.is_empty() {
                    let _ = std::fs::write(&path, format!("{}\n\n{add}", have.trim_end()));
                }
            }
            Err(_) => {
                // Only when there is none: a file that merely cannot be read right now is left alone.
                if !path.exists() {
                    let _ = std::fs::write(&path, DEFAULT);
                }
            }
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
                    });
                } else if let Some(side) = section.strip_prefix("trigger:") {
                    triggers.push(Trigger {
                        right: side.trim().eq_ignore_ascii_case("R2"),
                        enabled: true,
                        mode: "off".into(),
                        start: 2,
                        end: 6,
                        strength: 0,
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
    fn step_is_quick_and_light_enough_to_repeat() {
        // Sprinting gives a step about every 170 ms; each tick must be over well before the next.
        assert!(audio::duration_ms(audio::P_STEP) < 100.0);
        assert!(audio::duration_ms(audio::P_DEFLECT) > 500.0);
    }
}
