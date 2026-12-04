// SPDX-License-Identifier: GPL-3.0-or-later

//! Tells the companion whether the grapple and the prosthetic tool can be used right now, so the
//! triggers only resist when there is something to do. Read-only, see gamemem.rs.
//!
//! One datagram on every change and at least every 250 ms:
//!   M <qpc> <play|idle|off> <L2> <R2> <details>
//! L2 / R2: 1 usable, 0 not usable, ? unknown (the companion then keeps its resting effect).
//! idle = no player (menus, loading). off = unknown game build: nothing is read at all.
//! Confirmed tool activations use a separate datagram: A <qpc> <action>.

use crate::deathblow::Deathblow;
use crate::gamemem::*;
use crate::movement::{Landing, LANDING_CUE};
use std::time::Duration;

/// Goods ids as they appear in the inventory.
const GOODS: i32 = 0x4000_0000;
const EMBLEMS: i32 = GOODS | 1000;
const EMBLEMS_STORED: i32 = GOODS | 1001;
const LOADED_SHURIKEN: i32 = 70000;
const SPINNING_SHURIKEN: i32 = 70100;
const GOUGING_TOP: i32 = 70200;
const PHANTOM_KUNAI: i32 = 70300;
const SEN_THROW: i32 = 70400;
const LAZULITE_SHURIKEN: i32 = 70500;
const SHURIKEN_WINDUP_CLIP: i32 = 70400000;
const SHURIKEN_TAP_CLIP: i32 = 70400100;
const FLAME_VENT: i32 = 72000;
const SPRING_LOAD_FLAME_VENT: i32 = 72100;
const OKINAGAS_FLAME_VENT: i32 = 72200;
const LAZULITE_SACRED_FLAME: i32 = 72300;
const LOADED_AXE: i32 = 73000;
const SPRING_LOAD_AXE: i32 = 73100;
const SPARKING_AXE: i32 = 73200;
const LAZULITE_AXE: i32 = 73300;
const AXE_WINDUP_CLIP: i32 = 73400000;
const MIST_RAVEN: i32 = 74000;
const AGED_FEATHER_MIST_RAVEN: i32 = 74100;
const GREAT_FEATHER_MIST_RAVEN: i32 = 74200;
const MIST_RAVEN_WINDUP_CLIP: i32 = 74404000;
const MIST_RAVEN_HIT_WINDUP_CLIP: i32 = 74404008;
const SABIMARU: i32 = 75000;
const IMPROVED_SABIMARU: i32 = 75100;
const PIERCING_SABIMARU: i32 = 75200;
const LAZULITE_SABIMARU: i32 = 75300;
const DIVINE_ABDUCTION: i32 = 77000;
const DOUBLE_DIVINE_ABDUCTION: i32 = 77100;
const GOLDEN_VORTEX: i32 = 77200;
const DIVINE_RELEASE_CLIP: i32 = 77400500;
const FINGER_WHISTLE: i32 = 79000;
const MOUNTAIN_ECHO: i32 = 79100;
const MALCONTENT: i32 = 79200;
const WHISTLE_CLIP: i32 = 79400100;
const WHISTLE_TARGETED_CLIP: i32 = 79400650;
const LOADED_SPEAR: i32 = 78000;
const THRUST_SPEAR: i32 = 78100;
const CLEAVE_SPEAR: i32 = 78200;
const SPIRAL_SPEAR: i32 = 78300;
const LEAPING_FLAME: i32 = 78400;
const SWEEP_SPEAR_PREPARE_CLIP: i32 = 78425000;
const SWEEP_SPEAR_THRUST_CLIP: i32 = 78425100;
const SPEAR_THRUST_CLIP: i32 = 78400100;
const SPEAR_PULL_CLIP: i32 = 78400010;

/// A level must hold this long before it is believed: the game rewrites its values while we read,
/// and the target was seen dropping to 0 for 2.5 ms in the middle of being usable.
const ON_MS: f64 = 20.0;
const OFF_MS: f64 = 60.0;

#[derive(Default)]
pub struct Debounce {
    out: bool,
    raw: bool,
    since: f64,
}
impl Debounce {
    pub fn update(&mut self, raw: bool, t: f64) -> bool {
        if raw != self.raw {
            self.raw = raw;
            self.since = t;
        }
        if raw != self.out && t - self.since >= if raw { ON_MS } else { OFF_MS } {
            self.out = raw;
        }
        self.out
    }
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Facts {
    /// The game's own "grapple can be fired" test, not debounced.
    pub grapple: Option<bool>,
    /// Equipped prosthetic tool (70000..=79999), 0 = the slot holds none.
    pub tool: Option<i32>,
    /// Spirit emblems one use takes.
    pub cost: Option<i32>,
    pub emblems: Option<i32>,
    /// Where the emblems were read, for the companion's log.
    pub slot: Option<Slot>,
}

/// One inventory entry: 16 bytes {handle, item id, count, ?}.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Slot {
    pub index: u64,
    pub handle: u32,
}

impl Facts {
    /// The same comparison the game makes: emblems held >= the tool's cost.
    pub fn tool_usable(&self) -> Option<bool> {
        match (self.tool?, self.emblems) {
            (0, _) => Some(false),
            (_, Some(n)) => Some(n >= self.cost.unwrap_or(1)),
            _ => None,
        }
    }
}

pub struct Watcher<M: Mem> {
    g: Game<M>,
    /// Which entry of the item list the emblems are in.
    at: Option<Slot>,
    stored_at: Option<Slot>,
    ever_found: bool,
    next_scan: f64,
    cost: Option<(i32, i32)>,
    next_cost: f64,
}

impl<M: Mem> Watcher<M> {
    pub fn new(g: Game<M>) -> Self {
        Watcher { g, at: None, stored_at: None, ever_found: false, next_scan: 0.0, cost: None, next_cost: 0.0 }
    }

    #[cfg(test)]
    fn read(&mut self, t: f64) -> Option<Facts> {
        let p = self.g.player().ok()?;
        Some(self.read_player(&p, t))
    }

    fn read_player(&mut self, p: &Player, t: f64) -> Facts {
        let mut f = Facts { grapple: self.grapple(p), ..Facts::default() };
        let Some(pgd) = self.g.ptr(p.chr + 0x2000).filter(|a| self.g.vt(*a) == VT_PGD) else { return f };
        f.tool = self.tool(pgd);
        if let Some(id) = f.tool.filter(|id| *id != 0) {
            f.cost = self.cost(id, t);
        }
        f.emblems = self.emblems(pgd, t);
        f.slot = self.at.filter(|_| f.emblems > Some(0));
        f
    }

    fn grapple(&self, p: &Player) -> Option<bool> {
        let man = self.g.ptr(self.g.base + WIRE_TARGET_MAN)?;
        let module = self.g.ptr(p.modules + 0x130).filter(|m| self.g.vt(*m) == VT_WIRE_MODULE)?;
        let [busy, allow] = self.g.bytes::<2>(module + 0x10)?;
        match self.g.u8(man + 8)? {
            s @ 0..=2 => Some(s == 1 && (busy == 0 || allow != 0)),
            _ => None,
        }
    }

    fn tool(&self, pgd: u64) -> Option<i32> {
        let slot = self.g.i32(pgd + 0x31c)?;
        if !(0..3).contains(&slot) {
            return None;
        }
        let id = self.g.i32(pgd + 0x5ec + 8 * slot as u64)?;
        Some(if (70000..80000).contains(&id) { id } else { 0 })
    }

    /// EquipParamWeapon.resourceItemA of the tool; looked up once per tool.
    fn cost(&mut self, id: i32, t: f64) -> Option<i32> {
        if let Some((known, c)) = self.cost {
            if known == id {
                return Some(c);
            }
        }
        if t < self.next_cost {
            return None;
        }
        self.next_cost = t + 1000.0;
        let c = self.cost_from_params(id)?;
        self.next_cost = 0.0;
        self.cost = Some((id, c));
        Some(c)
    }

    fn cost_from_params(&self, id: i32) -> Option<i32> {
        let g = &self.g;
        let repo = g.ptr(g.base + SOLO_PARAM_REPOSITORY).filter(|r| g.vt(*r) == VT_PARAMS)?;
        let file = g.ptr(g.ptr(g.ptr(repo + 0x78)? + 0x70)? + 0x70)?;
        // Rows of 0x18 bytes sorted by id: {id, pad, data offset, name offset}.
        let (mut lo, mut hi) = (0u64, g.u16(file + 0xa)? as u64);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let row = g.bytes::<16>(file + 0x40 + 0x18 * mid)?;
            match i32_at(&row, 0).cmp(&id) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => {
                    let c = g.u8(file.checked_add(u64_at(&row, 8))?.checked_add(0x248)?)? as i32;
                    // Real costs are 1 to 6; anything else means this is not that table.
                    return (c <= 20).then_some(c);
                }
            }
        }
        None
    }

    fn count_at(&self, list: u64, at: Option<Slot>, id: i32) -> Option<i32> {
        let at = at?;
        let b = self.g.bytes::<16>(list + 16 * at.index)?;
        let n = i32_at(&b, 8);
        (i32_at(&b, 0) as u32 == at.handle && i32_at(&b, 4) == id && (0..=9999).contains(&n)).then_some(n)
    }

    fn emblems(&mut self, pgd: u64, t: f64) -> Option<i32> {
        let inv = pgd + 0x278 + 0x168;
        if self.g.vt(inv) != VT_INVENTORY {
            return None;
        }
        let list = self.g.ptr(inv + 0x50)?;
        let mut n = self.count_at(list, self.at, EMBLEMS);
        if n.is_none() && t >= self.next_scan {
            self.next_scan = t + 500.0;
            self.at = self.find(list, EMBLEMS);
            self.stored_at = self.find(list, EMBLEMS_STORED);
            n = self.count_at(list, self.at, EMBLEMS);
        }
        self.ever_found |= n.is_some();
        match n {
            Some(n) => Some(n + self.count_at(list, self.stored_at, EMBLEMS_STORED).unwrap_or(0)),
            // The game removes the entry when the last one is spent. That only means "none" if it
            // was seen before; otherwise we simply do not know.
            None if self.ever_found => Some(0),
            None => None,
        }
    }

    /// Look for an item in the list. Only whole entries count: other tables behind the list also
    /// hold item ids, and one of them (id at +0 instead of +4) was once taken for the real thing.
    fn find(&self, list: u64, id: i32) -> Option<Slot> {
        for page in 0..16u64 {
            let b = self.g.bytes::<4096>(list + page * 4096)?;
            for i in 0..256 {
                let e = &b[16 * i..16 * i + 16];
                let handle = i32_at(e, 0) as u32;
                if i32_at(e, 4) == id && handle != 0 && handle != u32::MAX && (0..=9999).contains(&i32_at(e, 8)) {
                    return Some(Slot { index: page * 256 + i as u64, handle });
                }
            }
        }
        None
    }
}

/// What the companion is told, without the time.
#[derive(Default)]
pub struct Report {
    grapple: Debounce,
    tool: Debounce,
}
impl Report {
    pub fn line(&mut self, f: Option<&Facts>, t: f64) -> String {
        let Some(f) = f else {
            (self.grapple, self.tool) = Default::default();
            return "idle\t0\t0\t".into();
        };
        fn sign(d: &mut Debounce, v: Option<bool>, t: f64) -> char {
            match v {
                Some(v) if d.update(v, t) => '1',
                Some(_) => '0',
                None => '?',
            }
        }
        let n = |v: Option<i32>| v.map_or("?".into(), |v| v.to_string());
        let (l, r) = (sign(&mut self.grapple, f.grapple, t), sign(&mut self.tool, f.tool_usable(), t));
        let slot = f.slot.map_or(String::new(), |s| format!(" slot={} handle={:x}", s.index, s.handle));
        format!("play\t{l}\t{r}\ttool={} cost={} emblems={}{slot} landing=1", n(f.tool), n(f.cost), n(f.emblems))
    }
}

/// Confirm one activation per game-side R2 press, when that tool actually spends emblems.
#[derive(Default)]
struct ToolUse {
    last: Option<(f64, i32, i32, bool)>,
    armed: bool,
    pressed_at: f64,
    released_at: Option<f64>,
    swing_sent: bool,
    whistle_tapped: bool,
}

impl ToolUse {
    fn sample(&mut self, t: f64, f: Option<&Facts>, held: Option<bool>) -> Option<i32> {
        let current = f.and_then(|f| Some((t, f.tool?, f.emblems?, held?)));
        let previous = std::mem::replace(&mut self.last, current);
        let (Some((t, tool, count, held)), Some((at, old_tool, old_count, was_held))) =
            (current, previous)
        else {
            self.armed = false;
            self.released_at = None;
            return None;
        };
        if tool != old_tool || t - at > 150.0 {
            self.armed = false;
            self.released_at = None;
            return None;
        }
        if held && !was_held {
            self.armed = true;
            self.pressed_at = t;
            self.swing_sent = false;
            self.whistle_tapped = false;
            self.released_at = None;
        } else if !held && was_held {
            self.released_at = Some(t);
        }
        // A charged whistle can finish spending after the player has released R2.
        let release_window_ms = if self.delayed_whistle_held(tool, t) { 2500.0 } else { 1500.0 };
        if self.released_at.is_some_and(|at| t - at > release_window_ms) {
            self.armed = false;
        }

        let cost = f.and_then(|f| f.cost)?;
        if !self.armed || cost <= 0 || old_count - count != cost {
            return None;
        }
        self.armed = false;
        Some(tool)
    }

    fn delayed_whistle_held(&self, tool: i32, t: f64) -> bool {
        // The tap clip starts about 420 ms after the press. Trust that clip
        // first, and require a held press before arming a paid delayed use.
        matches!(tool, MOUNTAIN_ECHO | MALCONTENT)
            && !self.whistle_tapped
            && self.released_at.unwrap_or(t) - self.pressed_at >= 400.0
    }

    fn whistle_echo_event(&self, tool: i32, t: f64) -> Option<&'static str> {
        if !self.delayed_whistle_held(tool, t) {
            return None;
        }
        match tool {
            MOUNTAIN_ECHO => Some("prosthetic.whistle.mountain.echo_armed"),
            MALCONTENT => Some("prosthetic.whistle.malcontent.echo_armed"),
            _ => None,
        }
    }
}

/// A contact can land in the same frame as the inventory debit or a few frames later.
#[derive(Default)]
struct AxeContact {
    was_touching: Option<bool>,
    edge_at: Option<f64>,
    spent_at: Option<f64>,
}

impl AxeContact {
    fn sample(&mut self, t: f64, touching: Option<bool>, spent: bool) -> bool {
        let Some(touching) = touching else {
            *self = Self::default();
            return false;
        };
        if self.was_touching == Some(false) && touching {
            self.edge_at = Some(t);
        }
        self.was_touching = Some(touching);
        if spent {
            self.spent_at = Some(t);
        }
        if let (Some(edge), Some(spend)) = (self.edge_at, self.spent_at) {
            if (-35.0..=120.0).contains(&(edge - spend)) {
                self.edge_at = None;
                self.spent_at = None;
                return true;
            }
        }
        false
    }
}

fn is_loaded_axe(tool: i32) -> bool {
    matches!(tool, LOADED_AXE | SPRING_LOAD_AXE | SPARKING_AXE | LAZULITE_AXE)
}

fn axe_swing<M: Mem>(g: &Game<M>, player: &Player) -> Option<bool> {
    let module = g.ptr(player.modules + 0x10)?;
    let ring = g.animation_ring(module)?;
    // Start with the wind-up clip, roughly 800 ms before the downswing in the observed sessions.
    ring.recently_started(AXE_WINDUP_CLIP)
}

#[derive(Clone, Copy, Default)]
struct SpearSample {
    tool: i32,
    thrust: bool,
    delayed_thrust: bool,
    charge_spent: bool,
    pull: bool,
    touching: bool,
}

impl SpearSample {
    fn read<M: Mem>(g: &Game<M>, p: &Player, tool: i32, spent: bool) -> Option<Self> {
        let ring = g.animation_ring(g.ptr(p.modules + 0x10)?)?;
        let delayed_thrust = matches!(tool, CLEAVE_SPEAR | LEAPING_FLAME);
        let thrust_clip = if delayed_thrust { SWEEP_SPEAR_THRUST_CLIP } else { SPEAR_THRUST_CLIP };
        Some(Self {
            tool,
            thrust: ring.recently_started(thrust_clip)?,
            delayed_thrust,
            charge_spent: spent && matches!(tool, THRUST_SPEAR | SPIRAL_SPEAR),
            pull: ring.recently_started(SPEAR_PULL_CLIP)?,
            touching: g.i32(p.flags + 0x58)? & 0x10 != 0,
        })
    }
}

#[derive(Default)]
struct SpearAction {
    previous: Option<SpearSample>,
    edge_at: Option<f64>,
    tap_at: Option<f64>,
    thrust_at: Option<f64>,
    pull_at: Option<f64>,
}

impl SpearAction {
    fn sample(&mut self, t: f64, current: Option<SpearSample>) -> [Option<&'static str>; 2] {
        let previous = std::mem::replace(&mut self.previous, current);
        let same_tool = self.previous.as_ref().zip(previous)
            .filter(|(current, previous)| current.tool == previous.tool);
        let Some((current, previous)) = same_tool else {
            self.edge_at = None;
            self.tap_at = None;
            self.thrust_at = None;
            self.pull_at = None;
            return [None; 2];
        };
        let contact_edge = current.touching && !previous.touching;
        if contact_edge {
            self.edge_at = Some(t);
        }
        let mut thrust = None;
        if current.thrust && !previous.thrust {
            self.tap_at = Some(t);
            if current.delayed_thrust {
                // The tap of a sweep-capable spear sounds about 400 ms into its clip.
                self.thrust_at = Some(t + 400.0);
            } else {
                self.thrust_at = Some(t);
                thrust = Some("prosthetic.spear.thrust");
            }
        }
        // A tap's thrust clip precedes the debit by about 200 ms; a charge sounds about 340 ms after it.
        if current.charge_spent && !self.tap_at.is_some_and(|at| t - at <= 350.0) {
            self.thrust_at = Some(t + 340.0);
            thrust = Some("prosthetic.spear.charge.ready");
        }
        if current.pull && !previous.pull {
            self.pull_at = Some(t);
            self.thrust_at = None;
        }

        let mut impact = None;
        if let Some(at) = self.thrust_at {
            let elapsed = t - at;
            if contact_edge && (65.0..=265.0).contains(&elapsed) {
                impact = Some("prosthetic.spear.impact");
                self.thrust_at = None;
            } else if elapsed > 265.0 {
                self.thrust_at = None;
            }
        }

        let mut pull = None;
        if let Some(at) = self.pull_at {
            // A second rising edge distinguishes the grab from the preceding thrust's contact.
            // Allow for the animation and contact flag being sampled on adjacent ticks.
            if self.edge_at.is_some_and(|edge| (-35.0..=45.0).contains(&(edge - at))) {
                pull = Some("prosthetic.spear.grab");
            } else if t - at >= 45.0 {
                pull = Some("prosthetic.spear.pull");
            }
            if pull.is_some() {
                self.pull_at = None;
            }
        }
        [thrust, impact.or(pull)]
    }
}

// Animation ID, milliseconds until the audible cut, and whether it is the final cut.
const SABIMARU_CUTS: &[(i32, f64, bool)] = &[
    (75400000, 520.0, false),
    (75400010, 180.0, false),
    (75400020, 155.0, false),
    (75400030, 180.0, false),
    (75400040, 175.0, false),
    (75400050, 105.0, true),
    (75410000, 590.0, false),
    (75415000, 355.0, false),
    (75415010, 280.0, false),
    (75415020, 300.0, false),
    (75415030, 365.0, false),
    (75415040, 440.0, false),
    (75415050, 610.0, true),
];

struct SabimaruStrike {
    swing_at: f64,
    finisher: bool,
    swing_sent: bool,
}

#[derive(Default)]
struct SabimaruAction {
    last_clip: Option<usize>,
    was_touching: Option<bool>,
    strike: Option<SabimaruStrike>,
    last_swing_at: Option<f64>,
}

impl SabimaruAction {
    fn covers_spend(&self, t: f64) -> bool {
        // The standard chain can spend just after contact has consumed the strike.
        self.last_swing_at.is_some_and(|at| (-60.0..=125.0).contains(&(t - at)))
    }

    fn sample(&mut self, t: f64, current: Option<(Option<usize>, bool)>) -> Option<&'static str> {
        let Some((clip, touching)) = current else {
            *self = Self::default();
            return None;
        };
        let previous_clip = std::mem::replace(&mut self.last_clip, clip);
        let contact = self.was_touching.replace(touching) == Some(false) && touching;
        if let Some(step) = clip.filter(|_| clip != previous_clip) {
            let (_, offset, finisher) = SABIMARU_CUTS[step];
            let swing_at = t + offset;
            self.last_swing_at = Some(swing_at);
            self.strike = Some(SabimaruStrike {
                swing_at,
                finisher,
                swing_sent: false,
            });
        }

        let strike = self.strike.as_mut()?;
        let elapsed = t - strike.swing_at;
        if elapsed > 130.0 {
            self.strike = None;
        } else if contact && elapsed >= -35.0 {
            let event = if strike.finisher {
                "prosthetic.sabimaru.finisher_contact"
            } else {
                "prosthetic.sabimaru.contact"
            };
            self.strike = None;
            return Some(event);
        } else if !strike.swing_sent && elapsed >= 0.0 {
            strike.swing_sent = true;
            return Some(if strike.finisher {
                "prosthetic.sabimaru.finisher_swing"
            } else {
                "prosthetic.sabimaru.swing"
            });
        }
        None
    }
}

fn is_upgraded_sabimaru(tool: i32) -> bool {
    matches!(tool, IMPROVED_SABIMARU | PIERCING_SABIMARU | LAZULITE_SABIMARU)
}

fn read_sabimaru<M: Mem>(g: &Game<M>, p: &Player) -> Option<(Option<usize>, bool)> {
    let ring = g.animation_ring(g.ptr(p.modules + 0x10)?)?;
    let mut current = None;
    for (step, &(clip, _, _)) in SABIMARU_CUTS.iter().enumerate() {
        if ring.recently_started(clip)? {
            current = Some(step);
            break;
        }
    }
    let touching = g.i32(p.flags + 0x58)? & 0x10 != 0;
    Some((current, touching))
}

fn activation_event(tool: i32) -> Option<&'static str> {
    match tool {
        71000 => Some("prosthetic.firecracker.cast"),
        71100 => Some("prosthetic.firecracker.spring.cast"),
        71200 => Some("prosthetic.firecracker.long.cast"),
        71300 => Some("prosthetic.firecracker.purple.cast"),
        FLAME_VENT => Some("prosthetic.flame_vent"),
        SPRING_LOAD_FLAME_VENT | OKINAGAS_FLAME_VENT | LAZULITE_SACRED_FLAME => Some("prosthetic.sacred_flame"),
        DIVINE_ABDUCTION | DOUBLE_DIVINE_ABDUCTION | GOLDEN_VORTEX => Some("prosthetic.divine.charge"),
        76000 | 76100 | 76200 | 76300 => Some("prosthetic.umbrella.open"),
        _ => None,
    }
}

fn quick_item_start<M: Mem>(g: &Game<M>, p: &Player, id: i32) -> Option<&'static str> {
    // The item field persists after use. Require a fresh instance of the matching clip.
    let (clip, action) = match id ^ GOODS {
        3000 | 3300 | 3310 | 3320 => (250000, "item.gourd.start"),
        3001 | 3301 | 3311 | 3321 => (250005, "item.gourd.empty"),
        3020 => (250300, "item.pellet.start"),
        3200 | 3210 | 3220 => (251600, "item.dousing_powder.start"),
        3400 => (250800, "item.ako.start"),
        3410 => (250900, "item.yashariku.start"),
        3420 => (251000, "item.ungo.start"),
        3430 => (251100, "item.gokan.start"),
        3440 => (251200, "item.gachiin.start"),
        3500 => (252200, "item.ceramic_shard.start"),
        3510 | 3520 => (251400, "item.throw.start"),
        _ => return None,
    };
    let ring = g.animation_ring(g.ptr(p.modules + 0x10)?)?;
    ring.recently_started(clip)?.then_some(action)
}

#[derive(Default)]
struct QuickItemStarts {
    owner: Option<(u64, i32)>,
    last_start: Option<&'static str>,
}

impl QuickItemStarts {
    fn sample<M: Mem>(&mut self, g: &Game<M>, player: Option<&Player>) -> Option<&'static str> {
        let owner = player.and_then(|p| Some((p.chr, g.i32(p.chr + 0x11c4)?)));
        let changed = self.owner.is_some() && self.owner != owner;
        self.owner = owner;
        let start = player.and_then(|p| quick_item_start(g, p, owner?.1));
        let previous = std::mem::replace(&mut self.last_start, start);
        start.filter(|_| start != previous || changed).or(changed.then_some("item.cancel"))
    }
}

pub fn start(dest: &'static str) {
    let _ = std::thread::Builder::new().name("probe-state".into()).spawn(move || {
        let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:0") else { return };
        let _ = sock.set_nonblocking(true);
        let send = |s: &str| {
            let _ = sock.send_to(s.as_bytes(), dest);
        };
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&send)));
        // Unknown build or an internal error: say so, the companion falls back to resting effects.
        drop(ok);
        loop {
            send(&format!("M\t{}\toff\t?\t?\t", crate::qpc()));
            std::thread::sleep(Duration::from_millis(1000));
        }
    });
}

fn run(send: &impl Fn(&str)) {
    if !verify_exe() {
        return;
    }
    let mut w = Watcher::new(Game { m: ThisProcess, base: exe_base() });
    let mut rep = Report::default();
    let mut tool_use = ToolUse::default();
    let mut axe_contact = AxeContact::default();
    let mut spear_action = SpearAction::default();
    let mut sabimaru_action = SabimaruAction::default();
    let mut last_sabimaru = None;
    let mut last_cast = None;
    let mut items = QuickItemStarts::default();
    let (mut last, mut sent_at) = (String::new(), f64::MIN);
    let mut contact = ContactReport::default();
    let mut landing = Landing::default();
    let mut deathblow = Deathblow::default();
    loop {
        let clock = crate::qpc();
        let t = crate::ms(clock);
        let player = w.g.player().ok();
        let landed = landing.poll(t, &w.g, player.as_ref());
        let deathblow_clip = deathblow.poll(&w.g, player.as_ref());
        let f = player.as_ref().map(|p| w.read_player(p, t));
        let held = player.as_ref().and_then(|p| {
            // Game-side prosthetic action, including remapped controls.
            let input = w.g.ptr(p.modules + 0x80)?;
            let value = f32::from_le_bytes(w.g.bytes(input + 0xec)?);
            value.is_finite().then_some(value > 0.0)
        });
        let spent_tool = tool_use.sample(t, f.as_ref(), held);
        let mut line = rep.line(f.as_ref(), t);
        if f.is_some() {
            line.push_str(&format!(" db={deathblow_clip} db_ninjutsu=1"));
        }
        if line != last || t - sent_at >= 250.0 {
            send(&format!("M\t{clock}\t{line}"));
            last = line;
            sent_at = t;
        }
        if landed {
            send(&format!("A\t{clock}\t{LANDING_CUE}"));
        }
        let tool = f.as_ref().and_then(|facts| facts.tool);
        let axe = player.as_ref().filter(|_| tool.is_some_and(is_loaded_axe));
        if let Some(player) = axe.filter(|_| tool_use.armed && !tool_use.swing_sent) {
            if axe_swing(&w.g, player) == Some(true) {
                tool_use.swing_sent = true;
                let action = match tool {
                    Some(SPARKING_AXE) => "prosthetic.axe.sparking.windup",
                    Some(LAZULITE_AXE) => "prosthetic.axe.lazulite.windup",
                    Some(SPRING_LOAD_AXE) => "prosthetic.axe.upgrade.windup",
                    _ => "prosthetic.axe.swing",
                };
                send(&format!("A\t{clock}\t{action}"));
            }
        }
        let touching = axe.and_then(|p| w.g.i32(p.flags + 0x58)).map(|flags| flags & 0x10 != 0);
        if axe_contact.sample(t, touching, spent_tool.is_some_and(is_loaded_axe)) {
            send(&format!("A\t{clock}\tprosthetic.axe.contact"));
        }
        let spear = tool
            .filter(|id| matches!(*id, LOADED_SPEAR | THRUST_SPEAR | CLEAVE_SPEAR | SPIRAL_SPEAR | LEAPING_FLAME))
            .and_then(|id| SpearSample::read(&w.g, player.as_ref()?, id, spent_tool == Some(id)));
        for action in spear_action.sample(t, spear).into_iter().flatten() {
            send(&format!("A\t{clock}\t{action}"));
        }
        let sabimaru_tool = tool.filter(|id| *id == SABIMARU || is_upgraded_sabimaru(*id));
        if sabimaru_tool != last_sabimaru {
            sabimaru_action = SabimaruAction::default();
            last_sabimaru = sabimaru_tool;
        }
        let sabimaru = player.as_ref()
            .filter(|_| sabimaru_tool.is_some())
            .and_then(|p| read_sabimaru(&w.g, p));
        if let Some(action) = sabimaru_action.sample(t, sabimaru) {
            send(&format!("A\t{clock}\t{action}"));
        }
        let cast = player.as_ref()
            .filter(|_| matches!(tool, Some(DIVINE_ABDUCTION | DOUBLE_DIVINE_ABDUCTION | GOLDEN_VORTEX
                | FINGER_WHISTLE | MOUNTAIN_ECHO | MALCONTENT | CLEAVE_SPEAR | LEAPING_FLAME
                | MIST_RAVEN | AGED_FEATHER_MIST_RAVEN | GREAT_FEATHER_MIST_RAVEN
                | LOADED_SHURIKEN | SPINNING_SHURIKEN | GOUGING_TOP | PHANTOM_KUNAI | SEN_THROW | LAZULITE_SHURIKEN)))
            .and_then(|p| w.g.ptr(p.modules + 0x10))
            .and_then(|module| w.g.animation_ring(module))
            .and_then(|ring| match tool {
                Some(DIVINE_ABDUCTION | DOUBLE_DIVINE_ABDUCTION | GOLDEN_VORTEX) => {
                    ring.recently_started(DIVINE_RELEASE_CLIP)?.then_some("prosthetic.divine.cast")
                }
                Some(id @ (FINGER_WHISTLE | MOUNTAIN_ECHO | MALCONTENT))
                    if ring.recently_started(WHISTLE_CLIP)? || ring.recently_started(WHISTLE_TARGETED_CLIP)? =>
                {
                    tool_use.whistle_tapped = true;
                    match id {
                        FINGER_WHISTLE => Some("prosthetic.whistle.cast"),
                        MOUNTAIN_ECHO => Some("prosthetic.whistle.mountain.tap_start"),
                        _ => Some("prosthetic.whistle.malcontent.tap_start"),
                    }
                }
                Some(CLEAVE_SPEAR | LEAPING_FLAME) if ring.recently_started(SWEEP_SPEAR_THRUST_CLIP)? => Some("prosthetic.spear.sweep.thrust_start"),
                Some(CLEAVE_SPEAR) if ring.recently_started(SWEEP_SPEAR_PREPARE_CLIP)? => Some("prosthetic.spear.cleave.prepare"),
                Some(LEAPING_FLAME) if ring.recently_started(SWEEP_SPEAR_PREPARE_CLIP)? => Some("prosthetic.spear.flame.prepare"),
                Some(id @ (LOADED_SHURIKEN | SPINNING_SHURIKEN | GOUGING_TOP | PHANTOM_KUNAI | SEN_THROW | LAZULITE_SHURIKEN)) => {
                    if ring.recently_started(SHURIKEN_TAP_CLIP)? {
                        Some("prosthetic.shuriken.tap")
                    } else if id != LOADED_SHURIKEN && ring.recently_started(SHURIKEN_WINDUP_CLIP)? {
                        Some(match id {
                            PHANTOM_KUNAI => "prosthetic.shuriken.kunai.windup",
                            SEN_THROW => "prosthetic.shuriken.sen.windup",
                            _ => "prosthetic.shuriken.spin.windup",
                        })
                    } else {
                        None
                    }
                }
                Some(id @ (MIST_RAVEN | AGED_FEATHER_MIST_RAVEN | GREAT_FEATHER_MIST_RAVEN))
                    if ring.recently_started(MIST_RAVEN_WINDUP_CLIP)? || ring.recently_started(MIST_RAVEN_HIT_WINDUP_CLIP)? =>
                {
                    Some(if id == GREAT_FEATHER_MIST_RAVEN {
                        "prosthetic.mist_raven.great.windup"
                    } else {
                        "prosthetic.mist_raven.windup"
                    })
                }
                _ => None,
            });
        if let Some(action) = cast.filter(|_| cast != last_cast) {
            send(&format!("A\t{clock}\t{action}"));
        }
        last_cast = cast;
        if let Some(action) = items.sample(&w.g, player.as_ref()) {
            send(&format!("A\t{clock}\t{action}"));
        }
        let activation = spent_tool.and_then(|id| {
            activation_event(id)
                .or_else(|| tool_use.whistle_echo_event(id, t))
                .or_else(|| (is_upgraded_sabimaru(id) && !sabimaru_action.covers_spend(t))
                    .then_some("prosthetic.upgrade.activate"))
        });
        if let Some(action) = activation {
            send(&format!("A\t{clock}\t{action}"));
        }
        // Contact can clear inside one frame. Sample just this field between the existing
        // state updates, keeping inventory and animation reads on their original cadence.
        if let Some(player) = player.as_ref() {
            let until = std::time::Instant::now() + Duration::from_millis(8);
            loop {
                let touching = w.g.i32(player.flags + 0x58).map(|flags| flags & 0x10 != 0);
                contact.sample(crate::qpc(), Some(player.chr), touching, send);
                let remaining = until.saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                std::thread::sleep(remaining.min(Duration::from_millis(2)));
            }
        } else {
            contact.sample(crate::qpc(), None, None, send);
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[derive(Default)]
struct ContactReport {
    player: Option<u64>,
    previous: Option<bool>,
    last_report: Option<i64>,
}

impl ContactReport {
    fn sample(&mut self, at: i64, player: Option<u64>, touching: Option<bool>, send: &impl Fn(&str)) {
        let was_ready = self.previous.is_some();
        let same_player = self.player == player;
        let edge = same_player && self.previous == Some(false) && touching == Some(true);
        self.previous = touching;
        self.player = player;
        let status = match touching {
            None if was_ready => "off",
            Some(_) if edge => "edge",
            Some(_) if !was_ready || !same_player => "reset",
            Some(_) if self.last_report.is_none_or(|last| crate::ms(at - last) >= 200.0) => "ready",
            _ => return,
        };
        self.last_report = Some(at);
        send(&format!("C\t{at}\t{status}"));
    }
}

#[cfg(test)]
mod tests {
    use super::fake_world::*;
    use super::*;
    use crate::gamemem::fake::*;
    use std::cell::Cell;

    #[test]
    fn upgraded_flame_vents_share_the_sacred_flame_event() {
        assert_eq!(activation_event(FLAME_VENT), Some("prosthetic.flame_vent"));
        for id in [SPRING_LOAD_FLAME_VENT, OKINAGAS_FLAME_VENT, LAZULITE_SACRED_FLAME] {
            assert_eq!(activation_event(id), Some("prosthetic.sacred_flame"));
        }
    }

    #[test]
    fn tool_feedback_requires_a_spend_and_fires_once_per_press() {
        let mut track = ToolUse::default();
        let mut f = Facts { tool: Some(71200), cost: Some(2), emblems: Some(8), ..Facts::default() };
        assert_eq!(track.sample(0.0, Some(&f), Some(false)), None);
        assert_eq!(track.sample(8.0, Some(&f), Some(true)), None);
        assert_eq!(track.sample(16.0, Some(&f), Some(false)), None);
        f.emblems = Some(6);
        assert_eq!(track.sample(24.0, Some(&f), Some(false)), Some(71200));
        f.tool = Some(76000);
        f.cost = Some(1);
        assert_eq!(track.sample(32.0, Some(&f), Some(false)), None);
        f.emblems = Some(5);
        assert_eq!(track.sample(40.0, Some(&f), Some(true)), Some(76000));
        f.emblems = Some(4);
        assert_eq!(track.sample(48.0, Some(&f), Some(true)), None);
        assert_eq!(track.sample(56.0, Some(&f), Some(false)), None);
        assert_eq!(track.sample(64.0, Some(&f), Some(true)), None);
        f.emblems = Some(3);
        assert_eq!(track.sample(72.0, Some(&f), Some(true)), Some(76000));
    }

    #[test]
    fn delayed_whistles_require_a_held_press_without_a_tap_clip() {
        let mut track = ToolUse { pressed_at: 100.0, released_at: Some(240.0), ..ToolUse::default() };
        assert_eq!(activation_event(MOUNTAIN_ECHO), None);
        assert_eq!(activation_event(MALCONTENT), None);
        assert_eq!(track.whistle_echo_event(MOUNTAIN_ECHO, 1000.0), None);
        track.released_at = Some(800.0);
        track.whistle_tapped = true;
        assert_eq!(track.whistle_echo_event(MOUNTAIN_ECHO, 1000.0), None);
        track.whistle_tapped = false;
        assert_eq!(track.whistle_echo_event(MOUNTAIN_ECHO, 1000.0), Some("prosthetic.whistle.mountain.echo_armed"));
        track.released_at = None;
        assert_eq!(track.whistle_echo_event(MALCONTENT, 1000.0), Some("prosthetic.whistle.malcontent.echo_armed"));
        assert_eq!(track.whistle_echo_event(FINGER_WHISTLE, 1000.0), None);
    }

    #[test]
    fn a_delayed_whistle_can_spend_after_an_early_release() {
        let mut track = ToolUse::default();
        let mut f = Facts { tool: Some(MALCONTENT), cost: Some(4), emblems: Some(12), ..Facts::default() };
        track.sample(0.0, Some(&f), Some(false));
        for t in (100..1000).step_by(100) {
            assert_eq!(track.sample(t as f64, Some(&f), Some(true)), None);
        }
        for t in (1000..2600).step_by(100) {
            assert_eq!(track.sample(t as f64, Some(&f), Some(false)), None);
        }
        f.emblems = Some(8);
        let tool = track.sample(2600.0, Some(&f), Some(false)).unwrap();
        assert_eq!(track.whistle_echo_event(tool, 2600.0), Some("prosthetic.whistle.malcontent.echo_armed"));
    }

    #[test]
    fn tool_feedback_discards_a_pending_press_on_tool_switch_or_loading() {
        let mut track = ToolUse::default();
        let mut f = Facts { tool: Some(71200), cost: Some(2), emblems: Some(8), ..Facts::default() };
        track.sample(0.0, Some(&f), Some(false));
        track.sample(8.0, Some(&f), Some(true));
        f.tool = Some(76000);
        f.cost = Some(1);
        f.emblems = Some(7);
        assert_eq!(track.sample(16.0, Some(&f), Some(true)), None);
        track.sample(24.0, Some(&f), Some(false));
        track.sample(32.0, Some(&f), Some(true));
        track.sample(40.0, None, None);
        f.emblems = Some(6);
        assert_eq!(track.sample(48.0, Some(&f), Some(true)), None);
    }

    #[test]
    fn axe_contact_needs_a_fresh_edge_close_to_the_spend() {
        let mut axe = AxeContact::default();
        assert!(!axe.sample(0.0, Some(false), false));
        assert!(!axe.sample(100.0, Some(false), true), "swing and miss");
        assert!(!axe.sample(250.0, Some(true), false), "late sword contact");
        assert!(!axe.sample(300.0, Some(true), true), "an old flag still set");
        assert!(!axe.sample(400.0, Some(false), false));
        assert!(!axe.sample(500.0, Some(false), true));
        assert!(axe.sample(534.0, Some(true), false));
        assert!(!axe.sample(542.0, Some(true), false), "one impact per spend");
        assert!(!axe.sample(600.0, Some(false), false));
        assert!(axe.sample(700.0, Some(true), true), "same sample as debit");
        assert!(!axe.sample(800.0, Some(false), false));
        assert!(!axe.sample(900.0, Some(true), false));
        assert!(axe.sample(908.0, Some(true), true), "contact one poll before debit");
        assert!(!axe.sample(920.0, None, false), "tool changed or player unavailable");
        assert!(!axe.sample(928.0, Some(true), true), "baseline is not a new edge");
    }

    #[test]
    fn all_axes_use_the_axe_feedback_instead_of_generic_activation() {
        for id in [LOADED_AXE, SPRING_LOAD_AXE, SPARKING_AXE, LAZULITE_AXE] {
            assert!(is_loaded_axe(id));
            assert_eq!(activation_event(id), None);
        }
        assert!(!is_loaded_axe(73001));
        assert!(!is_loaded_axe(74000));
    }

    #[test]
    fn axe_swing_uses_the_recent_windup_clip_and_valid_ring_index() {
        let f = world();
        let module = 0x37_0000;
        let g = Game { m: &f, base: BASE };
        let p = g.player().unwrap();
        f.p(p.modules + 0x10, module);
        f.zero(module, 0x100);
        f.i(module + 0xe8, 0);
        let entry = module + 0x20 + 9 * 0x14;
        f.i(entry, 73400100);
        assert_eq!(axe_swing(&g, &p), Some(false), "the later downswing does not retrigger it");
        f.i(entry, AXE_WINDUP_CLIP);
        f.put(entry + 8, &0.017f32.to_le_bytes());
        assert_eq!(axe_swing(&g, &p), Some(true));
        f.put(entry + 8, &0.25f32.to_le_bytes());
        assert_eq!(axe_swing(&g, &p), Some(false), "old wind-up");
        f.i(module + 0xe8, 10);
        assert_eq!(axe_swing(&g, &p), None);
    }

    #[test]
    fn quick_item_starts_follow_a_fresh_clip_for_the_used_goods_id() {
        let f = world();
        let module = 0x37_0000;
        let g = Game { m: &f, base: BASE };
        let p = g.player().unwrap();
        f.p(p.modules + 0x10, module);
        f.zero(module, 0x100);
        let entry = module + 0x20 + 9 * 0x14;
        let mut items = QuickItemStarts::default();
        f.i(p.chr + 0x11c4, GOODS | 3420);
        f.i(entry, 250800); // Ako's clip cannot arm Ungo's sugar.
        f.put(entry + 8, &0.017f32.to_le_bytes());
        assert_eq!(items.sample(&g, Some(&p)), None);
        f.i(entry, 251000);
        assert_eq!(items.sample(&g, Some(&p)), Some("item.ungo.start"));
        assert_eq!(items.sample(&g, Some(&p)), None);
        f.put(entry + 8, &1.0f32.to_le_bytes());
        assert_eq!(items.sample(&g, Some(&p)), None);
        f.put(entry + 8, &0.017f32.to_le_bytes());
        assert_eq!(items.sample(&g, Some(&p)), Some("item.ungo.start"));

        f.i(p.chr + 0x11c0, GOODS | 3321); // The other item field cannot change the attempt.
        assert_eq!(items.sample(&g, Some(&p)), None);
        f.i(p.chr + 0x11c4, GOODS | 3321);
        assert_eq!(items.sample(&g, Some(&p)), Some("item.cancel"));
        f.i(entry, 250005);
        assert_eq!(items.sample(&g, Some(&p)), Some("item.gourd.empty"));
        assert_eq!(items.sample(&g, None), Some("item.cancel"));
        assert_eq!(items.sample(&g, None), None);
    }

    #[test]
    fn spear_thrust_and_pull_are_distinct_and_old_contact_does_not_count() {
        let mut spear = SpearAction::default();
        let s = |thrust, pull, touching| Some(SpearSample { thrust, pull, touching, ..SpearSample::default() });
        assert_eq!(spear.sample(0.0, s(false, false, false)), [None; 2]);
        assert_eq!(spear.sample(10.0, s(true, false, false)), [Some("prosthetic.spear.thrust"), None]);
        assert_eq!(spear.sample(20.0, s(true, false, false)), [None; 2]);
        assert_eq!(spear.sample(150.0, s(false, false, true)), [None, Some("prosthetic.spear.impact")]);
        assert_eq!(spear.sample(400.0, s(false, true, true)), [None; 2]);
        assert_eq!(spear.sample(450.0, s(false, true, true)), [None, Some("prosthetic.spear.pull")]);
        assert_eq!(spear.sample(470.0, s(false, true, true)), [None; 2]);
    }

    #[test]
    fn spear_impact_requires_a_fresh_contact_at_thrust_distance_in_time() {
        let mut spear = SpearAction::default();
        let s = |thrust, touching| Some(SpearSample { thrust, touching, ..SpearSample::default() });
        spear.sample(0.0, s(false, false));
        spear.sample(10.0, s(true, false));
        assert_eq!(spear.sample(20.0, s(true, true)), [None; 2], "contact during wind-up");
        spear.sample(50.0, s(false, false));
        assert_eq!(spear.sample(155.0, s(false, true)), [None, Some("prosthetic.spear.impact")]);
        spear.sample(170.0, s(false, false));
        assert_eq!(spear.sample(200.0, s(false, true)), [None; 2], "only one impact per thrust");
        spear.sample(500.0, s(true, false));
        assert_eq!(spear.sample(825.0, s(false, true)), [None; 2], "late contact");
    }

    #[test]
    fn enhanced_spear_taps_and_charges_track_the_actual_thrust() {
        let mut spear = SpearAction::default();
        let mut sample = SpearSample { tool: CLEAVE_SPEAR, delayed_thrust: true, ..SpearSample::default() };
        spear.sample(0.0, Some(sample));
        sample.thrust = true;
        assert_eq!(spear.sample(100.0, Some(sample)), [None; 2]);
        sample.thrust = false;
        sample.touching = true;
        assert_eq!(spear.sample(220.0, Some(sample)), [None; 2], "still in wind-up");
        sample.touching = false;
        spear.sample(500.0, Some(sample));
        sample.touching = true;
        assert_eq!(spear.sample(630.0, Some(sample)), [None, Some("prosthetic.spear.impact")]);

        let mut sample = SpearSample { tool: SPIRAL_SPEAR, ..SpearSample::default() };
        spear.sample(1000.0, Some(sample));
        sample.thrust = true;
        assert_eq!(spear.sample(1100.0, Some(sample)), [Some("prosthetic.spear.thrust"), None]);
        sample.thrust = false;
        sample.charge_spent = true;
        assert_eq!(spear.sample(1300.0, Some(sample)), [None; 2], "tap already played");
        assert_eq!(spear.sample(2800.0, Some(sample)), [Some("prosthetic.spear.charge.ready"), None]);
        sample.charge_spent = false;
        sample.touching = true;
        assert_eq!(spear.sample(3260.0, Some(sample)), [None, Some("prosthetic.spear.impact")]);
    }

    #[test]
    fn spear_pull_can_grab_on_the_same_or_next_sample() {
        for contact_first in [true, false] {
            let mut spear = SpearAction::default();
            let s = |pull, touching| Some(SpearSample { pull, touching, ..SpearSample::default() });
            assert_eq!(spear.sample(0.0, s(false, false)), [None; 2]);
            let grab = [None, Some("prosthetic.spear.grab")];
            assert_eq!(spear.sample(10.0, s(true, contact_first)), if contact_first { grab } else { [None; 2] });
            assert_eq!(spear.sample(22.0, s(true, true)), if contact_first { [None; 2] } else { grab });
            assert_eq!(spear.sample(68.0, s(false, true)), [None; 2]);
        }
    }

    #[test]
    fn switched_sabimaru_chain_reuses_the_regular_cut_and_finisher_feedback() {
        let mut action = SabimaruAction::default();
        let step = |clip| SABIMARU_CUTS.iter().position(|&(id, _, _)| id == clip);
        action.sample(0.0, Some((None, false)));
        action.sample(10.0, Some((step(75410000), false)));
        assert_eq!(action.sample(560.0, Some((None, false))), None);
        assert_eq!(action.sample(600.0, Some((None, false))), Some("prosthetic.sabimaru.swing"));

        action.sample(800.0, Some((step(75415000), false)));
        assert_eq!(action.sample(1157.0, Some((None, true))), Some("prosthetic.sabimaru.contact"));
        action.sample(1500.0, Some((step(75415050), false)));
        assert_eq!(action.sample(2110.0, Some((None, false))), Some("prosthetic.sabimaru.finisher_swing"));
        assert_eq!(action.sample(2210.0, Some((None, true))), Some("prosthetic.sabimaru.finisher_contact"));
    }

    #[test]
    fn a_known_sabimaru_cut_covers_its_paper_emblem_spend_even_after_contact() {
        let mut action = SabimaruAction::default();
        action.sample(0.0, Some((None, false)));
        action.sample(10.0, Some((Some(0), false)));
        assert!(!action.covers_spend(50.0));
        assert_eq!(action.sample(529.0, Some((None, true))), Some("prosthetic.sabimaru.contact"));
        assert!(action.covers_spend(545.0));
        assert!(!action.covers_spend(700.0));
        action.sample(710.0, None);
        assert!(!action.covers_spend(545.0));
    }

    #[test]
    fn sabimaru_has_one_swing_per_clip_and_contact_only_near_the_cut() {
        let mut action = SabimaruAction::default();
        let s = |clip, contact| Some((clip, contact));
        assert_eq!(action.sample(0.0, s(None, false)), None);
        assert_eq!(action.sample(10.0, s(Some(0), false)), None);
        assert_eq!(action.sample(40.0, s(Some(0), false)), None);
        assert_eq!(action.sample(100.0, s(None, true)), None, "stale contact during wind-up");
        assert_eq!(action.sample(125.0, s(None, false)), None);
        assert_eq!(action.sample(533.0, s(None, false)), Some("prosthetic.sabimaru.swing"));
        assert_eq!(action.sample(550.0, s(None, true)), Some("prosthetic.sabimaru.contact"));
        assert_eq!(action.sample(569.0, s(None, true)), None);
        assert_eq!(action.sample(700.0, s(Some(1), false)), None);
        assert_eq!(action.sample(875.0, s(None, false)), None);
        assert_eq!(action.sample(885.0, s(None, false)), Some("prosthetic.sabimaru.swing"));
        assert_eq!(action.sample(1012.0, s(None, true)), None, "late contact");
        assert_eq!(action.sample(1190.0, s(Some(2), false)), None);
        assert_eq!(action.sample(1345.0, s(None, true)), Some("prosthetic.sabimaru.contact"));
        assert_eq!(action.sample(1400.0, s(None, true)), None, "no delayed swing after contact");
        assert_eq!(action.sample(1600.0, s(Some(5), false)), None);
        assert_eq!(action.sample(1705.0, s(None, false)), Some("prosthetic.sabimaru.finisher_swing"));
        assert_eq!(action.sample(1750.0, s(None, true)), Some("prosthetic.sabimaru.finisher_contact"));
        assert_eq!(action.sample(1765.0, s(None, true)), None);
    }

    #[test]
    fn short_blips_are_ignored_and_real_changes_pass() {
        let mut d = Debounce::default();
        assert!(!d.update(true, 0.0));
        assert!(!d.update(true, 16.0));
        assert!(d.update(true, 24.0));
        assert!(d.update(false, 100.0), "a drop of one sample");
        assert!(d.update(true, 108.0));
        assert!(d.update(false, 200.0));
        assert!(d.update(false, 256.0));
        assert!(!d.update(false, 264.0));
        assert!(!d.update(true, 300.0), "a rise of one sample");
        assert!(!d.update(false, 308.0));
        assert!(!d.update(true, 400.0));
        assert!(d.update(true, 420.0));
    }

    #[test]
    fn everything_is_read_from_the_verified_places() {
        let f = world();
        let mut w = watch(&f);
        let a = w.read(0.0).unwrap();
        assert_eq!(a, Facts { grapple: Some(false), tool: Some(70000), cost: Some(1), emblems: Some(20), slot: Some(Slot { index: 290, handle: 0xb00003e8 }) });
        assert_eq!(a.tool_usable(), Some(true));
        // Only the low byte counts: the three above it hold unrelated data.
        f.put(WMAN + 8, &[1, 0xee, 0xdc, 0xa4]);
        assert_eq!(w.read(8.0).unwrap().grapple, Some(true));
        f.put(WMAN + 8, &[2, 0xee, 0xdc, 0xa4]);
        assert_eq!(w.read(16.0).unwrap().grapple, Some(false));
    }

    #[test]
    fn a_busy_hook_is_not_ready_unless_allowed() {
        let f = world();
        let mut w = watch(&f);
        f.put(WMAN + 8, &[1]);
        f.put(WIRE + 0x10, &[1, 0]);
        assert_eq!(w.read(0.0).unwrap().grapple, Some(false));
        f.put(WIRE + 0x10, &[1, 1]);
        assert_eq!(w.read(8.0).unwrap().grapple, Some(true));
    }

    #[test]
    fn the_cost_follows_the_tool() {
        let f = world();
        let mut w = watch(&f);
        f.i(PGD + 0x31c, 1); // slot 1 holds 77200, which costs 4
        for (emblems, usable) in [(20, true), (4, true), (3, false), (0, false)] {
            f.i(EMBLEM_AT + 4, emblems);
            let a = w.read(0.0).unwrap();
            assert_eq!((a.tool, a.cost, a.tool_usable()), (Some(77200), Some(4), Some(usable)));
        }
        f.i(PGD + 0x31c, 2); // an empty slot
        assert_eq!(w.read(0.0).unwrap().tool_usable(), Some(false));
        f.i(PGD + 0x31c, 3);
        assert_eq!(w.read(0.0).unwrap().tool_usable(), None);
    }

    #[test]
    fn an_unknown_cost_counts_as_one_and_is_asked_again_later() {
        let f = world();
        f.i(PGD + 0x5ec, 71200); // not in the test table
        let mut w = watch(&f);
        let a = w.read(0.0).unwrap();
        assert_eq!((a.cost, a.tool_usable()), (None, Some(true)));
        f.i(EMBLEM_AT + 4, 0);
        assert_eq!(w.read(8.0).unwrap().tool_usable(), Some(false));
        f.i(EMBLEM_AT + 4, 9);
        f.i(PGD + 0x5ec, 70000);
        assert_eq!(w.read(16.0).unwrap().cost, None, "not before the pause is over");
        assert_eq!(w.read(1100.0).unwrap().cost, Some(1));
    }

    #[test]
    fn emblems_vanishing_means_none_only_if_they_were_there() {
        let f = world();
        let mut w = watch(&f);
        assert_eq!(w.read(0.0).unwrap().emblems, Some(20));
        f.i(EMBLEM_AT, 0);
        assert_eq!(w.read(8.0).unwrap().emblems, Some(0));
        f.i(EMBLEM_AT, EMBLEMS);
        f.i(EMBLEM_AT + 4, 5);
        assert_eq!(w.read(16.0).unwrap().emblems, Some(5), "back in the same place");
        let f = world();
        f.i(EMBLEM_AT, 0);
        let a = watch(&f).read(0.0).unwrap();
        assert_eq!((a.emblems, a.tool_usable()), (None, None));
    }

    /// What happened in the game on 2026-12-02: the last emblem was spent, the entry went away,
    /// and a different table further on (id first, then a 1) was read as "one left" for good.
    #[test]
    fn a_table_of_another_shape_is_not_mistaken_for_the_entry() {
        let f = world();
        f.zero(LIST + 0x2000, 0xe000);
        f.i(LIST + 0xe6b0, EMBLEMS);
        f.i(LIST + 0xe6b4, 1);
        let mut w = watch(&f);
        f.i(EMBLEM_AT + 4, 1);
        assert_eq!(w.read(0.0).unwrap().tool_usable(), Some(true));
        f.put(EMBLEM_AT - 4, &[0; 16]);
        for t in [8.0, 600.0, 5000.0] {
            let a = w.read(t).unwrap();
            assert_eq!((a.emblems, a.slot, a.tool_usable()), (Some(0), None, Some(false)));
        }
        // Refilled at an idol: the entry comes back, not necessarily in the same slot.
        f.i(LIST + 0x40, 0xb00003e8u32 as i32);
        f.i(LIST + 0x44, EMBLEMS);
        f.i(LIST + 0x48, 20);
        assert_eq!(w.read(5600.0).unwrap().emblems, Some(20));
    }

    #[test]
    fn an_entry_that_changed_hands_is_not_trusted() {
        let f = world();
        let mut w = watch(&f);
        w.read(0.0);
        f.i(EMBLEM_AT - 4, 0);
        assert_eq!(w.read(8.0).unwrap().emblems, Some(0));
    }

    #[test]
    fn a_list_that_moved_is_found_again_through_its_pointer() {
        let f = world();
        let mut w = watch(&f);
        w.read(0.0);
        let new = LIST + 0x10000;
        f.p(PGD + 0x278 + 0x168 + 0x50, new);
        f.zero(new, 0x2000);
        f.i(new + 0x40, 0xb00003e8u32 as i32);
        f.i(new + 0x44, EMBLEMS);
        f.i(new + 0x48, 7);
        assert_eq!(w.read(8.0).unwrap().emblems, Some(0), "never the stale copy in the old list");
        assert_eq!(w.read(508.0).unwrap().emblems, Some(7));
    }

    #[test]
    fn wrong_classes_turn_into_unknown_not_into_numbers() {
        let f = world();
        f.p(PGD, BASE + 1);
        let a = watch(&f).read(0.0).unwrap();
        assert_eq!((a.tool, a.emblems, a.tool_usable()), (None, None, None));
        let f = world();
        f.p(WIRE, BASE + 1);
        assert_eq!(watch(&f).read(0.0).unwrap().grapple, None);
        let f = world();
        f.p(REPO, BASE + 1);
        assert_eq!(watch(&f).read(0.0).unwrap().cost, None);
        let f = world();
        f.p(P, BASE + 1);
        assert_eq!(watch(&f).read(0.0), None);
    }

    #[test]
    fn report_lines() {
        let mut r = Report::default();
        let f = Facts { grapple: Some(true), tool: Some(70000), cost: Some(1), emblems: Some(3), slot: None };
        assert_eq!(r.line(Some(&f), 0.0), "play\t0\t0\ttool=70000 cost=1 emblems=3 landing=1");
        assert_eq!(r.line(Some(&f), 24.0), "play\t1\t1\ttool=70000 cost=1 emblems=3 landing=1");
        assert_eq!(r.line(None, 32.0), "idle\t0\t0\t");
        assert_eq!(r.line(Some(&f), 40.0), "play\t0\t0\ttool=70000 cost=1 emblems=3 landing=1", "loading resets the debouncing");
        assert_eq!(r.line(Some(&Facts::default()), 48.0), "play\t?\t?\ttool=? cost=? emblems=? landing=1");
    }

    #[test]
    fn garbage_memory_is_survived() {
        let g = Garbage { seed: Cell::new(0x9e3779b97f4a7c15), fixed: fixed() };
        let mut w = Watcher::new(Game { m: &g, base: BASE });
        let (mut r, mut alive) = (Report::default(), 0);
        for n in 0..5000 {
            let f = w.read(n as f64 * 8.0);
            alive += f.is_some() as u32;
            r.line(f.as_ref(), n as f64 * 8.0);
        }
        assert!(alive > 1000, "{alive}");
    }

    /// Feeds a real memory log (SDS_MEMLOG = path) through the debouncing. Not in the repository:
    /// run with `cargo test -p logger -- --ignored replay`.
    #[test]
    #[ignore]
    fn replay_a_real_session() {
        let text = std::fs::read_to_string(std::env::var("SDS_MEMLOG").expect("SDS_MEMLOG")).unwrap();
        let (mut target, mut busy, mut allow, mut d, mut t) = (0, 0, 0, Debounce::default(), 0.0);
        let (mut raw_changes, mut changes, mut was) = (0, 0, false);
        for l in text.lines() {
            let c: Vec<&str> = l.split('\t').collect();
            let (Some(Ok(at)), Some(&"MEM")) = (c.first().map(|x| x.parse::<f64>()), c.get(1)) else { continue };
            while t + 8.0 <= at {
                t += 8.0;
                let now = d.update(target & 255 == 1 && (busy == 0 || allow != 0), t);
                changes += (now != was) as u32;
                was = now;
            }
            let v = || c[4].parse::<i32>().unwrap_or(0);
            match c[2] {
                "wire.target" => {
                    target = v();
                    raw_changes += 1
                }
                "wire.busy" => busy = v(),
                "wire.allow" => allow = v(),
                "P.button3" if c[4] == "1" => println!("press at {at:.0}: raw {} told {}", target & 255, was as u8),
                _ => {}
            }
        }
        println!("raw changes {raw_changes}, reported changes {changes}");
    }
}

#[cfg(test)]
mod fake_world {
    use super::*;
    use crate::gamemem::fake::*;

    pub const BASE: u64 = 0x1_4000_0000;
    const W: u64 = 0x10_0000;
    pub const P: u64 = 0x20_0000;
    const M: u64 = 0x30_0000;
    const F: u64 = 0x31_0000;
    pub const WIRE: u64 = 0x32_0000;
    pub const WMAN: u64 = 0x33_0000;
    pub const PGD: u64 = 0x40_0000;
    pub const LIST: u64 = 0x50_0000;
    pub const EMBLEM_AT: u64 = LIST + 0x1224;
    pub const REPO: u64 = 0x60_0000;
    const CAP: u64 = 0x61_0000;
    const RES: u64 = 0x62_0000;
    const PARAM: u64 = 0x63_0000;

    pub fn watch(f: &Fake) -> Watcher<&Fake> {
        Watcher::new(Game { m: f, base: BASE })
    }
    pub fn fixed() -> Vec<(u64, u64)> {
        vec![
            (BASE + WORLD_CHR_MAN, W),
            (W, BASE + VT_WORLD),
            (W + 0x88, P),
            (P, BASE + VT_PLAYER),
            (P + 0x1ff8, M),
            (P + 0x2000, PGD),
            (M, F),
            (F, BASE + VT_FLAGS),
            (M + 0x130, WIRE),
            (WIRE, BASE + VT_WIRE_MODULE),
            (BASE + WIRE_TARGET_MAN, WMAN),
            (PGD, BASE + VT_PGD),
            (PGD + 0x278 + 0x168, BASE + VT_INVENTORY),
            (BASE + SOLO_PARAM_REPOSITORY, REPO),
            (REPO, BASE + VT_PARAMS),
        ]
    }
    pub fn world() -> Fake {
        let f = Fake::default();
        f.zero(PGD, 0x800);
        f.zero(WIRE, 0x20);
        f.zero(WMAN, 0x10);
        for (a, v) in fixed() {
            f.p(a, v);
        }
        for (slot, id) in [(0, 70000), (1, 77200), (2, 110000)] {
            f.i(PGD + 0x5ec + 8 * slot, id);
        }
        f.p(PGD + 0x278 + 0x168 + 0x50, LIST);
        f.zero(LIST, 0x2000);
        f.i(EMBLEM_AT - 4, 0xb00003e8u32 as i32);
        f.i(EMBLEM_AT, EMBLEMS);
        f.i(EMBLEM_AT + 4, 20);
        f.p(REPO + 0x78, CAP);
        f.p(CAP + 0x70, RES);
        f.p(RES + 0x70, PARAM);
        f.zero(PARAM, 0x2000);
        let rows = [(1000, 9), (69999, 8), (70000, 1), (73000, 2), (77200, 4), (79200, 3)];
        f.put(PARAM + 0xa, &(rows.len() as u16).to_le_bytes());
        for (i, (id, cost)) in rows.iter().enumerate() {
            let (row, data) = (PARAM + 0x40 + 0x18 * i as u64, 0x400 + 0x280 * i as u64);
            f.i(row, *id);
            f.p(row + 8, data);
            f.put(PARAM + data + 0x248, &[*cost]);
        }
        f
    }
}
