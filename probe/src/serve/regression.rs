// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic regression fixtures. No device or private game log.
use super::*;

fn cfg() -> Config {
    Config::parse(crate::config::DEFAULT)
}

fn input(raw: &str, at: i64) -> Input<'_> {
    Input { raw, at, now: at, foot: FootstepSide::Legacy, kunai: false, stick: false }
}

fn event<'a>(logic: &mut Decisions, cfg: &Config, raw: &'a str, at: i64) -> Decision<'a> {
    let result = logic.decide(cfg, input(raw, at));
    if let Some(wave) = result.wave {
        logic.start(wave, at);
    }
    result
}

fn compare(log: &str, trace: &str, cfg: &Config) -> String {
    let mut out = Vec::new();
    replay::compare(log, trace, cfg, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

#[test]
fn raven_follows_ticks_and_leaving_play_cancels_the_tail() {
    let cfg = cfg();
    for reset in ["none", "idle", "disconnect"] {
        let mut logic = Decisions::new(1000.0);
        logic.state("play landing=1", 1, false);
        event(&mut logic, &cfg, "prosthetic.mist_raven.great.windup", 100);
        event(&mut logic, &cfg, "s000303020", 430);
        assert_eq!(event(&mut logic, &cfg, "s000304056", 820).reason, "deferred");
        let jump = logic.poll_raven(830, false).unwrap();
        assert_eq!(event(&mut logic, &cfg, jump, 830).wave.unwrap().pattern, audio::P_MIST_RAVEN_JUMP);
        match reset {
            "idle" => {
                logic.state("idle ", 900, true);
            }
            "disconnect" => logic.disconnect(),
            _ => {}
        }
        assert_eq!(logic.poll_raven(1729, false), None);
        if reset != "none" {
            assert_eq!(logic.poll_raven(1730, false), None);
            continue;
        }
        let fire = logic.poll_raven(1730, false).unwrap();
        assert_eq!(event(&mut logic, &cfg, fire, 1730).wave.unwrap().pattern, audio::P_MIST_RAVEN_FIRE);
        // The 5 ms scheduler probe includes the last non-empty sample at 500 ms.
        assert_eq!(logic.playing.ends_at, 2235);
        assert_eq!(event(&mut logic, &cfg, CONTACT_LANDING, 1827).reason, "priority");
        assert_eq!(event(&mut logic, &cfg, "c000013030", 1874).reason, "landing-sound-suppressed");
        assert_eq!(event(&mut logic, &cfg, "c000002030", 2083).reason, "priority");
        assert_eq!(logic.poll_raven(2240, false), None);
    }
}

#[test]
fn item_fallback_runs_on_a_clock_tick_without_another_packet() {
    let cfg = cfg();
    for marker in [true, false] {
        let mut logic = Decisions::new(2000.0);
        logic.rules.buttons.update(0, 100);
        logic.pending_items.push_back(GameSound {
            at: 120,
            sent: 118,
            name: "c000008100".into(),
            age_ms: 1.0,
            distance: 0.0,
            foot: FootstepSide::Legacy,
        });
        if marker {
            event(&mut logic, &cfg, "item.dousing_powder.start", 170);
        }
        assert!(logic.next_item(229).is_none());
        let queued = logic.next_item(230).unwrap();
        let result = logic.decide(&cfg, Input { now: 230, ..input(&queued.name, queued.at) });
        assert_eq!(result.reason, if marker { "route-suppressed" } else { "selected" });
        assert!(logic.next_item(300).is_none());
    }
}

#[test]
fn cancelled_throw_and_retry_do_not_steal_a_shuriken() {
    let mut logic = Decisions::new(1000.0);
    let cfg = cfg();
    event(&mut logic, &cfg, "item.ceramic_shard.start", 50);
    event(&mut logic, &cfg, "item.cancel", 130);
    assert_eq!(event(&mut logic, &cfg, "c228004001", 400).reason, "route-suppressed");
    event(&mut logic, &cfg, "item.ceramic_shard.start", 450);
    assert_eq!(event(&mut logic, &cfg, "c228004001", 750).routed, "item.ceramic_shard.thrown");
    event(&mut logic, &cfg, "prosthetic.shuriken.tap", 900);
    assert_eq!(event(&mut logic, &cfg, "c228004001", 1150).routed, "c228004001");
}

#[test]
fn only_non_silent_waveforms_reserve_playback_and_device_status_is_separate() {
    let mut cfg = cfg();
    let mut logic = Decisions::new(1000.0);
    cfg.master = 0.0;
    let silent = event(&mut logic, &cfg, "combat.bloodsmoke", 100);
    assert_eq!(silent.dispatch(&cfg, true), Some("zero-gain"));
    assert_eq!(logic.playing.ends_at, 0);
    cfg.master = 1.0;
    let hit = event(&mut logic, &cfg, "prosthetic.sabimaru.contact", 150);
    assert_eq!(hit.dispatch(&cfg, false), Some("no-stream"));
    assert_eq!(hit.dispatch(&cfg, true), Some("dispatched"));
    let log = event(&mut logic, &cfg, "s000220101", 160);
    assert_eq!(log.dispatch(&cfg, true), Some("log-only"));
    assert_eq!(logic.playing.pattern, audio::P_SABIMARU_CONTACT);
    assert_eq!(event(&mut logic, &cfg, "z100000103", 175).reason, "priority");
}

#[test]
fn bloodsmoke_tail_keeps_priority_and_respects_disabled_steps_afterwards() {
    for enabled in [true, false] {
        let mut cfg = cfg();
        cfg.effects.iter_mut().find(|e| e.label == "脚步").unwrap().enabled = enabled;
        let mut logic = Decisions::new(1000.0);
        let cue = logic.state("play db=200510210 db_ninjutsu=1", 100, false).unwrap();
        event(&mut logic, &cfg, cue, 100);
        assert_eq!(event(&mut logic, &cfg, "c000001030", 2600).reason, "priority");
        let step = logic.decide(&cfg, Input { foot: FootstepSide::Right, ..input("c000001030", 3100) });
        assert_eq!(step.reason, if enabled { "selected" } else { "disabled" });
        assert_eq!(step.wave.map(|w| w.pattern), enabled.then_some(audio::P_STEP_R));
    }
}

const SESSION: &str = concat!(
    "# companion qpf=1000 qpc=1000\n# stream 4ch pad true\n",
    "1010\tM\tplay landing=1\n1020\tBTN\t000008\n",
    "12100\tA\tmovement.land.contact\n",
    "12147\tS\tc000013030\n",
    "12299\tS\tc000002030\t0.05\t\t0.00\tfoot=R\n",
    "12320\tS\tz100000103\n",
);

const TRACE: &str = concat!(
    "# playback qpf=1000 qpc=1001\n",
    "12100\t1\tdecision\t12099\t12100\tmovement.land.contact\tmovement.land.alternate\t落地\tselected\n",
    "12100\t1\tdispatched\t\t\t\t\t\tpattern=63\n",
    "12100\t1\tplan\t\t\t\t\t\tgain=0.7 priority=1 duration_ms=245 replaces=0\n",
    "12147\t2\tdecision\t12146\t12147\tc000013030\tc000013030\t落地\tlanding-sound-suppressed\n",
    // Received before the tail, actually processed at the 200 ms boundary.
    "12300\t3\tdecision\t12298\t12299\tc000002030\tc000002030\t脚步\tselected\n",
    "12300\t3\tdispatched\t\t\t\t\t\tpattern=62\n",
    "12300\t3\tplan\t\t\t\t\t\tgain=0.3 priority=0 duration_ms=65 replaces=1\n",
    "12320\t4\tdecision\t12319\t12320\tz100000103\tz100000103\t砍中\tselected\n",
    "12320\t4\tdispatched\t\t\t\t\t\tpattern=25\n",
    "12320\t4\tplan\t\t\t\t\t\tgain=1 priority=1 duration_ms=345 replaces=3\n",
    "12321\t1\tinterrupted\t\t\t\t\t\trelated=3\n",
    "12322\t3\tinterrupted\t\t\t\t\t\trelated=4\n",
);

#[test]
fn trace_compares_decisions_with_independent_expected_grip_priority_and_start() {
    let report = compare(SESSION, TRACE, &cfg());
    assert!(report.contains("matched=4 changed=0 session-only=0 trace-only=0"), "{report}");
    assert!(report.contains("replay-dispatched=3 recorded-submitted=0"));
    let wrong = compare(&SESSION.replace("foot=R", "foot=L"), TRACE, &cfg());
    assert!(wrong.contains("output\t3\t") && wrong.contains("changed=1"), "{wrong}");
    let late = compare(SESSION, &TRACE.replace("12300\t3\tdecision", "12299\t3\tdecision"), &cfg());
    assert!(late.contains("脚步|priority") && late.contains("removed=1") && late.contains("plan\t4\t"), "{late}");
    let mut adjusted = cfg();
    adjusted.master = 2.0;
    assert!(compare(SESSION, TRACE, &adjusted).contains("plan\t3\t"));
}

#[test]
fn incompatible_or_incomplete_logs_cannot_silently_pass() {
    let cfg = cfg();
    for trace in ["bad".to_owned(), TRACE.replace("qpf=1000", "qpf=10000"), TRACE.replace("decision", "bad")] {
        assert!(replay::compare(SESSION, &trace, &cfg, &mut Vec::new()).is_err());
    }
    let report = compare(&SESSION.replace("12147\tS", "12147\tSKIP"), TRACE, &cfg);
    assert!(report.contains("trace-only=1"));
    let report = compare(&format!("{SESSION}12320\tS\tz100000103\n"), TRACE, &cfg);
    assert!(report.contains("session-only=1"));
}

#[test]
fn real_companion_adapter_round_trips_without_attaching_a_controller() {
    let path = std::env::temp_dir().join(format!("sds-trace-{}-{}.tsv", std::process::id(), qpc()));
    let cfg = cfg();
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut engine = Engine::new(cfg.clone(), Some(PlaybackTrace::open(&path).unwrap()), tx, false);
    let mut session = Vec::new();
    let start = qpc();
    writeln!(session, "# companion qpf={} qpc={start}\n# stream none pad false", qpf()).unwrap();
    for (raw, foot) in [
        ("c000002030", FootstepSide::Right),
        ("prosthetic.sabimaru.swing", FootstepSide::Legacy),
        ("prosthetic.sabimaru.contact", FootstepSide::Legacy),
        ("z100000103", FootstepSide::Legacy),
        ("s000220101", FootstepSide::Legacy),
    ] {
        let now = qpc();
        let sound = GameSound { at: now, sent: now - 1, name: raw.into(), age_ms: 0.0, distance: 0.0, foot };
        sound.apply(&mut engine, &mut session);
    }
    engine.trace.as_mut().unwrap().flush();
    drop(engine);
    let trace = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(path).unwrap();
    let report = compare(&String::from_utf8(session).unwrap(), &trace, &cfg);
    assert!(trace.contains("no-stream") && trace.contains("pattern=62") && trace.contains("log-only"));
    assert!(report.contains("matched=5 changed=0 session-only=0 trace-only=0 incomplete=0"), "{report}");
    assert!(report.contains("replay-dispatched=0 recorded-submitted=0"));
    assert!(!report.contains("without plan data"));
}

#[test]
fn stale_button_edges_do_not_survive_fast_reconnect() {
    let mut logic = Decisions::new(1000.0);
    let cfg = cfg();
    logic.rules.buttons.update(0, 10);
    logic.disconnect();
    logic.rules.buttons.update(8, 20);
    assert_eq!(event(&mut logic, &cfg, "c000008100", 25).reason, "no-recent-press");
    logic.rules.buttons.update(0, 30);
    assert_eq!(event(&mut logic, &cfg, "c000008100", 35).reason, "selected");
}

#[test]
fn the_gust_has_separate_ownership_and_does_not_interrupt_the_main_voice() {
    let mut logic = Decisions::new(1000.0);
    let mut plans = crate::playtrace::Plans::default();
    let main = Wave { pattern: audio::P_SLASH, gain: 1.0, priority: 1 };
    let gust = Wave { pattern: audio::P_DIVINE_GUST, ..main };
    for (id, wave, previous) in [(1, main, 0), (2, gust, 0), (3, main, 1), (4, gust, 2)] {
        let at = i64::from(id) * 20;
        let duration = logic.start(wave, at);
        assert_eq!(logic.playing.pattern, main.pattern);
        assert!(plans.start(id, at, 1000.0, wave, duration).ends_with(&format!("replaces={previous}")));
    }
}
