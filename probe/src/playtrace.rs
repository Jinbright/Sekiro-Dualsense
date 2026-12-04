// SPDX-License-Identifier: GPL-3.0-or-later

use crate::{qpc, qpf};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

// A traced command reserves 12 bits for the waveform and 20 for the event number.
pub(crate) const PATTERN_MASK: u32 = 0xfff;
const MAX_ID: u32 = u32::MAX >> 12;

struct Notice {
    at: i64,
    id: u32,
    stage: &'static str,
    related: u32,
}

#[derive(Clone)]
pub(crate) struct AudioTrace {
    tx: SyncSender<Notice>,
    dropped: Arc<AtomicU32>,
}

impl AudioTrace {
    pub(crate) fn mark(&self, id: u32, stage: &'static str, related: u32) {
        if id != 0 && matches!(self.tx.try_send(Notice { at: qpc(), id, stage, related }), Err(TrySendError::Full(_))) {
            self.dropped.fetch_add(1, Relaxed);
        }
    }
}

pub(crate) struct PlaybackTrace {
    out: BufWriter<File>,
    rx: Receiver<Notice>,
    audio: AudioTrace,
    next: u32,
}

impl PlaybackTrace {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let mut out = BufWriter::new(File::create(path)?);
        writeln!(out, "# playback qpf={} qpc={}", qpf(), qpc())?;
        writeln!(out, "qpc\tid\tstage\tevent_qpc\treceived_qpc\traw\trouted\teffect\tdetail")?;
        let (tx, rx) = mpsc::sync_channel(1024);
        let audio = AudioTrace { tx, dropped: Arc::new(AtomicU32::new(0)) };
        Ok(Self { out, rx, audio, next: 1 })
    }

    pub(crate) fn audio(&self) -> AudioTrace {
        self.audio.clone()
    }

    pub(crate) fn event(&mut self, event_at: i64, received_at: i64, raw: &str, routed: &str, effect: &str, decision: &str) -> u32 {
        if self.next > MAX_ID {
            if self.next == MAX_ID + 1 {
                let _ = writeln!(self.out, "# event ID limit reached");
                self.next += 1;
            }
            return 0;
        }
        let id = self.next;
        self.next += 1;
        let _ = writeln!(self.out, "{}\t{id}\tdecision\t{event_at}\t{received_at}\t{raw}\t{routed}\t{effect}\t{decision}", qpc());
        id
    }

    pub(crate) fn dispatch(&mut self, id: u32, stage: &str, pattern: u32) {
        if id != 0 {
            let _ = writeln!(self.out, "{}\t{id}\t{stage}\t\t\t\t\t\tpattern={pattern}", qpc());
        }
    }

    pub(crate) fn flush(&mut self) {
        while let Ok(Notice { at, id, stage, related }) = self.rx.try_recv() {
            let _ = writeln!(self.out, "{at}\t{id}\t{stage}\t\t\t\t\t\trelated={related}");
        }
        let dropped = self.audio.dropped.swap(0, Relaxed);
        if dropped > 0 {
            let _ = writeln!(self.out, "# dropped audio trace notices={dropped}");
        }
        let _ = self.out.flush();
    }
}
