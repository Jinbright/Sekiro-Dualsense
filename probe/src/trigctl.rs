// SPDX-License-Identifier: GPL-3.0-or-later

//! Decides, report by report (every 4 ms), which adaptive-trigger effect each trigger should have.
//! Pure logic, no I/O: hid.rs feeds it the pull depth and writes whatever it asks for.

use crate::trigger::{Block, OFF};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Mutex;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum When {
    /// Resistance all the time while the game is active.
    Always,
    /// Only while the trigger is being pulled (nothing at rest).
    Pulled,
    /// No resting effect, only the kick when the game event happens.
    Event,
    /// Only while the game says the action is possible; like `Always` when that is not known.
    Ready,
}

/// What the game says about the action behind a trigger.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Ready {
    #[default]
    Unknown,
    No,
    Yes,
}

#[derive(Clone, Copy)]
pub struct Side {
    pub enabled: bool,
    pub when: When,
    pub base: Block,
    /// Pull depth (0..255) that counts as "being pulled".
    pub threshold: u8,
}

impl Default for Side {
    fn default() -> Side {
        Side { enabled: false, when: When::Pulled, base: OFF, threshold: 12 }
    }
}

#[derive(Default)]
struct State {
    sides: [Side; 2],           // [right, left]
    kick: [Option<(Block, i64)>; 2], // effect and the qpc time it ends
    pulled: [bool; 2],
    current: [Option<Block>; 2],
    sent_at: [i64; 2],
    ready: [Ready; 2],
    /// Until then the trigger behaves as if the game were running and the action possible.
    try_until: [i64; 2],
}

pub struct TriggerCtl {
    /// True while the game is in play (player sounds arriving); menus and the desktop are not.
    pub game_active: AtomicBool,
    /// Re-send a non-empty effect after this many time units, in case something else cleared it.
    pub reassert: i64,
    st: Mutex<State>,
}

impl TriggerCtl {
    pub fn new(reassert: i64) -> TriggerCtl {
        TriggerCtl { game_active: AtomicBool::new(false), reassert, st: Mutex::new(State::default()) }
    }

    pub fn configure(&self, right: Side, left: Side) {
        self.st.lock().unwrap().sides = [right, left];
    }

    /// Let the player feel the settings without the game. Kicks count too.
    pub fn try_until(&self, right: bool, until: i64) {
        self.st.lock().unwrap().try_until[if right { 0 } else { 1 }] = until;
    }

    /// The pad was (re)connected: whatever we sent before is not there any more.
    pub fn forget(&self) {
        let mut s = self.st.lock().unwrap();
        s.current = [None; 2];
        s.kick = [None; 2];
        s.try_until = [0; 2];
        s.pulled = [false; 2];
    }

    /// [right, left]
    pub fn set_ready(&self, ready: [Ready; 2]) {
        self.st.lock().unwrap().ready = ready;
    }

    pub fn kick(&self, right: bool, block: Block, until: i64) {
        self.st.lock().unwrap().kick[if right { 0 } else { 1 }] = Some((block, until));
    }

    /// Given the pull depth of [right, left] and the time, what must be written to the pad now?
    /// `None` = that trigger already has the right effect.
    pub fn update(&self, depth: [u8; 2], now: i64) -> [Option<Block>; 2] {
        let mut s = self.st.lock().unwrap();
        let active = self.game_active.load(SeqCst);
        let mut out = [None, None];
        for i in 0..2 {
            let cfg = s.sides[i];
            // A little hysteresis so a trigger resting near the edge does not chatter.
            let gate = if s.pulled[i] { cfg.threshold / 2 } else { cfg.threshold };
            s.pulled[i] = depth[i] > gate;
            if let Some((_, until)) = s.kick[i] {
                if now >= until {
                    s.kick[i] = None;
                }
            }
            let trying = now < s.try_until[i];
            let want = if !(active || trying) || !cfg.enabled {
                OFF
            } else if let Some((b, _)) = s.kick[i] {
                b
            } else {
                match cfg.when {
                    When::Always => cfg.base,
                    When::Pulled if s.pulled[i] => cfg.base,
                    When::Ready if trying || s.ready[i] != Ready::No => cfg.base,
                    _ => OFF,
                }
            };
            let stale = want != OFF && now - s.sent_at[i] > self.reassert;
            if s.current[i] != Some(want) || stale {
                s.current[i] = Some(want);
                s.sent_at[i] = now;
                out[i] = Some(want);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trigger::{vibration, weapon};

    fn ctl(when: When) -> TriggerCtl {
        let c = TriggerCtl::new(i64::MAX);
        c.game_active.store(true, SeqCst);
        let side = Side { enabled: true, when, base: weapon(2, 6, 4), threshold: 12 };
        c.configure(side, side);
        c
    }

    #[test]
    fn nothing_at_rest_and_effect_only_while_pulled() {
        let c = ctl(When::Pulled);
        assert_eq!(c.update([0, 0], 0), [Some(OFF), Some(OFF)]); // first write clears both
        assert_eq!(c.update([0, 0], 1), [None, None]); // unchanged: nothing to send
        assert_eq!(c.update([0, 40], 2), [None, Some(weapon(2, 6, 4))]);
        assert_eq!(c.update([0, 41], 3), [None, None]);
        assert_eq!(c.update([0, 0], 4), [None, Some(OFF)]);
    }

    #[test]
    fn hysteresis_prevents_chatter() {
        let c = ctl(When::Pulled);
        c.update([0, 0], 0);
        assert!(c.update([20, 0], 1)[0].is_some());
        assert_eq!(c.update([9, 0], 2), [None, None]); // between half and full threshold: still on
        assert_eq!(c.update([3, 0], 3)[0], Some(OFF));
    }

    #[test]
    fn inactive_game_releases_even_when_pulled() {
        let c = ctl(When::Always);
        c.update([200, 200], 0);
        c.game_active.store(false, SeqCst);
        assert_eq!(c.update([200, 200], 1), [Some(OFF), Some(OFF)]);
    }

    #[test]
    fn kick_overrides_then_returns() {
        let c = ctl(When::Pulled);
        c.update([0, 0], 0);
        let k = vibration(2, 5, 40);
        c.kick(true, k, 100);
        assert_eq!(c.update([0, 0], 10)[0], Some(k));
        assert_eq!(c.update([0, 0], 50)[0], None);
        assert_eq!(c.update([0, 0], 100)[0], Some(OFF)); // expired, and not pulled
    }

    #[test]
    fn resting_effect_is_resent_periodically() {
        let c = TriggerCtl::new(50);
        c.game_active.store(true, SeqCst);
        let side = Side { enabled: true, when: When::Always, base: weapon(2, 6, 4), threshold: 12 };
        c.configure(side, side);
        assert_eq!(c.update([0, 0], 100), [Some(weapon(2, 6, 4)), Some(weapon(2, 6, 4))]);
        assert_eq!(c.update([0, 0], 120), [None, None]);
        assert_eq!(c.update([0, 0], 200), [Some(weapon(2, 6, 4)), Some(weapon(2, 6, 4))]);
        // An OFF effect is never spammed.
        c.game_active.store(false, SeqCst);
        assert_eq!(c.update([0, 0], 300), [Some(OFF), Some(OFF)]);
        assert_eq!(c.update([0, 0], 900), [None, None]);
    }

    #[test]
    fn event_mode_has_no_resting_effect() {
        let c = ctl(When::Event);
        c.update([0, 0], 0);
        assert_eq!(c.update([255, 255], 1), [None, None]);
    }

    #[test]
    fn ready_mode_follows_the_game_and_falls_back_to_always() {
        let c = ctl(When::Ready);
        let on = Some(weapon(2, 6, 4));
        assert_eq!(c.update([0, 0], 0), [on, on], "nothing known: rest as before");
        c.set_ready([Ready::No, Ready::Yes]);
        assert_eq!(c.update([0, 0], 1), [Some(OFF), None]);
        c.set_ready([Ready::Yes, Ready::No]);
        assert_eq!(c.update([0, 0], 2), [on, Some(OFF)]);
        c.set_ready([Ready::Unknown, Ready::Unknown]);
        assert_eq!(c.update([0, 0], 3), [None, on]);
    }

    #[test]
    fn a_kick_is_felt_even_when_the_action_is_no_longer_possible() {
        // The last emblem is spent the moment the shuriken leaves.
        let c = ctl(When::Ready);
        c.set_ready([Ready::No, Ready::No]);
        c.update([0, 0], 0);
        let k = vibration(2, 5, 40);
        c.kick(true, k, 100);
        assert_eq!(c.update([0, 0], 10)[0], Some(k));
        assert_eq!(c.update([0, 0], 100)[0], Some(OFF));
    }

    #[test]
    fn trying_out_works_without_the_game_and_ends_by_itself() {
        let c = ctl(When::Ready);
        c.game_active.store(false, SeqCst);
        c.set_ready([Ready::No, Ready::No]);
        assert_eq!(c.update([0, 0], 0), [Some(OFF), Some(OFF)]);
        c.try_until(false, 100);
        assert_eq!(c.update([0, 0], 10), [None, Some(weapon(2, 6, 4))]);
        let k = vibration(2, 5, 40);
        c.kick(false, k, 50);
        assert_eq!(c.update([0, 0], 20), [None, Some(k)]);
        assert_eq!(c.update([0, 0], 60), [None, Some(weapon(2, 6, 4))]);
        assert_eq!(c.update([0, 0], 100), [None, Some(OFF)]);
        c.forget();
        assert_eq!(c.update([0, 0], 101), [Some(OFF), Some(OFF)], "a reconnected pad is told again");
    }

    #[test]
    fn reconnect_reasserts_ready_state_without_replaying_a_preview_or_kick() {
        let c = ctl(When::Ready);
        c.set_ready([Ready::No, Ready::Yes]);
        c.try_until(true, 200);
        let k = vibration(2, 5, 40);
        c.kick(true, k, 100);
        assert_eq!(c.update([0, 0], 10)[0], Some(k));
        c.forget();
        assert_eq!(c.update([0, 0], 20), [Some(OFF), Some(weapon(2, 6, 4))]);
        c.game_active.store(false, SeqCst);
        assert_eq!(c.update([0, 0], 21), [None, Some(OFF)]);
    }

    #[test]
    fn other_modes_ignore_what_the_game_says() {
        let c = ctl(When::Always);
        c.update([0, 0], 0);
        c.set_ready([Ready::No, Ready::No]);
        assert_eq!(c.update([0, 0], 1), [None, None]);
    }

    #[test]
    fn disabled_side_stays_off() {
        let c = TriggerCtl::new(i64::MAX);
        c.game_active.store(true, SeqCst);
        let mut s = Side { enabled: false, when: When::Always, base: weapon(2, 6, 4), threshold: 12 };
        c.configure(s, s);
        c.update([255, 255], 0);
        assert_eq!(c.update([255, 255], 1), [None, None]);
        s.enabled = true;
        c.configure(s, s);
        assert!(c.update([255, 255], 2)[0].is_some());
    }
}
