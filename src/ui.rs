//! The window: the wallpaper, the news at the left, and at the right what
//! there is to do with the game.

use crate::t;
use crate::api::{Media, Release};
use crate::app::{self, Main, Shared};
use crate::images::Images;
use crate::i18n::{self, tr, Lang};
use crate::region::Region;
use crate::settings::Settings;
use crate::shell::{self, App, Closing, Creation, Frame, Shell};
use crate::task::{Kind, Phase, Task};
use crate::update::{self, Failure, State};
use crate::util::{fmt_bytes, fmt_duration, fmt_speed};
use crate::widgets::*;
use anyhow::{bail, Result};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIZE: [f32; 2] = [1120.0, 640.0];
const MIN_SIZE: [f32; 2] = [960.0, 580.0];
const BAR: f32 = 52.0;
const EDGE: f32 = 24.0;
const NEWS_W: f32 = 352.0;
const BANNER_H: f32 = 199.0; // 496:280, the service's banner size.
const ACTION_W: f32 = 374.0;
const CARD: Color32 = Color32::from_rgba_premultiplied(14, 23, 38, 242);
const SUCCESS: Color32 = Color32::from_rgb(99, 224, 191);
const WARNING: Color32 = Color32::from_rgb(255, 204, 133);
/// How long a banner stays.
const TURN: Duration = Duration::from_secs(6);

pub fn run() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).max_blocking_threads(24).build()?;
    let shell = Shell::new()?;
    let shared = Shared::new(rt.handle().clone(), shell.waker())?;
    crate::tray::start(shared.clone());
    shared.watch();
    if let Ok(steps) = std::env::var("PROMILIA_DEBUG_STEPS") {
        rt.spawn(rehearse(shared.clone(), steps));
    }
    rt.spawn(async {
        tokio::time::sleep(Duration::from_secs(20)).await;
        let _ = tokio::task::spawn_blocking(crate::images::prune).await;
    });
    let options = shell::Options {
        title: "AZP Launcher",
        size: SIZE,
        min_size: Some(MIN_SIZE),
        decorations: false,
        resizable: true,
        centered: true,
        clear: [0.05, 0.07, 0.11, 1.0],
    };
    let of_window = shared.clone();
    let outcome = shell.run(options, move |made| Ok(Box::new(Window::new(of_window.clone(), made)?) as Box<dyn App>));
    crate::tray::remove();
    shared.shutdown();
    outcome
}

/// PROMILIA_DEBUG_STEPS: what a test has the launcher do, as `<seconds>:<step>`
/// separated by commas, the seconds counted from the step before.
async fn rehearse(shared: Arc<Shared>, steps: String) {
    for (wait, step) in steps.split(',').filter_map(|s| s.split_once(':')) {
        tokio::time::sleep(Duration::from_secs_f32(wait.parse().unwrap_or(1.0))).await;
        crate::note!("rehearsing: {}", step);
        match step {
            "install" => shared.begin(Kind::Install),
            "pause" => shared.pause(),
            "update" => shared.install_update(),
            "hide" => shared.make_way.store(true, Relaxed),
            "show" => {
                shared.make_way.store(false, Relaxed);
                shared.show();
            }
            _ => crate::note!("no such step"),
        }
        shared.repaint();
    }
}

/// A font of Windows', mapped into memory once: only the parts in use count.
fn font(names: &[&'static str]) -> Option<(&'static str, &'static [u8])> {
    static MAPPED: parking_lot::Mutex<Vec<(&str, &[u8])>> = parking_lot::Mutex::new(Vec::new());
    let mut mapped = MAPPED.lock();
    if let Some(known) = mapped.iter().find(|(n, _)| names.contains(n)) {
        return Some(*known);
    }
    let dir = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
    let found = names.iter().find_map(|name| {
        let map = unsafe { memmap2::Mmap::map(&std::fs::File::open(dir.join(name)).ok()?) }.ok()?;
        // egui stops the launcher over a file it cannot read as a font.
        let fine = matches!(map.get(..4), Some([0, 1, 0, 0] | b"OTTO" | b"true" | b"ttcf"));
        fine.then(|| (*name, &Box::leak(Box::new(map))[..]))
    })?;
    mapped.push(found);
    Some(found)
}

fn font_data(name: &str, bytes: &'static [u8]) -> egui::FontData {
    // Yu Gothic sits higher in its line than the other fonts do.
    let y_offset_factor = if name.starts_with("YuGoth") { 0.27 } else { 0.0 };
    egui::FontData::from_static(bytes).tweak(egui::FontTweak { y_offset_factor, ..Default::default() })
}

pub fn set_up(ctx: &egui::Context) -> Result<()> {
    let mut fonts = egui::FontDefinitions::empty();
    // The same characters are drawn differently in the three languages. The
    // Chinese font also has what the others lack: the news may be in it.
    let (own, bold): (&[&'static str], &[&'static str]) = match i18n::now() {
        Lang::Hant => (&["msjh.ttc"], &["msjhbd.ttc", "msyhbd.ttc"]),
        Lang::Ja => (&["YuGothM.ttc", "meiryo.ttc"], &["YuGothB.ttc", "meiryob.ttc", "msyhbd.ttc"]),
        _ => (&[], &["msyhbd.ttc", "msyhbd.ttf", "Dengb.ttf"]),
    };
    for names in [own, &["msyh.ttc", "msyh.ttf", "Deng.ttf", "simhei.ttf", "simsun.ttc"], &["segoeui.ttf", "arial.ttf"], &["seguisym.ttf"], &["seguiemj.ttf"]] {
        let Some((name, bytes)) = font(names) else { continue };
        fonts.font_data.insert(name.into(), Arc::new(font_data(name, bytes)));
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push(name.into());
        }
    }
    if fonts.font_data.is_empty() {
        bail!(tr("没有找到可用的系统字体"));
    }
    let mut titles = fonts.families[&FontFamily::Proportional].clone();
    if let Some((name, bytes)) = font(bold).or_else(|| font(&["segoeuib.ttf"])) {
        fonts.font_data.insert(name.into(), Arc::new(font_data(name, bytes)));
        titles.insert(0, name.into());
    }
    fonts.families.insert(heading(20.0).family, titles);
    ctx.set_fonts(fonts);
    let mut v = egui::Visuals::dark();
    v.override_text_color = Some(TEXT);
    v.window_fill = BASE;
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.window_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = FIELD;
    v.selection.bg_fill = Color32::from_rgb(50, 116, 174);
    v.selection.stroke = Stroke::new(1.5_f32, ACCENT);
    v.text_cursor.blink = false;
    v.slider_trailing_fill = true;
    for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(8);
        w.bg_stroke = Stroke::new(1.0_f32, BORDER);
        w.fg_stroke.color = TEXT;
        w.expansion = 0.0;
    }
    v.widgets.inactive.weak_bg_fill = FIELD;
    v.widgets.inactive.bg_fill = ACCENT;
    v.widgets.hovered.weak_bg_fill = BORDER;
    v.widgets.hovered.bg_fill = TEXT;
    v.widgets.active.bg_fill = Color32::from_rgb(68, 161, 231);
    v.widgets.active.weak_bg_fill = BASE;
    ctx.set_visuals(v);
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    ctx.style_mut(|s| {
        use egui::TextStyle::*;
        for (style, size) in [(Body, 15.0), (Button, 15.0), (Heading, 21.0), (Small, 12.5), (Monospace, 14.0)] {
            s.text_styles.insert(style, FontId::proportional(size));
        }
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(8.0, 4.0);
        s.spacing.interact_size.y = 32.0;
        s.interaction.tooltip_delay = 0.3;
        s.spacing.scroll.dormant_handle_opacity = 0.75;
        s.spacing.scroll.floating_width = 5.0;
        s.interaction.selectable_labels = false;
    });
    Ok(())
}

fn round_corners(hwnd: isize) {
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    let round = DWMWCP_ROUND;
    unsafe { DwmSetWindowAttribute(hwnd as _, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &round as *const _ as *const _, 4) };
}

/// Only pages of the web are opened for the service's news.
fn https(url: &Option<String>) -> Option<&str> {
    url.as_deref().filter(|u| u.starts_with("https://"))
}

fn open_link(url: Option<&str>) {
    if let Some(url) = url {
        crate::game::open(url);
    }
}

struct Window {
    shared: Arc<Shared>,
    images: Images,
    hwnd: isize,
    settings_open: bool,
    tab: usize,
    banner: usize,
    banner_since: Instant,
    last_limit: u32,
    wrong_folder: bool,
    focused: bool,
}

impl Window {
    fn new(shared: Arc<Shared>, made: &Creation<'_>) -> Result<Self> {
        set_up(made.ctx)?;
        round_corners(made.hwnd);
        shared.set_ctx(Some(made.ctx.clone()));
        shared.hidden.store(false, Relaxed);
        shared.look();
        let settings_open = std::env::var("PROMILIA_DEBUG_PAGE").as_deref() == Ok("settings");
        Ok(Self { shared, images: Images::new(), hwnd: made.hwnd, settings_open, tab: 0, banner: 0, banner_since: Instant::now(), last_limit: 10, wrong_folder: false, focused: true })
    }

    fn wallpaper(&mut self, ui: &Ui) {
        let area = ui.max_rect();
        let news = self.shared.news.lock().clone();
        let url = news.as_ref().and_then(|n| n.media_content_map.get("1")?.first()?.image.as_deref());
        if let Some(texture) = url.and_then(|u| self.images.get(&self.shared, u, crate::images::WALLPAPER)) {
            ui.painter().image(texture.id(), area, covering(texture.size_vec2(), area.size()), Color32::WHITE);
        } else {
            gradient(ui, area, Color32::from_rgb(32, 59, 95), BASE);
        }
        let shade = |alpha| Color32::from_rgba_unmultiplied(5, 11, 26, alpha);
        gradient(ui, area.with_max_y(area.top() + BAR), shade(225), shade(159));
        gradient(ui, at(area, 0.0, BAR, area.width(), 58.0), shade(159), shade(0));
        gradient(ui, area.with_min_y(area.bottom() - 220.0), shade(0), shade(150));
    }

    fn title_bar(&mut self, ui: &Ui, frame: &mut Frame<'_>) {
        let area = ui.max_rect();
        let bar = area.with_max_y(area.top() + BAR);
        let gear_text = single_line(ui, tr("设置"), FontId::proportional(14.0), TEXT, 160.0);
        let width = gear_text.size().x + 54.0;
        let settings = at(bar, bar.width() - 106.0 - width, 9.0, width, 34.0);
        let drag = ui.interact(bar.with_max_x(settings.left() - 10.0), ui.id().with("drag"), Sense::CLICK | Sense::DRAG);
        if drag.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        mark(ui, at(bar, EDGE, 13.0, 26.0, 26.0));
        let title = label(ui, bar.with_min_x(bar.left() + EDGE + 38.0), tr("蓝色星原：旅谣"), 18.0, TEXT);
        ui.painter().vline(title.right() + 16.0, bar.y_range().shrink(18.0), Stroke::new(1.0_f32, Color32::from_white_alpha(85)));
        let region = self.shared.settings.lock().region.name();
        let version = label(ui, bar.with_min_x(title.right() + 32.0), concat!("AZP Launcher  ", env!("CARGO_PKG_VERSION")), 13.0, TEXT);
        let region = label(ui, bar.with_min_x(version.right() + 14.0), region, 13.0, ACCENT);
        self.update_pill(ui, bar.with_min_x(region.right() + 16.0).with_max_x(settings.left() - 10.0));

        let gear = target(ui, settings, tr("设置"), true);
        ui.painter().rect_filled(settings, 9, Color32::from_white_alpha(if self.settings_open { 48 } else { 21 }));
        highlight(ui, &gear, 9);
        icon(ui, settings.left_center() + vec2(21.0, 0.0), Icon::Gear, TEXT);
        ui.painter().galley(pos2(settings.left() + 39.0, settings.center().y - gear_text.size().y * 0.5), gear_text, TEXT);
        if gear.clicked() {
            if self.settings_open {
                self.close_settings();
            } else {
                self.settings_open = true;
            }
        }
        if icon_button(ui, at(bar, bar.width() - 92.0, 9.0, 38.0, 34.0), Icon::Minimize, tr("最小化")) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let close = if self.shared.settings.lock().close_to_tray { tr("收起到托盘") } else { tr("退出启动器") };
        if icon_button(ui, at(bar, bar.width() - 50.0, 9.0, 38.0, 34.0), Icon::Close, close) {
            self.close(ui.ctx(), frame);
        }
    }

    /// Tells of a newer launcher beside the version of this one, and leads to
    /// the settings, where it is put in place.
    fn update_pill(&mut self, ui: &Ui, room: Rect) {
        let state = self.shared.update.state.lock().clone();
        let (text, color) = match state {
            State::Available(release) => (t!("新版本 {}", release.version), ACCENT),
            State::Downloading(_, fraction) => (t!("正在更新 {}%", (fraction * 100.0) as u32), ACCENT),
            State::Failed(Failure { retry: Some(_), .. }) => (tr("更新失败").to_string(), DANGER),
            _ => return,
        };
        let galley = single_line(ui, &text, FontId::proportional(13.0), color, room.width() - 24.0);
        let pill = at(room, 0.0, 13.0, galley.size().x + 24.0, 26.0);
        let resp = target(ui, pill, "update", !self.settings_open);
        panel(ui, pill, 13, Color32::from_black_alpha(90), color);
        highlight(ui, &resp, 13);
        ui.painter().galley(pill.center() - galley.size() * 0.5, galley, color);
        if resp.clicked() {
            self.settings_open = true;
        }
    }

    fn close_settings(&mut self) {
        self.settings_open = false;
        self.wrong_folder = false;
        self.shared.settings.lock().save();
        self.shared.look();
    }

    fn close(&mut self, ctx: &egui::Context, frame: &mut Frame<'_>) {
        if self.shared.settings.lock().close_to_tray {
            self.go_away(frame);
            crate::tray::went_away();
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn go_away(&mut self, frame: &mut Frame<'_>) {
        self.left();
        frame.hide();
    }

    fn left(&mut self) {
        self.shared.settings.lock().save();
        self.shared.hidden.store(true, Relaxed);
        self.shared.set_ctx(None);
    }

    fn news(&mut self, ui: &Ui) {
        let Some(news) = self.shared.news.lock().clone() else { return };
        let banners = news.media_content_map.get("2").map_or(&[][..], Vec::as_slice);
        let texts = news.txt_content_map.get(&(self.tab + 1).to_string()).map_or(&[][..], Vec::as_slice);
        let (card, list_y) = news_rect(ui.max_rect(), banners.len(), texts.len());
        panel(ui, card, 15, CARD, Color32::from_white_alpha(38));
        if !banners.is_empty() {
            self.banners(ui, card.with_max_y(card.top() + BANNER_H), banners);
            // The picture and its bar lie over the card's edge.
            ui.painter().rect_stroke(card, 15, Stroke::new(1.0_f32, Color32::from_white_alpha(38)), StrokeKind::Inside);
        }

        let mut left = 8.0;
        for (n, name) in [tr("公告"), tr("攻略"), tr("活动")].into_iter().enumerate() {
            let width = single_line(ui, name, FontId::proportional(15.0), TEXT, 120.0).size().x;
            let rect = at(card, left, list_y + 5.0, width + 28.0, 32.0);
            left += width + 32.0;
            let resp = target(ui, rect, name, true);
            highlight(ui, &resp, 7);
            let color = if self.tab == n { ACCENT } else if resp.hovered() { TEXT } else { MUTED };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, FontId::proportional(15.0), color);
            if self.tab == n {
                ui.painter().rect_filled(at(rect, 14.0, 34.0, width, 3.0), 1, ACCENT);
            }
            if resp.clicked() {
                self.tab = n;
                ui.ctx().request_repaint();
            }
        }
        if texts.is_empty() {
            label(ui, at(card, 20.0, list_y + 46.0, 180.0, 32.0), tr("暂无内容"), 14.0, MUTED);
        }
        for (n, article) in texts.iter().take(4).enumerate() {
            let row = at(card, 8.0, list_y + 46.0 + 32.0 * n as f32, NEWS_W - 16.0, 32.0);
            let link = https(&article.link_url);
            let resp = target(ui, row, ("news", n), link.is_some());
            if link.is_some() {
                highlight(ui, &resp, 7);
            }
            let mut title = row.shrink2(vec2(12.0, 0.0));
            if let Some(date) = article.publish_date.as_deref().and_then(|d| d.get(5..10)) {
                let date = ui.painter().text(title.right_center(), Align2::RIGHT_CENTER, date, FontId::proportional(12.5), MUTED);
                title.set_right(date.left() - 10.0);
            }
            let color = if resp.hovered() && link.is_some() { ACCENT } else { TEXT };
            let short = line(ui, title, article.title.trim(), 14.0, color);
            if resp.clicked() {
                open_link(link);
            }
            if short {
                resp.on_hover_text(&article.title);
            }
        }
    }

    fn banners(&mut self, ui: &Ui, rect: Rect, banners: &[Media]) {
        let count = banners.len();
        self.banner %= count;
        let banner = &banners[self.banner];
        let link = https(&banner.link_url);
        let resp = if link.is_none() && count > 1 {
            ui.interact(rect, ui.id().with("banner"), Sense::focusable_noninteractive())
        } else {
            target(ui, rect, "banner", link.is_some())
        };
        if let Some(texture) = banner.image.as_ref().and_then(|u| self.images.get(&self.shared, u, 700)) {
            let top = CornerRadius { nw: 15, ne: 15, sw: 0, se: 0 };
            egui::Image::new(&texture).uv(covering(texture.size_vec2(), rect.size())).corner_radius(top).paint_at(ui, rect);
        } else {
            let title = banner.title.as_deref().filter(|s| !s.is_empty()).unwrap_or(tr("蓝色星原：旅谣"));
            line(ui, rect.shrink(18.0), title, 16.0, MUTED);
        }
        if link.is_some() {
            if resp.hovered() || resp.has_focus() {
                let tag = at(rect, rect.width() - 38.0, 10.0, 28.0, 28.0);
                ui.painter().rect_filled(tag, 8, if resp.is_pointer_button_down_on() { BORDER } else { CARD });
                icon(ui, tag.center(), Icon::Open, TEXT);
            }
            if resp.clicked() {
                open_link(link);
            }
        }
        focus(ui, &resp, 14);
        if count < 2 {
            return;
        }

        // Keep navigation off the artwork. Extra pages slide into view as we step.
        let nav = at(rect, 0.0, rect.height(), rect.width(), 36.0);
        ui.painter().rect_filled(nav, 0, FIELD);
        let mut next = self.banner;
        // Turns by itself, but not while it is looked at or used, and not in a
        // window that is behind others or under the settings.
        if ui.rect_contains_pointer(rect.union(nav)) || resp.has_focus() || self.settings_open {
            self.banner_since = Instant::now();
        }
        if self.focused && !self.settings_open {
            match TURN.checked_sub(self.banner_since.elapsed()) {
                Some(left) if !left.is_zero() => ui.ctx().request_repaint_after(left),
                _ => next = (self.banner + 1) % count,
            }
        }
        if resp.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
        }
        let arrow = |key| resp.has_focus() && ui.input(|i| i.key_pressed(key));
        if icon_button(ui, at(nav, 6.0, 3.0, 36.0, 30.0), Icon::Left, tr("上一张")) || arrow(Key::ArrowLeft) {
            next = (self.banner + count - 1) % count;
        }
        let shown = count.min(10);
        let start = self.banner.saturating_sub(shown / 2).min(count - shown);
        let x = (nav.width() - 26.0 * shown as f32) * 0.5;
        for n in start..start + shown {
            let dot = at(nav, x + 26.0 * (n - start) as f32, 3.0, 26.0, 30.0);
            let resp = target(ui, dot, ("dot", n), true);
            highlight(ui, &resp, 6);
            let (w, color) = if n == self.banner { (17.0, ACCENT) } else { (6.0, if resp.hovered() { TEXT } else { MUTED }) };
            ui.painter().rect_filled(Rect::from_center_size(dot.center(), vec2(w, 6.0)), 3, color);
            if resp.clicked() {
                next = n;
            }
        }
        if icon_button(ui, at(nav, nav.width() - 42.0, 3.0, 36.0, 30.0), Icon::Right, tr("下一张")) || arrow(Key::ArrowRight) {
            next = (self.banner + 1) % count;
        }
        if next != self.banner {
            self.banner = next;
            self.banner_since = Instant::now();
            ui.ctx().request_repaint();
        }
    }

    fn links(&mut self, ui: &mut Ui, action: Rect) {
        let news = self.shared.news.lock().clone();
        let links = news.as_ref().and_then(|n| n.media_content_map.get("11")).map_or(&[][..], Vec::as_slice);
        let links = &links[..links.len().min(8)];
        let rail = link_rail(ui.max_rect(), action, links.len());
        let bottom = notice(ui, &self.shared, action, rail);
        if links.is_empty() {
            return;
        }
        panel(ui, rail, 14, Color32::from_rgba_unmultiplied(12, 21, 39, 215), Color32::from_white_alpha(42));
        let step = (rail.height() - 8.0) / links.len() as f32;
        let mut preview = None;
        for (n, link) in links.iter().enumerate() {
            let rect = at(rail, 4.0, 4.0 + n as f32 * step, rail.width() - 8.0, step);
            let url = https(&link.link_url);
            let resp = target(ui, rect, ("link", n), url.is_some() || https(&link.image).is_some());
            highlight(ui, &resp, 9);
            if let Some(texture) = link.icon.as_ref().and_then(|u| self.images.get(&self.shared, u, 64)) {
                let size = texture.size_vec2() * ((step - 3.0) / texture.size_vec2().max_elem());
                egui::Image::new(&texture).paint_at(ui, Rect::from_center_size(rect.center(), size));
            } else {
                icon(ui, rect.center(), Icon::Open, MUTED);
            }
            if resp.clicked() {
                if url.is_some() {
                    open_link(url);
                } else {
                    resp.request_focus();
                }
            }
            if resp.hovered() || (resp.has_focus() && preview.is_none()) {
                preview = Some((link, rect.center().y));
            }
        }

        if let Some((link, y)) = preview {
            let code = link.image.as_ref().and_then(|u| self.images.get(&self.shared, u, 360));
            let side = if code.is_some() { (bottom - rail.top() - 56.0).clamp(0.0, 156.0) } else { 0.0 };
            let h = side + if code.is_some() { 56.0 } else { 40.0 };
            let top = (y - h * 0.5).min(bottom - h).max(rail.top());
            let card = Rect::from_min_size(pos2(rail.left() - 194.0, top), vec2(184.0, h));
            panel(ui, card, 12, BASE, BORDER);
            let url = https(&link.link_url);
            let name = link_name(link);
            line(ui, at(card, 14.0, 0.0, if url.is_some() { 130.0 } else { 156.0 }, 40.0), &name, 14.0, TEXT);
            if url.is_some() {
                icon(ui, card.right_top() + vec2(-22.0, 20.0), Icon::Open, ACCENT);
            }
            if let Some(texture) = code {
                let size = texture.size_vec2() * (side / texture.size_vec2().max_elem());
                let image = Rect::from_center_size(pos2(card.center().x, top + 40.0 + side * 0.5), size);
                ui.painter().rect_filled(image.expand(4.0), 5, Color32::WHITE);
                egui::Image::new(&texture).paint_at(ui, image);
            }
        }
    }

    fn action(&self, ui: &Ui) -> Rect {
        let shared = &self.shared;
        let task = shared.task.lock().clone();
        let versions = shared.versions.lock().clone();
        let local = shared.local.lock().clone();
        let released = versions.as_ref().and_then(|v| v.released.as_ref());
        let paused = *shared.paused.lock();
        let main = app::main_action(&local, shared.playing.load(Relaxed), released, shared.asking.load(Relaxed));
        let card = action_rect(ui.max_rect(), task.is_some());
        panel(ui, card, 16, CARD, Color32::from_white_alpha(42));
        let inner = card.shrink(14.0);
        if let Some(task) = &task {
            progress(ui, inner, task, shared.speed.load(Relaxed));
        } else {
            status(ui, inner, main, &local, released, paused);
        }

        // A running preload can be paused even after the game has started.
        let beside = task.as_ref().is_some_and(|t| t.kind == Kind::Preload) && matches!(main, Main::Play | Main::Playing);
        let quiet = task.is_some() && !beside;
        let cancelling = task.as_ref().is_some_and(|t| t.cancel.is_cancelled());
        let mut primary = inner.with_min_y(inner.bottom() - 52.0);
        let next = versions.as_ref().and_then(|v| v.preload());
        // Needed for this version, so it goes before what the next one will need.
        if task.is_none() && main == Main::Play && local.resources > 0 {
            let text = if paused == Some(Kind::Resources) { tr("继续下载资源").into() } else { t!("下载资源 {}", fmt_bytes(local.resources)) };
            let small = primary.with_max_x(primary.left() + 152.0);
            primary.set_left(small.right() + 10.0);
            if button(ui, small, &text, Tone::Secondary, true).clicked() {
                shared.begin(Kind::Resources);
            }
        } else if beside || (next.is_some() && local.installed.is_some() && !quiet) {
            let version = next.map_or("", |v| v.version_name.as_str());
            let (text, enabled) = match (&task, local.preloaded, paused) {
                (Some(_), ..) if cancelling => (tr("正在暂停…").into(), false),
                (Some(_), ..) => (tr("暂停预下载").into(), true),
                (_, true, _) => (t!("{} 已预下载", version), false),
                (_, _, Some(Kind::Preload)) => (tr("继续预下载").into(), main != Main::Playing),
                _ => (t!("预下载 {}", version), main != Main::Playing),
            };
            let small = primary.with_max_x(primary.left() + 152.0);
            primary.set_left(small.right() + 10.0);
            if button(ui, small, &text, Tone::Secondary, enabled).clicked() {
                if task.is_some() { shared.pause() } else { shared.begin(Kind::Preload) }
            }
        }

        let (label, on) = match main {
            _ if quiet => (if cancelling { tr("正在暂停…") } else { tr("暂停") }, !cancelling),
            Main::Playing => (tr("游戏运行中"), false),
            _ if paused.is_some_and(|k| !k.can_wait()) => (tr("继续"), true),
            Main::Wait => (tr("请稍候"), false),
            Main::Retry => (tr("重试"), true),
            Main::Install => (tr("安装游戏"), true),
            Main::Continue => (tr("继续安装"), true),
            Main::Update => (tr("更新游戏"), true),
            Main::Play => (tr("开始游戏"), true),
        };
        if button(ui, primary, label, if quiet { Tone::Secondary } else { Tone::Primary }, on).clicked() {
            match (quiet, paused, main) {
                (true, ..) => shared.pause(),
                (_, Some(kind), _) if !kind.can_wait() => shared.begin(kind),
                (_, _, Main::Retry) => shared.refresh(true),
                (_, _, Main::Play) => shared.play(),
                // Without an official launcher nobody has said yet where to.
                _ if shared.game_dir().is_none() => {
                    if shell::pick_folder(self.hwnd).is_some_and(|chosen| shared.settle(&chosen)) {
                        shared.begin(Kind::Install);
                    }
                }
                _ => shared.begin(Kind::Install),
            }
        }
        card
    }

    fn settings(&mut self, ui: &mut Ui) {
        let shared = &self.shared;
        let local = shared.local.lock().clone();
        let busy = shared.task.lock().is_some() || shared.playing.load(Relaxed) || local.running;
        let official = shared.official.lock().clone();
        let missing = official.as_ref().is_none_or(|o| !o.exe().is_file()) && !shared.asking.load(Relaxed);
        let mut s = shared.settings.lock().clone();
        let before = s.clone();
        let mut look = false;

        let area = ui.max_rect();
        let below = area.with_min_y(area.top() + BAR);
        // The question for the official launcher stands in for the start
        // options, which are of no use without it.
        let extra = if missing { 72.0 } else { 42.0 };
        let card = Rect::from_center_size(below.center(), vec2(760.0, 438.0 + extra));
        ui.painter().rect_filled(below, 0, Color32::from_black_alpha(160));
        let mut done = ui.input(|i| i.key_pressed(Key::Escape) || (i.pointer.primary_clicked()
            && i.pointer.interact_pos().is_some_and(|p| below.contains(p) && !card.contains(p))));
        panel(ui, card, 18, BASE, Color32::from_rgb(73, 91, 115));
        label(ui, at(card, 24.0, 0.0, 160.0, 64.0), tr("设置"), 22.0, TEXT);
        label(ui, at(card, 214.0, 15.0, 100.0, 34.0), tr("界面语言"), 14.0, MUTED);
        let languages = Lang::ALL.map(Lang::name);
        let chosen = Lang::ALL.iter().position(|l| *l == s.language).unwrap_or(0);
        if let Some(n) = choice(ui, at(card, 314.0, 16.0, 332.0, 32.0), &languages, chosen, true) {
            s.language = Lang::ALL[n];
            i18n::set(s.language);
            let _ = set_up(ui.ctx());
        }
        done |= button(ui, at(card, 658.0, 15.0, 82.0, 34.0), tr("完成"), Tone::Primary, true).clicked();

        let game = at(card, 20.0, 64.0, 720.0, 130.0 + extra);
        group(ui, game, Icon::Folder, tr("游戏与启动"));
        let row = at(game, 16.0, 42.0, 688.0, 34.0);
        label(ui, row, tr("区服"), 14.0, TEXT);
        let regions = Region::ALL.map(Region::name);
        let chosen = Region::ALL.iter().position(|r| *r == s.region).unwrap_or(0);
        if let Some(n) = choice(ui, at(row, 96.0, 1.0, 249.0, 32.0), &regions, chosen, !busy) {
            s.region = Region::ALL[n];
        }
        label(ui, row.with_min_x(row.left() + 357.0), s.region.languages(), 13.0, MUTED);
        if missing {
            let warn = at(game, 12.0, 80.0, 696.0, 62.0);
            ui.painter().rect_filled(warn, 8, Color32::from_rgb(55, 45, 40));
            let title = if self.wrong_folder { tr("所选文件夹中没有官方启动器，请重新选择").into() } else { t!("未找到{}的官方启动器", before.region.name()) };
            label(ui, at(warn, 12.0, 7.0, 440.0, 22.0), &title, 14.0, WARNING);
            label(ui, at(warn, 12.0, 30.0, 440.0, 22.0), tr("回到主界面可以自动下载它的组件，也可以自己安装。"), 13.0, TEXT);
            if button(ui, at(warn, 460.0, 14.0, 100.0, 34.0), tr("前往官网"), Tone::Secondary, true).clicked() {
                crate::game::open(before.region.home());
            }
            if button(ui, at(warn, 568.0, 14.0, 116.0, 34.0), tr("选择安装目录"), Tone::Secondary, !busy).clicked() {
                if let Some(chosen) = shell::pick_folder(self.hwnd) {
                    if crate::official::Official::at(s.region, &chosen).is_some() {
                        s.own_mut().official_dir = Some(chosen);
                        look = true;
                        self.wrong_folder = false;
                    } else {
                        self.wrong_folder = true;
                    }
                }
            }
        }
        let row = at(game, 16.0, if missing { 156.0 } else { 84.0 }, 688.0, 34.0);
        label(ui, row, tr("游戏文件夹"), 14.0, TEXT);
        let field = at(row, 96.0, 0.0, 436.0, 34.0);
        let dir = shared.game_dir();
        let path = dir.as_ref().map(|d| d.to_string_lossy());
        // A borrowed slice lets the full path be selected and copied, but not changed.
        input(ui, field, &mut path.as_deref().unwrap_or_default(), tr("未选择"), dir.is_some());
        if button(ui, at(row, 540.0, 0.0, 76.0, 34.0), tr("更改"), Tone::Secondary, !busy).clicked() {
            if let Some(chosen) = shell::pick_folder(self.hwnd) {
                let dir = app::place(s.region, &chosen);
                if let Some(other) = shared.taken(&dir) {
                    shared.tell(t!("{}的游戏已经在这个文件夹里，请为{}另选一个", other.name(), s.region.name()), true);
                    done = true;
                } else {
                    s.own_mut().game_dir = Some(dir);
                    look = true;
                }
            }
        }
        let folder = dir.filter(|d| d.is_dir());
        if button(ui, at(row, 624.0, 0.0, 64.0, 34.0), tr("打开"), Tone::Secondary, folder.is_some()).clicked() {
            if let Some(dir) = folder {
                crate::game::open(&dir.to_string_lossy());
            }
        }
        if !missing {
            let args = row.translate(vec2(0.0, 42.0));
            label(ui, args, tr("启动参数"), 14.0, TEXT);
            let mut typed = s.own().extra_args;
            input(ui, args.with_min_x(args.left() + 96.0), &mut typed, tr("一般留空，填写后会追加到官方参数末尾"), true);
            if typed != before.own().extra_args && s.region == before.region {
                s.own_mut().extra_args = typed;
            }
        }

        downloads(ui, at(card, 20.0, 206.0 + extra, 404.0, 164.0), &mut s, &mut self.last_limit);
        let window = at(card, 436.0, 206.0 + extra, 304.0, 164.0);
        group(ui, window, Icon::Window, tr("窗口与更新"));
        checkbox(ui, at(window, 8.0, 40.0, 288.0, 38.0), &mut s.close_to_tray, tr("关闭时收起到托盘"), "", true);
        checkbox(ui, at(window, 8.0, 79.0, 288.0, 38.0), &mut s.hide_while_playing, tr("游戏运行时隐藏窗口"), "", true);
        checkbox(ui, at(window, 8.0, 118.0, 288.0, 38.0), &mut s.check_updates, tr("自动检查启动器更新"), "", true);

        let footer = at(card, 20.0, card.height() - 52.0, 720.0, 34.0);
        let there = local.installed.is_some() || local.begun;
        let repair = button(ui, at(footer, 0.0, 0.0, 136.0, 34.0), tr("校验并修复游戏"), Tone::Secondary, !busy && there).clicked();
        if button(ui, at(footer, 144.0, 0.0, 116.0, 34.0), tr("检查游戏更新"), Tone::Secondary, !shared.asking.load(Relaxed)).clicked() {
            shared.refresh(true);
            done = true;
        }
        if button(ui, at(footer, 268.0, 0.0, 92.0, 34.0), tr("打开日志"), Tone::Secondary, true).clicked() {
            crate::game::open(&crate::log::dir().to_string_lossy());
        }
        // What comes of it is told in the window, not behind these settings.
        done |= own_update(ui, at(footer, 368.0, 0.0, 230.0, 34.0), shared);
        // A run of its own asks first, and closes this launcher.
        if crate::setup::is_installed_copy() && button(ui, at(footer, 606.0, 0.0, 114.0, 34.0), tr("卸载启动器"), Tone::Danger, true).clicked() {
            let me = std::env::current_exe().map_err(anyhow::Error::from);
            if let Err(e) = me.and_then(|exe| crate::setup::launch(&exe, &["self-uninstall".into(), "--ask".into()])) {
                shared.tell(format!("{:#}", e), true);
                done = true;
            }
        }
        let region = s.region;
        if s != before {
            *shared.settings.lock() = s;
            shared.apply_limit();
        }
        if region != before.region {
            self.wrong_folder = false;
            (self.tab, self.banner) = (0, 0);
            shared.settings.lock().save();
            shared.region_changed();
        } else if look {
            *shared.paused.lock() = None;
            shared.settings.lock().save();
            shared.look();
            shared.refresh(missing);
        }
        if repair {
            shared.begin(Kind::Repair);
        }
        if done || repair {
            self.close_settings();
            ui.ctx().request_repaint();
        }
    }
}

impl App for Window {
    fn update(&mut self, ctx: &egui::Context, frame: &mut Frame<'_>) {
        // The game has come up: the window makes way for it.
        if self.shared.make_way.load(Relaxed) && !self.shared.hidden.load(Relaxed) {
            return self.go_away(frame);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.shared.settings.lock().close_to_tray {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close(ctx, frame);
            return;
        }
        let focused = ctx.input(|i| i.focused);
        if focused && !self.focused {
            self.banner_since = Instant::now();
            self.shared.look();
        }
        self.focused = focused;
        self.images.collect(ctx);
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
            self.wallpaper(ui);
            self.title_bar(ui, frame);
            let mut content = ui.new_child(UiBuilder::new().max_rect(ui.max_rect()));
            if self.settings_open {
                content.disable();
            }
            let card = self.action(&content);
            self.news(&content);
            self.links(&mut content, card);
            if self.settings_open {
                self.settings(ui);
            }
        });
        window_edges(ctx);
    }

    fn closing(&mut self) -> Closing {
        if !self.shared.settings.lock().close_to_tray {
            return Closing::Close;
        }
        self.left();
        crate::tray::went_away();
        Closing::Hide
    }

    fn can_be_remade(&self) -> bool {
        !self.settings_open
    }
}

fn news_rect(area: Rect, banners: usize, entries: usize) -> (Rect, f32) {
    let list_y = match banners { 0 => 0.0, 1 => BANNER_H, _ => BANNER_H + 36.0 };
    let height = list_y + 56.0 + 32.0 * entries.clamp(1, 4) as f32;
    let bottom = area.left_bottom() + vec2(EDGE, -EDGE);
    (Rect::from_min_size(bottom - vec2(0.0, height), vec2(NEWS_W, height)), list_y)
}

fn action_rect(area: Rect, busy: bool) -> Rect {
    let size = vec2(ACTION_W, if busy { 180.0 } else { 116.0 });
    Rect::from_min_size(area.max - Vec2::splat(EDGE) - size, size)
}

fn status(ui: &Ui, inner: Rect, main: Main, local: &app::Local, released: Option<&Release>, paused: Option<Kind>) {
    let have = local.installed.as_ref().map_or("", |v| v.version_name.as_str());
    let new = released.map_or("", |v| v.version_name.as_str());
    let (state, detail, color) = match main {
        Main::Wait => (tr("正在查询版本…"), String::new(), ACCENT),
        Main::Retry => (tr("暂时无法获取版本信息"), String::new(), WARNING),
        Main::Update => (tr("发现新版本"), format!("{} → {}", have, new), ACCENT),
        Main::Install | Main::Continue => {
            let state = if main == Main::Install { tr("未安装") } else { tr("安装未完成") };
            let size = released.map_or(String::new(), |v| fmt_bytes(v.package_size));
            (state, t!("版本 {}   ·   {}", new, size), MUTED)
        }
        Main::Play | Main::Playing => {
            let version = if have.is_empty() { String::new() } else { t!("版本 {}", have) };
            (if main == Main::Playing { tr("运行中") } else { tr("已安装") }, version, SUCCESS)
        }
    };
    let (state, color) = match paused {
        Some(Kind::Repair) => (tr("修复已暂停"), WARNING),
        Some(Kind::Install | Kind::Parts) => (tr("下载已暂停"), WARNING),
        _ => (state, color),
    };
    let row = inner.with_max_y(inner.top() + 24.0).shrink2(vec2(4.0, 0.0));
    ui.painter().circle_filled(row.left_center() + vec2(4.0, 0.0), 4.0, color);
    let title = ui.painter().text(row.left_center() + vec2(16.0, 0.0), Align2::LEFT_CENTER, state, FontId::proportional(15.0), TEXT);
    let room = row.with_min_x(title.right() + 12.0);
    let width = ui.painter().layout_no_wrap(detail.clone(), FontId::proportional(14.0), MUTED).size().x;
    if line(ui, room.with_min_x((room.right() - width).max(room.left())), &detail, 14.0, MUTED) {
        ui.interact(room, ui.id().with("version"), Sense::hover()).on_hover_text(detail);
    }
}

fn progress(ui: &Ui, inner: Rect, task: &Task, speed: u64) {
    let phase = task.phase();
    let p = &task.progress;
    let (name, detail) = match phase {
        Phase::Preparing if task.kind == Kind::Parts => (tr("准备中"), tr("正在查询官方安装包…").into()),
        Phase::Preparing => (tr("准备中"), tr("正在获取文件清单…").into()),
        Phase::Checking => (tr("正在校验文件"), format!("{} / {}", fmt_bytes(task.checked.load(Relaxed)), fmt_bytes(task.to_check.load(Relaxed)))),
        Phase::Finishing => (tr("即将完成"), tr("正在整理文件…").into()),
        Phase::Downloading => {
            let title = match task.kind {
                Kind::Preload => tr("正在预下载"),
                Kind::Repair => tr("正在修复"),
                Kind::Install => tr("正在下载"),
                Kind::Resources => tr("正在下载游戏内资源"),
                Kind::Parts => tr("正在下载官方组件"),
            };
            (title, format!("{} / {}", fmt_bytes(p.done.load(Relaxed)), fmt_bytes(p.total.load(Relaxed))))
        }
    };
    let width = inner.width();
    let head = at(inner, 0.0, 0.0, width, 24.0);
    label(ui, head, name, 16.0, TEXT);
    let bar = at(inner, 0.0, 32.0, width, 7.0);
    ui.painter().rect_filled(bar, 4, BORDER);
    if let Some(f) = app::fraction(task) {
        let part = format!("{:.1}%", (f * 1000.0).floor() / 10.0);
        ui.painter().text(head.right_center(), Align2::RIGHT_CENTER, part, FontId::proportional(17.0), ACCENT);
        if f > 0.0 {
            ui.painter().rect_filled(bar.with_max_x(bar.left() + width * f), 4, ACCENT);
        }
    }
    line(ui, at(inner, 0.0, 46.0, width, 21.0), &detail, 14.0, TEXT);
    if matches!(phase, Phase::Downloading) {
        let row = at(inner, 0.0, 69.0, width, 21.0);
        let left = p.total.load(Relaxed).saturating_sub(p.done.load(Relaxed));
        if p.stuck.load(Relaxed) {
            label(ui, row, tr("网络不通，正在重试"), 14.0, WARNING);
        } else if let Some(seconds) = left.checked_div(speed) {
            let time = t!("剩余 {}", fmt_duration(seconds));
            let eta = ui.painter().text(row.right_center(), Align2::RIGHT_CENTER, time, FontId::proportional(13.5), MUTED);
            line(ui, row.with_max_x(eta.left() - 8.0), &fmt_speed(speed), 13.5, ACCENT);
        } else {
            label(ui, row, tr("连接中…"), 13.5, MUTED);
        }
    }
}

fn link_rail(area: Rect, action: Rect, count: usize) -> Rect {
    let top = area.top() + BAR + 12.0;
    let height = (count as f32 * 40.0 + 8.0).min(action.top() - top - 12.0);
    Rect::from_min_size(pos2(action.right() - 48.0, top), vec2(48.0, height))
}

fn notice_rect(ui: &Ui, text: &str, action: Rect, rail: Rect) -> Rect {
    let bottom = action.top() - 12.0;
    let height = |w| {
        let h = ui.painter().layout(text.into(), FontId::proportional(14.0), TEXT, w - 72.0).size().y;
        (h + 24.0).clamp(50.0, 120.0)
    };
    // Keep the rail reachable even when the notice needs its own scroll bar.
    let mut rect = action.with_max_y(bottom).with_min_y(bottom - height(action.width()));
    if rect.top() < rail.bottom() + 12.0 {
        rect.set_right(rail.left() - 12.0);
        rect.set_top(bottom - height(rect.width()));
    }
    rect
}

fn notice(ui: &mut Ui, shared: &Shared, action: Rect, rail: Rect) -> f32 {
    let Some((text, failure)) = shared.notice.lock().clone() else { return action.top() - 12.0 };
    let color = if failure { DANGER } else { TEXT };
    let card = notice_rect(ui, &text, action, rail);
    panel(ui, card, 12, CARD, if failure { DANGER } else { BORDER });
    let body = card.shrink2(vec2(16.0, 12.0)).with_max_x(card.right() - 44.0);
    message(ui, body, &text, color);
    let close = at(card, card.width() - 38.0, 7.0, 32.0, 32.0);
    if icon_button(ui, close, Icon::Close, tr("关闭提示")) {
        *shared.notice.lock() = None;
    }
    card.top() - 10.0
}

fn link_name(link: &Media) -> String {
    if let Some(title) = link.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return title.into();
    }
    if let Some(url) = https(&link.link_url).and_then(|s| reqwest::Url::parse(s).ok()) {
        if let Some(host) = url.host_str() {
            return host.strip_prefix("www.").unwrap_or(host).into();
        }
    }
    if https(&link.image).is_some() { tr("扫码查看").into() } else { tr("查看链接").into() }
}

fn group(ui: &Ui, card: Rect, glyph: Icon, title: &str) {
    panel(ui, card, 12, PANEL, Color32::from_white_alpha(18));
    icon(ui, card.min + vec2(25.0, 22.0), glyph, ACCENT);
    label(ui, at(card, 42.0, 10.0, 210.0, 24.0), title, 15.0, ACCENT);
}

fn number(ui: &mut Ui, rect: Rect, value: egui::DragValue<'_>) {
    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
    child.shrink_clip_rect(rect);
    child.spacing_mut().interact_size = rect.size();
    let resp = child.add(value);
    if resp.has_focus() {
        ring(ui, rect, 8);
    }
}

fn downloads(ui: &mut Ui, card: Rect, s: &mut Settings, last_limit: &mut u32) {
    group(ui, card, Icon::Download, tr("下载"));
    let row = at(card, 16.0, 42.0, 372.0, 32.0);
    label(ui, row, tr("连接数"), 14.0, TEXT);
    let slider = at(row, 84.0, 4.0, 212.0, 24.0);
    let mut track = ui.new_child(UiBuilder::new().max_rect(slider));
    track.spacing_mut().slider_width = slider.width();
    track.spacing_mut().interact_size.y = slider.height();
    track.spacing_mut().slider_rail_height = 6.0;
    track.visuals_mut().widgets.inactive.bg_fill = BORDER;
    track.visuals_mut().selection.bg_fill = ACCENT;
    let range = 4..=crate::engine::MOST_CONNECTIONS;
    let resp = track.add(egui::Slider::new(&mut s.connections, range.clone()).show_value(false));
    focus(ui, &resp, 6);
    number(ui, at(row, 308.0, 0.0, 64.0, 32.0), egui::DragValue::new(&mut s.connections).range(range));
    label(ui, at(row, 84.0, 33.0, 282.0, 21.0), tr("默认 64，下次开始下载时生效"), 12.5, MUTED);

    let row = row.translate(vec2(0.0, 58.0));
    label(ui, row, tr("下载限速"), 14.0, TEXT);
    if let Some(n) = choice(ui, at(row, 84.0, 0.0, 150.0, 32.0), &[tr("不限速"), tr("限速")], (s.limit_mb > 0) as usize, true) {
        s.limit_mb = if n == 0 { 0 } else { *last_limit };
    }
    if s.limit_mb > 0 {
        number(ui, at(row, 246.0, 0.0, 72.0, 32.0), egui::DragValue::new(&mut s.limit_mb).range(1..=2000));
        *last_limit = s.limit_mb;
        label(ui, at(row, 326.0, 0.0, 46.0, 32.0), "MB/s", 14.0, TEXT);
    }
    label(ui, at(row, 84.0, 33.0, 282.0, 21.0), tr("调整后立即生效"), 12.5, MUTED);
}

/// How it stands with the launcher's own update: one button for what is
/// next, and one for the page that tells more. Returns whether an update has
/// been begun.
fn own_update(ui: &Ui, area: Rect, shared: &Arc<Shared>) -> bool {
    let state = shared.update.state.lock().clone();
    let mut page = (tr("项目主页"), format!("https://github.com/{}", update::REPO));
    let (text, tone, enabled) = match &state {
        State::Idle => (tr("检查启动器更新").to_string(), Tone::Secondary, true),
        State::Checking => (tr("正在检查…").into(), Tone::Secondary, false),
        State::UpToDate => (tr("启动器已是最新").into(), Tone::Secondary, true),
        State::Failed(Failure { retry: None, .. }) => (tr("检查失败，重试").into(), Tone::Secondary, true),
        State::Failed(Failure { retry: Some(_), .. }) => (tr("更新失败，重试").into(), Tone::Danger, shared.can_restart()),
        State::Downloading(_, fraction) => (t!("正在更新 {}%", (fraction * 100.0) as u32), Tone::Secondary, false),
        State::Available(release) => (t!("更新到 {}", release.version), Tone::Primary, shared.can_restart()),
    };
    if let State::Available(release) | State::Downloading(release, _) | State::Failed(Failure { retry: Some(release), .. }) = &state {
        page = (tr("更新内容"), release.page.clone());
    }
    let resp = button(ui, at(area, 0.0, 0.0, 148.0, 34.0), &text, tone, enabled);
    let clicked = resp.clicked();
    match &state {
        State::Available(_) if !enabled => drop(resp.on_disabled_hover_text(tr("退出游戏后才能更新启动器"))),
        State::Available(_) => drop(resp.on_hover_text(tr("更新后启动器会重新打开，正在进行的下载会自动继续"))),
        State::Failed(failure) => drop(resp.on_hover_text(failure.said())),
        _ => {}
    }
    let install = clicked && matches!(state, State::Available(_) | State::Failed(Failure { retry: Some(_), .. }));
    if install {
        shared.install_update();
    } else if clicked {
        shared.check_update(true);
    }
    if button(ui, at(area, 156.0, 0.0, 74.0, 34.0), page.0, Tone::Secondary, true).clicked() {
        open_link(Some(&page.1).filter(|p| p.starts_with("https://")).map(String::as_str));
    }
    install
}

/// A few choices side by side; returns the one that was clicked.
fn choice(ui: &Ui, area: Rect, texts: &[&str], chosen: usize, enabled: bool) -> Option<usize> {
    ui.painter().rect_filled(area, 8, FIELD);
    let width = (area.width() - 4.0) / texts.len() as f32;
    let mut clicked = None;
    for (n, text) in texts.iter().enumerate() {
        let rect = at(area, 3.0 + width * n as f32, 3.0, width - 2.0, area.height() - 6.0);
        let resp = target(ui, rect, (area.min.x as i32, area.min.y as i32, n), enabled);
        if resp.clicked() && n != chosen {
            clicked = Some(n);
        }
        if n == chosen {
            ui.painter().rect_filled(rect, 6, Color32::from_rgb(40, 82, 121));
        }
        highlight(ui, &resp, 6);
        let color = if n == chosen && enabled { TEXT } else { MUTED };
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(14.0), color);
    }
    clicked
}

/// The part of a picture that covers `area` without being stretched.
fn covering(picture: Vec2, area: Vec2) -> Rect {
    let (p, a) = (picture.x / picture.y.max(1.0), area.x / area.y.max(1.0));
    let part = if p > a { vec2(a / p, 1.0) } else { vec2(1.0, p / a) };
    Rect::from_center_size(pos2(0.5, 0.5), part)
}

#[derive(Clone, Copy, PartialEq)]
enum Icon { Gear, Minimize, Close, Left, Right, Open, Folder, Download, Window }

fn icon(ui: &Ui, c: egui::Pos2, glyph: Icon, color: Color32) {
    let painter = ui.painter();
    let stroke = Stroke::new(1.6_f32, color);
    let path = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(points.iter().map(|&(x, y)| c + vec2(x, y)).collect(), stroke));
    };
    match glyph {
        Icon::Gear => {
            const TEETH: usize = 8;
            let step = std::f32::consts::TAU / TEETH as f32;
            let corner = |tooth: usize, (turn, out): (f32, f32)| c + 8.0 * out * Vec2::angled((tooth as f32 + turn) * step);
            let shape = [(-0.30, 0.76), (-0.17, 1.0), (0.17, 1.0), (0.30, 0.76)];
            let outline = (0..TEETH).flat_map(|t| shape.map(|s| corner(t, s))).collect();
            painter.add(egui::Shape::closed_line(outline, stroke));
            painter.circle_stroke(c, 2.7, stroke);
        }
        Icon::Minimize => path(&[(-6.0, 0.0), (6.0, 0.0)]),
        Icon::Close => {
            path(&[(-5.0, -5.0), (5.0, 5.0)]);
            path(&[(-5.0, 5.0), (5.0, -5.0)]);
        }
        Icon::Left => path(&[(3.0, -5.0), (-2.0, 0.0), (3.0, 5.0)]),
        Icon::Right => path(&[(-3.0, -5.0), (2.0, 0.0), (-3.0, 5.0)]),
        Icon::Open => {
            path(&[(-5.0, 5.0), (5.0, -5.0)]);
            path(&[(-3.0, -5.0), (5.0, -5.0), (5.0, 3.0)]);
        }
        Icon::Window => {
            painter.rect_stroke(Rect::from_center_size(c, vec2(16.0, 14.0)), 3, stroke, StrokeKind::Middle);
            path(&[(-8.0, -2.0), (8.0, -2.0)]);
        }
        Icon::Folder => path(&[(-8.0, -6.0), (-2.0, -6.0), (0.0, -4.0), (8.0, -4.0), (8.0, 6.0), (-8.0, 6.0), (-8.0, -6.0)]),
        Icon::Download => {
            path(&[(0.0, -8.0), (0.0, 2.0)]);
            path(&[(-4.0, -2.0), (0.0, 2.0), (4.0, -2.0)]);
            path(&[(-7.0, 3.0), (-7.0, 7.0), (7.0, 7.0), (7.0, 3.0)]);
        }
    }
}

fn icon_button(ui: &Ui, rect: Rect, glyph: Icon, title: &str) -> bool {
    let resp = target(ui, rect, title, true);
    if glyph == Icon::Close && resp.hovered() {
        ui.painter().rect_filled(rect, 8, Color32::from_rgb(179, 53, 73));
    }
    highlight(ui, &resp, 8);
    icon(ui, rect.center(), glyph, TEXT);
    resp.on_hover_text(title).clicked()
}

/// The window has no frame to resize it by, so its edges do that themselves.
fn window_edges(ctx: &egui::Context) {
    use egui::{viewport::ResizeDirection as Dir, CursorIcon as Cursor};
    const NEAR: f32 = 5.0;
    let rect = ctx.screen_rect();
    let Some(at) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    let (w, e) = (at.x < rect.left() + NEAR, at.x > rect.right() - NEAR);
    let (n, s) = (at.y < rect.top() + NEAR, at.y > rect.bottom() - NEAR);
    let (dir, cursor) = match (w, e, n, s) {
        (true, _, true, _) => (Dir::NorthWest, Cursor::ResizeNwSe),
        (_, true, true, _) => (Dir::NorthEast, Cursor::ResizeNeSw),
        (true, _, _, true) => (Dir::SouthWest, Cursor::ResizeNeSw),
        (_, true, _, true) => (Dir::SouthEast, Cursor::ResizeNwSe),
        (true, ..) => (Dir::West, Cursor::ResizeHorizontal),
        (_, true, ..) => (Dir::East, Cursor::ResizeHorizontal),
        (_, _, true, _) => (Dir::North, Cursor::ResizeVertical),
        (_, _, _, true) => (Dir::South, Cursor::ResizeVertical),
        _ => return,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_named_only_from_what_the_service_supplies() {
        let mut link = Media { image: Some("https://example.org/qr".into()), ..Default::default() };
        assert_eq!(link_name(&link), "扫码查看");
        link.link_url = Some("https://www.example.org/path".into());
        assert_eq!(link_name(&link), "example.org");
        link.title = Some(" 游戏社区 ".into());
        assert_eq!(link_name(&link), "游戏社区");
    }

    #[test]
    fn the_small_window_keeps_room_for_long_messages_and_rests_after_input() {
        let ctx = egui::Context::default();
        set_up(&ctx).unwrap();
        let screen = Rect::from_min_size(Default::default(), MIN_SIZE.into());
        let (news, _) = news_rect(screen, 12, 4);
        assert!(news_rect(screen, 12, 1).0.height() < news.height());
        let action = action_rect(screen, true);
        let rail = link_rail(screen, action, 8);
        let mut path = "很长的文件夹名\\".repeat(80);
        let text = format!("无法打开文件\n{}", path);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for pass in 0..8 {
                let mut raw = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().native_pixels_per_point = Some(scale);
                let out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                        let notice = notice_rect(ui, &text, action, rail);
                        let regions = [news, action, rail, notice];
                        for (n, r) in regions.iter().enumerate() {
                            assert!(screen.contains_rect(*r) && r.top() > BAR);
                            assert!(regions[..n].iter().all(|other| !other.intersects(*r)));
                        }
                        message(ui, notice.shrink(12.0), &text, DANGER);
                        let field = action.shrink(14.0).with_max_y(action.top() + 48.0);
                        let resp = input(ui, field, &mut path, "文件夹", true);
                        if pass == 0 {
                            resp.request_focus();
                        }
                        assert!(field.expand(1.0).contains_rect(resp.rect));
                    });
                });
                if pass == 7 {
                    assert_eq!(out.viewport_output[&egui::ViewportId::ROOT].repaint_delay, Duration::MAX);
                }
            }
        }
    }
}
