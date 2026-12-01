// SPDX-License-Identifier: GPL-3.0-or-later

//! How settings are called and grouped in the window.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Combat,
    Tools,
    Items,
    Moves,
    Other,
    Triggers,
    Speaker,
    Presets,
    Live,
}

pub const PAGES: &[(Page, &str)] = &[
    (Page::Combat, "战斗"),
    (Page::Tools, "工具"),
    (Page::Items, "道具"),
    (Page::Moves, "移动"),
    (Page::Other, "其他"),
    (Page::Triggers, "扳机"),
    (Page::Speaker, "扬声器"),
    (Page::Presets, "预设"),
    (Page::Live, "实时状态"),
];

/// The page an effect belongs to; `None` = bookkeeping that is not felt.
pub fn group(label: &str, pattern: u32) -> Option<Page> {
    Some(match label {
        "弹刀" | "格挡" | "砍中" | "被防住" | "看破" | "忍杀·刺入" | "忍杀·拔刀" | "忍杀·终结" | "闪避" => Page::Combat,
        "钩绳·发射" | "钩绳·到位" | "手里剑·起手" | "手里剑·射出" => Page::Tools,
        "喝葫芦" | "药丸" | "月影糖" | "使用道具" => Page::Items,
        "跳跃" | "落地" | "脚步" => Page::Moves,
        "命中（受击或砍中）" | "忍杀·起手" if pattern == 0 => return None,
        // Added by hand, or by a newer version.
        _ => Page::Other,
    })
}

/// Position of an effect within its page; unknown ones come last.
pub fn order(label: &str) -> usize {
    const O: &[&str] = &[
        "弹刀", "格挡", "砍中", "被防住", "看破", "忍杀·刺入", "忍杀·拔刀", "忍杀·终结", "闪避", "钩绳·发射", "钩绳·到位", "手里剑·起手", "手里剑·射出", "喝葫芦", "药丸", "月影糖", "使用道具", "跳跃", "落地", "脚步",
    ];
    O.iter().position(|x| *x == label).unwrap_or(O.len())
}

pub fn pattern(id: &str) -> &str {
    match id {
        "none" => "无震动",
        "deflect" => "弹刀",
        "deflect_old" => "弹刀（旧版）",
        "deflect_taps" => "两下脆响",
        "block" => "低沉闷响",
        "block_short" => "短促闷响",
        "slash" => "咬入拖曳",
        "slash_heavy" => "一下重击",
        "clash" => "硬碰回弹",
        "deathblow_stab" => "刺入",
        "deathblow_rip" => "拔刀",
        "deathblow_end" => "终结",
        "dodge" => "轻掠",
        "hit" => "受击",
        "mikiri" => "踩踏",
        "grapple_shoot" => "甩出",
        "grapple_land" => "落点",
        "prosthetic" => "机械击发",
        "prosthetic_hit" => "射出",
        "heal" => "柔和起伏",
        "item" => "轻点击",
        "step" => "脚步",
        "land" => "落地",
        "lightning" => "雷",
        "tap" => "一下",
        "double_tap" => "两下",
        "buzz" => "嗡鸣",
        x => x,
    }
}

pub const WHEN: &[(&str, &str)] = &[("ready", "能用时才有"), ("always", "一直有"), ("event", "只有触发时的反馈"), ("pulled", "扣动时才有（很弱）")];
pub const MODE: &[(&str, &str)] = &[("weapon", "断点（扣到一半突破）"), ("feedback", "持续阻力"), ("vibration", "振动"), ("off", "无")];
pub const KICK_MODE: &[(&str, &str)] = &[("vibration", "振动"), ("feedback", "持续阻力"), ("weapon", "断点"), ("off", "无")];
pub const SPEAKER_MODE: &[(&str, &str)] = &[("alternate", "第 1、2 段轮换"), ("random5", "5 段随机"), ("single", "只用第 1 段")];

pub fn of<'a>(list: &[(&'a str, &'a str)], id: &'a str) -> &'a str {
    list.iter().find(|x| x.0 == id).map_or(id, |x| x.1)
}

/// Prosthetic tools by the first two digits of the item id. Only the one that was seen in the
/// game has a name here; the others are shown by number.
pub fn tool(id: i32) -> String {
    match id {
        0 => "没有装备".into(),
        70000..=70999 => "手里剑".into(),
        _ => format!("{id} 号忍义手"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe::config::{Config, DEFAULT, PATTERNS};

    #[test]
    fn every_default_effect_has_its_page() {
        let c = Config::parse(DEFAULT);
        let mut n = 0;
        for e in &c.effects {
            match group(&e.label, e.pattern) {
                Some(p) => {
                    assert!(p != Page::Other, "{} is not grouped", e.label);
                    n += 1;
                }
                None => assert_eq!(e.pattern, 0, "{} would be hidden", e.label),
            }
        }
        assert_eq!(n, 20);
        assert!(c.effects.iter().filter(|e| group(&e.label, e.pattern).is_some()).all(|e| order(&e.label) < 20));
        assert_eq!(group("我自己加的", 5), Some(Page::Other));
        assert_eq!(group("忍杀·起手", 5), Some(Page::Other), "given a waveform it becomes a real effect");
    }

    #[test]
    fn every_waveform_has_a_name() {
        for (id, _) in PATTERNS {
            assert_ne!(pattern(id), *id, "{id}");
        }
    }
}
