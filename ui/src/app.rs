// SPDX-License-Identifier: GPL-3.0-or-later

use crate::names::{self, Page, PAGES};
use eframe::egui::{self, Color32, RichText, Ui};
use probe::cfgfile::{Change, Doc, Store};
use probe::config::{Config, Effect, DEFAULT, PATTERNS};
use probe::preset::{self, num};
use probe::serve::{Cmd, Handle, Status};
use probe::trigctl::Ready;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct App {
    engine: Arc<Mutex<Handle>>,
    store: Store,
    /// Parsed from the store's text whenever that changes.
    cfg: Config,
    defaults: Doc,
    dir: PathBuf,
    page: Page,
    tool_family: Option<usize>,
    st: Status,
    last_poll: Instant,
    last_flush: Instant,
    last_try: Instant,
    /// Play an effect when its slider is let go.
    auto_play: bool,
    trying: [bool; 2], // [right, left]
    presets: Vec<String>,
    preset_name: String,
    /// The last message and when it was said.
    note: Option<(String, Instant)>,
}

fn section(label: &str) -> String {
    format!("effect:{label}")
}

impl App {
    pub fn new(engine: Arc<Mutex<Handle>>, path: PathBuf, dir: PathBuf, page: Option<String>) -> std::io::Result<App> {
        let store = Store::open(path)?;
        let now = Instant::now();
        let mut a = App {
            cfg: Config::parse(&store.text()),
            store,
            engine,
            defaults: Doc::parse(DEFAULT),
            dir,
            page: page.as_deref().and_then(|p| PAGES.iter().find(|x| x.1 == p))
                .map_or(if page.as_deref() == Some("工具") { Page::Tools } else { Page::Home }, |x| x.0),
            tool_family: None,
            st: Status::default(),
            last_poll: now,
            last_flush: now,
            last_try: now,
            auto_play: true,
            trying: [false; 2],
            presets: vec![],
            preset_name: String::new(),
            note: None,
        };
        a.list_presets();
        Ok(a)
    }

    fn send(&self, c: Cmd) {
        self.engine.lock().unwrap_or_else(|e| e.into_inner()).send(c);
    }

    fn say(&mut self, s: impl Into<String>) {
        self.note = Some((s.into(), Instant::now()));
    }

    fn refresh(&mut self) {
        self.cfg = Config::parse(&self.store.text());
    }

    fn set(&mut self, section: &str, key: &str, value: impl Into<String>) {
        if self.store.set(section, key, value) {
            self.refresh();
        }
    }

    fn flush(&mut self) {
        if self.store.flush() {
            self.refresh();
            self.send(Cmd::Reload);
        }
        self.last_flush = Instant::now();
    }

    fn get(&self, section: &str, key: &str) -> String {
        // A value the file does not have shows as the default it effectively is.
        self.store.get(section, key).or_else(|| self.defaults.get(section, key)).unwrap_or_default()
    }

    fn default_of(&self, section: &str, key: &str) -> Option<String> {
        self.defaults.get(section, key)
    }

    fn reset(&mut self, items: &[(String, &'static str)]) {
        let c: Vec<Change> = items.iter().filter_map(|(s, k)| self.default_of(s, k).map(|v| Change::new(s, k, v))).collect();
        if self.store.set_many(&c) {
            self.refresh();
            self.say("已恢复默认，可以撤销");
        }
    }

    // ------------------------------------------------------------ small widgets

    /// A drop-down over (id, name) pairs, bound to a setting.
    fn choice(&mut self, ui: &mut Ui, section: &str, key: &str, list: &[(&str, &str)], width: f32, label: &str) {
        let now = self.get(section, key);
        let mut pick = now.clone();
        let r = egui::ComboBox::from_id_salt((section, key)).width(width).selected_text(names::of(list, &now)).show_ui(ui, |ui| {
            for (id, name) in list {
                ui.selectable_value(&mut pick, id.to_string(), *name);
            }
        });
        r.response.on_hover_text(label);
        if pick != now {
            self.set(section, key, pick);
            self.store.end_drag();
        }
    }

    fn check(&mut self, ui: &mut Ui, section: &str, key: &str, text: &str) -> bool {
        let mut on = self.get(section, key) != "no";
        if ui.checkbox(&mut on, text).changed() {
            self.set(section, key, if on { "yes" } else { "no" });
            self.store.end_drag();
        }
        on
    }

    /// A slider bound to a setting, with its label before it. Returns true when the player
    /// finished a change.
    fn slide(&mut self, ui: &mut Ui, section: &str, key: &str, label: &str, range: std::ops::RangeInclusive<f64>, step: f64) -> bool {
        let l = ui.label(label);
        self.bare_slider(ui, section, key, l.id, range, step)
    }

    /// The file's text is the truth: the slider must never report or write a change the player
    /// did not make. Hence `Edits`: the default mode snaps every value to the step on every frame,
    /// which looked like an endless series of edits and would have rewritten values typed by hand.
    fn bare_slider(&mut self, ui: &mut Ui, section: &str, key: &str, label: egui::Id, range: std::ops::RangeInclusive<f64>, step: f64) -> bool {
        let shown: f64 = self.get(section, key).parse().unwrap_or(*range.start());
        let mut v = shown;
        let decimals = if step < 1.0 { 2 } else { 0 };
        let r = ui.add(egui::Slider::new(&mut v, range).step_by(step).fixed_decimals(decimals).clamping(egui::SliderClamping::Edits)).labelled_by(label);
        let edited = v != shown;
        if edited {
            self.set(section, key, if step < 1.0 { num(v) } else { format!("{}", v.round() as i64) });
        }
        let done = r.drag_stopped() || (edited && !r.dragged());
        if done {
            self.store.end_drag();
        }
        done
    }

    fn dot(ui: &mut Ui, ok: bool, yes: &str, no: &str) {
        let c = if ok { Color32::from_rgb(46, 160, 67) } else { ui.visuals().weak_text_color() };
        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 14.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, c);
        ui.label(if ok { yes } else { no });
    }

    // ------------------------------------------------------------ pages

    fn home(&mut self, ui: &mut Ui) {
        let game = if self.st.in_play { "游戏中" } else if self.st.state_known { "菜单或读盘" }
            else if self.st.game { "仅收到音效" } else { "等待游戏" };
        let cards = [
            ("DualSense", if self.st.pad { "USB 已连接" } else { "请用 USB 线连接" }, self.st.pad),
            ("触觉音频", if self.st.audio { "四声道就绪" } else { "等待音频通道" }, self.st.audio),
            ("游戏", game, self.st.in_play),
        ];
        ui.columns(cards.len(), |columns| {
            for (column, (label, value, ok)) in columns.iter_mut().zip(cards) {
                egui::Frame::group(column.style()).fill(column.visuals().window_fill).inner_margin(12.0).show(column, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.weak(label);
                    ui.horizontal(|ui| {
                        Self::dot(ui, ok, value, value);
                    });
                });
            }
        });
        if !self.st.game && !self.st.state_known {
            ui.add_space(5.0);
            ui.label("启动《只狼》后，将此窗口保持运行。可以最小化。");
        }
        ui.add_space(14.0);
        egui::Frame::group(ui.style()).fill(ui.visuals().window_fill).inner_margin(14.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.heading("总强度");
            ui.add_space(3.0);
            ui.spacing_mut().slider_width = (ui.available_width() - 74.0).min(340.0);
            self.slide(ui, "general", "master", "触感倍率", 0.0..=2.0, 0.05);
            self.check(ui, "effect:脚步", "enabled", "脚步反馈");
        });
        if self.st.in_play {
            ui.add_space(14.0);
            ui.heading("当前装备");
            egui::Grid::new("equipped").spacing([14.0, 8.0]).show(ui, |ui| {
                ui.label("忍义手");
                ui.label(self.st.tool.map_or("—".into(), names::tool));
                ui.end_row();
                ui.label("纸人 / 一次消耗");
                let value = |n: Option<i32>| n.map_or("—".into(), |v| v.to_string());
                ui.label(format!("{} / {}", value(self.st.emblems), value(self.st.cost)));
                ui.end_row();
            });
        }
    }

    fn tool_filters(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(self.tool_family.is_none(), "全部家族").clicked() {
                self.tool_family = None;
            }
            for (index, (family, _)) in names::TOOL_FAMILIES.iter().enumerate() {
                if ui.selectable_label(self.tool_family == Some(index), *family).clicked() {
                    self.tool_family = Some(index);
                }
            }
        });
    }

    fn effects(&mut self, ui: &mut Ui, page: Page) {
        let family = if page == Page::Tools { self.tool_family } else { None };
        let mut list: Vec<_> = self.cfg.effects.iter()
            .filter(|e| names::group(&e.label, e.pattern) == Some(page))
            .filter(|e| family.is_none() || names::tool_family(&e.label) == family)
            .cloned().collect();
        // Sections added by updates sit at the end of the file; here they go where they belong.
        list.sort_by_key(|e| names::order(&e.label));
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.auto_play, "松开滑块时试震");
            ui.separator();
            let reset_label = if family.is_some() { "恢复本分类默认" } else { "恢复本页默认" };
            if ui.add_enabled(!list.is_empty(), egui::Button::new(reset_label)).clicked() {
                let mut items = vec![];
                for e in &list {
                    for k in ["enabled", "strength", "pattern"] {
                        items.push((section(&e.label), k));
                    }
                }
                self.reset(&items);
            }
        });
        ui.separator();
        if list.is_empty() {
            ui.weak("这里放你在设置文件里自己加的触感，现在还没有。");
        }
        let groups = match page {
            Page::Combat => Some(names::COMBAT_GROUPS),
            Page::Tools => Some(names::TOOL_FAMILIES),
            Page::Items => Some(names::ITEM_FAMILIES),
            _ => None,
        };
        if let Some(groups) = groups {
            for (index, (name, labels)) in groups.iter().enumerate() {
                let rows: Vec<_> = labels.iter().filter_map(|&label| list.iter().find(|e| e.label == label)).collect();
                if !rows.is_empty() {
                    ui.add_space(12.0);
                    ui.heading(*name);
                    self.effect_rows(ui, page, Some(index), rows);
                }
            }
        } else {
            self.effect_rows(ui, page, None, list.iter().collect());
        }
    }

    fn effect_rows(&mut self, ui: &mut Ui, page: Page, family: Option<usize>, list: Vec<&Effect>) {
        if list.is_empty() {
            return;
        }
        egui::Frame::group(ui.style()).fill(ui.visuals().window_fill).inner_margin(10.0).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let wide = ui.available_width() >= 615.0;
            let name_width = 203.0;
            let wave_width = 154.0;
            let slider = if wide { (ui.available_width() - name_width - wave_width - 128.0).clamp(120.0, 340.0) }
                else { (ui.available_width() - wave_width - 110.0).clamp(86.0, 260.0) };
            for (index, e) in list.into_iter().enumerate() {
                if index > 0 { ui.separator(); }
                let s = section(&e.label);
                let display = names::effect_label(&e.label);
                let label = match (page, family, display.split_once('·')) {
                    (Page::Tools, Some(index), Some((prefix, action))) if prefix == names::TOOL_FAMILIES[index].0 => action,
                    _ => display,
                };
                let tip = match e.label.as_str() {
                    "琉璃之净火·喷射" => "弹簧式吹火筒、气长吹火筒和琉璃之净火共用此设置",
                    "喝葫芦" => "伤药葫芦和三种抗性葫芦共用此设置",
                    "灭火粉" => "解毒粉、灭火粉和驱怖粉共用此设置",
                    "月影糖" => "哼将糖、夜叉戮糖、哈将糖、刚躯糖和月隐糖共用此设置",
                    _ => display,
                };
                if wide {
                    ui.horizontal(|ui| {
                        let label_id = ui.allocate_ui_with_layout(egui::vec2(name_width, 25.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.set_min_width(name_width);
                            self.effect_toggle(ui, &s, label, tip)
                        }).inner;
                        self.effect_controls(ui, e, &s, label_id, slider, wave_width);
                    });
                } else {
                    let label_id = self.effect_toggle(ui, &s, label, tip);
                    ui.horizontal_wrapped(|ui| self.effect_controls(ui, e, &s, label_id, slider, wave_width));
                }
            }
        });
    }

    fn effect_toggle(&mut self, ui: &mut Ui, section: &str, label: &str, tip: &str) -> egui::Id {
        let mut on = self.get(section, "enabled") != "no";
        let toggle = ui.checkbox(&mut on, label).on_hover_text(tip);
        if toggle.changed() {
            self.set(section, "enabled", if on { "yes" } else { "no" });
            self.store.end_drag();
        }
        toggle.id
    }

    fn effect_controls(&mut self, ui: &mut Ui, e: &Effect, section: &str, label: egui::Id, slider: f32, wave_width: f32) {
        ui.spacing_mut().slider_width = slider;
        let done = self.bare_slider(ui, section, "strength", label, 0.0..=3.0, 0.05);
        let mut pattern = e.pattern;
        let current_pattern = PATTERNS.iter().find(|p| p.1 == e.pattern).map_or("none", |p| p.0);
        egui::ComboBox::from_id_salt((section, "pattern")).width(wave_width).selected_text(names::pattern(current_pattern)).show_ui(ui, |ui| {
            for (id, n) in PATTERNS {
                if ui.selectable_value(&mut pattern, *n, names::pattern(id)).clicked() {
                    self.set(section, "pattern", *id);
                    self.store.end_drag();
                }
            }
        }).response.on_hover_text("触感波形");
        if ui.button("试震").clicked() || (done && self.auto_play) || pattern != e.pattern {
            let strength = self.get(section, "strength").parse().unwrap_or(1.0);
            self.send(Cmd::Play { pattern, strength, alternate: e.alternate });
        }
    }

    fn triggers(&mut self, ui: &mut Ui) {
        if ui.available_width() >= 675.0 {
            ui.columns(2, |columns| {
                self.trigger_card(&mut columns[0], false);
                self.trigger_card(&mut columns[1], true);
            });
        } else {
            self.trigger_card(ui, false);
            ui.add_space(8.0);
            self.trigger_card(ui, true);
        }
        ui.weak("“能用时才有”依赖游戏状态，读不到时会退回常驻阻力。");
    }

    fn trigger_card(&mut self, ui: &mut Ui, right: bool) {
        let (s, title) = if right { ("trigger:R2", "R2  忍义手") } else { ("trigger:L2", "L2  钩绳") };
        let i = usize::from(!right);
        egui::Frame::group(ui.style()).fill(ui.visuals().window_fill).inner_margin(12.0).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.heading(title);
                ui.horizontal_wrapped(|ui| {
                    self.check(ui, s, "enabled", "启用");
                    let t = ui.checkbox(&mut self.trying[i], "试手感").on_hover_text("勾上后扣动扳机即可测试，离开本页自动取消");
                    if t.changed() {
                        self.last_try = Instant::now() - Duration::from_secs(1);
                    }
                    if ui.button("试触发反馈").on_hover_text("先把扳机扣住一点再点").clicked() {
                        self.send(Cmd::Kick { right });
                    }
                    if ui.button("恢复默认").clicked() {
                        let keys = ["enabled", "when", "mode", "start", "end", "strength", "kick_mode", "kick_strength", "kick_freq", "kick_ms"];
                        let mut items: Vec<_> = keys.iter().map(|k| (s.to_string(), *k)).collect();
                        if right {
                            items.extend(["firecracker_strength", "umbrella_strength", "axe_strength", "divine_strength", "whistle_strength"].map(|key| (s.to_string(), key)));
                        }
                        self.reset(&items);
                    }
                });
                ui.add_space(4.0);
                ui.spacing_mut().slider_width = (ui.available_width() - 161.0).clamp(100.0, 195.0);
                egui::Grid::new(s).num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("阻力时机");
                    self.choice(ui, s, "when", names::WHEN, 151.0, "什么时候有阻力");
                    ui.end_row();
                    ui.label("阻力类型");
                    self.choice(ui, s, "mode", names::MODE, 151.0, "阻力类型");
                    ui.end_row();
                    let mode = self.get(s, "mode");
                    let first = if mode == "weapon" { 2.0..=7.0 } else { 0.0..=9.0 };
                    self.slide(ui, s, "start", "开始位置", first, 1.0);
                    ui.end_row();
                    if mode == "weapon" {
                        let start: f64 = self.get(s, "start").parse().unwrap_or(2.0);
                        let l = ui.label("结束位置");
                        self.bare_slider(ui, s, "end", l.id, (start.clamp(2.0, 7.0) + 1.0)..=8.0, 1.0);
                    } else {
                        ui.label("结束位置");
                        ui.weak("只用于断点");
                    }
                    ui.end_row();
                    self.slide(ui, s, "strength", "阻力强度", 0.0..=8.0, 1.0);
                    ui.end_row();
                    if right && mode == "weapon" {
                        for (key, label) in [
                            ("firecracker_strength", "爆竹阻力"), ("umbrella_strength", "机关伞阻力"),
                            ("axe_strength", "机关斧最大阻力"), ("divine_strength", "神隐最大阻力"),
                            ("whistle_strength", "口哨最大阻力"),
                        ] {
                            self.slide(ui, s, key, label, 0.0..=8.0, 1.0);
                            ui.end_row();
                        }
                    }
                    ui.label("触发时的反馈");
                    self.choice(ui, s, "kick_mode", names::KICK_MODE, 151.0, "触发时的反馈");
                    ui.end_row();
                    self.slide(ui, s, "kick_strength", "反馈强度", 0.0..=8.0, 1.0);
                    ui.end_row();
                    self.slide(ui, s, "kick_ms", "反馈时长 ms", 0.0..=600.0, 10.0);
                    ui.end_row();
                    self.slide(ui, s, "kick_freq", "振动频率 Hz", 1.0..=120.0, 1.0);
                    ui.end_row();
                });
        });
    }

    fn speaker(&mut self, ui: &mut Ui) {
        self.check(ui, "speaker", "enabled", "弹刀时用手柄扬声器播放音效");
        ui.add_space(6.0);
        if self.st.samples == 0 {
            ui.label("还没有弹刀录音，所以扬声器不会出声。");
            ui.weak("把自己的弹刀录音放进 assets/candidates 后重新打开程序。录制方式见游玩说明。");
        } else {
            ui.label(format!("已载入 {} 段录音", self.st.samples));
        }
        ui.add_space(6.0);
        ui.spacing_mut().slider_width = 260.0;
        egui::Grid::new("speaker").num_columns(2).spacing([12.0, 10.0]).show(ui, |ui| {
            self.slide(ui, "speaker", "volume", "音量", 0.0..=3.0, 0.05);
            ui.end_row();
            self.slide(ui, "speaker", "delay_ms", "延后 ms", 0.0..=600.0, 5.0);
            ui.end_row();
            ui.label("播放哪一段");
            self.choice(ui, "speaker", "mode", names::SPEAKER_MODE, 180.0, "播放哪一段");
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("试听").clicked() {
                if self.st.samples == 0 {
                    self.say("没有录音，听不到声音");
                } else {
                    self.send(Cmd::Speaker);
                }
            }
            if ui.button("恢复默认").clicked() {
                let items: Vec<_> = ["enabled", "volume", "delay_ms", "mode"].iter().map(|k| ("speaker".to_string(), *k)).collect();
                self.reset(&items);
            }
        });
        ui.add_space(6.0);
        ui.weak("延后是为了让手柄的声音和主音箱对齐，每台电脑不一样。试听不延后。");
    }

    fn preset_dir(&self) -> PathBuf {
        self.dir.join("presets")
    }

    fn list_presets(&mut self) {
        let mut v: Vec<String> = std::fs::read_dir(self.preset_dir())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|f| f.path().extension().is_some_and(|x| x == "cfg").then(|| f.path().file_stem().map(|s| s.to_string_lossy().into_owned())).flatten())
            .collect();
        v.sort();
        self.presets = v;
    }

    fn apply_preset(&mut self, name: &str, text: &str) {
        let c = preset::changes(text, self.store.doc());
        if c.is_empty() {
            self.say(format!("“{name}”里没有能用的设置"));
        } else if self.store.set_many(&c) {
            self.refresh();
            self.say(format!("已应用“{name}”，可以撤销"));
        } else {
            self.say(format!("现在的设置就是“{name}”"));
        }
    }

    fn save_preset(&mut self) {
        let Some(file) = preset::file_name(&self.preset_name) else {
            self.say("先给预设起个名字");
            return;
        };
        let name = file.trim_end_matches(".cfg").to_string();
        if preset::BUILTIN.contains(&name.as_str()) {
            self.say("这是内置预设的名字，换一个吧");
            return;
        }
        let path = self.preset_dir().join(&file);
        let existed = path.exists();
        let r = std::fs::create_dir_all(self.preset_dir()).and_then(|_| probe::cfgfile::save_atomic(&path, &preset::export(&self.store.text())));
        match r {
            Ok(()) => self.say(format!("{}预设“{name}”", if existed { "已更新" } else { "已保存" })),
            Err(e) => self.say(format!("没有保存：{e}")),
        }
        self.list_presets();
    }

    fn presets(&mut self, ui: &mut Ui) {
        ui.weak("预设只包含触感和扳机的手感，不含总强度、扬声器和事件编号。应用后可以撤销。");
        ui.add_space(6.0);
        for name in preset::BUILTIN {
            ui.horizontal(|ui| {
                if ui.button("应用").clicked() {
                    let text = preset::builtin(name).unwrap_or_default();
                    self.apply_preset(name, &text);
                }
                ui.label(*name);
                ui.weak(match *name {
                    "轻柔" => "触感 60%，扳机轻两档",
                    "强烈" => "触感 150%，扳机重两档",
                    _ => "出厂设置",
                });
            });
        }
        ui.separator();
        for name in self.presets.clone() {
            ui.horizontal(|ui| {
                if ui.button("应用").clicked() {
                    match std::fs::read_to_string(self.preset_dir().join(format!("{name}.cfg"))) {
                        Ok(t) => self.apply_preset(&name, &t),
                        Err(e) => {
                            self.say(format!("读不到“{name}”：{e}"));
                            self.list_presets();
                        }
                    }
                }
                ui.label(&name);
            });
        }
        if self.presets.is_empty() {
            ui.weak("还没有自己的预设。");
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("名字");
            ui.add(egui::TextEdit::singleline(&mut self.preset_name).desired_width(180.0));
            if ui.button("把现在的手感存为预设").clicked() {
                self.save_preset();
            }
        });
        ui.horizontal(|ui| {
            if ui.button("打开预设文件夹").clicked() {
                let d = self.preset_dir();
                let _ = std::fs::create_dir_all(&d);
                if std::process::Command::new("explorer").arg(&d).spawn().is_err() {
                    self.say("打不开文件夹");
                }
            }
            if ui.button("重新扫描").clicked() {
                self.list_presets();
            }
        });
        ui.weak("分享：把文件夹里的 .cfg 发给别人；别人的放进来，点“重新扫描”。");
    }

    fn live(&mut self, ui: &mut Ui) {
        let st = self.st.clone();
        egui::Grid::new("live").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            let word = |r: Ready| match r {
                Ready::Yes => "可以用",
                Ready::No => "不能用",
                Ready::Unknown => "不知道",
            };
            ui.label("手柄");
            ui.label(match (st.pad, st.audio) {
                (true, true) => "已连接",
                (true, false) => "按键可读，触觉音频打不开",
                (false, true) => "触觉可用，按键读不到",
                _ => "没找到，请用 USB 线连接 DualSense",
            });
            ui.end_row();
            ui.label("游戏");
            ui.label(if st.in_play {
                "游戏中"
            } else if st.state_known {
                "在菜单或读盘"
            } else if st.game {
                "有声音事件，读不到状态（不是 1.06，或 DLL 是旧版）"
            } else {
                "没有收到游戏的消息"
            });
            ui.end_row();
            ui.label("L2 钩绳");
            ui.label(if st.state_known { word(st.ready[1]) } else { "—" });
            ui.end_row();
            ui.label("R2 忍义手");
            ui.label(if st.state_known { word(st.ready[0]) } else { "—" });
            ui.end_row();
            ui.label("当前忍义手");
            ui.label(st.tool.filter(|_| st.in_play).map_or("—".into(), names::tool));
            ui.end_row();
            ui.label("纸人 / 一次消耗");
            ui.label(format!("{} / {}", st.emblems.filter(|_| st.in_play).map_or("—".into(), |v| v.to_string()), st.cost.filter(|_| st.in_play).map_or("—".into(), |v| v.to_string())));
            ui.end_row();
            ui.label("版本");
            ui.label(env!("CARGO_PKG_VERSION"));
            ui.end_row();
            ui.label("收到的声音事件");
            ui.label(st.events.to_string());
            ui.end_row();
        });
        ui.separator();
        ui.strong("最近触发的触感");
        if st.recent.is_empty() {
            ui.weak("还没有。");
        }
        let now = probe::qpc();
        for (_, t, label) in st.recent.iter().rev().take(20) {
            let ago = probe::ms(now - t) / 1000.0;
            ui.horizontal(|ui| {
                ui.label(names::effect_label(label));
                ui.weak(if ago < 60.0 { format!("{ago:.1} 秒前") } else { format!("{:.0} 分钟前", ago / 60.0) });
            });
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.st = self.engine.lock().unwrap_or_else(|e| e.into_inner()).status();
        if self.last_poll.elapsed() > Duration::from_millis(500) {
            if self.store.poll() {
                self.refresh();
                self.say("设置文件在别处改过，已读入");
            }
            self.last_poll = Instant::now();
        }
        if self.store.dirty() && self.last_flush.elapsed() > Duration::from_millis(120) {
            self.flush();
        }
        if self.last_try.elapsed() > Duration::from_millis(300) {
            let visible = self.page == Page::Triggers;
            for (i, right) in [(0, true), (1, false)] {
                self.trying[i] &= visible;
                if self.trying[i] {
                    self.send(Cmd::TryTrigger { right });
                }
            }
            self.last_try = Instant::now();
        }
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        ctx.request_repaint_after(Duration::from_millis(if focused { 100 } else { 250 }));
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let typing = ui.ctx().memory(|m| m.focused().is_some()) && self.page == Page::Presets;
        if !typing {
            let (z, y) = ui.ctx().input(|i| (i.modifiers.command && i.key_pressed(egui::Key::Z), i.modifiers.command && i.key_pressed(egui::Key::Y)));
            if (z && self.store.undo()) || (y && self.store.redo()) {
                self.refresh();
            }
        }
        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(5.0);
            ui.horizontal(|ui| {
                ui.strong("Sekiro DualSense");
                if self.page != Page::Home {
                    ui.separator();
                    Self::dot(ui, self.st.pad && self.st.audio, "手柄就绪", "等待手柄");
                    Self::dot(ui, self.st.game, if self.st.in_play { "游戏中" } else { "游戏已连接" }, "等待游戏");
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(self.store.can_redo(), egui::Button::new("重做")).clicked() && self.store.redo() {
                        self.refresh();
                    }
                    if ui.add_enabled(self.store.can_undo(), egui::Button::new("撤销")).clicked() && self.store.undo() {
                        self.refresh();
                    }
                });
            });
            if self.st.port_busy {
                ui.colored_label(ui.visuals().error_fg_color, "请关闭其他伴随程序实例，腾出游戏连接。");
            }
            if self.st.stopped {
                ui.colored_label(ui.visuals().error_fg_color, "后台已停止，触感不会工作。请重新打开本程序。");
            }
            ui.add_space(4.0);
        });
        egui::Panel::bottom("bottom").show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if let Some(e) = &self.store.error {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                } else if let Some((s, _)) = self.note.as_ref().filter(|n| n.1.elapsed().as_secs() < 6) {
                    ui.label(s);
                } else {
                    ui.weak(if self.store.dirty() { "正在保存…" } else { "设置已保存" });
                }
            });
            ui.add_space(2.0);
        });
        egui::Panel::left("pages").resizable(false).exact_size(144.0).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("navigation").auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(6.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                let mut group = "";
                for (p, name) in PAGES {
                    if *p == Page::Other && !self.cfg.effects.iter().any(|e| names::group(&e.label, e.pattern) == Some(Page::Other)) {
                        continue;
                    }
                    if p.section() != group {
                        group = p.section();
                        ui.add_space(9.0);
                        ui.label(RichText::new(group).small().weak());
                    }
                    let button = egui::Button::selectable(self.page == *p, *name);
                    if ui.add_sized([ui.available_width(), 29.0], button).clicked() {
                        self.page = *p;
                    }
                }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::central_panel(ui.style()).inner_margin(16.0)).show(ui, |ui| {
            ui.label(RichText::new(self.page.title()).size(26.0).strong());
            if self.page == Page::Tools {
                ui.add_space(4.0);
                self.tool_filters(ui);
                ui.separator();
            }
            ui.add_space(6.0);
            let family = if self.page == Page::Tools { self.tool_family } else { None };
            egui::ScrollArea::vertical().id_salt(("page", self.page as u8, family)).auto_shrink([false, false]).show(ui, |ui| match self.page {
                Page::Home => self.home(ui),
                Page::Triggers => self.triggers(ui),
                Page::Speaker => self.speaker(ui),
                Page::Presets => self.presets(ui),
                Page::Live => self.live(ui),
                p => self.effects(ui, p),
            });
        });
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.flush();
    }
}
