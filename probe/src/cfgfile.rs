// SPDX-License-Identifier: GPL-3.0-or-later

//! Editing companion.cfg without disturbing it: only the value that changes is touched, comments,
//! order, unknown keys and line endings stay. People also edit this file by hand, possibly while
//! the settings window is open, so every write starts from what is on disk at that moment.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Debug)]
pub struct Doc {
    lines: Vec<String>,
    crlf: bool,
    end_newline: bool,
}

/// The part of a line before a comment.
fn code(line: &str) -> &str {
    line.split('#').next().unwrap_or("")
}

fn header(line: &str) -> Option<&str> {
    code(line.trim_start_matches('\u{feff}')).trim().strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

/// (start, end) of the value inside a `key = value # comment` line.
fn value_span(line: &str, key: &str) -> Option<(usize, usize)> {
    let c = code(line);
    let eq = c.find('=')?;
    if c[..eq].trim() != key {
        return None;
    }
    let v = &c[eq + 1..];
    let start = eq + 1 + (v.len() - v.trim_start().len());
    Some((start, start.max(eq + 1 + v.trim_end().len())))
}

impl Doc {
    pub fn parse(text: &str) -> Doc {
        Doc { lines: text.lines().map(str::to_string).collect(), crlf: text.contains("\r\n"), end_newline: text.ends_with('\n') }
    }

    pub fn text(&self) -> String {
        let eol = if self.crlf { "\r\n" } else { "\n" };
        let mut s = self.lines.join(eol);
        if self.end_newline && !self.lines.is_empty() {
            s.push_str(eol);
        }
        s
    }

    /// Lines of the (first) section: header index and the index after its last line.
    fn range(&self, section: &str) -> Option<(usize, usize)> {
        let a = self.lines.iter().position(|l| header(l) == Some(section))?;
        let b = self.lines[a + 1..].iter().position(|l| header(l).is_some()).map_or(self.lines.len(), |n| a + 1 + n);
        Some((a, b))
    }

    /// The line that counts: like the reader, the last one wins.
    fn find(&self, section: &str, key: &str) -> Option<(usize, usize, usize)> {
        let (a, b) = self.range(section)?;
        (a + 1..b).rev().find_map(|i| value_span(&self.lines[i], key).map(|(s, e)| (i, s, e)))
    }

    pub fn has_section(&self, section: &str) -> bool {
        self.range(section).is_some()
    }

    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        self.find(section, key).map(|(i, s, e)| self.lines[i][s..e].to_string())
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        // A value must not be able to become a comment or a line of its own.
        let value: String = value.chars().filter(|c| !matches!(c, '#' | '\n' | '\r')).collect();
        if let Some((i, s, e)) = self.find(section, key) {
            let line = &mut self.lines[i];
            let gap = if s == e && line[..s].ends_with('=') { " " } else { "" };
            line.replace_range(s..e, &format!("{gap}{value}"));
            return;
        }
        let new = format!("{key} = {value}");
        match self.range(section) {
            Some((a, b)) => {
                // After the section's last setting, before the blank lines and comments that
                // introduce the next section.
                let at = (a..b).rev().find(|i| *i == a || !code(&self.lines[*i]).trim().is_empty()).unwrap_or(a) + 1;
                self.lines.insert(at, new);
            }
            None => {
                if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    self.lines.push(String::new());
                }
                self.lines.push(format!("[{section}]"));
                self.lines.push(new);
                self.end_newline = true;
            }
        }
    }

    pub fn remove(&mut self, section: &str, key: &str) {
        if let Some((i, _, _)) = self.find(section, key) {
            self.lines.remove(i);
        }
    }
}

/// Replace the file in one step: a crash or power cut leaves either the old or the new one.
pub fn save_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    // Two launches or a stale file from a crash must not share a staging file.
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let mut name = path.as_os_str().to_owned();
        name.push(format!(".{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let tmp = PathBuf::from(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let written = file.write_all(text.as_bytes()).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| std::fs::rename(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

#[derive(Clone, PartialEq, Debug)]
pub struct Change {
    pub section: String,
    pub key: String,
    pub value: String,
}
impl Change {
    pub fn new(section: &str, key: &str, value: impl Into<String>) -> Change {
        Change { section: section.into(), key: key.into(), value: value.into() }
    }
}

/// One undoable step: what each key was before, and what it became.
struct Step {
    items: Vec<(Change, Option<String>)>,
    at: Instant,
}

/// Dragging a slider produces many changes; within this time they are one step.
const SAME_DRAG: Duration = Duration::from_millis(900);

pub struct Store {
    pub path: PathBuf,
    doc: Doc,
    /// What the file contained when we last read or wrote it.
    disk: String,
    pending: Vec<Change>,
    undo: Vec<Step>,
    redo: Vec<Step>,
    pub error: Option<String>,
}

impl Store {
    pub fn open(path: PathBuf) -> std::io::Result<Store> {
        let disk = std::fs::read_to_string(&path)?;
        Ok(Store { path, doc: Doc::parse(&disk), disk, pending: vec![], undo: vec![], redo: vec![], error: None })
    }

    pub fn doc(&self) -> &Doc {
        &self.doc
    }
    pub fn text(&self) -> String {
        self.doc.text()
    }
    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        self.doc.get(section, key)
    }
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn dirty(&self) -> bool {
        !self.pending.is_empty()
    }

    fn put(&mut self, c: &Change) {
        self.doc.set(&c.section, &c.key, &c.value);
        self.pending.retain(|p| p.section != c.section || p.key != c.key);
        self.pending.push(c.clone());
    }

    /// Change several values as one undoable step. Returns false if nothing is different.
    pub fn set_many(&mut self, changes: &[Change]) -> bool {
        let mut items: Vec<(Change, Option<String>)> = vec![];
        for c in changes {
            let old = self.get(&c.section, &c.key);
            if old.as_deref() != Some(&c.value) {
                items.push((c.clone(), old));
                self.put(c);
            }
        }
        if items.is_empty() {
            return false;
        }
        self.redo.clear();
        let now = Instant::now();
        if let (Some(last), [(c, _)]) = (self.undo.last_mut(), &items[..]) {
            if last.items.len() == 1 && last.items[0].0.section == c.section && last.items[0].0.key == c.key && now - last.at < SAME_DRAG {
                last.items[0].0 = c.clone();
                last.at = now;
                return true;
            }
        }
        self.undo.push(Step { items, at: now });
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        true
    }

    pub fn set(&mut self, section: &str, key: &str, value: impl Into<String>) -> bool {
        self.set_many(&[Change::new(section, key, value)])
    }

    /// The next change starts a new step even if it is the same key (a drag has ended).
    pub fn end_drag(&mut self) {
        if let Some(s) = self.undo.last_mut() {
            s.at = Instant::now().checked_sub(SAME_DRAG).unwrap_or(s.at);
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop() else { return false };
        for (c, old) in step.items.iter().rev() {
            match old {
                Some(v) => self.put(&Change { value: v.clone(), ..c.clone() }),
                None => {
                    // Not written there before: an empty value marks "take it out again".
                    self.doc.remove(&c.section, &c.key);
                    self.pending.retain(|p| p.section != c.section || p.key != c.key);
                    self.pending.push(Change { value: String::new(), ..c.clone() });
                }
            }
        }
        self.redo.push(step);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else { return false };
        for (c, _) in &step.items {
            self.put(&c.clone());
        }
        self.undo.push(step);
        self.end_drag();
        true
    }

    /// Write what changed. Edits made elsewhere in the meantime are kept.
    pub fn flush(&mut self) -> bool {
        if self.pending.is_empty() {
            return false;
        }
        match std::fs::read_to_string(&self.path) {
            Ok(now) if now != self.disk => {
                self.doc = Doc::parse(&now);
                for c in self.pending.clone() {
                    if c.value.is_empty() {
                        self.doc.remove(&c.section, &c.key);
                    } else {
                        self.doc.set(&c.section, &c.key, &c.value);
                    }
                }
            }
            // Unreadable but present (an editor has it locked): try again later, never overwrite blindly.
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                self.error = Some(format!("读不到设置文件：{e}"));
                return false;
            }
            _ => {}
        }
        let text = self.doc.text();
        match save_atomic(&self.path, &text) {
            Ok(()) => {
                self.disk = text;
                self.pending.clear();
                self.error = None;
                true
            }
            Err(e) => {
                self.error = Some(format!("设置没有保存：{e}"));
                false
            }
        }
    }

    /// Pick up edits made by hand. Returns true if something changed.
    pub fn poll(&mut self) -> bool {
        if self.dirty() {
            return false;
        }
        match std::fs::read_to_string(&self.path) {
            // Editors may truncate before writing: an empty file is never taken over.
            Ok(now) if now != self.disk && !now.trim().is_empty() => {
                self.doc = Doc::parse(&now);
                self.disk = now;
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: &str = "# top\nversion = 2\n\n[speaker]\nenabled = yes   # on\nvolume=1.0\n\n# about deflects\n[effect:弹刀]\nevent = s1\nstrength = 1.0 # 好\nfuture_key = keep me\n\n# next\n[effect:格挡]\nstrength =\n";

    fn diff(a: &str, b: &str) -> Vec<(String, String)> {
        a.lines().zip(b.lines()).filter(|(x, y)| x != y).map(|(x, y)| (x.into(), y.into())).collect()
    }

    #[test]
    fn only_the_value_changes() {
        for text in [T.to_string(), T.replace('\n', "\r\n"), T.trim_end().to_string()] {
            let d = Doc::parse(&text);
            assert_eq!(d.text(), text, "reading and writing alone changes nothing");
            let mut d2 = d.clone();
            d2.set("effect:弹刀", "strength", "1.75");
            assert_eq!(diff(&text, &d2.text()), [("strength = 1.0 # 好".into(), "strength = 1.75 # 好".into())]);
            assert_eq!(d2.text().len(), text.len() + 1);
        }
        let mut d = Doc::parse(T);
        d.set("speaker", "volume", "0.5");
        d.set("speaker", "enabled", "no");
        assert_eq!(diff(T, &d.text()), [("enabled = yes   # on".into(), "enabled = no   # on".into()), ("volume=1.0".into(), "volume=0.5".into())]);
    }

    #[test]
    fn missing_values_keys_and_sections_are_added_in_place() {
        let mut d = Doc::parse(T);
        d.set("effect:格挡", "strength", "2");
        assert!(d.text().contains("[effect:格挡]\nstrength = 2\n"));
        d.set("effect:弹刀", "priority", "3");
        assert!(d.text().contains("future_key = keep me\npriority = 3\n\n# next\n[effect:格挡]"));
        d.set("general", "master", "0.8");
        assert!(d.text().ends_with("\n\n[general]\nmaster = 0.8\n"));
        assert_eq!(d.get("general", "master").as_deref(), Some("0.8"));
        d.remove("general", "master");
        assert_eq!(d.get("general", "master"), None);
    }

    #[test]
    fn sections_and_keys_are_not_confused_with_lookalikes() {
        let mut d = Doc::parse("[a]\nx = 1\n# [b]\n#x = 9\n[ b ] # real\nx = 2\nxx = 3\nx = 4\n");
        assert_eq!(d.get("a", "x").as_deref(), Some("1"));
        assert_eq!(d.get("b", "x").as_deref(), Some("4"), "the last one counts, as in the reader");
        d.set("b", "x", "5");
        assert!(d.text().ends_with("x = 2\nxx = 3\nx = 5\n"));
    }

    #[test]
    fn a_value_cannot_break_out_of_its_line() {
        let mut d = Doc::parse("[a]\nx = 1\n");
        d.set("a", "x", "2 # c\n[evil]\ny = 1");
        assert_eq!(d.text().lines().count(), 2);
        assert!(!d.has_section("evil"));
    }

    fn temp(name: &str, text: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("sds-{}-{name}.cfg", std::process::id()));
        std::fs::write(&p, text).unwrap();
        p
    }

    #[test]
    fn saving_keeps_edits_made_by_hand_meanwhile() {
        let p = temp("merge", T);
        let mut s = Store::open(p.clone()).unwrap();
        assert!(s.set("effect:弹刀", "strength", "2.0"));
        std::fs::write(&p, T.replace("volume=1.0", "volume=0.3").replace("# top", "# my note")).unwrap();
        assert!(!s.poll(), "nothing is taken over while a change waits to be written");
        assert!(s.flush());
        let now = std::fs::read_to_string(&p).unwrap();
        assert!(now.contains("volume=0.3") && now.contains("# my note") && now.contains("strength = 2.0 # 好"));
        assert_eq!(s.get("speaker", "volume").as_deref(), Some("0.3"));
        assert!(!s.flush(), "nothing left to write");
        std::fs::write(&p, now.replace("2.0 # 好", "0.7 # 好")).unwrap();
        assert!(s.poll());
        assert_eq!(s.get("effect:弹刀", "strength").as_deref(), Some("0.7"));
        std::fs::write(&p, "").unwrap();
        assert!(!s.poll(), "a file being rewritten is not taken for an empty one");
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn undo_and_redo() {
        let p = temp("undo", T);
        let mut s = Store::open(p.clone()).unwrap();
        for v in ["1.1", "1.2", "1.3"] {
            s.set("effect:弹刀", "strength", v); // one drag
        }
        s.end_drag();
        s.set("effect:弹刀", "strength", "2.0");
        s.set_many(&[Change::new("speaker", "volume", "0.1"), Change::new("general", "master", "0.5")]);
        assert!(!s.set("speaker", "volume", "0.1"), "setting the same value is not a step");
        assert!(s.undo());
        assert_eq!((s.get("speaker", "volume").as_deref(), s.get("general", "master")), (Some("1.0"), None));
        assert!(s.undo());
        assert_eq!(s.get("effect:弹刀", "strength").as_deref(), Some("1.3"));
        assert!(s.undo());
        assert_eq!(s.get("effect:弹刀", "strength").as_deref(), Some("1.0"));
        assert!(!s.undo());
        assert!(s.redo() && s.redo() && s.redo() && !s.redo());
        assert_eq!((s.get("speaker", "volume").as_deref(), s.get("general", "master").as_deref()), (Some("0.1"), Some("0.5")));
        s.undo();
        assert!(s.flush());
        let now = std::fs::read_to_string(&p).unwrap();
        assert!(!now.contains("master") && now.contains("strength = 2.0 # 好"));
        let _ = std::fs::remove_file(p);
    }

    #[test]
    fn a_failed_save_is_reported_and_retried() {
        let p = std::env::temp_dir().join(format!("sds-{}-dir", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        let file = p.join("a.cfg");
        std::fs::write(&file, T).unwrap();
        let mut s = Store::open(file.clone()).unwrap();
        s.set("speaker", "volume", "0.4");
        std::fs::remove_dir_all(&p).unwrap();
        assert!(!s.flush() && s.error.is_some() && s.dirty());
        std::fs::create_dir_all(&p).unwrap();
        assert!(s.flush() && s.error.is_none());
        assert!(std::fs::read_to_string(&file).unwrap().contains("volume=0.4"));
        let _ = std::fs::remove_dir_all(p);
    }
}
