// SPDX-License-Identifier: GPL-3.0-or-later

//! Companion process: receives sound events from the in-game DLL over loopback UDP,
//! plays haptics, keeps the pad out of rumble mode, and records button edges.
//! It lives outside the game because Steam hides the controller inside it.
//! What each event does is data (companion.cfg), see config.rs.

use crate::config::{Config, SampleMode, Trigger, PATTERNS};
use crate::trigctl::{Ready, Side, TriggerCtl};
use crate::{audio, hid, ms, qpc, qpf, trigger};
use std::sync::atomic::Ordering::SeqCst;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::{Error, Result};
use windows::Win32::Foundation::E_FAIL;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub const PORT: u16 = 47813;

pub struct Options {
    /// Where to record events and buttons.
    pub log: Option<PathBuf>,
    pub secs: u64,
    /// No controller speaker, whatever the settings say.
    pub quiet: bool,
    /// Keep running without a controller and connect when one appears.
    pub wait: bool,
    /// Print progress to the console.
    pub console: bool,
}

/// Requests from the settings window.
pub enum Cmd {
    /// The settings file was just written.
    Reload,
    /// Play one waveform now (before the master strength).
    Play { pattern: u32, strength: f32, alternate: bool },
    /// Play the deflect sound on the controller speaker.
    Speaker,
    /// Let a trigger be felt without the game for the next second.
    TryTrigger { right: bool },
    /// The same, and its kick.
    Kick { right: bool },
    Stop,
}

/// What the settings window shows.
#[derive(Clone, Default, Debug)]
pub struct Status {
    pub pad: bool,
    pub audio: bool,
    /// Another program already listens for the game's events.
    pub port_busy: bool,
    /// Events or state reports arrived within the last seconds.
    pub game: bool,
    /// The DLL can read the game's state (known build).
    pub state_known: bool,
    pub in_play: bool,
    pub ready: [Ready; 2], // [right, left]
    pub tool: Option<i32>,
    pub cost: Option<i32>,
    pub emblems: Option<i32>,
    pub samples: usize,
    pub events: u64,
    /// Effects that fired lately, newest last, with a running number and the time (qpc).
    pub recent: VecDeque<(u64, i64, String)>,
    pub stopped: bool,
}

pub struct Handle {
    tx: Sender<Cmd>,
    status: Arc<Mutex<Status>>,
    th: Option<std::thread::JoinHandle<()>>,
}

impl Handle {
    pub fn start(opts: Options) -> Handle {
        let (tx, rx) = std::sync::mpsc::channel();
        let status = Arc::new(Mutex::new(Status::default()));
        let s = status.clone();
        let th = std::thread::Builder::new().name("engine".into()).spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| engine(opts, rx, &s)));
            s.lock().unwrap_or_else(|e| e.into_inner()).stopped = true;
        });
        Handle { tx, status, th: th.ok() }
    }
    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
    pub fn status(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Release the triggers and end the engine.
    pub fn stop(&mut self) {
        self.send(Cmd::Stop);
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

struct Engine {
    stream: Option<audio::Stream>,
    pad: Option<hid::Pad>,
    console: bool,
    recent: VecDeque<(u64, i64, String)>,
    fired_count: u64,
    buttons: Sender<(i64, u32)>,
    cfg: Config,
    last_neutral: i64,
    /// Keep reclaiming the actuators until this time (deathblow patterns are long).
    hold_until: i64,
    last_spk_route: i64,
    next_sample: usize,
    rng: u64,
    /// When each effect last fired, and when each event used by `after =` was last heard.
    fired: HashMap<String, i64>,
    heard: HashMap<String, i64>,
    /// When each button was last pressed (used by `needs_button`).
    pressed: HashMap<&'static str, i64>,
    /// The haptic now playing: its priority and when it ends (a lower priority must not cut it).
    playing: (i32, i64),
    foot_left: bool,
    /// Adaptive triggers: base effects are only applied while the game is sending events.
    trig: Arc<TriggerCtl>,
    /// Last time any game event arrived: our sign that the game is running.
    last_packet: i64,
    link: Link,
}

/// What the DLL last said about the game's state (M datagrams).
#[derive(Default)]
struct Link {
    /// Time of the last usable report; 0 = none since the start or since it said "off".
    at: i64,
    ready: [Ready; 2], // [right, left]
    text: String,
}

/// The DLL reports at least every 250 ms.
const LINK_LOST_MS: f64 = 1500.0;

impl Link {
    /// `p` are the fields after "M <qpc>". Returns true if anything changed.
    fn take<'a>(&mut self, mut p: impl Iterator<Item = &'a str>, now: i64) -> bool {
        let sign = |s: Option<&str>| match s {
            Some("1") => Ready::Yes,
            Some("0") => Ready::No,
            _ => Ready::Unknown,
        };
        let (phase, l, r) = (p.next().unwrap_or(""), sign(p.next()), sign(p.next()));
        (self.at, self.ready) = match phase {
            "play" => (now, [r, l]),
            "idle" => (now, [Ready::No; 2]),
            _ => (0, [Ready::Unknown; 2]),
        };
        let text = format!("{phase} L2={l:?} R2={r:?} {}", p.next().unwrap_or(""));
        let changed = text != self.text;
        self.text = text;
        changed
    }

    /// A number from the details, e.g. `emblems=12`.
    fn number(&self, key: &str) -> Option<i32> {
        self.text.split(' ').find_map(|w| w.strip_prefix(key)).and_then(|v| v.parse().ok())
    }

    /// A link that worked and then fell silent means the game closed: release the triggers.
    fn ready(&self, now: i64) -> [Ready; 2] {
        if self.at != 0 && ms(now - self.at) > LINK_LOST_MS {
            [Ready::No; 2]
        } else {
            self.ready
        }
    }
}

fn button_names(b: u32) -> Vec<&'static str> {
    let mut v = vec![];
    // D-pad is an 8-way hat in the low nibble of the first byte (8 = neutral).
    match b & 15 {
        0 => v.push("up"),
        1 => v.extend(["up", "right"]),
        2 => v.push("right"),
        3 => v.extend(["right", "down"]),
        4 => v.push("down"),
        5 => v.extend(["down", "left"]),
        6 => v.push("left"),
        7 => v.extend(["left", "up"]),
        _ => {}
    }
    for (bit, name) in [(0x10u32, "square"), (0x20, "cross"), (0x40, "circle"), (0x80, "triangle"), (0x100, "l1"), (0x200, "r1"), (0x400, "l2"), (0x800, "r2"), (0x4000, "l3"), (0x8000, "r3")] {
        if b & bit != 0 {
            v.push(name);
        }
    }
    v
}

impl Engine {
    /// Connect whatever is not connected. Cheap when there is nothing to find.
    fn connect(&mut self) -> (Result<()>, Result<()>) {
        let (mut p, mut s) = (Ok(()), Ok(()));
        if !self.pad.as_ref().is_some_and(|p| p.alive()) {
            self.pad = None;
            self.trig.forget();
            let tx = self.buttons.clone();
            match hid::Pad::watch_triggers(
                move |b| {
                    let _ = tx.send((qpc(), b));
                },
                Some(self.trig.clone()),
            ) {
                Ok(pad) => {
                    self.pad = Some(pad);
                    self.last_spk_route = 0;
                }
                Err(e) => p = Err(e),
            }
        }
        if !self.stream.as_ref().is_some_and(|s| s.alive()) {
            self.stream = None;
            match audio::Stream::open(audio::Mode::SharedRawLow) {
                Ok(x) => self.stream = Some(x),
                Err(e) => s = Err(e),
            }
        }
        (p, s)
    }

    /// Settings changed: hand them to the parts that keep their own copy.
    fn apply_settings(&self) {
        audio::set_speaker_gain(self.cfg.speaker_volume);
        self.apply_triggers();
    }

    /// Hand the current settings to the trigger controller.
    fn apply_triggers(&self) {
        let mut sides = [Side::default(), Side::default()]; // [right, left]
        for t in &self.cfg.triggers {
            sides[if t.right { 0 } else { 1 }] = Side { enabled: t.enabled, when: t.when, base: trigger::build(&t.mode, t.start, t.end, t.strength, t.kick_freq), threshold: t.threshold };
        }
        self.trig.configure(sides[0], sides[1]);
    }

    fn kick_trigger(&mut self, t: &Trigger) {
        let now = qpc();
        if !t.after.is_empty() && !self.heard.get(&t.after).map_or(false, |h| ms(now - h) <= t.after_ms) {
            return;
        }
        let b = trigger::build(&t.kick_mode, t.start, t.end, t.kick_strength, t.kick_freq);
        self.trig.kick(t.right, b, now + (t.kick_ms / 1000.0 * qpf()) as i64);
    }

    /// Adaptive triggers stay on while the game is sending events; 10 s of silence means it closed.
    fn service_triggers(&mut self) {
        let active = self.last_packet != 0 && ms(qpc() - self.last_packet) < 10_000.0;
        self.trig.game_active.store(active, SeqCst);
        self.trig.set_ready(self.link.ready(qpc()));
    }

    fn button_ok(&self, name: &str, within: f64, now: i64) -> bool {
        name.is_empty() || self.pressed.get(name).map_or(false, |t| ms(now - t) <= within)
    }

    /// Which recording to play for this hit.
    fn pick_sample(&mut self) -> usize {
        let n = audio::SAMPLE.get().map(|v| v.len()).unwrap_or(0);
        if n == 0 {
            return 0;
        }
        let k = match self.cfg.speaker_mode {
            SampleMode::Single => 0,
            SampleMode::Alternate => self.next_sample % n.min(2),
            SampleMode::Random5 => {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                let k = (self.rng % n as u64) as usize;
                if n > 1 && k == self.next_sample { (k + 1) % n } else { k }
            }
        };
        self.next_sample = match self.cfg.speaker_mode {
            SampleMode::Random5 => k,
            _ => self.next_sample + 1,
        };
        k
    }

    fn fire(&mut self, i: usize) {
        let e = self.cfg.effects[i].clone();
        self.fired.insert(e.label.clone(), qpc());
        if self.console {
            println!("  {}", e.label);
        }
        if e.pattern == 0 {
            return;
        }
        self.fired_count += 1;
        self.recent.push_back((self.fired_count, qpc(), e.label.clone()));
        if self.recent.len() > 40 {
            self.recent.pop_front();
        }
        if e.strength <= 0.0 {
            return;
        }
        self.play(e.pattern, e.strength, e.alternate, e.priority);
        // Without a recording there is no speaker sound: the synthesised clang is only a test tone.
        if e.speaker && self.cfg.speaker {
            self.play_speaker(self.cfg.speaker_delay_ms);
        }
    }

    fn play_speaker(&mut self, delay_ms: f64) {
        if audio::SAMPLE.get().map_or(0, |v| v.len()) > 0 {
            let k = self.pick_sample();
            if let Some(s) = &self.stream {
                s.trigger_speaker_delayed(audio::P_SPK_SAMPLE + k as u32, (delay_ms * 48.0) as u32);
            }
        }
    }

    fn play(&mut self, pattern: u32, strength: f32, alternate: bool, priority: i32) {
        let gain = strength * self.cfg.master as f32;
        if gain <= 0.0 {
            return;
        }
        // Queue the audio first: the pulse only reaches the actuators ~100 ms later, so there
        // is time to take the pad out of rumble mode afterwards. Rumble mode mutes audio haptics.
        let mut pat = pattern;
        if alternate && pat == audio::P_STEP {
            self.foot_left = !self.foot_left;
            pat = if self.foot_left { audio::P_STEP_L } else { audio::P_STEP_R };
        }
        if let Some(s) = &self.stream {
            s.trigger_gain(pat, gain);
        }
        self.playing = (priority, qpc() + (audio::duration_ms(pat) / 1000.0 * qpf()) as i64);
        if (audio::P_DB_STAB..=audio::P_DB_END).contains(&pattern) {
            self.hold_until = qpc() + (0.7 * qpf()) as i64;
        }
        if let Some(p) = &self.pad {
            let _ = p.write_flags(0x00);
            self.last_neutral = qpc();
        }
    }

    /// Returns the label of the effect that fired, if any.
    fn on_event(&mut self, name: &str) -> Option<String> {
        let now = qpc();
        let (cur_prio, cur_end) = self.playing;
        let hit = self.cfg.effects.iter().position(|e| {
            e.enabled
                && (e.pattern == 0 || e.priority >= cur_prio || now >= cur_end)
                && e.matches(name)
                && self.button_ok(&e.needs_button, e.button_ms, now)
                && self.fired.get(&e.label).map_or(true, |t| ms(now - t) >= e.min_gap_ms)
                && (e.after.is_empty() || self.heard.get(&e.after).map_or(false, |t| ms(now - t) <= e.after_ms))
                && !e.quiet(&self.heard, now, ms)
        });
        if self.cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name) || self.cfg.triggers.iter().any(|t| t.after == name) {
            self.heard.insert(name.to_string(), now);
        }
        for t in self.cfg.triggers.clone() {
            if t.enabled && !t.event.is_empty() && t.event == name {
                self.kick_trigger(&t);
            }
        }
        let i = hit?;
        self.fire(i);
        Some(self.cfg.effects[i].label.clone())
    }
}

/// Load the recordings used by the speaker. Candidates 1 and 2 are the alternating pair.
/// Looked for next to the program (and one folder up), whatever the working directory is.
fn load_samples() {
    let mut roots: Vec<PathBuf> = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
        roots.push(d.join("assets"));
        roots.push(d.join("..").join("assets"));
    }
    roots.push("../assets".into());
    roots.push("assets".into());
    let read = |f: &str| roots.iter().find_map(|r| crate::read_wav_mono16(&r.join(f).to_string_lossy()));
    let mut pool: Vec<Vec<f32>> = (1..=5).filter_map(|k| read(&format!("candidates/deflect_{k}.wav"))).collect();
    if pool.is_empty() {
        pool.extend(read("deflect.wav"));
    }
    if !pool.is_empty() {
        let _ = audio::SAMPLE.set(pool);
    }
}

/// Command line companion.
pub fn run() -> Result<()> {
    let arg = |n: usize| std::env::args().nth(n);
    let opts = Options {
        log: Some(arg(2).unwrap_or_else(|| "companion.tsv".into()).into()),
        secs: arg(3).and_then(|s| s.parse().ok()).unwrap_or(3600),
        quiet: arg(4).as_deref() == Some("nospk"),
        wait: false,
        console: true,
    };
    let (_keep, rx) = std::sync::mpsc::channel();
    engine(opts, rx, &Arc::new(Mutex::new(Status::default())))
}

type Packets = Receiver<(i64, String)>;

fn listen() -> std::io::Result<Packets> {
    let sock = std::net::UdpSocket::bind(("127.0.0.1", PORT))?;
    // Receive on a dedicated thread with a blocking, timeout-free call. Winsock warns that a receive
    // that times out may lose a datagram arriving at that moment; that is how events used to go
    // missing (3 of 25,853). The main loop only reads the queue, so slow work never blocks receiving.
    let (net_tx, net_rx) = std::sync::mpsc::channel::<(i64, String)>();
    std::thread::spawn(move || {
        let mut b = [0u8; 512];
        loop {
            match sock.recv_from(&mut b) {
                Ok((n, from)) if from.ip().is_loopback() => {
                    if net_tx.send((qpc(), String::from_utf8_lossy(&b[..n]).into_owned())).is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    });
    Ok(net_rx)
}

fn engine(opts: Options, cmds: Receiver<Cmd>, status: &Arc<Mutex<Status>>) -> Result<()> {
    let say = |s: String| {
        if opts.console {
            println!("{s}");
        }
    };
    load_samples();
    let mut cfg = Config::load();
    if opts.quiet {
        cfg.speaker = false;
    }
    let mut net = listen();
    if let (Err(e), false) = (&net, opts.wait) {
        return Err(Error::new(E_FAIL, format!("UDP port {PORT} in use ({e}): is another companion running?")));
    }
    let mut f: Box<dyn Write> = match &opts.log {
        Some(p) => match std::fs::File::create(p) {
            Ok(x) => Box::new(std::io::BufWriter::new(x)),
            Err(e) if !opts.wait => return Err(Error::new(E_FAIL, format!("cannot create {}: {e}", p.display()))),
            Err(_) => Box::new(std::io::sink()),
        },
        None => Box::new(std::io::sink()),
    };
    writeln!(f, "# companion qpf={} qpc={}", qpf(), qpc()).ok();

    let (tx, rx) = std::sync::mpsc::channel::<(i64, u32)>();
    let trig_ctl = Arc::new(TriggerCtl::new((2.0 * qpf()) as i64)); // re-send resting effects every 2 s
    let mut e = Engine { stream: None, pad: None, console: opts.console, recent: VecDeque::new(), fired_count: 0, buttons: tx, cfg, last_neutral: 0, hold_until: 0, last_spk_route: 0, next_sample: 0, rng: qpc() as u64 | 1, fired: HashMap::new(), heard: HashMap::new(), pressed: HashMap::new(), playing: (0, 0), foot_left: false, trig: trig_ctl, last_packet: 0, link: Link::default() };
    e.apply_settings();
    let (p, s) = e.connect();
    if let Err(err) = p {
        writeln!(f, "# pad unavailable: {err}").ok();
        say(format!("手柄 HID 打不开：{err}"));
    }
    if let Err(err) = s {
        say(format!("触觉音频打不开：{err}"));
        if !opts.wait {
            return Err(err);
        }
    }
    let desc = e.stream.as_ref().map_or("none".into(), |s| s.desc.clone());
    if opts.console {
        println!("触觉通道就绪：{desc}");
        println!("手柄按键：{}", if e.pad.is_some() { "可读" } else { "不可读" });
        println!("{}", e.cfg.describe());
        if e.cfg.speaker && audio::SAMPLE.get().map_or(true, |v| v.is_empty()) {
            println!("没有弹刀录音，手柄扬声器不发声。想要原声，运行 record-sound.cmd 录自己的游戏声音。");
        }
        for x in e.cfg.effects.iter().filter(|x| x.enabled && x.pattern != 0) {
            let p = PATTERNS.iter().find(|p| p.1 == x.pattern).map_or("?", |p| p.0);
            println!("  - {}  波形 {}  强度 {:.2}{}", x.label, p, x.strength, if x.speaker { "  +扬声器" } else { "" });
        }
        println!("设置文件：{}", e.cfg.path.display());
        println!("等待游戏事件……（保持这个程序在运行）");
    }
    writeln!(f, "# stream {desc} pad {}", e.pad.is_some()).ok();
    let mut prev_buttons: u32 = 8;
    let (t0, mut got) = (qpc(), 0u64);
    let (mut last_flush, mut last_cfg, mut last_conn) = (qpc(), qpc(), qpc());
    let mut stop = false;
    while !stop && ms(qpc() - t0) < opts.secs as f64 * 1000.0 {
        let packet = match &net {
            Ok(n) => n.recv_timeout(Duration::from_millis(20)).ok(),
            Err(_) => {
                std::thread::sleep(Duration::from_millis(20));
                None
            }
        };
        if let Some((now, line)) = packet {
            let mut p = line.split('\t');
            let kind = p.next();
            if kind == Some("M") {
                p.next();
                let first = e.link.text.is_empty();
                if e.link.take(p, now) {
                    writeln!(f, "{now}\tM\t{}", e.link.text).ok();
                }
                if e.link.at != 0 {
                    e.last_packet = now;
                }
                if first {
                    say((if e.link.at != 0 { "已读到游戏状态：扳机只在能用时有阻力" } else { "这个游戏版本读不到状态：扳机一直有阻力" }).into());
                }
            } else if kind == Some("S") {
                let (t, name) = (p.next().unwrap_or(""), p.next().unwrap_or(""));
                let sent: i64 = t.parse().unwrap_or(now);
                e.last_packet = now;
                let label = e.on_event(name).unwrap_or_default();
                got += 1;
                if got == 1 {
                    say(format!("已收到第一个游戏事件：{name}"));
                }
                writeln!(f, "{now}\tS\t{name}\t{:.2}\t{label}\t{:.2}", ms(now - sent), p.next().unwrap_or("0").parse::<f64>().unwrap_or(0.0)).ok();
            }
        }
        while let Ok(c) = cmds.try_recv() {
            match c {
                Cmd::Reload => {
                    e.cfg.invalidate();
                    last_cfg = 0;
                }
                Cmd::Play { pattern, strength, alternate } => {
                    writeln!(f, "{}\tPLAY\t{pattern}\t{strength:.2}", qpc()).ok();
                    e.play(pattern, strength, alternate, 9);
                }
                Cmd::Speaker => e.play_speaker(0.0),
                Cmd::TryTrigger { right } => e.trig.try_until(right, qpc() + qpf() as i64),
                Cmd::Kick { right } => {
                    e.trig.try_until(right, qpc() + qpf() as i64);
                    for t in e.cfg.triggers.clone().iter().filter(|t| t.right == right) {
                        let b = trigger::build(&t.kick_mode, t.start, t.end, t.kick_strength, t.kick_freq);
                        e.trig.kick(right, b, qpc() + (t.kick_ms / 1000.0 * qpf()) as i64);
                    }
                }
                Cmd::Stop => stop = true,
            }
        }
        if qpc() < e.hold_until && ms(qpc() - e.last_neutral) > 40.0 {
            if let Some(p) = &e.pad {
                let _ = p.write_flags(0x00);
            }
            e.last_neutral = qpc();
        }
        if e.cfg.speaker && ms(qpc() - e.last_spk_route) > 5000.0 {
            // Re-assert the routing: reconnects and other tools can reset it.
            if let Some(p) = &e.pad {
                let _ = p.speaker_on(0x64, 2);
            }
            e.last_spk_route = qpc();
        }
        if ms(qpc() - last_cfg) > 1000.0 {
            if e.cfg.reload() {
                if opts.quiet {
                    e.cfg.speaker = false;
                }
                e.apply_settings();
                say(format!("已应用新设置：{}", e.cfg.describe()));
            }
            last_cfg = qpc();
        }
        if ms(qpc() - last_conn) > 1000.0 {
            let had = (e.pad.is_some(), e.stream.is_some());
            if opts.wait {
                let _ = e.connect();
            }
            let has = (e.pad.is_some(), e.stream.is_some());
            if had != has {
                writeln!(f, "# controller pad={} audio={}", has.0, has.1).ok();
            }
            if net.is_err() {
                net = listen();
            }
            last_conn = qpc();
        }
        e.service_triggers();
        while let Ok((t, b)) = rx.try_recv() {
            let (now_names, was) = (button_names(b), button_names(prev_buttons));
            for n in now_names.iter().filter(|n| !was.contains(n)) {
                e.pressed.insert(n, t);
            }
            prev_buttons = b;
            writeln!(f, "{t}\tBTN\t{b:06X}\t\t\t").ok();
        }
        if let Ok(mut s) = status.try_lock() {
            let now = qpc();
            s.pad = e.pad.as_ref().is_some_and(|p| p.alive());
            s.audio = e.stream.as_ref().is_some_and(|s| s.alive());
            s.port_busy = net.is_err();
            s.game = e.last_packet != 0 && ms(now - e.last_packet) < 5000.0;
            s.state_known = e.link.at != 0 && ms(now - e.link.at) < LINK_LOST_MS;
            s.in_play = s.state_known && e.link.text.starts_with("play");
            s.ready = e.link.ready(now);
            (s.tool, s.cost, s.emblems) = (e.link.number("tool="), e.link.number("cost="), e.link.number("emblems="));
            s.samples = audio::SAMPLE.get().map_or(0, |v| v.len());
            s.events = got;
            if s.recent.back().map(|r| r.0) != e.recent.back().map(|r| r.0) {
                s.recent = e.recent.clone();
            }
        }
        if ms(qpc() - last_flush) > 500.0 {
            let _ = f.flush();
            last_flush = qpc();
        }
    }
    let _ = f.flush();
    // Leave the controller as it was found. The report loop may still be about to write, so it is
    // told first, and the last word is ours.
    e.trig.game_active.store(false, SeqCst);
    e.trig.try_until(true, 0);
    e.trig.try_until(false, 0);
    std::thread::sleep(Duration::from_millis(40));
    if let Some(p) = &e.pad {
        let _ = p.write_triggers(Some(trigger::OFF), Some(trigger::OFF));
    }
    say(format!("结束，共收到 {got} 个事件"));
    Ok(())
}

/// Offline check: which labels would the recorded log have produced, and when? (no sound, no pad)
pub fn replay() {
    let path = std::env::args().nth(2).expect("log path");
    let text = std::fs::read_to_string(&path).expect("read log");
    let cfg = Config::load();
    let mut fired: HashMap<String, f64> = HashMap::new();
    let mut heard: HashMap<String, f64> = HashMap::new();
    for l in text.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 3 || c[1] != "START" {
            continue;
        }
        let (t, name): (f64, &str) = (c[0].parse().unwrap_or(0.0), c[2]);
        if let Some(e) = cfg.effects.iter().find(|e| {
            e.enabled
                && e.matches(name)
                && e.needs_button.is_empty()
                && fired.get(&e.label).map_or(true, |f| t - f >= e.min_gap_ms)
                && (e.after.is_empty() || heard.get(&e.after).map_or(false, |h| t - h <= e.after_ms))
                && !(e.quiet_after.len() > 0 && e.quiet_ms > 0.0 && heard.get(&e.quiet_after).is_some_and(|h| t - h <= e.quiet_ms))
        }) {
            fired.insert(e.label.clone(), t);
            println!("{:.1}\t{}", t / 1000.0, e.label);
        }
        if cfg.effects.iter().any(|e| e.after == name || e.quiet_after == name) {
            heard.insert(name.into(), t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{button_names, Link, Ready};
    use crate::qpf;

    fn take(l: &mut Link, s: &str, now: i64) -> bool {
        l.take(s.split('\t'), now)
    }

    #[test]
    fn state_reports() {
        let sec = qpf() as i64;
        let mut l = Link::default();
        assert_eq!(l.ready(100 * sec), [Ready::Unknown; 2], "an old DLL never reports: rest as before");
        assert!(take(&mut l, "play\t1\t0\ttool=70000", 100 * sec));
        assert_eq!(l.ready(100 * sec), [Ready::No, Ready::Yes]);
        assert!(!take(&mut l, "play\t1\t0\ttool=70000", 101 * sec), "a repeat is no change");
        assert!(take(&mut l, "play\t?\t1\t", 101 * sec));
        assert_eq!(l.ready(102 * sec), [Ready::Yes, Ready::Unknown]);
        assert_eq!(l.ready(103 * sec), [Ready::No; 2], "silence: the game closed");
        take(&mut l, "play\t1\t1\ttool=70000 cost=1 emblems=12 slot=290 handle=b00003e8", 103 * sec);
        assert_eq!((l.number("tool="), l.number("cost="), l.number("emblems=")), (Some(70000), Some(1), Some(12)));
        take(&mut l, "play\t1\t?\ttool=? cost=? emblems=?", 103 * sec);
        assert_eq!(l.number("emblems="), None);
        take(&mut l, "idle\t0\t0\t", 104 * sec);
        assert_eq!(l.ready(104 * sec), [Ready::No; 2]);
        take(&mut l, "off\t?\t?\t", 105 * sec);
        assert_eq!(l.ready(200 * sec), [Ready::Unknown; 2], "an unknown build is not a closed game");
        for bad in ["", "play", "play\t1", "\t\t\t", "x\t1\t1"] {
            take(&mut l, bad, 300 * sec);
            assert!(!l.ready(300 * sec).contains(&Ready::No), "{bad:?}");
        }
    }

    #[test]
    fn hat_and_buttons() {
        assert_eq!(button_names(8), Vec::<&str>::new()); // neutral hat, nothing pressed
        assert_eq!(button_names(0), vec!["up"]);
        assert_eq!(button_names(1), vec!["up", "right"]);
        assert_eq!(button_names(5), vec!["down", "left"]);
        assert_eq!(button_names(7), vec!["left", "up"]);
        assert_eq!(button_names(8 | 0x40), vec!["circle"]);
        assert_eq!(button_names(8 | 0x100 | 0x800), vec!["l1", "r2"]);
    }
}
