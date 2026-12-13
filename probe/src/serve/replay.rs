// SPDX-License-Identifier: GPL-3.0-or-later

//! Session rows are already in decision order. Do not sort by receipt time
//! or schedule a second copy of generated Raven actions and item sounds.
use super::*;
use comparison::Comparison;
use std::io;
mod comparison;

pub fn replay() -> io::Result<()> {
    let mut args = std::env::args().skip(2);
    let usage = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "probe replay <session.tsv> [--config companion.cfg] [--compare playback.tsv]",
        )
    };
    let text = std::fs::read_to_string(args.next().ok_or_else(usage)?)?;
    let mut cfg = None;
    let mut trace = None;
    while let Some(option) = args.next() {
        let path = args.next().ok_or_else(usage)?;
        match option.as_str() {
            "--config" => cfg = Some(Config::parse(&std::fs::read_to_string(path)?)),
            "--compare" => trace = Some(std::fs::read_to_string(path)?),
            _ => return Err(usage()),
        }
    }
    // Replaying a snapshot must not create or upgrade the user's settings.
    let cfg = match cfg {
        Some(cfg) => cfg,
        None => match std::fs::read_to_string(Config::default_path()) {
            Ok(text) => Config::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Config::parse(crate::config::DEFAULT),
            Err(e) => return Err(e),
        },
    };
    let mut out = io::stdout().lock();
    if let Some(trace) = trace {
        compare(&text, &trace, &cfg, &mut out)
    } else {
        replay_log(&text, &cfg, &mut out)
    }
}

pub(super) fn compare(text: &str, trace: &str, cfg: &Config, out: &mut impl Write) -> io::Result<()> {
    let (hz, _) =
        header(text).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a companion session"))?;
    let mut comparison = Comparison::parse(trace, hz)?;
    run_log(text, cfg, &mut io::sink(), Some(&mut comparison))?;
    comparison.report(out)
}

// The association window for diagnostics only. SoundCues and the rule gates still decide selection.
const ITEM_PRESS_LINK_MS: f64 = 100.0;

struct ReplayItem {
    anchor: f64,
    start: Option<(f64, &'static quickitems::Item)>,
    up: Option<f64>,
    input: bool,
    generic: Vec<String>,
    specific: Vec<String>,
}

impl ReplayItem {
    fn new(anchor: f64, input: bool) -> Self {
        Self { anchor, input, start: None, up: None, generic: vec![], specific: vec![] }
    }

    fn time(&self) -> f64 {
        self.start.map_or(self.anchor, |(at, _)| at)
    }

    fn report(self, out: &mut impl Write) -> std::io::Result<()> {
        if self.start.is_none() && self.generic.is_empty() {
            return Ok(());
        }
        let label = self.start.map_or("unknown", |(_, item)| item.label);
        let up = match self.up {
            Some(t) => format!("{:.3}s", t / 1000.0),
            None if self.input => "no-linked-press".into(),
            None => "insufficient-input".into(),
        };
        let specific = match self.start {
            Some((_, item)) if item.event.is_none() => "empty",
            Some(_) => "no-release-cue",
            None => "unknown-item",
        };
        writeln!(
            out,
            "{:.3}\titem\t{label}\tup={up}\tgeneric={}\tspecific={}",
            self.time() / 1000.0,
            if self.generic.is_empty() { "no-cue".into() } else { self.generic.join(", ") },
            if self.specific.is_empty() { specific.into() } else { self.specific.join(", ") }
        )
    }
}

fn header(text: &str) -> Option<(f64, i64)> {
    text.lines()
        .next()
        .and_then(|line| line.strip_prefix("# companion qpf="))
        .and_then(|line| line.split_once(" qpc="))
        .and_then(|(freq, start)| Some((freq.parse::<f64>().ok()?, start.parse::<i64>().ok()?)))
        .filter(|(freq, _)| freq.is_finite() && *freq > 0.0)
}

pub(super) fn replay_log(text: &str, cfg: &Config, out: &mut impl Write) -> io::Result<()> {
    run_log(text, cfg, out, None)
}

fn run_log(text: &str, cfg: &Config, out: &mut impl Write, mut comparison: Option<&mut Comparison>) -> io::Result<()> {
    let qpc_header = header(text);
    let (hz, base) = qpc_header.unwrap_or((1_000_000.0, 0));
    let to_ms = |ticks: i64| ticks as f64 * 1000.0 / hz;
    let mut logic = Decisions::new(hz);
    let mut stream = None;
    let mut clock = i64::MIN;
    let mut item: Option<ReplayItem> = None;
    let mut found_buttons = false;
    let mut left_play = None;
    let mut in_play = false;
    let mut kunai_equipped = false;
    // The companion records in processing order. A BTN row can carry an older timestamp than
    // the preceding sound because the engine drains the input queue after processing UDP.
    for line in text.lines() {
        if let Some(desc) = line.strip_prefix("# stream ") {
            stream = Some(!desc.starts_with("none "));
        }
        if let Some(desc) = line.strip_prefix("# controller ") {
            stream = desc.split_whitespace().find_map(|v| v.strip_prefix("audio=")?.parse::<bool>().ok());
        }
        if line == "# input-reset" || line.starts_with("# controller pad=false") {
            logic.disconnect();
            if let Some(previous) = item.take() {
                previous.report(out)?;
            }
        }
        let mut fields = line.split('\t');
        let (Some(at), Some(kind), Some(mut raw)) = (fields.next(), fields.next(), fields.next()) else { continue };
        if kind == "START" && line.ends_with(" routed=movement.step.takeoff") {
            raw = "movement.step.takeoff";
        }
        let at = match (qpc_header, kind) {
            (None, "START") => at.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| (v * 1000.0).round() as i64),
            (Some(_), "S" | "A" | "BTN" | "C" | "M" | "PLAY") => at.parse::<i64>().ok(),
            _ => None,
        };
        let Some(at) = at else { continue };
        let t = to_ms(at.saturating_sub(base));
        if kind == "M" {
            let was_playing = std::mem::replace(&mut in_play, raw.starts_with("play "));
            kunai_equipped = in_play && Link::number_in(raw, "tool=") == Some(PHANTOM_KUNAI);
            let cue = logic.state(raw, at, was_playing);
            left_play = (!in_play).then_some(at);
            if !in_play {
                if let Some(previous) = item.take() {
                    previous.report(out)?;
                }
            }
            let Some(cue) = cue else { continue };
            raw = cue;
        }
        if kind == "C" {
            logic.rules.contact.observe(raw, to_ms(at));
            continue;
        }
        if item.as_ref().is_some_and(|use_| t - use_.time() > quickitems::REPORT_MS) {
            item.take().unwrap().report(out)?;
        }
        if kind == "BTN" {
            if let Ok(buttons) = u32::from_str_radix(raw, 16) {
                found_buttons = true;
                if logic.rules.buttons.update(buttons, at) {
                    let attach = item.as_ref().is_some_and(|use_| {
                        use_.start.is_some() && use_.up.is_none() && (t - use_.anchor).abs() <= ITEM_PRESS_LINK_MS
                    });
                    if !attach {
                        if let Some(previous) = item.replace(ReplayItem::new(t, true)) {
                            previous.report(out)?;
                        }
                    }
                    let use_ = item.as_mut().unwrap();
                    use_.input = true;
                    use_.up = Some(t);
                }
            }
            continue;
        }
        if let Some(started) = quickitems::item_start(raw) {
            let attach = item.as_ref().is_some_and(|use_| {
                use_.start.is_none() && use_.up.is_some_and(|up| (t - up).abs() <= ITEM_PRESS_LINK_MS)
            });
            if !attach {
                if let Some(previous) = item.replace(ReplayItem::new(t, logic.rules.buttons.observed)) {
                    previous.report(out)?;
                }
            }
            item.as_mut().unwrap().start = Some((t, started));
        }
        let generic = quickitems::generic_cue(raw).is_some();
        if generic && left_play.is_some_and(|cutoff| at < cutoff) {
            // A queued sound was logged but never evaluated when leaving play.
            continue;
        }
        let key = if kind == "PLAY" { "ui.preview" } else { raw };
        // Older S rows carry the original receive tick, even if a marker was
        // awaited. With a trace, use the real scheduling tick instead.
        let fallback = if kind == "S" && generic && in_play {
            at.saturating_add((hz * quickitems::FALLBACK_GRACE_MS / 1000.0).ceil() as i64)
        } else {
            at
        };
        clock = clock.max(fallback);
        let (now, started) = comparison.as_mut().map_or((clock, clock), |c| c.time(at, key, clock));
        if kind == "PLAY" {
            let (Ok(pattern), Some(strength)) = (raw.parse(), fields.next().and_then(|s| s.parse::<f32>().ok())) else {
                continue;
            };
            let alternate = fields.next().and_then(|s| s.parse().ok()).unwrap_or(false);
            let wave = logic.prepare(pattern, strength * cfg.master as f32, alternate, 9, FootstepSide::Legacy);
            if let Some(w) = wave {
                logic.start(w, started);
            }
            if let Some(check) = &mut comparison {
                check.preview(wave, pattern, stream);
            }
            continue;
        }
        let foot = FootstepSide::from_packet(line.split_whitespace().find_map(|s| s.strip_prefix("foot=")));
        let result = logic.decide(cfg, Input { raw, at, now, foot, kunai: kunai_equipped, stick: false });
        if let Some(wave) = result.wave {
            logic.start(wave, started);
        }
        if let Some(check) = &mut comparison {
            check.observe(&result, cfg, stream);
        }
        let name = result.routed;
        let selected = result.selected().map(|i| &cfg.effects[i]);
        let recorded = fields.nth(1);
        let decision = |label: &str, cue: &str| {
            let status = if name == quickitems::GENERIC_BLOCKED {
                "suppressed"
            } else if result.candidate.is_some_and(|i| cfg.effects[i].label == label) {
                result.reason
            } else if let Some(effect) = cfg.effects.iter().find(|e| e.label == label && e.matches(name)) {
                if logic.rules.matches_event(effect, name, at, to_ms) {
                    "shadowed"
                } else {
                    "suppressed"
                }
            } else {
                "rule-not-configured"
            };
            let live = match (qpc_header, recorded) {
                (Some(_), Some("")) => " recorded=none".to_string(),
                (Some(_), Some(label)) => format!(" recorded={label}"),
                _ => String::new(),
            };
            format!("{status}@{:.3}s({cue}{live})", t / 1000.0)
        };
        if generic {
            let result = decision(GENERIC_ITEM_LABEL, raw);
            if let Some(use_) = &mut item {
                use_.generic.push(result);
            } else {
                let mut standalone = ReplayItem::new(t, logic.rules.buttons.observed);
                standalone.generic.push(result);
                standalone.report(out)?;
            }
        }
        if let Some(use_) = &mut item {
            if let Some((_, started)) = use_.start.filter(|(_, started)| started.event == Some(name)) {
                use_.specific.push(decision(started.label, name));
            }
        }
        if let Some(e) = selected {
            writeln!(out, "{:.1}\t{}", t / 1000.0, e.label)?;
        }
    }
    if let Some(previous) = item {
        previous.report(out)?;
    }
    if !found_buttons {
        writeln!(out, "# item replay: insufficient-input (no valid BTN records)")?;
    }
    if let Some(check) = &mut comparison {
        check.buttons = found_buttons;
    }
    Ok(())
}
