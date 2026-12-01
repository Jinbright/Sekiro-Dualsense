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

/// Prosthetic tools, docs/PROSTHETICS.md.
const TOOLS: &[(i32, &str)] = &[
    (70000, "手里剑"),
    (70100, "陀螺手里剑"),
    (70200, "刺穿陀螺"),
    (70300, "幻影苦无"),
    (70400, "金钱镖"),
    (70500, "琉璃手里剑"),
    (71000, "爆竹"),
    (71100, "弹簧式爆竹"),
    (71200, "长效火花"),
    (71300, "紫烟火花"),
    (72000, "吹火筒"),
    (72100, "弹簧式吹火筒"),
    (72200, "气长吹火筒"),
    (72300, "琉璃之净火"),
    (73000, "机关斧"),
    (73100, "弹簧式机关斧"),
    (73200, "火镰式机关斧"),
    (73300, "琉璃斧"),
    (74000, "雾鸦"),
    (74100, "老羽雾鸦"),
    (74200, "神羽雾鸦"),
    (75000, "锈丸"),
    (75100, "表里锈丸"),
    (75200, "穿刺锈丸"),
    (75300, "琉璃锈丸"),
    (76000, "机关伞"),
    (76100, "磁铁轴机关伞"),
    (76200, "朱雀红莲伞"),
    (76300, "凤凰紫青伞"),
    (77000, "神隐"),
    (77100, "二度神隐"),
    (77200, "捐赠簿"),
    (78000, "机关长枪"),
    (78100, "突刺式机关长枪"),
    (78200, "回旋式机关长枪"),
    (78300, "螺旋号"),
    (78400, "火舌"),
    (79000, "口哨"),
    (79100, "回声口哨"),
    (79200, "爱哭鬼"),
];

pub fn tool(id: i32) -> String {
    match TOOLS.iter().find(|t| t.0 == id) {
        Some(t) => t.1.into(),
        None if id == 0 => "没有装备".into(),
        None => id.to_string(),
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
    fn tools_have_the_names_in_the_document() {
        let doc = include_str!("../../docs/PROSTHETICS.md");
        assert_eq!(TOOLS.len(), 40);
        for (id, name) in TOOLS {
            assert!(doc.contains(&format!("| {id} | {name} |")), "{id}");
        }
        assert_eq!([tool(0), tool(71200), tool(77200), tool(79200), tool(80000)], ["没有装备", "长效火花", "捐赠簿", "爱哭鬼", "80000"]);
    }

    #[test]
    fn every_waveform_has_a_name() {
        for (id, _) in PATTERNS {
            assert_ne!(pattern(id), *id, "{id}");
        }
    }
}
