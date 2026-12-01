// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal inline hook for functions whose first instructions are known to be
//! position independent. Patches memory only; nothing on disk is touched.

use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

#[link(name = "kernel32")]
extern "system" {
    fn VirtualAlloc(a: *mut c_void, n: usize, t: u32, p: u32) -> *mut c_void;
    fn VirtualFree(a: *mut c_void, n: usize, t: u32) -> i32;
    fn VirtualProtect(a: *mut c_void, n: usize, p: u32, old: *mut u32) -> i32;
    fn FlushInstructionCache(p: *mut c_void, a: *const c_void, n: usize) -> i32;
    fn GetCurrentProcess() -> *mut c_void;
}
const MEM_RESERVE_COMMIT: u32 = 0x3000;
const MEM_RELEASE: u32 = 0x8000;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;

unsafe fn near_page(target: usize) -> Option<*mut u8> {
    let gran = 0x1_0000usize;
    let base = target & !(gran - 1);
    for step in 1..0x4000usize {
        // within about 1 GB either side, always reachable by rel32
        for cand in [base.checked_sub(step * gran), base.checked_add(step * gran)].into_iter().flatten() {
            let p = VirtualAlloc(cand as *mut c_void, 0x1000, MEM_RESERVE_COMMIT, PAGE_READWRITE);
            if !p.is_null() {
                return Some(p as *mut u8);
            }
        }
    }
    None
}

unsafe fn abs_jmp(at: *mut u8, to: usize) {
    // jmp qword ptr [rip+0] ; dq to
    at.copy_from_nonoverlapping([0xFFu8, 0x25, 0, 0, 0, 0].as_ptr(), 6);
    (at.add(6) as *mut usize).write_unaligned(to);
}

/// `expect` must be whole, position-independent instructions of >= 5 bytes.
pub unsafe fn install(func: *mut u8, expect: &[u8], detour: usize, orig: &AtomicUsize) -> Result<(), String> {
    if expect.len() < 5 {
        return Err("prologue too short".into());
    }
    let cur = std::slice::from_raw_parts(func, expect.len());
    if cur != expect {
        return Err(format!("unexpected prologue {cur:02X?}"));
    }
    let page = near_page(func as usize).ok_or("no memory near target")?;
    // layout: [trampoline: original bytes + jmp back] [relay: jmp detour]
    let n = expect.len();
    page.copy_from_nonoverlapping(func, n);
    abs_jmp(page.add(n), func as usize + n);
    let relay = page.add(64);
    abs_jmp(relay, detour);
    let mut old = 0;
    let fail = |m: &str| {
        VirtualFree(page as *mut c_void, 0, MEM_RELEASE);
        Err(m.to_string())
    };
    if VirtualProtect(page as *mut c_void, 0x1000, PAGE_EXECUTE_READ, &mut old) == 0 {
        return fail("VirtualProtect(page)");
    }
    orig.store(page as usize, SeqCst);
    if VirtualProtect(func as *mut c_void, n, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
        orig.store(0, SeqCst);
        return fail("VirtualProtect(func)");
    }
    let rel = (relay as isize - (func as isize + 5)) as i32;
    *func = 0xE9;
    (func.add(1) as *mut i32).write_unaligned(rel);
    for i in 5..n {
        *func.add(i) = 0x90;
    }
    let mut tmp = 0;
    VirtualProtect(func as *mut c_void, n, old, &mut tmp);
    FlushInstructionCache(GetCurrentProcess(), func as *const c_void, n);
    Ok(())
}
