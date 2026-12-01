// SPDX-License-Identifier: GPL-3.0-or-later

//! Tells the companion whether the grapple and the prosthetic tool can be used right now, so the
//! triggers only resist when there is something to do. Read-only, see gamemem.rs.
//!
//! One datagram on every change and at least every 250 ms:
//!   M <qpc> <play|idle|off> <L2> <R2> <details>
//! L2 / R2: 1 usable, 0 not usable, ? unknown (the companion then keeps its resting effect).
//! idle = no player (menus, loading). off = unknown game build: nothing is read at all.

use crate::gamemem::*;
use std::time::Duration;

/// Goods ids as they appear in the inventory.
const GOODS: i32 = 0x4000_0000;
const EMBLEMS: i32 = GOODS | 1000;
const EMBLEMS_STORED: i32 = GOODS | 1001;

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

    pub fn read(&mut self, t: f64) -> Option<Facts> {
        let p = self.g.player().ok()?;
        let mut f = Facts { grapple: self.grapple(&p), ..Facts::default() };
        let Some(pgd) = self.g.ptr(p.chr + 0x2000).filter(|a| self.g.vt(*a) == VT_PGD) else { return Some(f) };
        f.tool = self.tool(pgd);
        if let Some(id) = f.tool.filter(|id| *id != 0) {
            f.cost = self.cost(id, t);
        }
        f.emblems = self.emblems(pgd, t);
        f.slot = self.at.filter(|_| f.emblems > Some(0));
        Some(f)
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
        format!("play\t{l}\t{r}\ttool={} cost={} emblems={}{slot}", n(f.tool), n(f.cost), n(f.emblems))
    }
}

pub fn start(dest: &'static str) {
    let _ = std::thread::Builder::new().name("probe-state".into()).spawn(move || {
        let Ok(sock) = std::net::UdpSocket::bind("127.0.0.1:0") else { return };
        let _ = sock.set_nonblocking(true);
        let send = |s: &str| {
            let _ = sock.send_to(format!("M\t{}\t{s}", crate::qpc()).as_bytes(), dest);
        };
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&send)));
        // Unknown build or an internal error: say so, the companion falls back to resting effects.
        drop(ok);
        loop {
            send("off\t?\t?\t");
            std::thread::sleep(Duration::from_millis(1000));
        }
    });
}

fn run(send: &impl Fn(&str)) {
    if exe_hash().map_or(true, |h| h != EXE_SHA256) {
        return;
    }
    let mut w = Watcher::new(Game { m: ThisProcess, base: exe_base() });
    let mut rep = Report::default();
    let (mut last, mut sent_at) = (String::new(), f64::MIN);
    loop {
        let t = crate::ms(crate::qpc());
        let f = w.read(t);
        let line = rep.line(f.as_ref(), t);
        if line != last || t - sent_at >= 250.0 {
            send(&line);
            last = line;
            sent_at = t;
        }
        std::thread::sleep(Duration::from_millis(if f.is_some() { 8 } else { 100 }));
    }
}

#[cfg(test)]
mod tests {
    use super::fake_world::*;
    use super::*;
    use crate::gamemem::fake::*;
    use std::cell::Cell;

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
        assert_eq!(r.line(Some(&f), 0.0), "play\t0\t0\ttool=70000 cost=1 emblems=3");
        assert_eq!(r.line(Some(&f), 24.0), "play\t1\t1\ttool=70000 cost=1 emblems=3");
        assert_eq!(r.line(None, 32.0), "idle\t0\t0\t");
        assert_eq!(r.line(Some(&f), 40.0), "play\t0\t0\ttool=70000 cost=1 emblems=3", "loading resets the debouncing");
        assert_eq!(r.line(Some(&Facts::default()), 48.0), "play\t?\t?\ttool=? cost=? emblems=?");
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
