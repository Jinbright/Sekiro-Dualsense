// SPDX-License-Identifier: GPL-3.0-or-later

//! Presets: how things feel, without what belongs to one player's setup (event names, speaker
//! delay, master strength). A preset file has the same format as companion.cfg.

use crate::cfgfile::{Change, Doc};
use crate::config::{DEFAULT, RETIRED_FLAME_HIT};

const EFFECT_KEYS: &[&str] = &["enabled", "strength", "pattern"];
const TRIGGER_KEYS: &[&str] = &["enabled", "when", "mode", "start", "end", "strength", "kick_mode", "kick_strength", "kick_freq", "kick_ms", "firecracker_strength", "umbrella_strength", "axe_strength", "divine_strength", "whistle_strength"];

fn keys(section: &str) -> &'static [&'static str] {
    if let Some(label) = section.strip_prefix("effect:") {
        if label == RETIRED_FLAME_HIT { &[] } else { EFFECT_KEYS }
    } else if section.starts_with("trigger:") {
        TRIGGER_KEYS
    } else {
        &[]
    }
}

pub fn sections(text: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for l in text.lines() {
        let l = l.split('#').next().unwrap_or("").trim();
        if let Some(s) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let s = s.trim().to_string();
            if !v.contains(&s) {
                v.push(s);
            }
        }
    }
    v
}

/// What applying `preset` to `target` would set. Sections the target does not have are ignored.
pub fn changes(preset: &str, target: &Doc) -> Vec<Change> {
    let p = Doc::parse(preset);
    let mut out = vec![];
    for s in sections(preset).iter().filter(|s| target.has_section(s)) {
        for k in keys(s) {
            if let Some(v) = p.get(s, k).filter(|v| !v.is_empty()) {
                out.push(Change::new(s, k, v));
            }
        }
    }
    out
}

/// The shareable part of the current settings.
pub fn export(text: &str) -> String {
    let d = Doc::parse(text);
    let mut out = String::from("# Sekiro-Dualsense 预设\n");
    for s in sections(text) {
        let lines: Vec<String> = keys(&s).iter().filter_map(|k| d.get(&s, k).map(|v| format!("{k} = {v}\n"))).collect();
        if !lines.is_empty() {
            out += &format!("\n[{s}]\n{}", lines.concat());
        }
    }
    out
}

/// Shortest text for a number: 1, 0.6, 1.05.
pub fn num(v: f64) -> String {
    let s = format!("{:.2}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.contains('.') { s.into() } else { format!("{s}.0") }
}

pub const BUILTIN: &[&str] = &["默认", "轻柔", "强烈"];

pub fn builtin(name: &str) -> Option<String> {
    let (scale, trigger) = match name {
        "默认" => return Some(export(DEFAULT)),
        "轻柔" => (0.6, -2),
        "强烈" => (1.5, 2),
        _ => return None,
    };
    let mut d = Doc::parse(&export(DEFAULT));
    for s in sections(DEFAULT) {
        let get = |d: &Doc, k: &str| d.get(&s, k).and_then(|v| v.parse::<f64>().ok());
        if s.starts_with("effect:") {
            if let Some(v) = get(&d, "strength") {
                d.set(&s, "strength", &num((v * scale).clamp(0.0, 3.0)));
            }
        } else if s.starts_with("trigger:") {
            for k in ["strength", "kick_strength", "firecracker_strength", "umbrella_strength", "axe_strength", "divine_strength", "whistle_strength"] {
                if let Some(v) = get(&d, k) {
                    d.set(&s, k, &format!("{}", (v as i32 + trigger).clamp(1, 8)));
                }
            }
        }
    }
    Some(d.text())
}

/// A name usable as a file name; `None` if nothing usable is left.
pub fn file_name(name: &str) -> Option<String> {
    let s: String = name.trim().chars().filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c)).take(40).collect();
    let s = s.trim().trim_end_matches('.').to_string();
    let reserved = ["con", "prn", "aux", "nul", "com1", "com2", "com3", "lpt1", "lpt2", "lpt3"];
    (!s.is_empty() && !reserved.contains(&s.to_lowercase().as_str())).then(|| format!("{s}.cfg"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_scale_the_defaults_and_nothing_else() {
        let d = Doc::parse(DEFAULT);
        for (name, deflect, dodge, l2) in [("默认", "1.0", "0.4", "4"), ("轻柔", "0.6", "0.24", "2"), ("强烈", "1.5", "0.6", "6")] {
            let c = changes(&builtin(name).unwrap(), &d);
            let get = |s: &str, k: &str| c.iter().find(|c| c.section == s && c.key == k).map(|c| c.value.clone()).unwrap();
            assert_eq!((get("effect:弹刀", "strength").as_str(), get("effect:闪避", "strength").as_str(), get("trigger:L2", "strength").as_str()), (deflect, dodge, l2), "{name}");
            assert!(c.iter().all(|c| !["event", "delay_ms", "master", "after"].contains(&c.key.as_str())));
        }
        assert!(builtin("没有").is_none());
    }

    #[test]
    fn export_and_apply_round_trip() {
        let mut mine = Doc::parse(DEFAULT);
        mine.set("effect:格挡", "strength", "2.2");
        mine.set("trigger:R2", "when", "always");
        mine.set("speaker", "delay_ms", "321");
        let file = export(&mine.text());
        assert!(!file.contains("321") && !file.contains("event"));
        let mut other = Doc::parse(DEFAULT);
        for c in changes(&file, &other.clone()) {
            other.set(&c.section, &c.key, &c.value);
        }
        assert_eq!(other.get("effect:格挡", "strength").as_deref(), Some("2.2"));
        assert_eq!(other.get("trigger:R2", "when").as_deref(), Some("always"));
        assert_eq!(other.get("speaker", "delay_ms").as_deref(), Some("200"));
    }

    #[test]
    fn an_old_item_preset_keeps_its_keys_and_leaves_new_items_alone() {
        let old_preset = "[effect:喝葫芦]\nstrength = 0.9\n[effect:灭火粉]\npattern = tap\n\
            [effect:药丸]\nenabled = no\n[effect:陶片]\nstrength = 0.4\n[effect:月影糖]\nstrength = 0.6\n";
        let mut upgraded = Doc::parse(DEFAULT);
        upgraded.set("effect:油与灰烬团", "strength", "0.85");
        for change in changes(old_preset, &upgraded.clone()) {
            upgraded.set(&change.section, &change.key, &change.value);
        }
        let expect = |section: &str, key: &str, value: &str| {
            assert_eq!(upgraded.get(section, key).as_deref(), Some(value));
        };
        expect("effect:喝葫芦", "strength", "0.9");
        expect("effect:灭火粉", "pattern", "tap");
        expect("effect:药丸", "enabled", "no");
        expect("effect:陶片", "strength", "0.4");
        expect("effect:月影糖", "strength", "0.6");
        expect("effect:月影糖", "event", "s000310061");
        expect("effect:油与灰烬团", "strength", "0.85");
    }

    #[test]
    fn foreign_sections_and_keys_are_ignored() {
        let d = Doc::parse(DEFAULT);
        let c = changes("[effect:不存在]\nstrength = 3\n[speaker]\nvolume = 9\n[effect:弹刀]\nevent = evil\nstrength = 0.5\n", &d);
        assert_eq!(c, [Change::new("effect:弹刀", "strength", "0.5")]);
    }

    #[test]
    fn numbers_and_names() {
        assert_eq!([num(1.0), num(0.6), num(0.24), num(1.05), num(0.0)], ["1.0", "0.6", "0.24", "1.05", "0.0"]);
        assert_eq!(file_name(" 我的 预设 ").as_deref(), Some("我的 预设.cfg"));
        assert_eq!(file_name(r"..\..\x").as_deref(), Some("....x.cfg"));
        assert_eq!((file_name("  "), file_name("CON"), file_name("???")), (None, None, None));
    }
}
