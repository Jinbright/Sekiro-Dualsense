// SPDX-License-Identifier: GPL-3.0-or-later

//! How settings are called and grouped in the window.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Page {
    Home,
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
    (Page::Home, "游玩"),
    (Page::Combat, "战斗"),
    (Page::Tools, "忍义手"),
    (Page::Items, "道具"),
    (Page::Moves, "移动"),
    (Page::Other, "其他"),
    (Page::Triggers, "扳机"),
    (Page::Speaker, "扬声器"),
    (Page::Presets, "预设"),
    (Page::Live, "实时状态"),
];

impl Page {
    pub fn title(self) -> &'static str {
        PAGES.iter().find(|&&(page, _)| page == self).map_or("设置", |&(_, title)| title)
    }

    pub fn section(self) -> &'static str {
        match self {
            Self::Home => "",
            Self::Combat | Self::Tools | Self::Items | Self::Moves | Self::Other => "触感",
            Self::Triggers | Self::Speaker => "设备",
            Self::Presets | Self::Live => "管理",
        }
    }
}

pub const COMBAT_GROUPS: &[(&str, &[&str])] = &[
    ("攻防", &["弹刀", "格挡", "砍中", "被防住", "被敌人弹开", "看破", "闪避"]),
    ("忍杀", &["忍杀·刺入", "忍杀·落下刺入", "忍杀·拔刀", "忍杀·终结"]),
    ("忍杀忍术", &["血烟术·施术", "傀儡术·施术", "血刀术·施术"]),
];

pub const TOOL_FAMILIES: &[(&str, &[&str])] = &[
    ("钩绳", &["钩绳·发射", "钩绳·到位"]),
    ("手里剑", &["手里剑·起手", "手里剑·射出", "手里剑·点按命中", "手里剑·蓄力射出", "手里剑·旋转命中", "幻影苦无·蓄力射出", "幻影苦无·幻影蝶追击", "幻影苦无·蓄力幻影蝶追击", "金钱镖·蓄力撒镖"]),
    ("爆竹", &["爆竹·发动", "弹簧式爆竹·炸响", "长效火花·炸响", "紫烟火花·炸响"]),
    ("吹火筒", &["吹火筒·喷射", "琉璃之净火·喷射"]),
    ("机关斧", &["机关斧·挥斧", "机关斧·撞击", "机关斧·旋砍", "火镰式机关斧·爆炸", "琉璃斧·爆炸"]),
    ("雾鸦", &["雾鸦·闪现", "雾鸦·位移", "雾鸦·站定起跳", "神羽雾鸦·火焰"]),
    ("锈丸", &["锈丸·挥刀", "锈丸·接触", "锈丸·末刀挥刀", "锈丸·末刀接触"]),
    ("机关伞", &["机关伞·撑开"]),
    ("神隐", &["神隐·聚风", "神隐·放风", "神隐·转身"]),
    ("机关长枪", &["机关长枪·突刺", "机关长枪·刺中", "机关长枪·回拉", "机关长枪·拉中", "机关长枪·蓄力突进", "回旋式机关长枪·横扫", "火舌·横扫"]),
    ("口哨", &["口哨·吹响", "回声口哨·点按", "回声口哨·长按回声", "爱哭鬼·点按", "爱哭鬼·长按回声"]),
    ("强化通用", &["强化忍义手·通用发动"]),
];

pub const ITEM_FAMILIES: &[(&str, &[&str])] = &[
    ("饮用", &["喝葫芦"]),
    ("药粉与药丸", &["灭火粉", "药丸"]),
    ("糖", &["月影糖"]),
    ("投掷", &["陶片", "油与灰烬团"]),
    ("通用", &["使用道具"]),
];

pub fn tool_family(label: &str) -> Option<usize> {
    TOOL_FAMILIES.iter().position(|(_, labels)| labels.contains(&label))
}

/// The page an effect belongs to; `None` = bookkeeping that is not felt.
pub fn group(label: &str, pattern: u32) -> Option<Page> {
    if tool_family(label).is_some() {
        return Some(Page::Tools);
    }
    if ITEM_FAMILIES.iter().any(|(_, labels)| labels.contains(&label)) {
        return Some(Page::Items);
    }
    Some(match label {
        "弹刀" | "格挡" | "砍中" | "被防住" | "被敌人弹开" | "看破" | "忍杀·刺入" | "忍杀·落下刺入" | "忍杀·拔刀" | "忍杀·终结"
        | "傀儡术·施术" | "血烟术·施术" | "血刀术·施术" | "闪避" => Page::Combat,
        "跳跃" | "落地" | "脚步" => Page::Moves,
        "命中（受击或砍中）" | "忍杀·起手" if pattern == 0 => return None,
        // Added by hand, or by a newer version.
        _ => Page::Other,
    })
}

/// Position of an effect within its page; unknown ones come last.
pub fn order(label: &str) -> usize {
    if let Some(index) = TOOL_FAMILIES.iter().flat_map(|(_, labels)| labels.iter()).position(|name| *name == label) {
        return index;
    }
    const O: &[&str] = &[
        "弹刀", "格挡", "砍中", "被防住", "被敌人弹开", "看破", "忍杀·刺入", "忍杀·落下刺入", "忍杀·拔刀", "忍杀·终结",
        "血烟术·施术", "傀儡术·施术", "血刀术·施术", "闪避",
        "喝葫芦", "灭火粉", "药丸", "月影糖", "陶片", "油与灰烬团", "使用道具", "跳跃", "落地", "脚步",
    ];
    O.iter().position(|x| *x == label).unwrap_or(O.len())
}

pub fn effect_label(label: &str) -> &str {
    match label {
        "琉璃之净火·喷射" => "吹火筒·强化喷射",
        "灭火粉" => "撒粉",
        "月影糖" => "月隐糖",
        _ => label,
    }
}

pub fn pattern(id: &str) -> &str {
    match id {
        "none" => "无震动",
        "deflect" => "弹刀",
        "deflect_old" => "弹刀（旧版）",
        "deflect_taps" => "两下脆响",
        "block" => "低沉闷响",
        "block_short" => "短促闷响",
        "axe_swing" => "机关斧挥动",
        "axe_contact" => "机关斧撞击",
        "axe_spin" => "机关斧旋砍",
        "axe_blast" => "机关斧爆炸",
        "flame_vent" => "吹火筒喷射",
        "flame_hit" => "火焰冲击",
        "spear_thrust" => "机关长枪突刺",
        "spear_pull" => "机关长枪回拉",
        "spear_grab" => "机关长枪拖拽",
        "spear_impact" => "机关长枪刺中",
        "spear_charge" => "机关长枪蓄力突进",
        "spear_sweep" => "回旋式机关长枪横扫",
        "mist_raven" => "雾鸦闪现",
        "mist_raven_fire" => "神羽雾鸦火焰",
        "mist_raven_travel" => "雾鸦位移",
        "mist_raven_jump" => "雾鸦站定起跳",
        "shuriken_charge" => "手里剑蓄力射出",
        "shuriken_spin" => "手里剑连续旋转",
        "shuriken_tap_hit" => "手里剑点按命中",
        "kunai_release" => "幻影苦无射出",
        "kunai_butterflies" => "幻影蝶追击",
        "kunai_butterflies_charge" => "蓄力幻影蝶追击",
        "sen_release" => "金钱镖撒出",
        "sabimaru_swing" => "锈丸挥刀",
        "sabimaru_contact" => "锈丸接触",
        "sabimaru_finish" => "锈丸末刀重击",
        "divine_charge" => "神隐聚风",
        "divine_gust" => "神隐放风",
        "divine_turn" => "神隐转身",
        "whistle" => "口哨持续震动",
        "whistle_echo" => "口哨长回声",
        "dousing_powder" => "灭火粉散开",
        "firecracker" => "爆竹噼啪",
        "spring_firecracker" => "弹簧式散响",
        "long_spark" => "长效连响",
        "purple_fume" => "紫烟重响",
        "umbrella_open" => "机关伞撑开锁定",
        "flame_spear_sweep" => "火舌横扫",
        "sacred_flame" => "琉璃之净火喷射",
        "slash" => "咬入拖曳",
        "slash_heavy" => "一下重击",
        "clash" => "硬碰回弹",
        "enemy_deflect" => "刀身右侧反震",
        "deathblow_stab" => "刺入",
        "deathblow_rip" => "拔刀",
        "puppeteer" => "傀儡术蓄力与重震",
        "bloodsmoke" => "血烟喷出与消散",
        "bestowal" => "血刀附刃",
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
        assert_eq!(n, 71);
        assert_eq!(group("被敌人弹开", 1), Some(Page::Combat));
        assert_eq!(group("忍杀·落下刺入", 1), Some(Page::Combat));
        assert!(c.effects.iter().filter(|e| group(&e.label, e.pattern).is_some()).all(|e| order(&e.label) < n));
        assert_eq!(group("我自己加的", 5), Some(Page::Other));
        assert_eq!(group("忍杀·起手", 5), Some(Page::Other), "given a waveform it becomes a real effect");
    }

    #[test]
    fn combat_groups_show_each_combat_effect_once() {
        let config = Config::parse(DEFAULT);
        let mut expected: Vec<_> = config.effects.iter().filter(|e| group(&e.label, e.pattern) == Some(Page::Combat))
            .map(|e| e.label.as_str()).collect();
        let mut actual: Vec<_> = COMBAT_GROUPS.iter().flat_map(|(_, labels)| labels.iter().copied()).collect();
        expected.sort_unstable();
        actual.sort_unstable();
        assert_eq!(actual, expected);
    }

    #[test]
    fn every_tool_effect_appears_in_exactly_one_family() {
        let cfg = Config::parse(DEFAULT);
        let mut seen = std::collections::HashSet::new();
        for (index, (_, labels)) in TOOL_FAMILIES.iter().enumerate() {
            assert!(!labels.is_empty());
            for label in *labels {
                assert!(seen.insert(label));
                assert_eq!(tool_family(label), Some(index));
                assert!(cfg.effects.iter().any(|effect| effect.label == *label));
            }
        }
        assert_eq!(tool_family("琉璃之净火·喷射"), tool_family("吹火筒·喷射"));
        assert_eq!(tool_family("火舌·横扫"), tool_family("机关长枪·突刺"));
    }

    #[test]
    fn items_keep_their_config_names_and_have_distinct_groups() {
        let cfg = Config::parse(DEFAULT);
        let mut seen = std::collections::HashSet::new();
        for (_, labels) in ITEM_FAMILIES {
            for label in *labels {
                assert!(seen.insert(label));
                assert!(cfg.effects.iter().any(|effect| effect.label == *label));
            }
        }
        assert_eq!(effect_label("月影糖"), "月隐糖");
        assert!(!cfg.effects.iter().any(|effect| effect.label == "月隐糖"));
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
