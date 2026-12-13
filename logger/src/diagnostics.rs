// SPDX-License-Identifier: GPL-3.0-or-later

//! Only this worker touches the diagnostic files. Losing it or filling its
//! bounded queue must not stop delivery of a sound to the companion.
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

const RECENT: usize = 256;
const LIMIT: usize = 16 * 1024 * 1024;
const POLL: Duration = Duration::from_secs(1);

pub(super) struct Diagnostics {
    tx: SyncSender<String>,
    dropped: u64,
}

impl Diagnostics {
    pub fn spawn(notes: Vec<String>, t0: i64, hz: i64, selftest: bool) -> Self {
        let (tx, rx) = sync_channel(2048);
        let _ = std::thread::Builder::new().name("event-diagnostics".into()).spawn(move || {
            let mut header = String::new();
            for note in notes {
                header.push_str(&format!("# {note}\n"));
            }
            header.push_str(&format!("# t0_qpc={t0} qpf={hz}\n"));
            header.push_str("ms\tkind\tname\tgroup\tcategory\tdx\tdy\tdz\tside\tdetail\n");
            let dir = super::dll_dir();
            let enabled = selftest
                || cfg!(feature = "memlog")
                || dir.join("sekiro_probe.enable").is_file()
                || std::env::var_os("SDS_EVENT_LOG").is_some_and(|v| v == "1");
            worker(&dir, rx, &header, enabled);
        });
        Self { tx, dropped: 0 }
    }

    pub fn record(&mut self, line: String) {
        if self.dropped > 0 {
            let notice = format!("# dropped {} diagnostic records", self.dropped);
            if self.tx.try_send(notice).is_err() {
                self.dropped = self.dropped.saturating_add(1);
                return;
            }
            self.dropped = 0;
        }
        if self.tx.try_send(line).is_err() {
            self.dropped += 1;
        }
    }
}

struct History<W> {
    recent: VecDeque<String>,
    file: Option<W>,
    remaining: usize,
}

impl<W: Write> History<W> {
    fn new(file: Option<W>, header: &str) -> Self {
        let mut history = Self { recent: VecDeque::with_capacity(RECENT), file, remaining: LIMIT };
        history.write(header);
        history
    }

    fn write(&mut self, data: &str) {
        if let Some(w) = &mut self.file {
            if data.len() > self.remaining || w.write_all(data.as_bytes()).is_err() {
                self.file = None;
            } else {
                self.remaining -= data.len();
            }
        }
    }

    fn push(&mut self, mut line: String) {
        line.push('\n');
        self.write(&line);
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(line);
    }

    fn flush(&mut self) {
        if self.file.as_mut().is_some_and(|f| f.flush().is_err()) {
            self.file = None;
        }
    }

    fn dump(&self, dir: &Path, header: &str) -> io::Result<()> {
        let mut out = BufWriter::new(File::create(dir.join("sekiro_probe_recent.tsv"))?);
        out.write_all(header.as_bytes())?;
        for line in &self.recent {
            out.write_all(line.as_bytes())?;
        }
        out.flush()
    }
}

fn worker(dir: &Path, rx: Receiver<String>, header: &str, enabled: bool) {
    let request = dir.join("sekiro_probe.dump");
    let modified = || fs::metadata(&request).and_then(|m| m.modified()).ok();
    let mut last = modified();
    let file = if enabled { File::create(dir.join("sekiro_probe.tsv")).ok().map(BufWriter::new) } else { None };
    let mut history = History::new(file, header);
    let mut tick = Instant::now();
    loop {
        match rx.recv_timeout(POLL.saturating_sub(tick.elapsed())) {
            Ok(line) => history.push(line),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if tick.elapsed() >= POLL {
            history.flush();
            let current = modified();
            if current.is_some() && current != last {
                let _ = history.dump(dir, header);
            }
            last = current;
            tick = Instant::now();
        }
    }
    history.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarding_survives_an_unwritable_log_and_a_full_queue() {
        let (tx, rx) = sync_channel(1);
        tx.send("already full".to_string()).unwrap();
        let (events, inputs) = sync_channel(2);
        let mut name = [0; 56];
        name[..4].copy_from_slice(b"test");
        let zero = crate::Vec3([0.0; 3]);
        let event = crate::Rec::Start {
            t: 10,
            tid: 0,
            ev: 0,
            res: 0,
            name,
            group: [0; 40],
            cat: [0; 32],
            pos: None,
            lis: zero,
            fwd: zero,
        };
        events.send(event).unwrap();
        events.send(event).unwrap();
        drop(events);
        let mut packets = Vec::new();
        crate::forward_events(inputs, |s| packets.push(s), Diagnostics { tx, dropped: 0 }, 0, 1000);
        assert_eq!(packets, ["S\t10\ttest\t0.00\t0.00\t"; 2]);
        // A path under a regular file can never be a writable directory.
        worker(&std::env::current_exe().unwrap(), rx, "header\n", true);
    }

    #[test]
    fn full_or_disconnected_queue_never_waits_for_disk() {
        let (tx, rx) = sync_channel(2);
        let mut diag = Diagnostics { tx, dropped: 0 };
        for i in 0..100 {
            diag.record(i.to_string());
        }
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["0", "1"]);
        diag.record("next".into());
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["# dropped 98 diagnostic records", "next"]);
        drop(rx);
        diag.record("lost".into());
        assert_eq!(diag.dropped, 1);
    }

    #[test]
    fn disabled_and_unwritable_logs_still_keep_bounded_history() {
        // A fixed slice simulates a disk filling up after the header.
        let mut bytes = [0; 4];
        for file in [None, Some(&mut bytes[..])] {
            let mut history = History::new(file, "abc\n");
            for i in 0..=RECENT {
                history.push(i.to_string());
            }
            assert!(history.file.is_none());
            assert_eq!(history.recent.len(), RECENT);
            assert_eq!(history.recent.front().unwrap(), "1\n");
        }
        assert_eq!(&bytes, b"abc\n");
    }

    #[test]
    fn standard_mode_writes_nothing_until_a_snapshot_is_requested() {
        let dir = std::env::temp_dir().join(format!("sds-history-{}-{}", std::process::id(), crate::qpc()));
        fs::create_dir(&dir).unwrap();
        let (tx, rx) = sync_channel(1);
        tx.send("event".into()).unwrap();
        drop(tx);
        worker(&dir, rx, "header\n", false);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        let mut history = History::<Vec<u8>>::new(None, "header\n");
        for i in 0..=RECENT {
            history.push(i.to_string());
        }
        history.dump(&dir, "header\n").unwrap();
        let path = dir.join("sekiro_probe_recent.tsv");
        let snapshot = fs::read_to_string(&path).unwrap();
        assert!(snapshot.starts_with("header\n1\n"));
        assert_eq!(snapshot.lines().count(), RECENT + 1);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn size_limit_never_writes_a_partial_record() {
        let mut bytes = vec![];
        let mut history = History::new(Some(&mut bytes), "header\n");
        history.remaining = 4;
        history.push("one".into());
        history.push("two".into());
        assert_eq!(history.recent.len(), 2);
        assert_eq!(&bytes, b"header\none\n");
    }
}
