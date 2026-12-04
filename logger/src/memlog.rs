// SPDX-License-Identifier: GPL-3.0-or-later

//! Diagnostic, read-only log of game state (cargo feature `memlog`, never in releases).
//!
//! Purpose: find out which of the addresses in docs/MEMORY.md are right, by recording their
//! changes next to the FMOD events. It drives nothing.
//!
//! Rules it keeps:
//!  * only runs if the exe on disk has the one known SHA-256;
//!  * every read is ReadProcessMemory on this process, so a bad address fails instead of crashing;
//!  * nothing is written, no game code is patched, no game function is called;
//!  * every object is found again from the globals each tick, and known classes must have their
//!    expected vtable before any of their fields is trusted.
//!
//! Output: sekiro_mem_<unix time>.tsv next to the DLL, one file per game start.

use crate::gamemem::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const GAME_DATA_MAN: u64 = 0x3d5aac0;
const LOCK_TGT_MAN: u64 = 0x3d78058;
const VT_LOCK: u64 = 0x2a1d678;
const VT_EQUIP: u64 = 0x29c4730;

/// Part of the action-flag module that is copied whole: +0x38 up to +0x78.
const F_FROM: u64 = 0x38;
const F_LEN: usize = 0x40;

const MAX_BYTES: u64 = 64 << 20;

/// What changed, at `t`. `old` is empty the first time.
pub struct Line {
    pub key: String,
    pub old: String,
    pub new: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Rate {
    /// Every change, up to 60 a second per key.
    Every,
    /// At most ten lines a second: values that move continuously.
    Slow,
}

struct Seen {
    value: String,
    logged: f64,
    window: f64,
    in_window: u32,
}

pub struct Sampler<M: Mem> {
    g: Game<M>,
    seen: HashMap<String, Seen>,
    effects: BTreeSet<i32>,
    anims: HashMap<String, (i32, BTreeMap<i32, (f64, f32)>)>,
    items: BTreeMap<u32, u64>,
    next_scan: f64,
    once: bool,
    pub out: Vec<Line>,
    pub suppressed: u64,
    pub flags_module: u64,
    player_animation: Option<u64>,
}

impl<M: Mem> Sampler<M> {
    pub fn new(m: M, base: u64) -> Self {
        Sampler {
            g: Game { m, base },
            seen: HashMap::new(),
            effects: BTreeSet::new(),
            anims: HashMap::new(),
            items: BTreeMap::new(),
            next_scan: 0.0,
            once: false,
            out: vec![],
            suppressed: 0,
            flags_module: 0,
            player_animation: None,
        }
    }

    fn put(&mut self, t: f64, key: &str, value: String, rate: Rate) {
        let mut old = String::new();
        if let Some(s) = self.seen.get_mut(key) {
            if s.value == value || (rate == Rate::Slow && t - s.logged < 100.0) {
                return;
            }
            if t - s.window >= 1000.0 {
                s.window = t;
                s.in_window = 0;
            }
            s.in_window += 1;
            if s.in_window > 60 {
                s.value = value;
                self.suppressed += 1;
                return;
            }
            old = std::mem::replace(&mut s.value, value.clone());
            s.logged = t;
        } else {
            self.seen.insert(key.into(), Seen { value: value.clone(), logged: t, window: t, in_window: 1 });
        }
        self.out.push(Line { key: key.into(), old, new: value });
    }
    fn every(&mut self, t: f64, key: &str, v: Option<impl std::fmt::Display>) {
        let s = v.map(|v| v.to_string()).unwrap_or_else(|| "unreadable".into());
        self.put(t, key, s, Rate::Every);
    }
    fn slow(&mut self, t: f64, key: &str, v: Option<impl std::fmt::Display>) {
        let s = v.map(|v| v.to_string()).unwrap_or_else(|| "unreadable".into());
        self.put(t, key, s, Rate::Slow);
    }

    /// One pass. Returns false while the game has no player (menus, loading).
    pub fn tick(&mut self, t: f64) -> bool {
        let (state, found) = self.locate();
        self.put(t, "state", state, Rate::Every);
        let Some((world, player, modules, flags)) = found else {
            self.flags_module = 0;
            self.player_animation = None;
            self.items.clear();
            return false;
        };
        self.flags_module = flags;
        self.player_animation = self.g.ptr(modules + 0x10);
        if !self.once {
            self.once = true;
            self.describe(t, player, modules);
        }
        self.grapple(t, modules);
        self.character(t, "P", player, modules);
        self.player_only(t, player, modules, flags);
        self.equipment(t, player);
        self.effects(player);
        let target = self.locked(world);
        self.put(t, "locked", target.map(|_| "1".into()).unwrap_or_else(|| "0".into()), Rate::Every);
        if let Some(c) = target {
            if let Some(m) = self.g.ptr(c + 0x1ff8) {
                let id = self.g.i32(c + 0x68);
                self.every(t, "T.id", id);
                self.character(t, "T", c, m);
            }
        }
        true
    }

    fn footstep_phase(&self, name: &str) -> Option<String> {
        if !crate::movement::is_footstep_sound(name) {
            return None;
        }
        let ring = self.g.animation_ring(self.player_animation?)?;
        let next = ring.next();
        if !(0..AnimationRing::LEN).contains(&next) {
            return None;
        }
        let entries: Vec<_> = (1..=AnimationRing::LEN)
            .map(|back| ring.entry((next - back).rem_euclid(AnimationRing::LEN)))
            .filter(|(id, t)| *id > 0 && t.is_finite() && *t >= 0.0)
            .map(|(id, t)| format!("{id}@{t:.4}"))
            .collect();
        Some(entries.join(","))
    }

    fn locate(&self) -> (String, Option<(u64, u64, u64, u64)>) {
        match self.g.player() {
            Ok(p) => ("player".into(), Some((p.world, p.chr, p.modules, p.flags))),
            Err(e) => (e, None),
        }
    }

    /// Written once: facts that settle the open questions about the layout.
    fn describe(&mut self, t: f64, player: u64, modules: u64) {
        for o in (0..0x150u64).step_by(8) {
            if let Some(p) = self.g.ptr(modules + o) {
                let v = self.g.vt(p);
                self.put(t, &format!("once.module+{o:x}"), format!("vt {v:x}"), Rate::Every);
            }
        }
        let a = self.g.ptr(player + 0x2000);
        let b = self.g.ptr(self.g.base + GAME_DATA_MAN).and_then(|g| self.g.ptr(g + 8));
        self.put(t, "once.pgd", format!("same={} vt {:x} expected {VT_PGD:x}", a.is_some() && a == b, a.map(|p| self.g.vt(p)).unwrap_or(0)), Rate::Every);
        if let Some(pgd) = a {
            let hits: Vec<String> =
                (0..0x1800u64).step_by(8).filter(|o| self.g.bytes::<8>(pgd + o).map(u64::from_le_bytes) == Some(self.g.base + VT_EQUIP)).map(|o| format!("{o:x}")).collect();
            self.put(t, "once.equip_game_data_at", format!("[{}]", hits.join(" ")), Rate::Every);
        }
        let w = self.g.ptr(self.g.base + WIRE_TARGET_MAN);
        self.put(t, "once.wire_manager", format!("{} vt {:x}", w.is_some(), w.map(|p| self.g.vt(p)).unwrap_or(0)), Rate::Every);
        let l = self.g.ptr(self.g.base + LOCK_TGT_MAN);
        self.put(t, "once.lock_manager", format!("vt {:x} expected {VT_LOCK:x}", l.map(|p| self.g.vt(p)).unwrap_or(0)), Rate::Every);
    }

    fn grapple(&mut self, t: f64, modules: u64) {
        let target = self.g.ptr(self.g.base + WIRE_TARGET_MAN).and_then(|m| self.g.u8(m + 8));
        let w = self.g.ptr(modules + 0x130);
        let (busy, allow) = (w.and_then(|w| self.g.u8(w + 0x10)), w.and_then(|w| self.g.u8(w + 0x11)));
        let ready = match (target, busy, allow) {
            (Some(s), Some(b), Some(a)) => Some((s == 1 && (b == 0 || a != 0)) as u8),
            _ => None,
        };
        self.every(t, "wire.target", target);
        self.every(t, "wire.busy", busy);
        self.every(t, "wire.allow", allow);
        self.every(t, "wire.READY", ready);
    }

    /// Fields every character has; `k` is P (player) or T (locked target).
    fn character(&mut self, t: f64, k: &str, chr: u64, modules: u64) {
        let _ = chr;
        if let Some(d) = self.g.ptr(modules + 0x18) {
            let v: [Option<i32>; 4] = [0x130, 0x134, 0x148, 0x14c].map(|o| self.g.i32(d + o));
            for (n, v) in ["hp", "hpmax", "posture", "posturemax"].iter().zip(v) {
                self.slow(t, &format!("{k}.{n}"), v);
            }
        }
        if let Some(r) = self.g.ptr(modules + 0x20) {
            for (n, o) in [("poison", 0x10), ("burn", 0x18), ("shock", 0x20)] {
                let v = self.g.i32(r + o);
                self.slow(t, &format!("{k}.{n}"), v);
            }
        }
        if let Some(p) = self.g.ptr(modules) {
            if let Some(b) = self.g.bytes::<F_LEN>(p + F_FROM) {
                self.hit_record(t, k, &b);
            }
        }
        if let Some(a) = self.g.ptr(modules + 0x10) {
            self.animations(t, k, a);
        }
        if let Some(th) = self.g.ptr(modules + 0x88) {
            let kind = self.g.ptr(th + 0x10).and_then(|e| self.g.u16(e + 0x18));
            self.every(t, &format!("{k}.throw"), kind);
        }
    }

    fn hit_record(&mut self, t: f64, k: &str, b: &[u8; F_LEN]) {
        let i = |o: u64| i32_at(b, (o - F_FROM) as usize);
        let s = |o: u64| i16::from_le_bytes(arr(b, (o - F_FROM) as usize));
        for (n, o) in [("dmg_level", 0x38), ("guard_level", 0x3c), ("beh1", 0x40), ("beh2", 0x44), ("element", 0x4c), ("f54", 0x54), ("f58", 0x58), ("DMG_TYPE", 0x5c), ("dir", 0x68), ("f70", 0x70)] {
            self.every(t, &format!("{k}.{n}"), Some(i(o)));
        }
        self.every(t, &format!("{k}.HIT_CONTACT"), Some((i(0x58) >> 4) & 1));
        for (n, o) in [("MY_HIT_GUARDED", 0x60), ("MY_HIT_DEFLECTED", 0x62), ("I_GUARDED", 0x64), ("I_DEFLECTED", 0x66)] {
            self.every(t, &format!("{k}.{n}"), Some(s(o)));
        }
    }

    /// Ten entries of 0x14 bytes from +0x20; +0xe8 is the index written next. Several clips can
    /// be submitted per frame, so an id is logged when it starts (new, restarted, or back after
    /// 150 ms) instead of whenever the newest entry differs.
    fn animations(&mut self, t: f64, k: &str, a: u64) {
        let Some(ring) = self.g.animation_ring(a) else { return };
        let next = ring.next();
        if !(0..AnimationRing::LEN).contains(&next) {
            self.put(t, &format!("{k}.anim"), format!("bad ring index {next}"), Rate::Every);
            return;
        }
        let (head, ids) = self.anims.entry(k.into()).or_insert_with(|| ((next + AnimationRing::LEN - 1) % AnimationRing::LEN, BTreeMap::new()));
        let mut started = vec![];
        let mut i = *head;
        while i != next {
            let (id, to) = ring.entry(i);
            match ids.insert(id, (t, to)) {
                Some((seen, at)) if t - seen < 150.0 && to >= at - 0.001 => {}
                _ => started.push((id, to)),
            }
            i = (i + 1) % AnimationRing::LEN;
        }
        *head = next;
        if ids.len() > 64 {
            ids.retain(|_, (seen, _)| t - *seen < 2000.0);
        }
        for (id, to) in started.into_iter().take(8) {
            self.out.push(Line { key: format!("{k}.anim"), old: String::new(), new: format!("{id} at {to:.3}") });
        }
    }

    fn player_only(&mut self, t: f64, player: u64, modules: u64, flags: u64) {
        let stay = self.g.i32(flags + 0x10).map(|v| v & 1);
        let wire = self.g.i32(flags + 0x10).map(|v| (v >> 21) & 3);
        self.every(t, "P.stay", stay);
        self.every(t, "P.wire_action", wire);
        let lock = self.g.u8(player + 0x1070);
        self.every(t, "P.lock_flag", lock);
        if let Some(p) = self.g.ptr(modules + 0x68) {
            for (n, o) in [("ground_a2", 0xa2), ("ground_929", 0x929), ("a48", 0xa48), ("wall_ab4", 0xab4), ("wall_ab5", 0xab5)] {
                let v = self.g.u8(p + o);
                self.every(t, &format!("P.{n}"), v);
            }
            // Only the sign matters here, and it must not flutter around zero.
            let v = self.g.bytes::<4>(p + 0x164).map(f32::from_le_bytes).map(|v| if v > 1.0 { "up" } else if v < -1.0 { "down" } else { "flat" });
            self.every(t, "P.vertical", v);
        }
        if let Some(r) = self.g.ptr(modules + 0x80) {
            if let Some(b) = self.g.bytes::<{ 0x21 * 4 }>(r + 0xe8) {
                for arm in 0..0x21 {
                    let held = f32::from_le_bytes(arr(&b, arm * 4)) > 0.0;
                    self.every(t, &format!("P.button{arm}"), Some(held as u8));
                }
            }
        }
        let arm: Vec<String> = match self.g.ptr(player + 0x120).and_then(|a| self.g.bytes::<24>(a)) {
            Some(b) => (0..6).map(|i| i32_at(&b, i * 4).to_string()).collect(),
            None => vec!["unreadable".into()],
        };
        self.put(t, "P.arm_style", arm.join(","), Rate::Every);
        for (n, o) in [("item_selected", 0x11c0), ("item_using", 0x11c4), ("item_uses", 0x11c8)] {
            let v = self.g.i32(player + o);
            self.every(t, &format!("P.{n}"), v);
        }
    }

    fn equipment(&mut self, t: f64, player: u64) {
        let Some(pgd) = self.g.ptr(player + 0x2000) else { return };
        if self.g.vt(pgd) != VT_PGD {
            return;
        }
        let equip = pgd + 0x278;
        let slot = self.g.i32(pgd + 0x310 + 0xc);
        self.every(t, "E.active_slot", slot);
        let own = self.g.ptr(player + 0x2140).and_then(|a| self.g.i32(a + 0xc));
        self.every(t, "E.active_slot_chr", own);
        for (name, at) in [("ids", equip + 0x374), ("handles", pgd + 0x310 + 0x24)] {
            let v = match self.g.bytes::<24>(at) {
                Some(b) => (0..6).map(|i| i32_at(&b, i * 4).to_string()).collect::<Vec<_>>().join(","),
                None => "unreadable".into(),
            };
            self.put(t, &format!("E.{name}"), v, Rate::Every);
        }
        self.inventory(t, equip + 0x168);
    }

    /// The entry size is not known for sure, so the goods are searched for by id in the arrays
    /// the inventory points at, and from then on read in place (id checked every time).
    fn inventory(&mut self, t: f64, inv: u64) {
        const GOODS: [(u32, &str); 4] = [(1000, "emblems_1000"), (1001, "emblems_1001"), (3000, "gourd_3000"), (3001, "gourd_3001")];
        for (id, name) in GOODS {
            let Some(&a) = self.items.get(&id) else { continue };
            match self.g.bytes::<8>(a) {
                Some(b) if i32_at(&b, 0) as u32 == 0x4000_0000 | id => self.every(t, &format!("I.{name}"), Some(i32_at(&b, 4))),
                _ => {
                    self.items.remove(&id);
                }
            }
        }
        if self.items.contains_key(&1000) || t < self.next_scan {
            return;
        }
        self.next_scan = t + 10_000.0;
        let Some(table) = self.g.bytes::<0x120>(inv) else { return };
        let mut arrays = BTreeSet::new();
        for o in (0..0x120).step_by(8) {
            let p = u64_at(&table, o);
            if is_ptr(p) {
                arrays.insert((p, o));
            }
        }
        for (p, o) in arrays {
            // 64 KB in 4 KB pages, so a short array still yields its readable part.
            for page in 0..16u64 {
                let Some(b) = self.g.bytes::<4096>(p + page * 4096) else { break };
                for i in (4..4096 - 8).step_by(16) {
                    let id = i32_at(&b, i) as u32;
                    let Some((g, name)) = GOODS.iter().find(|(g, _)| id == 0x4000_0000 | *g) else { continue };
                    let n = i32_at(&b, i + 4);
                    if !(0..=9999).contains(&n) || self.items.contains_key(g) {
                        continue;
                    }
                    self.items.insert(*g, p + page * 4096 + i as u64);
                    self.put(t, &format!("once.{name}"), format!("inv+{o:x} -> +{:x} count {n}", page * 4096 + i as u64), Rate::Every);
                }
            }
        }
    }

    fn effects(&mut self, player: u64) {
        let Some(mut node) = self.g.ptr(player + 0x11d0).and_then(|m| self.g.ptr(m + 8)) else { return };
        let mut now = BTreeSet::new();
        for _ in 0..256 {
            let Some(b) = self.g.bytes::<0x20>(node + 0x58) else { return };
            now.insert(i32_at(&b, 0));
            let next = u64_at(&b, 0x18);
            if next == 0 {
                // Only a list read to its end is believed: the game may be editing it right now.
                for id in now.symmetric_difference(&self.effects) {
                    let on = now.contains(id);
                    self.out.push(Line { key: "P.effect".into(), old: String::new(), new: format!("{}{id}", if on { '+' } else { '-' }) });
                }
                self.effects = now;
                return;
            }
            if next % 8 != 0 {
                return;
            }
            node = next;
        }
    }

    fn locked(&self, world: u64) -> Option<u64> {
        let l = self.g.ptr(self.g.base + LOCK_TGT_MAN)?;
        if self.g.vt(l) != VT_LOCK || self.g.u8(l + 0x2830)? == 0 {
            return None;
        }
        let mut point = self.g.ptr(l + 0x10)?;
        for _ in 0..128 {
            if self.g.u8(point + 0x90)? & 0x20 != 0 {
                let handle = self.g.i32(self.g.ptr(point + 0x88)? + 0x78)? as u32;
                let (group, index) = ((handle >> 14) & 63, handle & 16383);
                let groups = self.g.i32(self.g.ptr(world + 0x10)? + 0x18)?.checked_add(3)?;
                if handle >> 28 != 1 || group as i64 >= groups as i64 {
                    return None;
                }
                let bucket = self.g.ptr(world + 0x518 + group as u64 * 8)?;
                let count = self.g.i32(bucket)?;
                if count > 256 || index as i64 >= count as i64 {
                    return None;
                }
                let chr = self.g.ptr(self.g.ptr(bucket + 8)? + index as u64 * 0x38)?;
                return (self.g.i32(chr + 8)? as u32 == handle).then_some(chr);
            }
            point = self.g.ptr(point + 0x80)?;
        }
        None
    }
}

// ---------------------------------------------------------------- FMOD events

struct Event {
    t: i64,
    name: [u8; 56],
    flags: Option<[u8; F_LEN]>,
}

static EVENTS: OnceLock<SyncSender<Event>> = OnceLock::new();
static FLAGS: AtomicUsize = AtomicUsize::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);

/// Called from the FMOD hook. Also takes a copy of the hit record at that very moment, in case
/// the game clears it again within the frame and the sampling thread never sees it.
pub fn on_event(t: i64, name: &[u8; 56]) {
    let Some(tx) = EVENTS.get() else { return };
    let f = FLAGS.load(Relaxed) as u64;
    let mut b = [0u8; F_LEN];
    let flags = (f != 0 && ThisProcess.read(f + F_FROM, &mut b)).then_some(b);
    if tx.try_send(Event { t, name: *name, flags }).is_err() {
        LOST.fetch_add(1, Relaxed);
    }
}

// ---------------------------------------------------------------- thread

pub fn start(dir: std::path::PathBuf, t0: i64) {
    let _ = std::thread::Builder::new().name("probe-mem".into()).spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&dir, t0)));
        // Whatever ended the thread, the hook must stop reading.
        FLAGS.store(0, SeqCst);
        if r.is_err() {
            let _ = std::fs::write(dir.join("sekiro_mem_panic.txt"), "the memory log stopped on an internal error\r\n");
        }
    });
}

fn run(dir: &std::path::Path, t0: i64) -> std::io::Result<()> {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut w = BufWriter::new(File::create(dir.join(format!("sekiro_mem_{unix}.tsv")))?);
    writeln!(w, "# read-only memory log, t0_qpc={t0}")?;
    let began = Instant::now();
    let hash = exe_hash()?;
    writeln!(w, "# exe sha256 {hash} ({:.0} ms)", began.elapsed().as_secs_f64() * 1000.0)?;
    if hash != EXE_SHA256 {
        writeln!(w, "# unknown build: nothing is read")?;
        return w.flush();
    }
    let base = exe_base();
    let (tx, rx) = sync_channel(4096);
    let _ = EVENTS.set(tx);
    writeln!(w, "ms\tkind\tkey\told\tnew")?;
    sample(Sampler::new(ThisProcess, base), w, rx, t0)
}

fn sample(mut s: Sampler<ThisProcess>, mut w: impl Write, rx: Receiver<Event>, t0: i64) -> std::io::Result<()> {
    let mut written = 0u64;
    let (mut last_flush, mut last_stats) = (Instant::now(), Instant::now());
    let (mut ticks, mut cost, mut worst, mut gap) = (0u32, 0.0f64, 0.0f64, 0.0f64);
    let mut prev = crate::qpc();
    loop {
        let start = crate::qpc();
        gap = gap.max(crate::ms(start - prev));
        prev = start;
        let t = crate::ms(start - t0);
        let alive = s.tick(t);
        FLAGS.store(s.flags_module as usize, Relaxed);
        let d = crate::ms(crate::qpc() - start);
        ticks += 1;
        cost += d;
        worst = worst.max(d);
        let mut text = String::new();
        for l in s.out.drain(..) {
            text += &format!("{t:.2}\tMEM\t{}\t{}\t{}\n", l.key, l.old, l.new);
        }
        while let Ok(e) = rx.try_recv() {
            let hit = match &e.flags {
                Some(b) => {
                    let i = |o: u64| i32_at(b, (o - F_FROM) as usize);
                    let h = |o: u64| i16::from_le_bytes(arr(b, (o - F_FROM) as usize));
                    format!("type={} level={} f58={:x} guarded={} deflected={} i_guarded={} i_deflected={}", i(0x5c), i(0x38), i(0x58), h(0x60), h(0x62), h(0x64), h(0x66))
                }
                None => String::new(),
            };
            let event_ms = crate::ms(e.t - t0);
            let name = crate::txt(&e.name);
            text += &format!("{event_ms:.2}\tEVENT\t{name}\t\t{hit}\n");
            let sampled = crate::qpc();
            if let Some(phase) = s.footstep_phase(&name) {
                text += &format!("{event_ms:.2}\tSTEP_PHASE\t{name}\t{:.2}\t{phase}\n", crate::ms(sampled - e.t));
            }
        }
        if last_stats.elapsed().as_secs() >= 10 {
            text += &format!(
                "# stats ticks={ticks} avg_ms={:.3} worst_ms={worst:.2} longest_gap_ms={gap:.1} suppressed={} lost_events={}\n",
                cost / ticks as f64,
                std::mem::take(&mut s.suppressed),
                LOST.swap(0, Relaxed)
            );
            (ticks, cost, worst, gap) = (0, 0.0, 0.0, 0.0);
            last_stats = Instant::now();
        }
        w.write_all(text.as_bytes())?;
        // Threads are simply killed when the game exits: lose at most a second.
        if last_flush.elapsed().as_secs() >= 1 {
            w.flush()?;
            last_flush = Instant::now();
        }
        written += text.len() as u64;
        if written > MAX_BYTES {
            writeln!(w, "# size limit reached, stopping")?;
            return w.flush();
        }
        std::thread::sleep(Duration::from_millis(if alive { 2 } else { 100 }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamemem::fake::*;
    use std::cell::Cell;

    const BASE: u64 = 0x1_4000_0000;

    const W: u64 = 0x10_0000;
    const P: u64 = 0x20_0000;
    const M: u64 = 0x30_0000;
    const F: u64 = 0x31_0000;
    const WIRE: u64 = 0x32_0000;
    const WMAN: u64 = 0x33_0000;
    const DATA: u64 = 0x34_0000;
    const ANIM: u64 = 0x35_0000;
    const PGD: u64 = 0x40_0000;
    const INV: u64 = 0x50_0000;

    fn world() -> Fake {
        let f = Fake::default();
        f.p(BASE + WORLD_CHR_MAN, W);
        f.p(W, BASE + VT_WORLD);
        f.p(W + 0x88, P);
        f.zero(P, 0x2200);
        f.p(P, BASE + VT_PLAYER);
        f.p(P + 0x1ff8, M);
        f.p(P + 0x2000, PGD);
        f.zero(M, 0x150);
        f.zero(F, 0x80);
        f.p(F, BASE + VT_FLAGS);
        f.p(M, F);
        f.p(M + 0x130, WIRE);
        f.zero(WIRE, 0x20);
        f.p(BASE + WIRE_TARGET_MAN, WMAN);
        f.zero(WMAN, 0x10);
        f.p(M + 0x18, DATA);
        f.zero(DATA, 0x200);
        f.p(M + 0x10, ANIM);
        f.zero(ANIM, 0x100);
        f.zero(PGD, 0x800);
        f.p(PGD, BASE + VT_PGD);
        f
    }
    fn lines<M: Mem>(s: &mut Sampler<M>, t: f64) -> Vec<(String, String)> {
        s.tick(t);
        s.out.drain(..).map(|l| (l.key, l.new)).collect()
    }
    fn get<'a>(l: &'a [(String, String)], k: &str) -> Option<&'a str> {
        l.iter().find(|x| x.0 == k).map(|x| x.1.as_str())
    }

    #[test]
    fn grapple_needs_a_target_and_a_free_hook() {
        let f = world();
        let mut s = Sampler::new(&f, BASE);
        assert_eq!(get(&lines(&mut s, 0.0), "wire.READY"), Some("0"));
        f.i(WMAN + 8, 1);
        assert_eq!(get(&lines(&mut s, 2.0), "wire.READY"), Some("1"));
        f.put(WIRE + 0x10, &[1]);
        assert_eq!(get(&lines(&mut s, 4.0), "wire.READY"), Some("0"));
        f.put(WIRE + 0x11, &[1]);
        assert_eq!(get(&lines(&mut s, 6.0), "wire.READY"), Some("1"));
        f.i(WMAN + 8, 2);
        assert_eq!(get(&lines(&mut s, 8.0), "wire.READY"), Some("0"));
        assert!(lines(&mut s, 10.0).is_empty(), "unchanged values are not repeated");
    }

    #[test]
    fn hit_record_fields_come_from_their_own_offsets() {
        let f = world();
        let mut s = Sampler::new(&f, BASE);
        lines(&mut s, 0.0);
        f.i(F + 0x5c, 1000);
        f.put(F + 0x62, &7i16.to_le_bytes());
        f.put(F + 0x66, &(-1i16).to_le_bytes());
        f.i(F + 0x58, 0x10);
        let l = lines(&mut s, 2.0);
        assert_eq!(get(&l, "P.DMG_TYPE"), Some("1000"));
        assert_eq!(get(&l, "P.MY_HIT_DEFLECTED"), Some("7"));
        assert_eq!(get(&l, "P.I_DEFLECTED"), Some("-1"));
        assert_eq!(get(&l, "P.HIT_CONTACT"), Some("1"));
        assert_eq!(get(&l, "P.MY_HIT_GUARDED"), None);
    }

    #[test]
    fn wrong_vtables_and_missing_objects_stop_the_walk() {
        for (at, state) in [(W, "world vtable"), (P, "player vtable"), (F, "flag module vtable")] {
            let f = world();
            f.p(at, BASE + 0x1234);
            let mut s = Sampler::new(&f, BASE);
            let l = lines(&mut s, 0.0);
            assert_eq!(l.len(), 1);
            assert!(l[0].1.starts_with(state), "{}", l[0].1);
            assert_eq!(s.flags_module, 0);
        }
        let f = Fake::default();
        assert_eq!(get(&lines(&mut Sampler::new(&f, BASE), 0.0), "state"), Some("no world"));
    }

    #[test]
    fn the_player_vanishing_unpublishes_the_module() {
        let f = world();
        let mut s = Sampler::new(&f, BASE);
        assert!(s.tick(0.0));
        assert_eq!(s.flags_module, F);
        f.p(W + 0x88, 0);
        assert!(!s.tick(2.0));
        assert_eq!(s.flags_module, 0);
    }

    #[test]
    fn animations_are_read_from_the_ring() {
        let f = world();
        let e = |i: u64, id: i32, at: f32| {
            f.i(ANIM + 0x20 + i * 0x14, id);
            f.put(ANIM + 0x20 + i * 0x14 + 8, &at.to_le_bytes());
        };
        f.i(ANIM + 0xe8, 0);
        let mut s = Sampler::new(&f, BASE);
        lines(&mut s, 0.0);
        e(0, 202000, 0.016);
        f.i(ANIM + 0xe8, 1);
        assert_eq!(get(&lines(&mut s, 16.0), "P.anim"), Some("202000 at 0.016"));
        e(1, 202000, 0.033);
        f.i(ANIM + 0xe8, 2);
        assert_eq!(get(&lines(&mut s, 33.0), "P.anim"), None, "the same clip going on");
        assert_eq!(s.footstep_phase("c000002030").as_deref(), Some("202000@0.0330,202000@0.0160"));
        assert!(s.footstep_phase("c000002113").is_none());
        e(2, 202000, 0.0);
        f.i(ANIM + 0xe8, 3);
        assert_eq!(get(&lines(&mut s, 50.0), "P.anim"), Some("202000 at 0.000"), "restarted");
        f.i(ANIM + 0xe8, 10);
        assert_eq!(get(&lines(&mut s, 66.0), "P.anim"), Some("bad ring index 10"));
    }

    #[test]
    fn effects_report_additions_and_removals_and_survive_a_cycle() {
        let f = world();
        let (mgr, a, b) = (0x60_0000u64, 0x61_0000u64, 0x62_0000u64);
        f.p(P + 0x11d0, mgr);
        f.p(mgr + 8, a);
        f.zero(a, 0x80);
        f.zero(b, 0x80);
        f.i(a + 0x58, 11);
        let mut s = Sampler::new(&f, BASE);
        assert_eq!(get(&lines(&mut s, 0.0), "P.effect"), Some("+11"));
        f.p(a + 0x70, b);
        f.i(b + 0x58, 105010);
        assert_eq!(get(&lines(&mut s, 2.0), "P.effect"), Some("+105010"));
        f.p(b + 0x70, a);
        assert_eq!(get(&lines(&mut s, 4.0), "P.effect"), None, "a cycle is not believed");
        f.p(b + 0x70, 0);
        f.p(a + 0x70, 0);
        assert_eq!(get(&lines(&mut s, 6.0), "P.effect"), Some("-105010"));
    }

    #[test]
    fn goods_are_found_followed_and_dropped() {
        let f = world();
        f.p(PGD + 0x278 + 0x168 + 0x18, INV);
        f.zero(INV, 0x2000);
        f.i(INV + 0x124, 0x4000_03e8);
        f.i(INV + 0x128, 15);
        let mut s = Sampler::new(&f, BASE);
        assert_eq!(get(&lines(&mut s, 0.0), "once.emblems_1000"), Some("inv+18 -> +124 count 15"));
        assert_eq!(get(&lines(&mut s, 2.0), "I.emblems_1000"), Some("15"));
        f.i(INV + 0x128, 14);
        assert_eq!(get(&lines(&mut s, 4.0), "I.emblems_1000"), Some("14"));
        f.i(INV + 0x124, 0);
        assert_eq!(get(&lines(&mut s, 6.0), "I.emblems_1000"), None);
        assert!(s.items.is_empty());
    }

    #[test]
    fn locked_target_is_resolved_by_handle_and_checked() {
        let f = world();
        let (l, pt, acc, info, bucket, arrp, chr, tm) = (0x70_0000u64, 0x71_0000u64, 0x72_0000u64, 0x73_0000u64, 0x74_0000u64, 0x75_0000u64, 0x76_0000u64, 0x77_0000u64);
        let handle: u32 = 1 << 28 | 2 << 14 | 3;
        f.p(BASE + LOCK_TGT_MAN, l);
        f.p(l, BASE + VT_LOCK);
        f.p(l + 0x10, pt);
        f.put(l + 0x2830, &[1]);
        f.zero(pt, 0x98);
        f.put(pt + 0x90, &[0x20]);
        f.p(pt + 0x88, acc);
        f.i(acc + 0x78, handle as i32);
        f.p(W + 0x10, info);
        f.i(info + 0x18, 0);
        f.p(W + 0x518 + 16, bucket);
        f.i(bucket, 4);
        f.p(bucket + 8, arrp);
        f.p(arrp + 3 * 0x38, chr);
        f.i(chr + 8, handle as i32);
        f.i(chr + 0x68, 1020);
        f.p(chr + 0x1ff8, tm);
        f.p(tm + 0x18, DATA);
        let mut s = Sampler::new(&f, BASE);
        let o = lines(&mut s, 0.0);
        assert_eq!((get(&o, "locked"), get(&o, "T.id")), (Some("1"), Some("1020")));
        f.i(chr + 8, 5);
        assert_eq!(get(&lines(&mut s, 2.0), "locked"), Some("0"), "a stale handle is refused");
    }

    #[test]
    fn floods_are_limited_and_slow_values_throttled() {
        let f = world();
        let mut s = Sampler::new(&f, BASE);
        lines(&mut s, 0.0);
        let (mut types, mut hps) = (0, 0);
        for n in 1..400 {
            f.i(F + 0x5c, n);
            f.i(DATA + 0x130, n);
            let l = lines(&mut s, 2.0 * n as f64);
            types += get(&l, "P.DMG_TYPE").is_some() as u32;
            hps += get(&l, "P.hp").is_some() as u32;
        }
        assert!(types <= 60 && types > 50, "{types}");
        assert!((5..=8).contains(&hps), "{hps}");
        assert!(s.suppressed > 300);
    }

    #[test]
    fn garbage_memory_is_survived() {
        let g = Garbage {
            seed: Cell::new(0x9e3779b97f4a7c15),
            fixed: vec![
                (BASE + WORLD_CHR_MAN, W),
                (W, BASE + VT_WORLD),
                (W + 0x88, P),
                (P, BASE + VT_PLAYER),
                (P + 0x1ff8, M),
                (P + 0x2000, PGD),
                (M, F),
                (F, BASE + VT_FLAGS),
                (PGD, BASE + VT_PGD),
                (BASE + LOCK_TGT_MAN, 0x70_0000),
                (0x70_0000, BASE + VT_LOCK),
            ],
        };
        let mut s = Sampler::new(&g, BASE);
        let mut alive = 0;
        for n in 0..5000 {
            alive += s.tick(n as f64 * 2.0) as u32;
            s.out.clear();
        }
        assert!(alive > 1000, "the test must reach the deep reads: {alive}");
        assert!(s.seen.len() < 500, "keys must stay bounded: {}", s.seen.len());
    }
}
