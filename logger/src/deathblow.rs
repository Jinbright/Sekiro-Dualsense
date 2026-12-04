// SPDX-License-Identifier: GPL-3.0-or-later

use crate::gamemem::{Game, Mem, Player};

const BACKSTAB: i32 = 200510200;
const FOLLOW_UP_CLIPS: [i32; 3] = [200510210, 200510220, 200510230];
const DEATHBLOW_CLIPS: [i32; 4] = [200510000, BACKSTAB, 200510310, 200512500];

#[derive(Default)]
pub(crate) struct Deathblow {
    owner: Option<(u64, u64)>,
    clip: i32,
}

impl Deathblow {
    pub(crate) fn poll<M: Mem>(&mut self, game: &Game<M>, player: Option<&Player>) -> i32 {
        let owner = player.map(|p| (p.world, p.chr));
        if self.owner != owner {
            *self = Self { owner, clip: 0 };
        }
        let Some(player) = player else { return 0 };
        match game.throw_kind(player.modules) {
            Some(0) => self.clip = 0,
            Some(1 | 5) if matches!(self.clip, 0 | BACKSTAB) => {
                if let Some(ring) = game.ptr(player.modules + 0x10).and_then(|module| game.animation_ring(module)) {
                    if let Some(follow_up) = FOLLOW_UP_CLIPS.into_iter()
                        .find(|&clip| ring.recently_started(clip) == Some(true))
                    {
                        self.clip = follow_up;
                    } else if self.clip == 0 {
                        self.clip = DEATHBLOW_CLIPS.into_iter()
                            .find(|&clip| ring.recently_started(clip) == Some(true)).unwrap_or(0);
                    }
                }
            }
            _ => {}
        }
        self.clip
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gamemem::fake::Fake;

    #[test]
    fn a_known_clip_stays_active_until_the_throw_ends() {
        let mem = Fake::default();
        let (modules, throw, entry, animation) = (0x20000, 0x21000, 0x22000, 0x23000);
        mem.p(modules + 0x88, throw);
        mem.p(throw + 0x10, entry);
        mem.p(modules + 0x10, animation);
        mem.zero(animation + 0x20, 0xcc);
        mem.i(animation + 0xe8, 1);
        mem.i(animation + 0x20, BACKSTAB);
        let game = Game { m: &mem, base: 0 };
        let player = Player { world: 0x24000, chr: 0x25000, modules, flags: 0 };
        let mut tracker = Deathblow::default();

        mem.put(entry + 0x18, &0u16.to_le_bytes());
        assert_eq!(tracker.poll(&game, Some(&player)), 0);
        mem.put(entry + 0x18, &1u16.to_le_bytes());
        assert_eq!(tracker.poll(&game, Some(&player)), BACKSTAB);
        mem.i(animation + 0x20, 790010);
        mem.put(entry + 0x18, &5u16.to_le_bytes());
        assert_eq!(tracker.poll(&game, Some(&player)), BACKSTAB);
        mem.i(animation + 0x20, 200510220);
        assert_eq!(tracker.poll(&game, Some(&player)), 200510220);
        mem.put(entry + 0x18, &0u16.to_le_bytes());
        assert_eq!(tracker.poll(&game, Some(&player)), 0);
    }
}
