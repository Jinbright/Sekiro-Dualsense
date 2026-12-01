// SPDX-License-Identifier: GPL-3.0-or-later

//! Does a UDP receiver that uses a read timeout lose datagrams? Winsock documents that a receive
//! which times out can lose data if the datagram arrives at the same moment. This reproduces the
//! companion's receive loop against isolated, randomly spaced datagrams (the pattern of the real losses).

use std::net::UdpSocket;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn run() {
    let mode = std::env::args().nth(2).unwrap_or_else(|| "timeout".into());
    let secs: u64 = std::env::args().nth(3).and_then(|v| v.parse().ok()).unwrap_or(60);
    let lanes: usize = 16; // independent sender/receiver pairs, so one minute gives many attempts
    let (sent, got) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_rx = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut threads = vec![];
    for lane in 0..lanes {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = rx.local_addr().unwrap().port();
        match mode.as_str() {
            "timeout" => rx.set_read_timeout(Some(Duration::from_millis(20))).unwrap(),
            _ => {}
        }
        let (got2, stop2, mode2) = (got.clone(), stop_rx.clone(), mode.clone());
        threads.push(std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            while !stop2.load(SeqCst) {
                match mode2.as_str() {
                    // same shape as the companion loop: receive with a timeout, then other work
                    "timeout" => {
                        if let Ok((n, _)) = rx.recv_from(&mut buf) {
                            if n > 0 && buf[0] == b'S' {
                                got2.fetch_add(1, SeqCst);
                            }
                        }
                    }
                    // blocking receive, no timeout; a harmless datagram wakes it up at the end
                    _ => {
                        if let Ok((n, _)) = rx.recv_from(&mut buf) {
                            if n > 0 && buf[0] == b'S' {
                                got2.fetch_add(1, SeqCst);
                            }
                        }
                    }
                }
            }
        }));
        let (sent2, stop3, stop4) = (sent.clone(), stop.clone(), stop_rx.clone());
        threads.push(std::thread::spawn(move || {
            let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut seed = (lane as u64 + 1) * 0x9E37_79B9_7F4A_7C15;
            let line = b"S\t352929936844\tc000002013\t4.43\t-0.12".to_vec();
            while !stop3.load(SeqCst) {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                // 5..45 ms apart: mostly isolated datagrams, at a random phase to the 20 ms timeout
                std::thread::sleep(Duration::from_millis(5 + seed % 41));
                if tx.send_to(&line, ("127.0.0.1", port)).is_ok() {
                    sent2.fetch_add(1, SeqCst);
                }
            }
            // Once the receivers have been told to stop, wake blocking ones so they can see it.
            while !stop4.load(SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
            }
            for _ in 0..5 {
                let _ = tx.send_to(b"X", ("127.0.0.1", port));
                std::thread::sleep(Duration::from_millis(30));
            }
        }));
    }
    let t = Instant::now();
    while t.elapsed().as_secs() < secs {
        std::thread::sleep(Duration::from_millis(500));
    }
    stop.store(true, SeqCst); // senders stop first
    std::thread::sleep(Duration::from_millis(1500)); // receivers drain everything already sent
    stop_rx.store(true, SeqCst);
    for h in threads {
        let _ = h.join();
    }
    let (s, g) = (sent.load(SeqCst), got.load(SeqCst));
    println!("mode {mode}: sent {s}, received {g}, lost {} ({:.4} %)", s as i64 - g as i64, (s as f64 - g as f64) * 100.0 / s as f64);
}
