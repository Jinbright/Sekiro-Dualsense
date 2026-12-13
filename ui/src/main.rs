// SPDX-License-Identifier: GPL-3.0-or-later

//! Sekiro-Dualsense: the companion with a settings window. The companion itself runs on its own
//! thread (probe::serve), so a slow window never delays a haptic.
#![windows_subsystem = "windows"]

mod app;
mod icon;
mod names;

use eframe::egui;
use probe::serve::{Handle, Options};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(|| ".".into())
}

/// Chinese text needs a font that has it; every Windows 10/11 ships at least one of these.
fn fonts() -> egui::FontDefinitions {
    let dir = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
    let mut defs = egui::FontDefinitions::empty();
    let mut chinese = false;
    for name in ["msyh.ttc", "Deng.ttf", "simhei.ttf", "simsun.ttc", "segoeui.ttf"] {
        // One Chinese font is enough (they are large); Segoe UI is only a last resort.
        if chinese {
            break;
        }
        if let Ok(b) = std::fs::read(dir.join(name)) {
            chinese = true;
            defs.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(b)));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                defs.families.entry(family).or_default().push(name.into());
            }
        }
    }
    defs
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(parent: *mut std::ffi::c_void, text: *const u16, title: *const u16, kind: u32) -> i32;
}

/// There is no console to print to, so a failure to start has to be shown.
fn tell(text: &str) {
    let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    unsafe { MessageBoxW(std::ptr::null_mut(), w(text).as_ptr(), w("Sekiro-Dualsense").as_ptr(), 0x30) };
}

fn log_panics(path: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(mut log) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(log, "{info}\n{}", std::backtrace::Backtrace::force_capture());
        }
        previous(info);
    }));
}

fn main() {
    let dir = exe_dir();
    log_panics(dir.join("crash.log"));
    // Creates companion.cfg, or adds the sections a new version brings, before anyone reads it.
    let path = probe::config::Config::default_path();
    if let Err(e) = probe::config::Config::prepare(&path) {
        let usable = std::fs::read_to_string(&path).is_ok_and(|text| !text.trim().is_empty());
        let action = if usable { "本次沿用原设置。请检查文件夹是否可写。" }
            else { "请检查文件和文件夹权限。如有 companion.cfg.bak，可用它恢复设置。" };
        tell(&format!("无法创建或更新设置文件\n{}\n\n{e}\n\n{action}", path.display()));
        if !usable {
            return;
        }
    }
    let args: Vec<String> = std::env::args().collect();
    let log = (args.iter().any(|arg| arg == "--log-session")
        || std::env::var_os("SDS_PLAYBACK_TRACE").is_some_and(|value| value == "1"))
        .then(|| dir.join("session.tsv"));
    let engine = Arc::new(Mutex::new(Handle::start(Options { log, secs: u64::MAX / 2000, quiet: false, wait: true, console: false })));
    let option = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let (page, theme) = (option("--page"), option("--theme"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sekiro-Dualsense")
            .with_inner_size([960.0, 680.0])
            .with_min_inner_size([720.0, 480.0])
            // The UI does not accept files. Avoid winit's fatal RegisterDragDrop failure on Windows.
            .with_drag_and_drop(false)
            .with_icon(egui::IconData { rgba: icon::rgba(64), width: 64, height: 64 }),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let e = engine.clone();
    // Whatever ends the window, the triggers must be let go.
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        eframe::run_native(
            "Sekiro-Dualsense",
            options,
            Box::new(move |cc| {
                cc.egui_ctx.set_fonts(fonts());
                cc.egui_ctx.set_theme(match theme.as_deref() {
                    Some("light") => egui::ThemePreference::Light,
                    Some("dark") => egui::ThemePreference::Dark,
                    _ => egui::ThemePreference::System,
                });
                use egui::Color32 as C;
                for (theme, paper, surface, selection, accent, text) in [
                    (egui::Theme::Dark, C::from_rgb(24, 25, 28), C::from_rgb(31, 32, 37), C::from_rgb(76, 41, 41), C::from_rgb(241, 167, 157), 225),
                    (egui::Theme::Light, C::from_rgb(247, 247, 249), C::from_rgb(255, 255, 255), C::from_rgb(248, 220, 215), C::from_rgb(134, 45, 38), 33),
                ] {
                    cc.egui_ctx.style_mut_of(theme, |s| {
                        s.visuals.panel_fill = paper;
                        s.visuals.window_fill = surface;
                        s.visuals.selection.bg_fill = selection;
                        s.visuals.selection.stroke.color = accent;
                        s.visuals.widgets.noninteractive.fg_stroke.color = C::from_gray(text);
                        s.visuals.weak_text_alpha = 0.7;
                        s.spacing.item_spacing = egui::vec2(9.0, 7.0);
                        s.spacing.interact_size.y = 24.0;
                    });
                }
                Ok(Box::new(app::App::new(e, path, dir, page)?))
            }),
        )
    }));
    engine.lock().unwrap_or_else(|e| e.into_inner()).stop();
    match r {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tell(&format!("窗口打不开：{e}")),
        Err(_) => tell("程序出错，已退出。扳机已经松开，设置没有丢。"),
    }
}
