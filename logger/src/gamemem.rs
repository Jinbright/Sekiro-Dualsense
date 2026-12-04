// SPDX-License-Identifier: GPL-3.0-or-later

//! Safe, read-only access to the game's memory, for the one build the offsets are known for.
//! Offsets and the evidence for them: docs/MEMORY.md.
//!
//! Every read is ReadProcessMemory on this process, so a bad address fails instead of crashing.
//! Nothing is ever written, no game code is patched and no game function is called.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

pub const EXE_SHA256: &str = "637aca527538c0ec6e1f136c8ed66046e95dfbdbb1f51926e134d9916398b856";
static EXE_VERIFIED: AtomicBool = AtomicBool::new(false);

// Globals (RVA of a pointer).
pub const WORLD_CHR_MAN: u64 = 0x3d7a1e0;
pub const WIRE_TARGET_MAN: u64 = 0x3d8e058;
pub const SOLO_PARAM_REPOSITORY: u64 = 0x3d978b0;
// Vtables (RVA), read from this build's .rdata.
pub const VT_WORLD: u64 = 0x2a30058;
pub const VT_PLAYER: u64 = 0x2a2b338;
pub const VT_FLAGS: u64 = 0x2a72158;
pub const VT_PGD: u64 = 0x29cc9a0;
pub const VT_INVENTORY: u64 = 0x29c65e8;
pub const VT_WIRE_MODULE: u64 = 0x2a90870;
pub const VT_PARAMS: u64 = 0x2b9ab48;

pub trait Mem {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;
}

#[link(name = "kernel32")]
extern "system" {
    fn ReadProcessMemory(h: *mut c_void, a: *const c_void, b: *mut c_void, n: usize, got: *mut usize) -> i32;
    fn GetModuleHandleA(name: *const u8) -> *mut c_void;
}

pub struct ThisProcess;
impl Mem for ThisProcess {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let mut got = 0;
        let ok = unsafe { ReadProcessMemory(-1isize as *mut c_void, addr as *const c_void, buf.as_mut_ptr() as *mut c_void, buf.len(), &mut got) };
        ok != 0 && got == buf.len()
    }
}

pub fn exe_base() -> u64 {
    unsafe { GetModuleHandleA(std::ptr::null()) as u64 }
}

/// SHA-256 of the running executable's file, as text.
pub fn exe_hash() -> std::io::Result<String> {
    crate::sha256::hex(std::fs::File::open(std::env::current_exe()?)?)
}

pub fn verify_exe() -> bool {
    let supported = exe_hash().is_ok_and(|hash| hash == EXE_SHA256);
    EXE_VERIFIED.store(supported, Ordering::Relaxed);
    supported
}

pub fn exe_verified() -> bool {
    EXE_VERIFIED.load(Ordering::Relaxed)
}

pub fn arr<const N: usize>(b: &[u8], o: usize) -> [u8; N] {
    let mut a = [0; N];
    a.copy_from_slice(&b[o..o + N]);
    a
}
pub fn i32_at(b: &[u8], o: usize) -> i32 {
    i32::from_le_bytes(arr(b, o))
}
pub fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(arr(b, o))
}

/// Could be an object: user space, 8-aligned, not null.
pub fn is_ptr(p: u64) -> bool {
    p % 8 == 0 && (0x10000..0x7fff_ffff_0000).contains(&p)
}

pub struct Game<M: Mem> {
    pub m: M,
    pub base: u64,
}

// The diagnostic log also follows the player's world to find the locked target.
#[cfg_attr(not(feature = "memlog"), allow(dead_code))]
pub struct Player {
    pub world: u64,
    pub chr: u64,
    pub modules: u64,
    pub flags: u64,
}

/// The last ten clips submitted by the animation module.
pub struct AnimationRing([u8; 0xcc]);

impl AnimationRing {
    pub const LEN: i32 = 10;

    pub fn next(&self) -> i32 {
        i32_at(&self.0, 0xc8)
    }

    pub fn entry(&self, index: i32) -> (i32, f32) {
        let offset = index as usize * 0x14;
        (i32_at(&self.0, offset), f32::from_le_bytes(arr(&self.0, offset + 8)))
    }

    pub fn newest(&self) -> Option<(i32, f32)> {
        let next = self.next();
        (0..Self::LEN).contains(&next).then(|| self.entry((next - 1).rem_euclid(Self::LEN)))
    }

    pub fn recently_started(&self, clip: i32) -> Option<bool> {
        let next = self.next();
        if !(0..Self::LEN).contains(&next) {
            return None;
        }
        // A single frame can submit multiple clips. Check the most recent entries.
        Some((1..=4).any(|back| {
            let (id, elapsed) = self.entry((next - back).rem_euclid(Self::LEN));
            id == clip && (0.0..=0.07).contains(&elapsed)
        }))
    }
}

impl<M: Mem> Game<M> {
    pub fn animation_ring(&self, module: u64) -> Option<AnimationRing> {
        self.bytes(module + 0x20).map(AnimationRing)
    }

    pub fn throw_kind(&self, modules: u64) -> Option<u16> {
        let module = self.ptr(modules + 0x88)?;
        let entry = self.ptr(module + 0x10)?;
        self.u16(entry + 0x18)
    }

    pub fn bytes<const N: usize>(&self, a: u64) -> Option<[u8; N]> {
        if !(0x10000..0x7fff_ffff_0000).contains(&a) {
            return None;
        }
        let mut b = [0u8; N];
        self.m.read(a, &mut b).then_some(b)
    }
    pub fn u8(&self, a: u64) -> Option<u8> {
        self.bytes::<1>(a).map(|b| b[0])
    }
    pub fn u16(&self, a: u64) -> Option<u16> {
        self.bytes::<2>(a).map(u16::from_le_bytes)
    }
    pub fn i32(&self, a: u64) -> Option<i32> {
        self.bytes::<4>(a).map(i32::from_le_bytes)
    }
    pub fn ptr(&self, a: u64) -> Option<u64> {
        let p = self.bytes::<8>(a).map(u64::from_le_bytes)?;
        is_ptr(p).then_some(p)
    }
    /// RVA of the object's vtable (meaningless but harmless if it is not an object).
    pub fn vt(&self, obj: u64) -> u64 {
        self.bytes::<8>(obj).map(u64::from_le_bytes).unwrap_or(0).wrapping_sub(self.base)
    }

    /// The player, found again from the global every time. `Err` says where the walk ended.
    pub fn player(&self) -> Result<Player, String> {
        let world = self.ptr(self.base + WORLD_CHR_MAN).ok_or("no world")?;
        let v = self.vt(world);
        if v != VT_WORLD {
            return Err(format!("world vtable {v:x}"));
        }
        let chr = self.ptr(world + 0x88).ok_or("no player")?;
        let v = self.vt(chr);
        if v != VT_PLAYER {
            return Err(format!("player vtable {v:x}"));
        }
        let modules = self.ptr(chr + 0x1ff8).ok_or("no modules")?;
        let flags = self.ptr(modules).ok_or("no flag module")?;
        let v = self.vt(flags);
        if v != VT_FLAGS {
            return Err(format!("flag module vtable {v:x}"));
        }
        Ok(Player { world, chr, modules, flags })
    }
}

#[cfg(test)]
pub mod fake {
    use super::Mem;
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;

    /// Sparse memory: only addresses that were written exist.
    #[derive(Default)]
    pub struct Fake {
        pub m: RefCell<HashMap<u64, u8>>,
    }
    impl Fake {
        pub fn put(&self, a: u64, b: &[u8]) {
            for (i, x) in b.iter().enumerate() {
                self.m.borrow_mut().insert(a + i as u64, *x);
            }
        }
        pub fn p(&self, a: u64, v: u64) {
            self.put(a, &v.to_le_bytes());
        }
        pub fn i(&self, a: u64, v: i32) {
            self.put(a, &v.to_le_bytes());
        }
        pub fn zero(&self, a: u64, n: usize) {
            self.put(a, &vec![0; n]);
        }
    }
    impl Mem for &Fake {
        fn read(&self, a: u64, b: &mut [u8]) -> bool {
            let m = self.m.borrow();
            for (i, x) in b.iter_mut().enumerate() {
                let Some(v) = m.get(&(a + i as u64)) else { return false };
                *x = *v;
            }
            true
        }
    }

    /// Memory that answers every address with pseudo-random bytes, biased towards pointers, and
    /// fails some reads. `fixed` addresses read as a given value, so the walk gets past the checks.
    pub struct Garbage {
        pub seed: Cell<u64>,
        pub fixed: Vec<(u64, u64)>,
    }
    impl Mem for &Garbage {
        fn read(&self, a: u64, b: &mut [u8]) -> bool {
            let next = || {
                let mut x = self.seed.get();
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.seed.set(x);
                x
            };
            if next() % 16 == 0 {
                return false;
            }
            if let (Some((_, v)), 8) = (self.fixed.iter().find(|f| f.0 == a), b.len()) {
                b.copy_from_slice(&v.to_le_bytes());
                return true;
            }
            for c in b.chunks_mut(8) {
                let v = match next() % 6 {
                    0 => 0,
                    1 => u64::MAX,
                    2 => 0x7fff_fffe_fff8,
                    3 => (next() % 0x7fff_0000) & !7,
                    4 => next() % 12,
                    _ => next(),
                };
                c.copy_from_slice(&v.to_le_bytes()[..c.len()]);
            }
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_real_reader_fails_on_bad_addresses_instead_of_crashing() {
        let mut b = [0u8; 8];
        for a in [0u64, 1, 8, 0x10000, 0x7fff_ffff_fff8, 0x8000_0000_0000, 0xffff_8000_0000_0000, u64::MAX, u64::MAX - 7] {
            assert!(!ThisProcess.read(a, &mut b), "{a:x}");
        }
        let v = 0x1122334455667788u64;
        assert!(ThisProcess.read(&v as *const u64 as u64, &mut b));
        assert_eq!(u64::from_le_bytes(b), v);
        // A range that begins readable and runs off the end of the allocation must fail too.
        #[link(name = "kernel32")]
        extern "system" {
            fn VirtualAlloc(a: *mut c_void, n: usize, t: u32, p: u32) -> *mut c_void;
        }
        let p = unsafe { VirtualAlloc(std::ptr::null_mut(), 0x2000, 0x2000, 4) } as u64; // reserve two pages
        unsafe { VirtualAlloc(p as *mut c_void, 0x1000, 0x1000, 4) }; // commit only the first
        assert!(ThisProcess.read(p + 0xff8, &mut b));
        assert!(!ThisProcess.read(p + 0xffc, &mut b));
    }
}
