// SPDX-License-Identifier: GPL-3.0-or-later

//! Compare decisions with decisions, never with buffer submissions. A trace
//! supplies clock samples, not the rule, grip, priority or chosen effect.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Recorded {
    at: i64,
    started: Option<i64>,
    routed: String,
    label: String,
    reason: String,
    output: Option<(String, u32)>,
    plan: Option<String>,
    observed: bool,
}

#[derive(Default)]
pub(super) struct Comparison {
    hz: f64,
    plans: crate::playtrace::Plans,
    rows: BTreeMap<u32, Recorded>,
    keys: HashMap<(i64, String), VecDeque<u32>>,
    current: Option<u32>,
    last: u32,
    matched: usize,
    changed: usize,
    reordered: usize,
    added: usize,
    removed: usize,
    extra: usize,
    selected: usize,
    dispatched: usize,
    submitted: usize,
    incomplete: usize,
    estimated: usize,
    unknown_stream: bool,
    pub buttons: bool,
    notes: Vec<String>,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid or incompatible playback trace")
}

impl Comparison {
    pub fn parse(text: &str, hz: f64) -> io::Result<Self> {
        let mut check = Self { hz, ..Self::default() };
        let mut lines = text.lines();
        let rate = lines
            .next()
            .and_then(|s| s.strip_prefix("# playback qpf="))
            .and_then(|s| s.split_whitespace().next())
            .and_then(|s| s.parse::<f64>().ok());
        if rate != Some(hz) {
            return Err(invalid());
        }
        for line in lines {
            if line.starts_with('#') {
                check.notes.push(line.to_owned());
                continue;
            }
            if line.starts_with("qpc\t") || line.is_empty() {
                continue;
            }
            let mut fields = line.splitn(9, '\t');
            let mut next = || fields.next().ok_or_else(invalid);
            let at: i64 = next()?.parse().map_err(|_| invalid())?;
            let id: u32 = next()?.parse().map_err(|_| invalid())?;
            let stage = next()?;
            let _source = next()?;
            let received = next()?;
            let raw = next()?;
            let routed = next()?;
            let label = next()?;
            let detail = next()?;
            if stage == "decision" {
                if detail == "out-of-date" {
                    // Discarded before reaching the companion session log.
                    check.notes.push(format!("unavailable\t{id}\tout-of-date\t{raw}"));
                    continue;
                }
                let key = (received.parse().map_err(|_| invalid())?, raw.to_owned());
                check.keys.entry(key).or_default().push_back(id);
                let row = Recorded {
                    at,
                    routed: routed.into(),
                    label: label.into(),
                    reason: detail.into(),
                    ..Recorded::default()
                };
                if check.rows.insert(id, row).is_some() {
                    return Err(invalid());
                }
                continue;
            }
            let row = check.rows.get_mut(&id).ok_or_else(invalid)?;
            match stage {
                "dispatched" | "no-stream" | "zero-gain" | "log-only" => {
                    let pattern = detail.strip_prefix("pattern=").and_then(|s| s.parse().ok()).ok_or_else(invalid)?;
                    row.output = Some((stage.into(), pattern));
                    row.started = Some(at);
                }
                "plan" => {
                    row.started = Some(at);
                    row.plan = Some(detail.into());
                }
                "submitted" => check.submitted += 1,
                "interrupted" | "overwritten-before-pickup" | "buffer-error" => {
                    check.notes.push(format!("audio\t{id}\t{stage}\t{detail}"));
                }
                _ => {}
            }
        }
        Ok(check)
    }

    // Equal raw names and receipt ticks are paired FIFO, not collapsed.
    pub fn time(&mut self, at: i64, raw: &str, fallback: i64) -> (i64, i64) {
        self.current = self.keys.get_mut(&(at, raw.to_owned())).and_then(VecDeque::pop_front);
        let Some(id) = self.current else {
            self.extra += 1;
            self.notes.push(format!("session-only\t{at}\t{raw}"));
            return (fallback, fallback);
        };
        if self.last > id {
            self.reordered += 1;
            self.notes.push(format!("order\t{id}\tafter={}", self.last));
        }
        self.last = id;
        let row = &self.rows[&id];
        (row.at, row.started.unwrap_or(row.at))
    }

    pub fn observe(&mut self, decision: &Decision<'_>, cfg: &Config, stream: Option<bool>) {
        let e = decision.candidate.map(|i| &cfg.effects[i]);
        let label = e.map_or("", |e| e.label.as_str());
        let pattern = decision.wave.map_or_else(|| e.map_or(0, |e| e.pattern), |w| w.pattern);
        let stage = decision.dispatch(cfg, stream.unwrap_or(true));
        self.compare(decision.routed, label, decision.reason, stage.map(|s| (s, pattern)), decision.wave, stream);
    }

    pub fn preview(&mut self, wave: Option<Wave>, pattern: u32, stream: Option<bool>) {
        let stage = if wave.is_none() {
            "zero-gain"
        } else if stream == Some(false) {
            "no-stream"
        } else {
            "dispatched"
        };
        self.compare("ui.preview", "", "selected", Some((stage, wave.map_or(pattern, |w| w.pattern))), wave, stream);
    }

    fn compare(
        &mut self,
        routed: &str,
        label: &str,
        reason: &str,
        output: Option<(&str, u32)>,
        wave: Option<Wave>,
        stream: Option<bool>,
    ) {
        self.selected += usize::from(reason == "selected");
        self.dispatched += usize::from(matches!(output, Some(("dispatched", _))));
        self.unknown_stream |= wave.is_some() && stream.is_none();
        let Some(id) = self.current.take() else { return };
        let row = self.rows.get_mut(&id).unwrap();
        row.observed = true;
        let expected = row.output.as_ref().map(|(stage, pat)| (stage.as_str(), *pat));
        let mut changed = row.routed != routed || row.label != label || row.reason != reason;
        self.added += usize::from(row.reason != "selected" && reason == "selected");
        self.removed += usize::from(row.reason == "selected" && reason != "selected");
        if changed {
            self.notes.push(format!(
                "decision\t{id}\t{}|{}|{}\t{routed}|{label}|{reason}",
                row.routed, row.label, row.reason
            ));
        }
        if row.reason == "selected" && expected.is_none() {
            self.incomplete += 1;
            self.notes.push(format!("unavailable\t{id}\tmissing-output"));
        } else if expected != output {
            changed = true;
            self.notes.push(format!("output\t{id}\t{expected:?}\t{output:?}"));
        }
        if let Some(wave) = wave {
            let simulated =
                self.plans.start(id, row.started.unwrap_or(row.at), self.hz, wave, audio::duration_ms(wave.pattern));
            if let Some(plan) = &row.plan {
                if *plan != simulated {
                    changed = true;
                    self.notes.push(format!("plan\t{id}\t{plan}\t{simulated}"));
                }
            } else {
                self.estimated += 1;
            }
        }
        self.changed += usize::from(changed);
        self.matched += 1;
    }

    pub fn report(&self, out: &mut impl Write) -> io::Result<()> {
        if self.matched == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "no matching events in session and playback"));
        }
        for note in &self.notes {
            writeln!(out, "{note}")?;
        }
        for (id, row) in self.rows.iter().filter(|(_, r)| !r.observed) {
            writeln!(out, "trace-only\t{id}\t{}\t{}", row.routed, row.label)?;
        }
        if !self.buttons {
            writeln!(out, "# insufficient-input: no BTN records")?;
        }
        if self.unknown_stream {
            writeln!(out, "# insufficient-input: no stream status, assuming available")?;
        }
        if self.estimated != 0 {
            writeln!(
                out,
                "# {} events without plan data: start estimated, gain/priority/duration unverified",
                self.estimated
            )?;
        }
        writeln!(
            out,
            "# matched={} changed={} session-only={} trace-only={} incomplete={}",
            self.matched,
            self.changed,
            self.extra,
            self.rows.len() - self.matched,
            self.incomplete
        )?;
        writeln!(out, "# added={} removed={} reordered={}", self.added, self.removed, self.reordered)?;
        writeln!(
            out,
            "# replay-selected={} replay-dispatched={} recorded-submitted={}",
            self.selected, self.dispatched, self.submitted
        )
    }
}
