// SPDX-License-Identifier: GPL-3.0-or-later

//! Sekiro-Dualsense: the companion with a settings window. The companion itself runs on its own
//! thread (probe::serve), so a slow window never delays a haptic.
#![windows_subsystem = "windows"]

mod app;
mod names;

use eframe::egui;
use probe::serve::{Handle, Options};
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

/// A red disc with a blade across it, drawn here so no picture file is needed.
fn icon() -> egui::IconData {
    const N: i32 = 64;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as f32 - 31.5, y as f32 - 31.5);
            let a = ((30.0 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0) * 255.0) as u8;
            let blade = (dx + dy).abs() < 4.0 && (dx - dy).abs() < 36.0;
            rgba.extend(if blade { [245, 240, 232, a] } else { [176, 42, 42, a] });
        }
    }
    egui::IconData { rgba, width: N as u32, height: N as u32 }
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

fn main() {
    // Creates companion.cfg, or adds the sections a new version brings, before anyone reads it.
    let path = probe::config::Config::load().path;
    let dir = exe_dir();
    if let Err(e) = std::fs::read_to_string(&path) {
        tell(&format!("打不开设置文件：
{}

{e}

请把整个文件夹放到可以写入的地方（不要放在 Program Files 里）再打开。", path.display()));
        return;
    }
    let engine = Arc::new(Mutex::new(Handle::start(Options { log: Some(dir.join("session.tsv")), secs: u64::MAX / 2000, quiet: false, wait: true, console: false })));

    let args: Vec<String> = std::env::args().collect();
    let option = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let (page, theme) = (option("--page"), option("--theme"));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("Sekiro-Dualsense").with_inner_size([860.0, 640.0]).with_min_inner_size([680.0, 420.0]).with_icon(icon()),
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
                // The stock greys are hard to read at a glance next to a game.
                for (theme, text) in [(egui::Theme::Dark, 215), (egui::Theme::Light, 35)] {
                    cc.egui_ctx.style_mut_of(theme, |s| {
                        s.visuals.widgets.noninteractive.fg_stroke.color = egui::Color32::from_gray(text);
                        s.visuals.weak_text_alpha = 0.7;
                        s.spacing.item_spacing.y = 6.0;
                        s.spacing.interact_size.y = 22.0;
                    });
                }
                Ok(Box::new(app::App::new(e, path, dir, page)?))
            }),
        )
    }));
    engine.lock().unwrap_or_else(|e| e.into_inner()).stop();
    match r {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tell(&format!("窗口打不开：{e}

可以改用 start.cmd，功能相同，只是没有界面。")),
        Err(_) => tell("程序出错，已退出。扳机已经松开，设置没有丢。"),
    }
}
