// SPDX-License-Identifier: GPL-3.0-or-later

//! Puts the icon and the version into the program file. Writes a .res file by hand, which the
//! MSVC linker accepts directly, so neither rc.exe nor another crate is needed.

#[path = "src/icon.rs"]
mod icon;

const ICON: u16 = 3;
const GROUP_ICON: u16 = 14;
const VERSION: u16 = 16;

fn pad(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}

/// One entry of a .res file: 32-byte header with numeric type and name, then the data.
fn entry(res: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    pad(res);
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    for v in [0xffff, kind, 0xffff, name] {
        res.extend((v as u16).to_le_bytes());
    }
    res.extend(0u32.to_le_bytes()); // data version
    res.extend(0x1030u16.to_le_bytes()); // moveable, pure, discardable
    res.extend(0x0409u16.to_le_bytes());
    res.extend([0; 8]); // version, characteristics
    res.extend(data);
}

/// BITMAPINFOHEADER, bottom-up BGRA and an empty mask.
fn picture(n: u32) -> Vec<u8> {
    let px = icon::rgba(n);
    let mut v = vec![];
    v.extend(40u32.to_le_bytes());
    v.extend(n.to_le_bytes());
    v.extend((n * 2).to_le_bytes()); // picture + mask
    v.extend(1u16.to_le_bytes());
    v.extend(32u16.to_le_bytes());
    v.extend([0; 24]);
    for y in (0..n).rev() {
        for x in 0..n {
            let i = ((y * n + x) * 4) as usize;
            v.extend([px[i + 2], px[i + 1], px[i], px[i + 3]]);
        }
    }
    v.extend(vec![0; (n.div_ceil(32) * 4 * n) as usize]);
    v
}

/// A node of the version block: length, value length, text flag, name, value, children.
fn node(key: &str, value: &[u8], value_len: usize, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut v = vec![0, 0];
    v.extend((value_len as u16).to_le_bytes());
    v.extend((text as u16).to_le_bytes());
    v.extend(key.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    pad(&mut v);
    v.extend(value);
    for c in children {
        pad(&mut v);
        v.extend(c);
    }
    let n = (v.len() as u16).to_le_bytes();
    v[..2].copy_from_slice(&n);
    v
}

fn version_block() -> Vec<u8> {
    let part = |k: &str| std::env::var(format!("CARGO_PKG_VERSION_{k}")).ok().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    let (hi, lo) = (part("MAJOR") << 16 | part("MINOR"), part("PATCH") << 16);
    let mut fixed = vec![];
    for x in [0xfeef04bdu32, 0x10000, hi, lo, hi, lo, 0x3f, 0, 0x40004, 1, 0, 0, 0] {
        fixed.extend(x.to_le_bytes());
    }
    let text = |k: &str, v: &str| {
        let u: Vec<u16> = v.encode_utf16().chain([0]).collect();
        node(k, &u.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(), u.len(), true, &[])
    };
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let table = node("040904b0", &[], 0, true, &[text("FileDescription", "Sekiro-Dualsense"), text("ProductName", "Sekiro-Dualsense"), text("FileVersion", &ver), text("ProductVersion", &ver), text("LegalCopyright", "GPL-3.0-or-later"), text("OriginalFilename", "Sekiro-Dualsense.exe")]);
    let strings = node("StringFileInfo", &[], 0, true, &[table]);
    let vars = node("VarFileInfo", &[], 0, true, &[node("Translation", &[0x09, 0x04, 0xb0, 0x04], 4, false, &[])]);
    node("VS_VERSION_INFO", &fixed, 52, false, &[strings, vars])
}

fn main() {
    println!("cargo:rerun-if-changed=src/icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let mut res = vec![];
    entry(&mut res, 0, 0, &[]); // marks a 32-bit .res file
    let sizes = [16u32, 24, 32, 48, 64, 256];
    let mut group = vec![];
    group.extend([0, 0, 1, 0]);
    group.extend((sizes.len() as u16).to_le_bytes());
    for (i, n) in sizes.iter().enumerate() {
        let p = picture(*n);
        entry(&mut res, ICON, i as u16 + 1, &p);
        group.extend([*n as u8, *n as u8, 0, 0, 1, 0, 32, 0]); // 256 is written as 0
        group.extend((p.len() as u32).to_le_bytes());
        group.extend((i as u16 + 1).to_le_bytes());
    }
    entry(&mut res, GROUP_ICON, 1, &group);
    entry(&mut res, VERSION, 1, &version_block());
    pad(&mut res);
    let file = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("ui.res");
    std::fs::write(&file, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", file.display());
}
