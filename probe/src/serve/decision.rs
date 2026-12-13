// SPDX-License-Identifier: GPL-3.0-or-later

//! Shared decision path. Use receipt time for rule history and the engine clock
//! for priority. A sound waiting for an item marker has two different times.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Input<'a> {
    pub raw: &'a str,
    pub at: i64,
    pub now: i64,
    pub foot: FootstepSide,
    pub kunai: bool,
    pub stick: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Wave {
    pub pattern: u32,
    pub gain: f32,
    pub priority: i32,
}

#[derive(Debug, PartialEq)]
pub(super) struct Decision<'a> {
    pub routed: &'a str,
    // On rejection keep the first matching rule for diagnostics.
    pub candidate: Option<usize>,
    pub reason: &'static str,
    pub wave: Option<Wave>,
}

impl Decision<'_> {
    pub fn selected(&self) -> Option<usize> {
        self.candidate.filter(|_| self.reason == "selected")
    }

    pub fn suppressed(&self) -> bool {
        matches!(self.reason, "route-suppressed" | "deferred")
    }

    pub fn dispatch(&self, cfg: &Config, stream: bool) -> Option<&'static str> {
        let effect = &cfg.effects[self.selected()?];
        Some(if effect.pattern == 0 {
            "log-only"
        } else if self.wave.is_none() {
            "zero-gain"
        } else if stream {
            "dispatched"
        } else {
            "no-stream"
        })
    }
}

#[derive(Default)]
pub(super) struct Playing {
    pub pattern: u32,
    pub priority: i32,
    pub started_at: i64,
    pub ends_at: i64,
}

impl Playing {
    #[cfg(test)]
    pub fn blocks(&self, pattern: u32, priority: i32, now: i64) -> bool {
        self.blocks_at(pattern, priority, now, qpf())
    }

    fn blocks_at(&self, pattern: u32, priority: i32, now: i64, hz: f64) -> bool {
        if pattern == 0 || priority >= self.priority || now >= self.ends_at {
            return false;
        }
        // After 200 ms the unscaled landing envelope is below 3.4% of full scale.
        // Allow a real footstep at its own time rather than losing it to that quiet tail.
        !(self.pattern == audio::P_LAND
            && matches!(pattern, audio::P_STEP | audio::P_STEP_L | audio::P_STEP_R)
            && (now - self.started_at) as f64 * 1000.0 / hz >= 200.0)
    }
}

pub(super) struct Decisions {
    pub rules: RuleHistory,
    cues: SoundCues,
    pub playing: Playing,
    foot_left: bool,
    raven: Option<RavenTravel>,
    pub pending_items: VecDeque<GameSound>,
    hz: f64,
}

impl Decisions {
    pub fn new(hz: f64) -> Self {
        Self {
            rules: RuleHistory::default(),
            cues: SoundCues::default(),
            playing: Playing::default(),
            foot_left: false,
            raven: None,
            pending_items: VecDeque::new(),
            hz,
        }
    }

    pub fn state(&mut self, state: &str, at: i64, was_playing: bool) -> Option<&'static str> {
        if state.starts_with("play ") {
            self.cues.jump.observe_state(state);
            self.rules.observe_combat_state(state, at as f64 * 1000.0 / self.hz)
        } else {
            if was_playing {
                self.rules.leave_world();
            }
            self.cues = SoundCues::default();
            self.raven = None;
            None
        }
    }

    pub fn disconnect(&mut self) {
        self.rules.buttons = ButtonHistory::default();
        self.rules.generic_item_feedback = None;
        self.raven = None;
        self.pending_items.clear();
    }

    pub fn has_raven(&self) -> bool {
        self.raven.is_some()
    }

    pub fn poll_raven(&mut self, now: i64, stick: bool) -> Option<&'static str> {
        let travel = self.raven.as_mut()?;
        let elapsed = (now - travel.blink_at) as f64 * 1000.0 / self.hz;
        if elapsed > RavenTravel::EXPIRE_MS {
            self.raven = None;
            return None;
        }
        travel.sample(elapsed, stick)
    }

    pub fn next_item(&mut self, now: i64) -> Option<GameSound> {
        let elapsed = (now - self.pending_items.front()?.at) as f64 * 1000.0 / self.hz;
        if elapsed < quickitems::FALLBACK_GRACE_MS {
            return None;
        }
        self.pending_items.pop_front()
    }

    pub fn decide<'a>(&mut self, cfg: &Config, input: Input<'a>) -> Decision<'a> {
        let Input { raw, at, now, foot, kunai, stick } = input;
        let hz = self.hz;
        let ms = |ticks: i64| ticks as f64 * 1000.0 / hz;
        let buttons = self.rules.buttons.for_event(raw, at, ms);
        let routed = self.cues.route_event(raw, ms(at), buttons, kunai);
        let skip = |reason| Decision { routed, reason, candidate: None, wave: None };
        if matches!(routed, quickitems::GENERIC_BLOCKED | quickitems::RELEASE_IGNORED | DUPLICATE_LANDING) {
            return skip("route-suppressed");
        }
        if raw == "s000303020" && routed == "prosthetic.mist_raven" {
            self.raven =
                Some(RavenTravel { blink_at: now, directed: stick, motion_started: false, fire_pending: false });
        }
        if routed == "prosthetic.mist_raven.fire.cue" {
            if let Some(travel) = &mut self.raven {
                travel.fire_pending = true;
            }
            return skip("deferred");
        }

        let (name, late_rip) = self.rules.combat_event(routed, at, ms);
        let mut result = Decision { routed: name, reason: "no-rule", candidate: None, wave: None };
        for (i, effect) in cfg.effects.iter().enumerate() {
            if !self.rules.matches_event(effect, name, at, ms) {
                continue;
            }
            let blocked = if self.cues.jump.blocks_landing_sound(effect, name) {
                Some("landing-sound-suppressed")
            } else if self.playing.blocks_at(effect.pattern, effect.priority, now, hz) {
                Some("priority")
            } else {
                self.rules.blocked(effect, at, ms, self.rules.buttons.observed, late_rip)
            };
            if let Some(reason) = blocked {
                if result.candidate.is_none() {
                    result.candidate = Some(i);
                    result.reason = reason;
                }
                continue;
            }
            result.candidate = Some(i);
            result.reason = "selected";
            self.rules.record_fire(effect, at);
            if effect.pattern != 0 {
                result.wave = self.prepare(
                    effect.pattern,
                    effect.strength * cfg.master as f32,
                    effect.alternate,
                    effect.priority,
                    foot,
                );
            }
            break;
        }
        if cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name)
            || cfg.triggers.iter().any(|t| t.after == name)
        {
            self.rules.heard.insert(name.to_string(), at);
        }
        result
    }

    pub fn prepare(
        &mut self,
        pattern: u32,
        gain: f32,
        alternate: bool,
        priority: i32,
        foot: FootstepSide,
    ) -> Option<Wave> {
        if gain <= 0.0 {
            return None;
        }
        let pattern = if alternate && pattern == audio::P_STEP { foot.pattern(&mut self.foot_left) } else { pattern };
        Some(Wave { pattern, gain, priority })
    }

    // The separate Divine Gust voice never takes ownership of the main channel.
    // Keep 0.5.6's logical reservation even when a stream is temporarily absent.
    pub fn start(&mut self, wave: Wave, started_at: i64) -> f64 {
        let duration = audio::duration_ms(wave.pattern);
        if wave.pattern != audio::P_DIVINE_GUST {
            self.playing = Playing {
                pattern: wave.pattern,
                priority: wave.priority,
                started_at,
                ends_at: started_at.saturating_add((duration / 1000.0 * self.hz) as i64),
            };
        }
        duration
    }
}
