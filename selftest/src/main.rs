// SPDX-License-Identifier: GPL-3.0-or-later

//! Loads the real fmod_event64.dll from the game folder plus our proxy DLL, and
//! checks that hooks fire, names are read, results are unchanged, and XInput forwards.
//! usage: selftest <game_dir> <path_to_our_xinput1_3.dll>
use std::ffi::{c_void, CString};
type H = *mut c_void;
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(n: *const u16, f: H, flags: u32) -> H;
    fn GetProcAddress(h: H, n: *const u8) -> H;
    fn Sleep(ms: u32);
}
fn w(s: &str) -> Vec<u16> { s.encode_utf16().chain([0]).collect() }
fn load(p: &str) -> H {
    let h = unsafe { LoadLibraryExW(w(p).as_ptr(), std::ptr::null_mut(), 0x8) };
    println!("load {p}: {}", if h.is_null() { "FAILED" } else { "ok" });
    h
}
fn sym(m: H, n: &str) -> H { unsafe { GetProcAddress(m, CString::new(n).unwrap().as_ptr() as *const u8) } }
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (game, dll) = (&a[1], &a[2]);
    let ev = load(&format!("{game}\\fmod_event64.dll"));
    let ex = load(&format!("{game}\\fmodex64.dll"));
    if ev.is_null() || ex.is_null() { return; }
    unsafe {
        let s = |n: &str| { let p = sym(ev, n); if p.is_null() { println!("missing {n}"); } p };
        let create: extern "system" fn(*mut H) -> i32 = std::mem::transmute(s("FMOD_EventSystem_Create"));
        let init: extern "system" fn(H, i32, u32, H, u32) -> i32 = std::mem::transmute(s("?init@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@HIPEAXI@Z"));
        let getsys: extern "system" fn(H, *mut H) -> i32 = std::mem::transmute(s("?getSystemObject@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@PEAPEAVSystem@2@@Z"));
        let setmedia: extern "system" fn(H, *const u8) -> i32 = std::mem::transmute(s("?setMediaPath@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@PEBD@Z"));
        let loadp: extern "system" fn(H, *const u8, H, *mut H) -> i32 = std::mem::transmute(s("?load@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@PEBDPEAUFMOD_EVENT_LOADINFO@@PEAPEAVEventProject@2@@Z"));
        let getev: extern "system" fn(H, *const u8, u32, *mut H) -> i32 = std::mem::transmute(s("?getEvent@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@PEBDIPEAPEAVEvent@2@@Z"));
        let start: extern "system" fn(H) -> i32 = std::mem::transmute(s("?start@Event@FMOD@@QEAA?AW4FMOD_RESULT@@XZ"));
        let stop: extern "system" fn(H, bool) -> i32 = std::mem::transmute(s("?stop@Event@FMOD@@QEAA?AW4FMOD_RESULT@@_N@Z"));
        let setlis: extern "system" fn(H, i32, *const f32, *const f32, *const f32, *const f32) -> i32 =
            std::mem::transmute(s("?set3DListenerAttributes@EventSystem@FMOD@@QEAA?AW4FMOD_RESULT@@HPEBUFMOD_VECTOR@@000@Z"));
        let setout: extern "system" fn(H, i32) -> i32 = std::mem::transmute(sym(ex, "?setOutput@System@FMOD@@QEAA?AW4FMOD_RESULT@@W4FMOD_OUTPUTTYPE@@@Z"));

        let mut es = std::ptr::null_mut();
        println!("create {}", create(&mut es));
        let mut sys = std::ptr::null_mut();
        println!("getSystem {}", getsys(es, &mut sys));
        println!("setOutput(NOSOUND) {}", setout(sys, 2));
        println!("init {}", init(es, 32, 0, std::ptr::null_mut(), 0));
        let mp = CString::new(format!("{}\\sound\\", game)).unwrap();
        println!("setMediaPath {}", setmedia(es, mp.as_ptr() as *const u8));
        let mut proj = std::ptr::null_mut();
        println!("load rm10.fev {}", loadp(es, b"rm10.fev\0".as_ptr(), std::ptr::null_mut(), &mut proj));
        let mut event = std::ptr::null_mut();
        let mut path = "";
        for p in ["rm10/rm10/p100000001", "rm10/p100000001", "p100000001"] {
            let c = CString::new(p).unwrap();
            let r = getev(es, c.as_ptr() as *const u8, 4, &mut event); // INFOONLY
            println!("getEvent {p}: {r}");
            if r == 0 { path = p; break; }
        }
        let before = if event.is_null() { -1 } else { start(event) };
        let f = [1.0f32, 2.0, 3.0]; let fw = [0.0f32, 0.0, 1.0]; let up = [0.0f32, 1.0, 0.0];
        let lb = setlis(es, 0, f.as_ptr(), f.as_ptr(), fw.as_ptr(), up.as_ptr());
        println!("before hook: start={before} setListener={lb}");

        let px = load(dll);
        if px.is_null() { return; }
        Sleep(400);
        let lb2 = setlis(es, 0, f.as_ptr(), f.as_ptr(), fw.as_ptr(), up.as_ptr());
        let (mut ok, mut after, mut after_stop) = (0, vec![], 0);
        for _ in 0..1000 {
            if !event.is_null() {
                let r = start(event);
                if r == before { ok += 1; }
                after = vec![r];
                after_stop = stop(event, true);
            }
        }
        println!("after hook:  start={after:?} same-as-before {ok}/1000 stop={after_stop} setListener={lb2}");
        println!("path used: {path}");
        let xi = sym(px, "XInputGetState");
        let g: extern "system" fn(u32, *mut [u8; 16]) -> u32 = std::mem::transmute(xi);
        let mut st = [0u8; 16];
        let r_proxy = g(0, &mut st);
        let sysx = LoadLibraryExW(w(r"C:\Windows\System32\xinput1_3.dll").as_ptr(), std::ptr::null_mut(), 0);
        let gs: extern "system" fn(u32, *mut [u8; 16]) -> u32 = std::mem::transmute(sym(sysx, "XInputGetState"));
        let r_sys = gs(0, &mut st);
        println!("XInputGetState proxy={r_proxy} system={r_sys} {}", if r_proxy == r_sys { "MATCH" } else { "DIFFER" });
        let ord2 = GetProcAddress(px, 2 as *const u8);
        println!("ordinal #2 resolves to XInputGetState: {}", ord2 == xi);
        Sleep(7000);
    }
}
