// SPDX-License-Identifier: GPL-3.0-or-later

//! DualSense adaptive-trigger effect blocks (11 bytes each, as placed in the USB output report).
//! Byte layouts follow the MIT-licensed "ExtendInput.DataTools.DualSense.TriggerEffectGenerator"
//! by John "Nielk1" Klein (Copyright (c) 2021-2022). Only modes the official firmware documents
//! are used: Off 0x05, Feedback 0x21, Weapon 0x25, Vibration 0x26.

pub type Block = [u8; 11];

pub const OFF: Block = [0x05, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// Constant resistance from `position` (0..9) to the end of travel, `strength` 1..8.
pub fn feedback(position: u8, strength: u8) -> Block {
    if position > 9 || strength == 0 {
        return OFF;
    }
    let force = (strength.clamp(1, 8) - 1) as u32;
    let (mut active, mut zones) = (0u16, 0u32);
    for i in position..10 {
        active |= 1 << i;
        zones |= force << (3 * i);
    }
    let mut b = OFF;
    b[0] = 0x21;
    b[1] = active as u8;
    b[2] = (active >> 8) as u8;
    b[3..7].copy_from_slice(&zones.to_le_bytes());
    b
}

/// A break point between `start` and `end` (start 2..7, end start+1..8): resistance, then it gives way.
pub fn weapon(start: u8, end: u8, strength: u8) -> Block {
    let start = start.clamp(2, 7);
    let end = end.clamp(start + 1, 8);
    if strength == 0 {
        return OFF;
    }
    let zones: u16 = (1 << start) | (1 << end);
    let mut b = OFF;
    b[0] = 0x25;
    b[1] = zones as u8;
    b[2] = (zones >> 8) as u8;
    b[3] = strength.clamp(1, 8) - 1;
    b
}

/// Buzzing from `position` (0..9): `amplitude` 1..8 at `frequency` Hz.
pub fn vibration(position: u8, amplitude: u8, frequency: u8) -> Block {
    if position > 9 || amplitude == 0 || frequency == 0 {
        return OFF;
    }
    let amp = (amplitude.clamp(1, 8) - 1) as u32;
    let (mut active, mut zones) = (0u16, 0u32);
    for i in position..10 {
        active |= 1 << i;
        zones |= amp << (3 * i);
    }
    let mut b = OFF;
    b[0] = 0x26;
    b[1] = active as u8;
    b[2] = (active >> 8) as u8;
    b[3..7].copy_from_slice(&zones.to_le_bytes());
    b[9] = frequency;
    b
}

/// Build the block described by the settings file.
pub fn build(mode: &str, start: u8, end: u8, strength: u8, frequency: u8) -> Block {
    match mode {
        "feedback" => feedback(start, strength),
        "weapon" => weapon(start, end, strength),
        "vibration" => vibration(start, strength, frequency),
        _ => OFF,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_for_invalid_input() {
        assert_eq!(feedback(10, 4), OFF);
        assert_eq!(feedback(2, 0), OFF);
        assert_eq!(weapon(2, 6, 0), OFF);
        assert_eq!(vibration(2, 5, 0), OFF);
        assert_eq!(build("nonsense", 2, 6, 4, 30), OFF);
    }

    #[test]
    fn weapon_sets_two_zones_and_strength() {
        let b = weapon(2, 6, 4);
        assert_eq!(b[0], 0x25);
        assert_eq!(u16::from_le_bytes([b[1], b[2]]), (1 << 2) | (1 << 6));
        assert_eq!(b[3], 3);
        // end must stay after start
        assert_eq!(u16::from_le_bytes([weapon(7, 1, 4)[1], weapon(7, 1, 4)[2]]), (1 << 7) | (1 << 8));
    }

    #[test]
    fn feedback_and_vibration_pack_three_bits_per_zone() {
        let f = feedback(8, 8);
        assert_eq!(u16::from_le_bytes([f[1], f[2]]), (1 << 8) | (1 << 9));
        assert_eq!(u32::from_le_bytes([f[3], f[4], f[5], f[6]]), (7 << 24) | (7 << 27));
        let v = vibration(9, 6, 40);
        assert_eq!(v[0], 0x26);
        assert_eq!(u16::from_le_bytes([v[1], v[2]]), 1 << 9);
        assert_eq!(u32::from_le_bytes([v[3], v[4], v[5], v[6]]), 5 << 27);
        assert_eq!(v[9], 40);
    }
}
