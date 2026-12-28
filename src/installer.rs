//! The window shown when the launcher is started without being installed:
//! choose a folder, install, then hand over to the installed copy.

use crate::i18n::tr;
use crate::setup::{self, Shortcuts};
use crate::shell::{self, Shell};
use crate::ui;
use crate::widgets::*;
use egui::{vec2, Align2, Color32, FontId, Rect, Stroke};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;

const FOLDER: &str = "AZP Launcher";

#[derive(Clone)]
enum Step {
    Choose,
    Installing,
    Failed(String),
    /// Installed, and the launcher started: the window is finished.
    Done,
    /// Installed, but without shortcuts that were asked for: the window
    /// stays to say so, and the launcher is started when it is closed.
    Unlinked { exe: PathBuf, text: String },
}

/// The launcher still to be started now that the window is closing. Taken
/// out of `step`, so that it is started once.
fn to_start(step: &mut Step) -> Option<PathBuf> {
    match std::mem::replace(step, Step::Done) {
        Step::Unlinked { exe, .. } => Some(exe),
        other => {
            *step = other;
            None
        }
    }
}

/// Where the launcher goes when the user picks `chosen`: into a folder of
/// its own there, unless it is one already.
fn folder_in(chosen: PathBuf) -> PathBuf {
    if chosen.file_name().is_some_and(|n| n == FOLDER) { chosen } else { chosen.join(FOLDER) }
}

struct Installer {
    path: String,
    desktop: bool,
    start_menu: bool,
    step: Arc<Mutex<Step>>,
    /// The window, for the folder dialog to belong to.
    hwnd: isize,
}

pub fn run() -> anyhow::Result<()> {
    let options = shell::Options {
        title: tr("安装 AZP Launcher"),
        size: [600.0, 430.0],
        min_size: None,
        decorations: true,
        resizable: false,
        centered: true,
        clear: [0.05, 0.07, 0.11, 1.0],
    };
    // Kept here and not with the interface, which is made anew when the
    // graphics device is lost.
    let step = Arc::new(Mutex::new(Step::Choose));
    let shown = step.clone();
    let window = Shell::new()?.run(options, move |c| {
        ui::set_up(c.ctx)?;
        let path = setup::default_dir().to_string_lossy().into_owned();
        Ok(Box::new(Installer { path, desktop: true, start_menu: true, step: shown.clone(), hwnd: c.hwnd }))
    });
    let left = to_start(&mut step.lock());
    if let Some(exe) = left {
        setup::launch(&exe, &[])?;
    }
    window
}

impl Installer {
    fn start(&self, ctx: &egui::Context) {
        *self.step.lock() = Step::Installing;
        let dir = PathBuf::from(self.path.trim());
        let shortcuts = Shortcuts { desktop: self.desktop, start_menu: self.start_menu };
        let (step, ctx) = (self.step.clone(), ctx.clone());
        // Off the interface's thread: this may wait on a UAC prompt.
        std::thread::spawn(move || {
            let result = setup::install_to(&dir, Some(shortcuts)).and_then(|done| {
                if done.missing.is_empty() {
                    setup::launch(&done.exe, &[])?;
                    return Ok(Step::Done);
                }
                crate::log::start();
                for (_, why) in &done.missing {
                    crate::note!("installed without a shortcut: {}", why);
                }
                let missing: Vec<_> = done.missing.into_iter().map(|(link, _)| link).collect();
                Ok(Step::Unlinked { exe: done.exe, text: setup::without_shortcuts(&dir, &missing) })
            });
            *step.lock() = result.unwrap_or_else(|e| Step::Failed(format!("{:#}", e)));
            ctx.request_repaint();
        });
    }
}

impl shell::App for Installer {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut shell::Frame<'_>) {
        let step = self.step.lock().clone();
        let installing = matches!(step, Step::Installing);
        if matches!(step, Step::Done) {
            return ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let unlinked = matches!(step, Step::Unlinked { .. });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BASE)).show(ctx, |ui| {
            let area = ui.max_rect();
            header(ui, area, &step);
            let card = at(area, 28.0, 108.0, area.width() - 56.0, 164.0);
            if let Step::Unlinked { text, .. } = &step {
                let card = card.with_max_y(area.bottom() - 104.0);
                panel(ui, card, 14, PANEL, BORDER);
                label(ui, at(card, 20.0, 16.0, 420.0, 28.0), tr("安装完成"), 18.0, ACCENT);
                message(ui, card.shrink(20.0).with_min_y(card.top() + 56.0), text, TEXT);
            } else {
                panel(ui, card, 14, PANEL, BORDER);
                label(ui, at(card, 20.0, 14.0, 360.0, 24.0), tr("启动器安装位置"), 15.0, TEXT);
                let path = at(card, 20.0, 48.0, card.width() - 134.0, 38.0);
                input(ui, path, &mut self.path, tr("选择安装文件夹"), !installing);
                if button(ui, at(card, card.width() - 104.0, 48.0, 84.0, 38.0), tr("浏览…"), Tone::Secondary, !installing).clicked() {
                    if let Some(dir) = shell::pick_folder(self.hwnd) {
                        self.path = folder_in(dir).to_string_lossy().into_owned();
                    }
                }
                ui.painter().hline(card.x_range().shrink(20.0), card.top() + 104.0, Stroke::new(1.0_f32, BORDER));
                checkbox(ui, at(card, 12.0, 114.0, 248.0, 40.0), &mut self.desktop, tr("创建桌面快捷方式"), "", !installing);
                checkbox(ui, at(card, 272.0, 114.0, 246.0, 40.0), &mut self.start_menu, tr("添加到开始菜单"), "", !installing);
                let note = at(area, 28.0, 284.0, card.width(), area.height() - 376.0);
                let (text, color) = match &step {
                    Step::Failed(why) => (why.as_str(), DANGER),
                    Step::Installing => (tr("请稍候。如果 Windows 请求管理员权限，请选择“是”。"), MUTED),
                    _ => (tr("安装到 Program Files 时，Windows 会请求一次管理员权限。"), MUTED),
                };
                let c = note.min + vec2(12.0, 10.0);
                ui.painter().circle_stroke(c, 8.0, Stroke::new(1.3_f32, color));
                ui.painter().text(c, Align2::CENTER_CENTER, if color == DANGER { "!" } else { "i" }, FontId::proportional(12.0), color);
                message(ui, note.with_min_x(note.left() + 30.0), text, color);
            }

            let footer = area.with_min_y(area.bottom() - 80.0);
            ui.painter().hline(footer.x_range(), footer.top(), Stroke::new(1.0_f32, BORDER));
            let go = at(footer, footer.width() - 170.0, 19.0, 142.0, 42.0);
            let cancel = at(footer, footer.width() - 278.0, 19.0, 96.0, 42.0);
            if !unlinked && button(ui, cancel, tr("取消"), Tone::Secondary, !installing).clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            let text = match step {
                Step::Installing => tr("正在安装…"),
                Step::Failed(_) => tr("重试安装"),
                Step::Unlinked { .. } => tr("打开启动器"),
                _ => tr("安装"),
            };
            if button(ui, go, text, Tone::Primary, unlinked || (!installing && !self.path.trim().is_empty())).clicked() {
                if unlinked {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    self.start(ctx);
                }
            }
        });
    }
}

fn header(ui: &egui::Ui, area: Rect, step: &Step) {
    gradient(ui, area.with_max_y(area.top() + 170.0), Color32::from_rgb(30, 58, 94), BASE);
    mark(ui, at(area, 30.0, 28.0, 52.0, 52.0));
    let name = ui.painter().text(area.min + vec2(100.0, 39.0), Align2::LEFT_CENTER, "AZP Launcher", heading(25.0), TEXT);
    let version = Rect::from_min_size(name.right_center() + vec2(12.0, -11.0), vec2(90.0, 24.0));
    ui.painter().rect_filled(version, 7, Color32::from_white_alpha(19));
    ui.painter().text(version.center(), Align2::CENTER_CENTER, crate::version::CURRENT, FontId::proportional(12.5), TEXT);
    let subtitle = match step {
        Step::Unlinked { .. } => tr("关闭此窗口后会自动打开启动器。"),
        Step::Failed(_) => tr("安装失败，请检查下方提示后重试。"),
        _ => tr("《蓝色星原：旅谣》的第三方启动器，安装后自动打开。"),
    };
    label(ui, at(area, 96.0, 57.0, 470.0, 24.0), subtitle, 14.0, MUTED);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_launcher_is_started_once_when_the_notice_of_a_missing_shortcut_is_closed() {
        let mut step = Step::Unlinked { exe: "C:\\x\\azp.exe".into(), text: String::new() };
        assert_eq!(to_start(&mut step), Some("C:\\x\\azp.exe".into()));
        assert_eq!(to_start(&mut step), None);
        // Closed at any other step, nothing is started.
        let mut step = Step::Failed("no room".into());
        assert_eq!(to_start(&mut step), None);
        assert!(matches!(step, Step::Failed(_)));
    }

    #[test]
    fn the_launcher_gets_a_folder_of_its_own() {
        assert_eq!(folder_in("D:\\Apps".into()), PathBuf::from("D:\\Apps\\AZP Launcher"));
        assert_eq!(folder_in("D:\\AZP Launcher".into()), PathBuf::from("D:\\AZP Launcher"));
    }
}
