// SPDX-License-Identifier: GPL-3.0-or-later

//! Classify a use at its animation marker, then wait for its release cue. The routed names
//! keep the existing config sections and presets usable, even when those effects are disabled.

pub(crate) const FALLBACK_GRACE_MS: f64 = 55.0;
pub(crate) const REPORT_MS: f64 = 1600.0;
pub(crate) const GENERIC_BLOCKED: &str = "item.generic.suppressed";
pub(crate) const RELEASE_IGNORED: &str = "item.release.ignored";

pub(crate) struct Item {
    pub marker: &'static str,
    pub label: &'static str,
    cue: &'static str,
    pub event: Option<&'static str>,
    window: (f64, f64),
}

impl Item {
    const fn new(marker: &'static str, label: &'static str, cue: &'static str, event: &'static str, window: (f64, f64)) -> Self {
        Self { marker, label, cue, event: Some(event), window }
    }
}

const ITEMS: &[Item] = &[
    Item::new("item.gourd.start", "喝葫芦", "s000300042", "s000300042", (550.0, 1050.0)),
    Item { marker: "item.gourd.empty", label: "空葫芦", cue: "s000300042", event: None, window: (0.0, 1100.0) },
    Item::new("item.dousing_powder.start", "灭火粉", "s000300042", "item.dousing_powder.used", (650.0, 1450.0)),
    Item::new("item.pellet.start", "药丸", "s000300043", "s000300043", (400.0, 1250.0)),
    Item::new("item.ako.start", "月影糖", "s000310321", "s000310061", (750.0, 1450.0)),
    Item::new("item.yashariku.start", "月影糖", "s000310331", "s000310061", (800.0, 1500.0)),
    Item::new("item.ungo.start", "月影糖", "s000310051", "s000310061", (750.0, 1450.0)),
    Item::new("item.gokan.start", "月影糖", "s000310341", "s000310061", (950.0, 1550.0)),
    Item::new("item.gachiin.start", "月影糖", "s000310061", "s000310061", (750.0, 1450.0)),
    Item::new("item.ceramic_shard.start", "陶片", "c228004001", "item.ceramic_shard.thrown", (225.0, 900.0)),
    Item::new("item.throw.start", "油与灰烬团", "c228004001", "item.throw.released", (225.0, 900.0)),
];

pub(crate) fn item_start(name: &str) -> Option<&'static Item> {
    ITEMS.iter().find(|item| item.marker == name)
}

pub(crate) fn generic_cue(name: &str) -> Option<&'static str> {
    match name {
        "c000008100" => Some("c000008100"),
        "c000006505" | "c000006506" => Some("c000006505"),
        _ => None,
    }
}

struct Attempt {
    item: &'static Item,
    at: f64,
    resolved: bool,
    tool_started: bool,
}

#[derive(Default)]
pub(crate) struct QuickItemCues {
    attempt: Option<Attempt>,
}

impl QuickItemCues {
    pub fn blocks_generic(&self, at: f64, up: Option<f64>) -> bool {
        self.attempt.as_ref().is_some_and(|use_| {
            (-FALLBACK_GRACE_MS..=REPORT_MS).contains(&(at - use_.at))
                && !up.is_some_and(|press| press > use_.at + FALLBACK_GRACE_MS)
        })
    }

    pub fn route(&mut self, name: &str, now: f64) -> Option<&'static str> {
        if let Some(item) = item_start(name) {
            self.attempt = Some(Attempt { item, at: now, resolved: false, tool_started: false });
            return None;
        }
        let use_ = self.attempt.as_mut()?;
        let elapsed = now - use_.at;
        if !(0.0..=REPORT_MS).contains(&elapsed) {
            return None;
        }
        let shuriken = matches!(name, "c000004042" | "prosthetic.shuriken.tap"
            | "prosthetic.shuriken.spin.windup" | "prosthetic.shuriken.kunai.windup" | "prosthetic.shuriken.sen.windup");
        if shuriken || name.starts_with("prosthetic.") || matches!(name, "item.cancel" | "s000220101") {
            use_.resolved = true;
            use_.tool_started |= shuriken;
            return None;
        }
        let (first, last) = use_.item.window;
        if name != use_.item.cue || elapsed > last || (name == "c228004001" && use_.tool_started) {
            return None;
        }
        if use_.resolved || elapsed < first {
            return Some(RELEASE_IGNORED);
        }
        use_.resolved = true;
        Some(use_.item.event.unwrap_or(RELEASE_IGNORED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_release_is_consumed_and_the_same_item_can_arm_again() {
        let mut cues = QuickItemCues::default();
        for item in ITEMS {
            let release = (item.window.0 + item.window.1) / 2.0;
            for start in [0.0, 1601.0] {
                assert_eq!(cues.route(item.marker, start), None);
                assert!(cues.blocks_generic(start - 30.0, Some(start - 42.0)));
                assert_eq!(cues.route(item.cue, start + release), Some(item.event.unwrap_or(RELEASE_IGNORED)));
                assert_eq!(cues.route(item.cue, start + release + 10.0), Some(RELEASE_IGNORED));
            }
        }
    }

    #[test]
    fn interruptions_block_shared_cues_until_a_new_action_owns_them() {
        let mut cues = QuickItemCues::default();
        cues.route("item.throw.start", 0.0);
        cues.route("s000220101", 250.0);
        assert_eq!(cues.route("s000310242", 525.0), None, "ash impact is never a release");
        assert_eq!(cues.route("c228004001", 545.0), Some(RELEASE_IGNORED));
        assert!(cues.blocks_generic(300.0, Some(-30.0)));
        assert!(!cues.blocks_generic(400.0, Some(365.0)), "a new unclassified press keeps fallback");
        cues.route("prosthetic.shuriken.tap", 560.0);
        assert_eq!(cues.route("c228004001", 590.0), None, "the new shuriken owns the shared cue");

        cues.route("item.gokan.start", 1500.0);
        assert_eq!(cues.route("s100310341", 2200.0), None, "the windup sound is earlier than the buff");
        cues.route("item.cancel", 2320.0);
        assert_eq!(cues.route("s000310341", 2840.0), Some(RELEASE_IGNORED));
    }
}
