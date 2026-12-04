// SPDX-License-Identifier: GPL-3.0-or-later

use crate::gamemem::{AnimationRing, Game, Mem, Player};

pub const TAKEOFF_CUE: &str = "movement.step.takeoff";
pub const LANDING_CUE: &str = "movement.land.contact";

pub fn is_footstep_sound(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 10 && b.starts_with(b"c00000") && matches!(b[6], b'1' | b'2')
        && b[7] == b'0' && b[8..].iter().all(u8::is_ascii_digit)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Footstep {
    Takeoff,
    Left,
    Right,
    Unknown,
}

impl Footstep {
    pub fn side(self) -> &'static str {
        match self {
            Self::Left => "L",
            Self::Right => "R",
            Self::Unknown => "?",
            Self::Takeoff => "",
        }
    }
}

pub fn footstep<M: Mem>(game: &Game<M>) -> Footstep {
    let ring = || {
        let player = game.player().ok()?;
        let animation = game.ptr(player.modules + 0x10)?;
        game.animation_ring(animation)
    };
    ring().map_or(Footstep::Unknown, |ring| classify_footstep(&ring))
}

fn classify_footstep(ring: &AnimationRing) -> Footstep {
    let Some((newest, elapsed)) = ring.newest() else { return Footstep::Unknown };
    if is_takeoff_clip(newest, elapsed) {
        return Footstep::Takeoff;
    }
    // The animation ring interleaves locomotion with these frequently refreshed overlays.
    // A different action at the head of the ring must not inherit a previous gait's side.
    let next = ring.next();
    (1..=4).map(|back| ring.entry((next - back).rem_euclid(AnimationRing::LEN)))
        .find(|(id, _)| !matches!(id, 790010 | 790040 | 790050))
        .map_or(Footstep::Unknown, |(id, elapsed)| foot_at_phase(id, elapsed))
}

fn foot_at_phase(id: i32, elapsed: f32) -> Footstep {
    use Footstep::{Left as L, Right as R, Unknown};
    if !elapsed.is_finite() || elapsed < 0.0 {
        return Unknown;
    }
    // Contact frames from c0000/a00.tae at 30 fps. Where present, foot FX use dummy 5
    // (R_Foot) and 6 (L_Foot). The other entries were checked against the HKX foot tracks.
    let contacts: &[(u8, Footstep)] = match id {
        100 | 101 | 113 | 123 | 200 => &[(11, R), (31, L), (51, R), (71, L)],
        102 => &[(9, R), (29, L), (49, R), (69, L)],
        103 => &[(9, R), (31, L), (50, R), (71, L)],
        110 | 111 | 120 => &[(9, R), (31, L), (51, R), (71, L)],
        112 => &[(9, R), (31, L), (48, R), (69, L)],
        121 => &[(9, R), (30, L), (50, R), (70, L)],
        122 => &[(8, R), (30, L), (49, R), (69, L)],
        201 => &[(9, R), (28, L), (48, R), (70, L)],
        202 => &[(7, R), (27, L), (48, R), (68, L)],
        203 => &[(11, R), (31, L), (50, R), (71, L)],
        300 => &[(6, R), (17, L)],
        400 => &[(4, L), (17, R), (29, L), (38, R), (46, L)],
        401 => &[(3, R), (17, L), (25, R), (34, L), (43, R), (55, L)],
        402 => &[(7, L), (20, R), (28, L), (37, R), (51, L)],
        403 => &[(10, L), (22, R), (29, L), (40, R), (51, L)],
        410 => &[(6, R), (16, L), (27, R), (36, L)],
        411 => &[(6, R), (19, L), (30, R), (42, L)],
        412 => &[(18, L), (29, R), (40, L)],
        413 => &[(19, L), (29, R), (41, L)],
        420 => &[(7, R), (16, L), (26, R), (35, L)],
        421 => &[(7, R), (18, L), (29, R), (41, L)],
        422 => &[(7, R), (19, L), (28, R), (40, L)],
        423 => &[(7, R), (19, L), (29, R), (40, L)],
        432 => &[(12, R), (23, L), (33, R), (41, L)],
        433 | 443 => &[(3, R), (12, L), (23, R), (33, L)],
        442 => &[(12, R), (22, L), (33, R), (44, L)],
        450 | 460 | 500 => &[(7, R), (17, L), (27, R), (37, L)],
        461 | 501 => &[(8, R), (20, L), (31, R), (43, L)],
        462 | 502 => &[(7, R), (18, L), (29, R), (40, L)],
        463 | 503 => &[(8, R), (19, L), (30, R), (41, L)],
        1151 => &[(0, L), (8, R), (18, L)],
        1200 => &[(4, R), (11, L)],
        _ => return Unknown,
    };
    // The sound is emitted at contact, but the latest animation sample can be ahead of it.
    let frame = elapsed * 30.0;
    contacts.iter().find_map(|&(contact, foot)| {
        (-0.6..=2.0).contains(&(frame - f32::from(contact))).then_some(foot)
    }).unwrap_or(Unknown)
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
    use crate::gamemem::fake::Fake;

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
    fn footstep_side_follows_the_clip_phase_instead_of_the_previous_step() {
        for (clip, elapsed, foot) in [
            (100, 0.402, Footstep::Right),
            (100, 1.058, Footstep::Left),
            (400, 0.154, Footstep::Left),
            (400, 0.599, Footstep::Right),
            (1200, 0.152, Footstep::Right),
            (1200, 0.392, Footstep::Left),
            (1200, 0.270, Footstep::Unknown),
            (1151, -0.01, Footstep::Unknown),
            (200, f32::NAN, Footstep::Unknown),
            (201040, 0.39, Footstep::Unknown),
        ] {
            assert_eq!(foot_at_phase(clip, elapsed), foot, "{clip} at {elapsed}");
        }
    }

    #[test]
    fn footstep_ignores_the_overlay_but_never_uses_a_previous_actions_phase() {
        let mem = Fake::default();
        let game = Game { m: &mem, base: 0 };
        let animation = 0x20_000;
        mem.zero(animation + 0x20, 0xcc);
        mem.i(animation + 0xe8, 2);
        mem.i(animation + 0x20, 1200);
        mem.put(animation + 0x28, &0.152f32.to_le_bytes());
        for (clip, elapsed, expected) in [
            (790010, 0.80f32, Footstep::Right),
            (201001, 0.08, Footstep::Takeoff),
            (201040, 0.16, Footstep::Unknown),
        ] {
            mem.i(animation + 0x34, clip);
            mem.put(animation + 0x3c, &elapsed.to_le_bytes());
            let ring = game.animation_ring(animation).unwrap();
            assert_eq!(classify_footstep(&ring), expected);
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
