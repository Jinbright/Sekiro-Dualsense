// SPDX-License-Identifier: GPL-3.0-or-later

use crate::gamemem::{Game, Mem, Player};

pub const TAKEOFF_CUE: &str = "movement.step.takeoff";
pub const LANDING_CUE: &str = "movement.land.contact";

pub fn is_footstep_sound(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 10 && b.starts_with(b"c00000") && matches!(b[6], b'1' | b'2')
        && b[7] == b'0' && b[8..].iter().all(u8::is_ascii_digit)
}

pub fn is_jump_takeoff<M: Mem>(game: &Game<M>) -> bool {
    let newest = || {
        let player = game.player().ok()?;
        let animation = game.ptr(player.modules + 0x10)?;
        game.animation_ring(animation)?.newest()
    };
    newest().is_some_and(|(id, elapsed)| is_takeoff_clip(id, elapsed))
}

fn is_takeoff_clip(id: i32, elapsed: f32) -> bool {
    // Footstep sounds observed in the windup and lift-off clips, respectively.
    match id {
        201000 | 201001 => (0.0..=0.18).contains(&elapsed),
        201010 | 201011 => (0.0..=0.07).contains(&elapsed),
        _ => false,
    }
}

struct Physics {
    grounded: bool,
    vertical: f32,
}

impl Physics {
    fn read<M: Mem>(game: &Game<M>, player: &Player) -> Option<Self> {
        let physics = game.ptr(player.modules + 0x68)?;
        let grounded = match game.u8(physics + 0x929)? {
            0 => false,
            1 => true,
            _ => return None,
        };
        let vertical = f32::from_le_bytes(game.bytes(physics + 0x164)?);
        vertical.is_finite().then_some(Self { grounded, vertical })
    }
}

#[derive(Default)]
pub struct Landing {
    owner: Option<(u64, u64)>,
    last_sample: f64,
    grounded: bool,
    airborne_at: Option<f64>,
    descending_at: Option<f64>,
    contact_at: Option<f64>,
}

impl Landing {
    pub fn poll<M: Mem>(&mut self, now: f64, game: &Game<M>, player: Option<&Player>) -> bool {
        let reading = player.and_then(|player| Some(((player.world, player.chr), Physics::read(game, player)?)));
        self.sample(now, reading)
    }

    fn sample(&mut self, now: f64, reading: Option<((u64, u64), Physics)>) -> bool {
        let Some((owner, physics)) = reading else {
            *self = Self::default();
            return false;
        };
        if self.owner != Some(owner) || now - self.last_sample > 100.0 {
            *self = Self { owner: Some(owner), grounded: physics.grounded, ..Self::default() };
        }
        self.last_sample = now;
        let was_grounded = std::mem::replace(&mut self.grounded, physics.grounded);
        if !physics.grounded {
            if was_grounded {
                self.airborne_at = Some(now);
            }
            self.contact_at = None;
            if physics.vertical < -1.0 {
                self.descending_at.get_or_insert(now);
            } else {
                self.descending_at = None;
            }
            return false;
        }

        if !was_grounded {
            let descent = self.descending_at.take().is_some_and(|at| now - at >= 32.0);
            let airborne = self.airborne_at.take().is_some_and(|at| now - at >= 64.0);
            self.contact_at = (descent && airborne).then_some(now);
        }

        // The ground flag can turn on before vertical motion settles, or flicker on slopes.
        let Some(contact) = self.contact_at else { return false };
        if now - contact > 160.0 || physics.vertical > 1.0 {
            self.contact_at = None;
        } else if now - contact >= 24.0 && physics.vertical.abs() <= 1.0 {
            self.contact_at = None;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeoff_filter_uses_only_early_jump_clips() {
        assert!(is_footstep_sound("c000001003"));
        assert!(is_footstep_sound("c000002030"));
        for name in ["c000003030", "c000013030", "c000006502", "c000002113", "c0000010xx"] {
            assert!(!is_footstep_sound(name), "{name}");
        }

        for (id, time) in [(201000, 0.1667), (201001, 0.0993), (201010, 0.0355), (201011, 0.0518)] {
            assert!(is_takeoff_clip(id, time));
        }
        for (id, time) in [(201000, 0.19), (201011, 0.08), (201011, f32::NAN), (201040, 0.05), (790010, 0.22)] {
            assert!(!is_takeoff_clip(id, time));
        }
    }

    #[test]
    fn a_passive_landing_requires_observed_descent_and_stable_ground() {
        let mut tracker = Landing::default();
        let mut sample = |at, grounded, vertical| tracker.sample(at, Some(((1, 2), Physics { grounded, vertical })));
        assert!(!sample(0.0, true, 0.0));
        assert!(!sample(8.0, false, -1.5)); // a short glitch walking down a slope
        assert!(!sample(16.0, true, 0.0));
        assert!(!sample(40.0, true, 0.0));
        assert!(!sample(80.0, false, 0.0));
        assert!(!sample(120.0, false, -3.0));
        assert!(!sample(160.0, false, -5.0));
        assert!(!sample(184.0, true, -4.0));
        assert!(!sample(208.0, true, -2.0));
        assert!(sample(224.0, true, 0.0));
        assert!(!sample(240.0, true, 0.0));
    }

    #[test]
    fn a_long_jump_lands_once_without_an_airtime_limit() {
        let mut tracker = Landing::default();
        let mut sample = |at, grounded, vertical| tracker.sample(at, Some(((1, 2), Physics { grounded, vertical })));
        assert!(!sample(0.0, true, 2.0));
        for at in (32..3200).step_by(32) {
            let vertical = if at < 384 { 3.0 } else { -5.0 };
            assert!(!sample(f64::from(at), false, vertical));
        }
        assert!(!sample(3200.0, true, -4.0));
        assert!(!sample(3216.0, true, 0.0));
        assert!(sample(3232.0, true, 0.0));
        assert!(!sample(3264.0, true, 0.0));
    }

    #[test]
    fn losing_the_player_clears_an_unfinished_landing() {
        let mut tracker = Landing::default();
        let physics = |grounded, vertical| Some(((1, 2), Physics { grounded, vertical }));
        assert!(!tracker.sample(160.0, physics(true, 0.0)));
        assert!(!tracker.sample(200.0, physics(false, -3.0)));
        assert!(!tracker.sample(270.0, physics(false, -5.0)));
        assert!(!tracker.sample(278.0, None));
        assert!(!tracker.sample(290.0, physics(true, 0.0)));
        assert!(!tracker.sample(320.0, physics(true, 0.0)));
    }
}
