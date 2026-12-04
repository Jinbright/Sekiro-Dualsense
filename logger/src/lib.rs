// SPDX-License-Identifier: GPL-3.0-or-later

//! Sekiro phase-0 event logger, loaded as xinput1_3.dll (proxy).
//!
//! What it does:
//!  * forwards every XInput export to System32\xinput1_3.dll, and records button
//!    changes and rumble writes as context for the sound log;
//!  * inside the game process only, hooks three FMOD Event functions in
//!    fmod_event64.dll (never sekiro.exe) and records each sound event;
//!  * on the one known game build, reads (never writes) a few values of the game's memory:
//!    can the grapple and the prosthetic tool be used right now (state.rs).
//!
//! It never changes what the game does: every hook calls the original.
//! Log: sekiro_probe.tsv next to this DLL. Deleting the DLL undoes everything.

#![allow(non_snake_case, non_upper_case_globals, clippy::missing_safety_doc)]

mod deathblow;
mod gamemem;
mod hook;
#[cfg(feature = "memlog")]
mod memlog;
mod movement;
mod sha256;
mod state;

use std::ffi::{c_char, c_void};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering::*};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::OnceLock;
use std::time::Duration;

/// Where the companion listens.
const COMPANION: &str = "127.0.0.1:47813";

type HMODULE = *mut c_void;
type BOOL = i32;

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleA(name: *const u8) -> HMODULE;
    fn GetModuleFileNameW(h: HMODULE, buf: *mut u16, n: u32) -> u32;
    fn GetProcAddress(h: HMODULE, name: *const u8) -> *mut c_void;
    fn LoadLibraryExW(name: *const u16, f: *mut c_void, flags: u32) -> HMODULE;
    fn QueryPerformanceCounter(v: *mut i64) -> BOOL;
    fn QueryPerformanceFrequency(v: *mut i64) -> BOOL;
    fn DisableThreadLibraryCalls(h: HMODULE) -> BOOL;
    fn GetCurrentThreadId() -> u32;
    fn GetSystemDirectoryW(buf: *mut u16, n: u32) -> u32;
}

pub fn qpc() -> i64 {
    let mut v = 0;
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}
pub fn qpf() -> f64 {
    let mut v = 0;
    unsafe { QueryPerformanceFrequency(&mut v) };
    v as f64
}
pub fn ms(ticks: i64) -> f64 {
    ticks as f64 * 1000.0 / qpf()
}

#[derive(Clone, Copy)]
struct Vec3([f32; 3]);

#[derive(Clone, Copy)]
enum Rec {
    Start { t: i64, tid: u32, ev: usize, res: i32, name: [u8; 56], group: [u8; 40], cat: [u8; 32], pos: Option<Vec3>, lis: Vec3, fwd: Vec3 },
    Stop { t: i64, ev: usize, immediate: bool },
    Rumble { t: i64, user: u32, l: u16, r: u16 },
    Pad { t: i64, buttons: u16, lt: u8, rt: u8 },
}

static TX: OnceLock<SyncSender<Rec>> = OnceLock::new();
static DROPPED: AtomicU32 = AtomicU32::new(0);
static STARTS: AtomicU32 = AtomicU32::new(0);
static SELFTEST: AtomicBool = AtomicBool::new(false);
static GETSTATE_CALLS: AtomicU32 = AtomicU32::new(0);
static T0: AtomicI64 = AtomicI64::new(0);
static HMOD: AtomicUsize = AtomicUsize::new(0);
static LISTENER: [AtomicU32; 6] = [const { AtomicU32::new(0) }; 6];

fn push(r: Rec) {
    if let Some(tx) = TX.get() {
        if tx.try_send(r).is_err() {
            DROPPED.fetch_add(1, Relaxed);
        }
    }
}

// ---------------------------------------------------------------- FMOD

type EvFn = extern "system" fn(*mut c_void) -> i32;
type EvStop = extern "system" fn(*mut c_void, bool) -> i32;
type SetListener = extern "system" fn(*mut c_void, i32, *const f32, *const f32, *const f32, *const f32) -> i32;
type GetInfo = extern "system" fn(*mut c_void, *mut i32, *mut *const c_char, *mut c_void) -> i32;
type GetPtr = extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
type Info2 = extern "system" fn(*mut c_void, *mut i32, *mut *const c_char) -> i32;
type Get3D = extern "system" fn(*mut c_void, *mut f32, *mut f32, *mut f32) -> i32;

static ORIG_START: AtomicUsize = AtomicUsize::new(0);
static ORIG_STOP: AtomicUsize = AtomicUsize::new(0);
static ORIG_LIS: AtomicUsize = AtomicUsize::new(0);
static F_GETINFO: AtomicUsize = AtomicUsize::new(0);
static F_GETCAT: AtomicUsize = AtomicUsize::new(0);
static F_CATINFO: AtomicUsize = AtomicUsize::new(0);
static F_GETGRP: AtomicUsize = AtomicUsize::new(0);
static F_GRPINFO: AtomicUsize = AtomicUsize::new(0);
static F_GET3D: AtomicUsize = AtomicUsize::new(0);

fn copy_name<const N: usize>(p: *const c_char) -> [u8; N] {
    let mut out = [0u8; N];
    if p.is_null() {
        return out;
    }
    // Bounded copy: never reads past N-1 bytes looking for the terminator.
    unsafe {
        for i in 0..N - 1 {
            let c = *p.add(i) as u8;
            if c == 0 {
                break;
            }
            out[i] = if c == b'\t' || c == b'\n' { b'_' } else { c };
        }
    }
    out
}

unsafe fn f<T: Copy>(a: &AtomicUsize) -> Option<T> {
    let v = a.load(Relaxed);
    (v != 0).then(|| std::mem::transmute_copy::<usize, T>(&v))
}

unsafe fn describe(ev: *mut c_void, t: i64, res: i32) -> Rec {
    let mut r = Rec::Start { t, tid: GetCurrentThreadId(), ev: ev as usize, res, name: [0; 56], group: [0; 40], cat: [0; 32], pos: None, lis: Vec3([0.0; 3]), fwd: Vec3([0.0; 3]) };
    if let Rec::Start { name, group, cat, pos, lis, fwd, .. } = &mut r {
        let mut p: *const c_char = std::ptr::null();
        let mut idx = 0;
        if let Some(g) = f::<GetInfo>(&F_GETINFO) {
            if g(ev, &mut idx, &mut p, std::ptr::null_mut()) == 0 {
                *name = copy_name(p);
            }
        }
        let mut sub: *mut c_void = std::ptr::null_mut();
        if let Some(g) = f::<GetPtr>(&F_GETCAT) {
            if g(ev, &mut sub) == 0 && !sub.is_null() {
                if let Some(i) = f::<Info2>(&F_CATINFO) {
                    p = std::ptr::null();
                    if i(sub, &mut idx, &mut p) == 0 {
                        *cat = copy_name(p);
                    }
                }
            }
        }
        sub = std::ptr::null_mut();
        if let Some(g) = f::<GetPtr>(&F_GETGRP) {
            if g(ev, &mut sub) == 0 && !sub.is_null() {
                if let Some(i) = f::<Info2>(&F_GRPINFO) {
                    p = std::ptr::null();
                    if i(sub, &mut idx, &mut p) == 0 {
                        *group = copy_name(p);
                    }
                }
            }
        }
        if let Some(g) = f::<Get3D>(&F_GET3D) {
            let mut v = [0f32; 3];
            if g(ev, v.as_mut_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
                *pos = Some(Vec3(v));
            }
        }
        let ld = |i: usize| f32::from_bits(LISTENER[i].load(Relaxed));
        *lis = Vec3([ld(0), ld(1), ld(2)]);
        *fwd = Vec3([ld(3), ld(4), ld(5)]);
    }
    r
}

extern "system" fn hk_start(ev: *mut c_void) -> i32 {
    let t = qpc();
    let orig: EvFn = unsafe { std::mem::transmute(ORIG_START.load(Relaxed)) };
    let res = orig(ev);
    STARTS.fetch_add(1, Relaxed);
    if !TX.get().is_none() {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let r = unsafe { describe(ev, t, res) };
            #[cfg(feature = "memlog")]
            if let Rec::Start { name, .. } = &r {
                memlog::on_event(t, name);
            }
            push(r)
        }));
    }
    res
}

extern "system" fn hk_stop(ev: *mut c_void, imm: bool) -> i32 {
    let t = qpc();
    let orig: EvStop = unsafe { std::mem::transmute(ORIG_STOP.load(Relaxed)) };
    let r = orig(ev, imm);
    push(Rec::Stop { t, ev: ev as usize, immediate: imm });
    r
}

extern "system" fn hk_listener(es: *mut c_void, n: i32, pos: *const f32, vel: *const f32, fwd: *const f32, up: *const f32) -> i32 {
    unsafe {
        if n == 0 && !pos.is_null() && !fwd.is_null() {
            for i in 0..3 {
                LISTENER[i].store((*pos.add(i)).to_bits(), Relaxed);
                LISTENER[3 + i].store((*fwd.add(i)).to_bits(), Relaxed);
            }
        }
    }
    let orig: SetListener = unsafe { std::mem::transmute(ORIG_LIS.load(Relaxed)) };
    orig(es, n, pos, vel, fwd, up)
}

unsafe fn install() -> Vec<String> {
    let mut notes = vec![];
    let m = GetModuleHandleA(b"fmod_event64.dll\0".as_ptr());
    if m.is_null() {
        notes.push("fmod_event64.dll not loaded in this process; hooks skipped".into());
        return notes;
    }
    let sym = |s: &str| {
        let z = format!("{s}\0");
        GetProcAddress(m, z.as_ptr())
    };
    for (slot, name) in [
        (&F_GETINFO, "?getInfo@Event@FMOD@@QEAA?AW4FMOD_RESULT@@PEAHPEAPEADPEAUFMOD_EVENT_INFO@@@Z"),
        (&F_GETCAT, "?getCategory@Event@FMOD@@QEAA?AW4FMOD_RESULT@@PEAPEAVEventCategory@2@@Z"),
        // EventCategory/EventGroup are virtual in FMOD Ex; the exported implementations
        // are plain getters (name at +0x28, index at +0x30), so call them directly.
        (&F_CATINFO, "?getInfo@EventCategoryI@FMOD@@UEAA?AW4FMOD_RESULT@@PEAHPEAPEAD@Z"),
        (&F_GETGRP, "?getParentGroup@Event@FMOD@@QEAA?AW4FMOD_RESULT@@PEAPEAVEventGroup@2@@Z"),
        (&F_GRPINFO, "?getInfo@EventGroupI@FMOD@@UEAA?AW4FMOD_RESULT@@PEAHPEAPEAD@Z"),
        (&F_GET3D, "?get3DAttributes@Event@FMOD@@QEAA?AW4FMOD_RESULT@@PEAUFMOD_VECTOR@@00@Z"),
    ] {
        let p = sym(name);
        if p.is_null() {
            notes.push(format!("missing export: {name}"));
        }
        slot.store(p as usize, SeqCst);
    }
    // Exact prologue bytes verified against fmod_event64.dll 4.44.61. A mismatch
    // means another build or an already-installed hook: skip it rather than guess.
    let hooks: [(&str, &[u8], usize, &AtomicUsize); 3] = [
        ("?start@Event@FMOD@@QEAA?AW4FMOD_RESULT@@XZ", &[0x48, 0x83, 0xEC, 0x28, 0x48, 0x8D, 0x54, 0x24, 0x38], hk_start as *const () as usize, &ORIG_START),
        ("?stop@Event@FMOD@@QEAA?AW4FMOD_RESULT@@_N@Z", &[0x40, 0x53, 0x48, 0x83, 0xEC, 0x20], hk_stop as *const () as usize, &ORIG_STOP),
        (
            "?set3DListenerAttributes@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@HPEBUFMOD_VECTOR@@000@Z",
            &[0x48, 0x89, 0x5C, 0x24, 0x08],
            hk_listener as *const () as usize,
            &ORIG_LIS,
        ),
    ];
    for (name, bytes, target, slot) in hooks {
        let p = sym(name) as *mut u8;
        if p.is_null() {
            notes.push(format!("missing export: {name}"));
            continue;
        }
        match hook::install(p, bytes, target, slot) {
            Ok(()) => notes.push(format!("hooked {name}")),
            Err(e) => notes.push(format!("NOT hooked {name}: {e}")),
        }
    }
    notes
}

// ---------------------------------------------------------------- log thread

fn dll_dir() -> std::path::PathBuf {
    let mut b = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(HMOD.load(SeqCst) as HMODULE, b.as_mut_ptr(), 1024) } as usize;
    let mut p = std::path::PathBuf::from(String::from_utf16_lossy(&b[..n]));
    p.pop();
    p
}

fn txt(b: &[u8]) -> String {
    let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..n]).into_owned()
}

fn writer(rx: Receiver<Rec>, notes: Vec<String>) {
    let file = File::create(dll_dir().join("sekiro_probe.tsv")).or_else(|_| File::create(std::env::temp_dir().join("sekiro_probe.tsv")));
    let Ok(file) = file else { return };
    let mut w = BufWriter::new(file);
    let mut fq = 0;
    unsafe { QueryPerformanceFrequency(&mut fq) };
    let t0 = T0.load(SeqCst);
    let ms = move |t: i64| (t - t0) as f64 * 1000.0 / fq as f64;
    for n in &notes {
        let _ = writeln!(w, "# {n}");
    }
    // Absolute clock, so the companion's log can be merged with this one.
    let _ = writeln!(w, "# t0_qpc={t0} qpf={fq}");
    // Steam hooks HID inside the game, so the pad is invisible here. The companion process
    // (probe serve) owns the controller; this side only sends it loopback datagrams.
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").ok();
    if let Some(s) = &sock {
        let _ = s.set_nonblocking(true);
    }
    let send = |line: String| {
        if let Some(s) = &sock {
            let _ = s.send_to(line.as_bytes(), COMPANION);
        }
    };
    let t_start = std::time::Instant::now();
    let game = gamemem::Game { m: gamemem::ThisProcess, base: gamemem::exe_base() };
    let mut last_flush = std::time::Instant::now();
    let mut diag = false;
    let _ = writeln!(w, "ms\tkind\tname\tgroup\tcategory\tdx\tdy\tdz\tside\tdetail");
    loop {
        // Keep the file current even when events never pause, so a crash loses at most a second.
        if last_flush.elapsed().as_millis() > 1000 {
            let _ = w.flush();
            last_flush = std::time::Instant::now();
        }
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Rec::Start { t, tid, ev, res, name, group, cat, pos, lis, fwd }) => {
                let name = txt(&name);
                let step = (movement::is_footstep_sound(&name) && gamemem::exe_verified()).then(|| {
                    let step = movement::footstep(&game);
                    if (0.0..=12.0).contains(&crate::ms(qpc() - t)) { step } else { movement::Footstep::Unknown }
                });
                let (cue, routing) = match step {
                    Some(movement::Footstep::Takeoff) => (movement::TAKEOFF_CUE, " routed=movement.step.takeoff"),
                    Some(movement::Footstep::Left) => (name.as_str(), " foot=L"),
                    Some(movement::Footstep::Right) => (name.as_str(), " foot=R"),
                    Some(movement::Footstep::Unknown) => (name.as_str(), " foot=?"),
                    None => (name.as_str(), ""),
                };
                let (d, side) = match pos {
                    Some(p) => {
                        let d: Vec<f32> = (0..3).map(|i| p.0[i] - lis.0[i]).collect();
                        // FMOD default is left-handed, +Y up: right = up x fwd = (fz, 0, -fx)
                        let s = d[0] * fwd.0[2] - d[2] * fwd.0[0];
                        (format!("{:.2}\t{:.2}\t{:.2}", d[0], d[1], d[2]), format!("{s:+.2}"))
                    }
                    None => ("\t\t".into(), String::new()),
                };
                let _ = writeln!(w, "{:.2}\tSTART\t{name}\t{}\t{}\t{d}\t{side}\tres={res} tid={tid} ev={ev:x}{routing}", ms(t), txt(&group), txt(&cat));
                let dist = pos.map(|p| (0..3).map(|i| (p.0[i] - lis.0[i]).powi(2)).sum::<f32>().sqrt()).unwrap_or(0.0);
                let pan = side.parse::<f32>().unwrap_or(0.0);
                let foot = step.map_or("", movement::Footstep::side);
                send(format!("S\t{t}\t{cue}\t{dist:.2}\t{pan:.2}\t{foot}"));
            }
            Ok(Rec::Stop { t, ev, immediate }) => {
                let _ = writeln!(w, "{:.2}\tSTOP\t\t\t\t\t\t\t\tev={ev:x} imm={immediate}", ms(t));
            }
            Ok(Rec::Rumble { t, user, l, r }) => {
                let _ = writeln!(w, "{:.2}\tRUMBLE\t\t\t\t\t\t\t\tuser={user} low={l} high={r}", ms(t));
            }
            Ok(Rec::Pad { t, buttons, lt, rt }) => {
                let _ = writeln!(w, "{:.2}\tPAD\t\t\t\t\t\t\t\tbuttons={buttons:04X} lt={lt} rt={rt}", ms(t));
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if t_start.elapsed().as_secs() > 20 && !diag {
                    diag = true;
                    let e = px_GetState as *const () as *const u8;
                    let b: Vec<String> = (0..8).map(|i| unsafe { format!("{:02X}", *e.add(i)) }).collect();
                    let _ = writeln!(w, "# px_GetState entry bytes {} calls {}", b.join(" "), GETSTATE_CALLS.load(Relaxed));
                }
                let _ = w.flush();
                let d = DROPPED.swap(0, Relaxed);
                if d > 0 {
                    let _ = writeln!(w, "# dropped {d} records");
                }
            }
            Err(_) => break,
        }
    }
}

// ---------------------------------------------------------------- XInput proxy

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Gamepad {
    buttons: u16,
    lt: u8,
    rt: u8,
    thumbs: [i16; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct State {
    packet: u32,
    pad: Gamepad,
}
#[repr(C)]
pub struct Vibration {
    l: u16,
    r: u16,
}

fn real(ord: u16, name: &str) -> usize {
    static M: OnceLock<usize> = OnceLock::new();
    let m = *M.get_or_init(|| unsafe {
        // Full path is essential: loading by base name returns this very module (same
        // name already loaded) and every call would recurse until the stack overflows.
        let mut b = [0u16; 512];
        let n = GetSystemDirectoryW(b.as_mut_ptr(), 512) as usize;
        let mut w = b[..n].to_vec();
        w.extend(r"\xinput1_3.dll".encode_utf16().chain([0]));
        let h = LoadLibraryExW(w.as_ptr(), std::ptr::null_mut(), 0) as usize;
        if h == HMOD.load(SeqCst) { 0 } else { h }
    });
    if m == 0 {
        return 0;
    }
    unsafe {
        if name.is_empty() {
            GetProcAddress(m as HMODULE, ord as usize as *const u8) as usize
        } else {
            GetProcAddress(m as HMODULE, format!("{name}\0").as_ptr()) as usize
        }
    }
}

const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;

macro_rules! forward {
    ($($fn:ident $ord:literal $name:literal ($($a:ident : $t:ty),*);)*) => {$(
        #[no_mangle]
        pub unsafe extern "system" fn $fn($($a: $t),*) -> u32 {
            static P: OnceLock<usize> = OnceLock::new();
            let p = *P.get_or_init(|| real($ord, $name));
            if p == 0 { return ERROR_DEVICE_NOT_CONNECTED; }
            let f: extern "system" fn($($t),*) -> u32 = std::mem::transmute(p);
            f($($a),*)
        }
    )*};
}

forward! {
    px_GetCapabilities 4 "XInputGetCapabilities" (u: u32, f_: u32, c: *mut c_void);
    px_GetDSoundAudioDeviceGuids 6 "XInputGetDSoundAudioDeviceGuids" (u: u32, a: *mut c_void, b: *mut c_void);
    px_GetBatteryInformation 7 "XInputGetBatteryInformation" (u: u32, t: u8, b: *mut c_void);
    px_GetKeystroke 8 "XInputGetKeystroke" (u: u32, r: u32, k: *mut c_void);
    px_100 100 "" (u: u32, s: *mut c_void);
    px_101 101 "" (u: u32, a: u32, b: *mut c_void);
    px_102 102 "" (u: u32);
    px_103 103 "" (u: u32);
}

#[no_mangle]
pub unsafe extern "system" fn px_Enable(b: BOOL) {
    static P: OnceLock<usize> = OnceLock::new();
    let p = *P.get_or_init(|| real(5, "XInputEnable"));
    if p != 0 {
        let f: extern "system" fn(BOOL) = std::mem::transmute(p);
        f(b)
    }
}

#[no_mangle]
pub unsafe extern "system" fn px_GetState(u: u32, s: *mut State) -> u32 {
    GETSTATE_CALLS.fetch_add(1, Relaxed);
    static P: OnceLock<usize> = OnceLock::new();
    let p = *P.get_or_init(|| real(2, "XInputGetState"));
    if p == 0 {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    let f: extern "system" fn(u32, *mut State) -> u32 = std::mem::transmute(p);
    let r = f(u, s);
    if r == 0 && u == 0 && !s.is_null() {
        static LAST: AtomicU32 = AtomicU32::new(u32::MAX);
        let g = (*s).pad;
        // Triggers are reduced to pressed/released so analog noise does not flood the log.
        let key = g.buttons as u32 | ((g.lt > 30) as u32) << 16 | ((g.rt > 30) as u32) << 17;
        if LAST.swap(key, Relaxed) != key {
            push(Rec::Pad { t: qpc(), buttons: g.buttons, lt: g.lt, rt: g.rt });
        }
    }
    r
}

#[no_mangle]
pub unsafe extern "system" fn px_SetState(u: u32, v: *mut Vibration) -> u32 {
    static P: OnceLock<usize> = OnceLock::new();
    let p = *P.get_or_init(|| real(3, "XInputSetState"));
    if !v.is_null() {
        static LAST: AtomicU32 = AtomicU32::new(0);
        let key = ((*v).l as u32) << 16 | (*v).r as u32;
        if LAST.swap(key, Relaxed) != key {
            push(Rec::Rumble { t: qpc(), user: u, l: (*v).l, r: (*v).r });
        }
    }
    if p == 0 {
        return ERROR_DEVICE_NOT_CONNECTED;
    }
    let f: extern "system" fn(u32, *mut Vibration) -> u32 = std::mem::transmute(p);
    f(u, v)
}

// ---------------------------------------------------------------- entry

fn exe_name() -> String {
    let mut b = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), b.as_mut_ptr(), 1024) } as usize;
    let s = String::from_utf16_lossy(&b[..n]).to_lowercase();
    s.rsplit('\\').next().unwrap_or("").to_string()
}

#[no_mangle]
pub extern "system" fn DllMain(h: HMODULE, reason: u32, _: *mut c_void) -> BOOL {
    if reason == 1 {
        let _ = catch_unwind(|| unsafe {
            DisableThreadLibraryCalls(h);
            HMOD.store(h as usize, SeqCst);
            T0.store(qpc(), SeqCst);
            let exe = exe_name();
            let selftest = exe == "selftest.exe";
            SELFTEST.store(selftest, SeqCst);
            if exe == "sekiro.exe" || selftest {
                static ONCE: AtomicBool = AtomicBool::new(false);
                if !ONCE.swap(true, SeqCst) {
                    let mut notes = install();
                    notes.insert(0, format!("sekiro haptics phase-0 logger in {exe}"));
                    let (tx, rx) = sync_channel(65536);
                    let _ = TX.set(tx);
                    // The thread only starts running after the loader lock is released.
                    let _ = std::thread::Builder::new().name("probe-log".into()).spawn(move || writer(rx, notes));
                    state::start(COMPANION);
                    #[cfg(feature = "memlog")]
                    memlog::start(dll_dir(), T0.load(SeqCst));
                }
            }
        });
    }
    1
}

