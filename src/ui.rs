//! Drawing: the login screen, the server rail, the channel sidebar and the chat.

use std::collections::HashMap;

use chrono::{Datelike, Local, TimeZone};
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Frame, Key, KeyboardShortcut, Margin, Modifiers, Pos2, Rect, RichText,
    Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2, pos2, vec2,
};

use crate::app::{App, Auth, Connection, QrState, Viewer};
use crate::discord::model::*;
use crate::folders::{Drag, Entry, Folder, Place, Spot};
use crate::markup::{self, Ref};
use crate::state::{Guild, Store, TreeItem, View};
use crate::theme;

mod call;
pub mod clipboard;
pub mod expressions;
pub mod friends;
pub mod reactions;
pub mod servers;
pub mod zoom;
pub mod leaving;
mod members;
mod menus;
pub mod profile;
pub mod settings;
pub mod share;
pub mod updating;
mod viewer;
pub mod whats_new;

/// The widest and tallest texture. egui's text atlas is as wide as the graphics card allows
/// (16,384 px on most), grows in height as new letters, sizes and emoji are drawn, and starts
/// over only when 80% of that side is full, so with many servers and emoji in their names it
/// could reach hundreds of megabytes. At this side it starts over at about 13 MB.
pub const MAX_TEXTURE_SIDE: usize = 2048;

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
        self.window(ctx);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        raw_input.max_texture_side = Some(raw_input.max_texture_side.map_or(MAX_TEXTURE_SIDE, |side| side.min(MAX_TEXTURE_SIDE)));
        clipboard::filter(&mut self.paste_key_held, &mut self.paste_plain, raw_input);
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.record_first_frame();
        zoom::handle(self, &ui.ctx().clone());
        self.screenshot_tick(&ui.ctx().clone());
        self.finish_bench_if_done(&ui.ctx().clone());
        let has_content = self.store.me.is_some() && self.auth != Auth::LoggedOut;
        if has_content {
            profile::publish(self, &ui.ctx().clone());
            // The settings take the whole window; the chat behind them is not drawn.
            if self.settings_open {
                settings::page(self, ui);
            } else {
                main_view(self, ui);
            }
            let ctx = ui.ctx().clone();
            friends::confirm_dialog(self, &ctx);
            friends::group_picker(self, &ctx);
            servers::join_dialog(self, &ctx);
            call::incoming_call(self, &ctx);
            reactions::apply(self, &ctx);
            reactions::picker(self, &ctx);
            expressions::show(self, &ctx);
            profile::apply(self, &ctx);
            profile::card(self, &ctx);
            profile::full_profile(self, &ctx);
            viewer::show(self, &ctx);
            share::picker(self, &ctx);
            whats_new::show(self, &ctx);
            leaving::show(&ctx);
            updating::toast(self, &ctx);
        } else if self.auth == Auth::LoggedOut {
            login_view(self, ui);
        } else {
            splash(ui);
        }
        notice(self, ui);
        zoom::note(self, &ui.ctx().clone());
        // Links come from other people's messages and embeds: only web links are opened, never
        // `file:`, `search-ms:`, `ms-msdt:` or any other scheme Windows would hand to a program.
        ui.ctx().output_mut(|output| {
            output.commands.retain(|command| match command {
                egui::OutputCommand::OpenUrl(open) => is_web_link(&open.url),
                _ => true,
            });
        });
        if !self.store.typing.is_empty() {
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_snapshot();
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(theme::RAIL).to_array()
    }
}

// ---- Shared helpers ------------------------------------------------------------------------

pub fn fill(color: Color32) -> Frame {
    Frame::new().fill(color)
}

/// Text cut with an ellipsis to fit `max_width`, painted at `pos` (left, vertically centered).
fn paint_text(ui: &Ui, pos: Pos2, text: &str, font: FontId, color: Color32, max_width: f32) -> Rect {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = TextWrapping::truncate_at_width(max_width.max(1.0));
    let galley = ui.painter().layout_job(job);
    let top_left = pos2(pos.x, pos.y - galley.size().y / 2.0);
    let rect = Rect::from_min_size(top_left, galley.size());
    ui.painter().galley(top_left, galley, color);
    rect
}

fn badge(ui: &Ui, center: Pos2, count: u32) {
    let text = if count > 99 { "99+".to_owned() } else { count.to_string() };
    let width = 16.0f32.max(8.0 + 7.0 * text.len() as f32);
    let rect = Rect::from_center_size(center, vec2(width, 16.0));
    ui.painter().rect(rect, 8.0, theme::RED, Stroke::new(3.0, theme::RAIL), egui::StrokeKind::Outside);
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, theme::bold(11.0), Color32::WHITE);
}

/// A picture of a fixed size that is loaded only while on screen: pictures scrolled out of view
/// are not downloaded, decoded, kept on the graphics card or animated.
pub fn sized_picture(ui: &mut Ui, image: egui::Image<'_>, size: Vec2, sense: Sense) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, sense);
    paint_visible(ui, image, rect);
    response
}

/// Paints the picture in `rect` when that is on screen (see `sized_picture`).
pub fn paint_visible(ui: &Ui, image: egui::Image<'_>, rect: Rect) {
    if ui.is_rect_visible(rect) {
        image.paint_at(ui, rect);
    }
}

/// Paints a picture so it covers `rect` (as CSS `object-fit: cover`): scaled to fill it, centered,
/// the overflow cropped. Banners use it, so any picture's shape fills the frame.
pub fn paint_cover(ui: &Ui, uri: &str, rect: Rect, corner: egui::CornerRadius) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let pixels = (rect.size() * ui.pixels_per_point()).round();
    let hint = egui::SizeHint::Size { width: pixels.x.max(1.0) as u32, height: pixels.y.max(1.0) as u32, maintain_aspect_ratio: true };
    if let Ok(egui::load::TexturePoll::Ready { texture }) = ui.ctx().try_load_texture(uri, egui::TextureOptions::default(), hint) {
        let uv = cover_uv(texture.size, rect.size());
        ui.painter().add(egui::epaint::RectShape::filled(rect, corner, Color32::WHITE).with_texture(texture.id, uv));
    }
}

/// The part of a picture of size `picture` that covers a frame of size `frame`, centered.
pub fn cover_uv(picture: Vec2, frame: Vec2) -> Rect {
    if picture.x <= 0.0 || picture.y <= 0.0 || frame.x <= 0.0 || frame.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let (picture_ratio, frame_ratio) = (picture.x / picture.y, frame.x / frame.y);
    if picture_ratio > frame_ratio {
        // Wider than the frame: the sides go.
        let width = frame_ratio / picture_ratio;
        let left = (1.0 - width) / 2.0;
        Rect::from_min_max(pos2(left, 0.0), pos2(left + width, 1.0))
    } else {
        let height = picture_ratio / frame_ratio;
        let top = (1.0 - height) / 2.0;
        Rect::from_min_max(pos2(0.0, top), pos2(1.0, top + height))
    }
}

/// The app mark. Animating keeps the window repainting at the GIF's frame rate, so the rail shows
/// the still first frame and plays it only on hover.
fn logo(ui: &Ui, rect: Rect, radius: f32, animate: bool) {
    let source = if animate {
        logo_source()
    } else {
        egui::ImageSource::Bytes { uri: "bytes://chigocord-icon.png".into(), bytes: crate::ICON_PNG.into() }
    };
    egui::Image::new(source).corner_radius(radius).paint_at(ui, rect);
}

pub fn logo_source() -> egui::ImageSource<'static> {
    egui::ImageSource::Bytes { uri: "bytes://chigocord-logo.gif".into(), bytes: crate::LOGO_GIF.into() }
}

fn time_label(id: Id) -> String {
    let Some(time) = Local.timestamp_millis_opt(id.timestamp_ms() as i64).single() else { return String::new() };
    let today = Local::now().date_naive();
    let day = time.date_naive();
    if day == today {
        format!("Today at {}", time.format("%H:%M"))
    } else if today.pred_opt() == Some(day) {
        format!("Yesterday at {}", time.format("%H:%M"))
    } else {
        time.format("%d/%m/%Y %H:%M").to_string()
    }
}

fn day_of(id: Id) -> Option<chrono::NaiveDate> {
    Local.timestamp_millis_opt(id.timestamp_ms() as i64).single().map(|t| t.date_naive())
}

fn human_size(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.0} KB", b as f64 / (1 << 10) as f64),
        b => format!("{b} B"),
    }
}

fn splash(ui: &mut Ui) {
    egui::CentralPanel::no_frame().frame(fill(theme::RAIL)).show(ui, |ui| {
        let rect = Rect::from_center_size(ui.max_rect().center(), vec2(64.0, 64.0));
        logo(ui, rect, 18.0, true);
    });
}

fn notice(app: &mut App, ui: &mut Ui) {
    let Some((text, until)) = app.notice.clone() else { return };
    if std::time::Instant::now() > until {
        app.notice = None;
        return;
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    egui::Area::new(egui::Id::unique("notice")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -90.0)).show(ui.ctx(), |ui| {
        fill(theme::PANEL).corner_radius(8.0).inner_margin(Margin::symmetric(16, 10)).show(ui, |ui| {
            ui.label(RichText::new(text).color(theme::BRIGHT));
        });
    });
}

// ---- Login ---------------------------------------------------------------------------------

fn qr_texture(ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
    let code = qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let (quiet, scale) = (2, 8);
    let side = (width + 2 * quiet) * scale;
    let mut pixels = vec![Color32::WHITE; side * side];
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == qrcode::Color::Dark {
                for dy in 0..scale {
                    let row = ((y + quiet) * scale + dy) * side;
                    for dx in 0..scale {
                        pixels[row + (x + quiet) * scale + dx] = Color32::BLACK;
                    }
                }
            }
        }
    }
    let image = egui::ColorImage::new([side, side], pixels);
    Some(ctx.load_texture("login-qr", image, egui::TextureOptions::NEAREST))
}

fn login_view(app: &mut App, ui: &mut Ui) {
    egui::CentralPanel::no_frame().frame(fill(theme::RAIL)).show(ui, |ui| {
        let card = Rect::from_center_size(ui.max_rect().center(), vec2(784.0, 404.0));
        ui.scope_builder(UiBuilder::new().max_rect(card), |ui| {
            fill(theme::SIDEBAR).corner_radius(10.0).inner_margin(32.0).show(ui, |ui| {
                ui.set_min_size(card.size() - vec2(64.0, 64.0));
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(430.0);
                        let (tile, _) = ui.allocate_exact_size(vec2(44.0, 44.0), Sense::hover());
                        logo(ui, tile, 12.0, true);
                        ui.add_space(14.0);
                        ui.label(RichText::new("Chigocord").font(theme::bold(26.0)).color(theme::BRIGHT));
                        ui.label(RichText::new("A Discord client written in Rust.").size(16.0).color(theme::MUTED));
                        ui.add_space(22.0);
                        ui.label(
                            RichText::new("Open Discord on your phone, go to Settings > Scan QR Code and point it at the code.")
                                .size(15.0)
                                .color(theme::TEXT),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Your token is kept in Windows Credential Manager and only sent to Discord.")
                                .size(13.0)
                                .color(theme::MUTED),
                        );
                        ui.add_space(18.0);
                        if app.show_token_input {
                            ui.label(RichText::new("TOKEN").font(theme::bold(12.0)).color(theme::MUTED));
                            let response = ui.add(
                                TextEdit::singleline(&mut app.token_input)
                                    .password(true)
                                    .desired_width(400.0)
                                    .margin(Margin::symmetric(10, 8))
                                    .hint_text("Paste a token"),
                            );
                            menus::text_box(&response, &mut app.token_input);
                            let submit = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                            ui.add_space(6.0);
                            let clicked = ui
                                .add_sized(vec2(400.0, 38.0), egui::Button::new(RichText::new("Log in").color(Color32::WHITE)).fill(theme::ACCENT))
                                .clicked();
                            if (submit || clicked) && !app.token_input.trim().is_empty() {
                                app.login_with_token();
                            }
                        } else if ui.link(RichText::new("Log in with a token instead").size(14.0).color(theme::LINK)).clicked() {
                            app.show_token_input = true;
                        }
                    });
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| qr_panel(app, ui));
                });
            });
        });
    });
}

fn qr_panel(app: &mut App, ui: &mut Ui) {
    let side = 200.0;
    let (rect, _) = ui.allocate_exact_size(vec2(side + 16.0, side + 16.0), Sense::hover());
    ui.painter().rect_filled(rect, 8.0, Color32::WHITE);
    let inner = rect.shrink(8.0);
    match app.qr.clone() {
        QrState::Code(url) => {
            if app.qr_texture.as_ref().is_none_or(|(current, _)| *current != url) {
                app.qr_texture = qr_texture(ui.ctx(), &url).map(|t| (url.clone(), t));
            }
            if let Some((_, texture)) = &app.qr_texture {
                ui.painter().image(texture.id(), inner, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                let mark = Rect::from_center_size(inner.center(), vec2(40.0, 40.0));
                ui.painter().rect_filled(mark.expand(4.0), 10.0, Color32::WHITE);
                logo(ui, mark, 9.0, true);
            }
            ui.add_space(14.0);
            ui.label(RichText::new("Log in with QR code").font(theme::bold(18.0)).color(theme::BRIGHT));
            ui.label(RichText::new("Scan it with the Discord mobile app.").size(14.0).color(theme::MUTED));
        }
        QrState::Scanned { username, avatar_url } => {
            ui.painter().rect_filled(rect, 8.0, theme::SIDEBAR);
            let center = rect.center();
            if let Some(url) = avatar_url {
                egui::Image::from_uri(url)
                    .corner_radius(48.0)
                    .paint_at(ui, Rect::from_center_size(center - vec2(0.0, 20.0), vec2(96.0, 96.0)));
            }
            ui.painter().text(center + vec2(0.0, 50.0), Align2::CENTER_CENTER, &username, theme::bold(16.0), theme::BRIGHT);
            ui.add_space(14.0);
            ui.label(RichText::new("Check your phone").font(theme::bold(18.0)).color(theme::BRIGHT));
            ui.label(RichText::new("Approve the login in the Discord app.").size(14.0).color(theme::MUTED));
        }
        QrState::Captcha => {
            ui.painter().rect_filled(rect, 8.0, theme::SIDEBAR);
            ui.put(Rect::from_center_size(inner.center(), vec2(32.0, 32.0)), egui::Spinner::new().size(32.0).color(theme::FAINT));
            ui.add_space(14.0);
            ui.label(RichText::new("Verify you're human").font(theme::bold(18.0)).color(theme::BRIGHT));
            ui.label(RichText::new("Discord wants a captcha. Solve it in the window that opened.").size(14.0).color(theme::MUTED));
        }
        QrState::Starting => {
            ui.put(Rect::from_center_size(inner.center(), vec2(32.0, 32.0)), egui::Spinner::new().size(32.0).color(theme::FAINT));
            ui.add_space(14.0);
            ui.label(RichText::new("Getting a code…").size(14.0).color(theme::MUTED));
        }
        QrState::Failed(error) => {
            ui.painter().rect_filled(rect, 8.0, theme::SIDEBAR);
            ui.painter().text(inner.center(), Align2::CENTER_CENTER, "!", theme::bold(48.0), theme::RED);
            ui.add_space(8.0);
            ui.label(RichText::new(error).size(13.0).color(theme::MUTED));
            if ui.button("Try again").clicked() {
                app.qr = QrState::Starting;
                app.send(crate::session::Command::StartQr);
            }
        }
    }
}

// ---- Main layout ---------------------------------------------------------------------------

fn main_view(app: &mut App, ui: &mut Ui) {
    egui::Panel::left("rail")
        .exact_size(72.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::RAIL))
        .show(ui, |ui| rail(app, ui));
    egui::Panel::left("sidebar")
        .exact_size(240.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::SIDEBAR))
        .show(ui, |ui| sidebar(app, ui));
    egui::CentralPanel::no_frame().frame(fill(theme::CHAT)).show(ui, |ui| chat(app, ui));
}

// ---- Server rail ---------------------------------------------------------------------------

enum RailIcon<'a> {
    Logo,
    Image(String),
    Initials(String),
    /// An open folder: its glyph in the folder color.
    Folder(Color32),
    /// A closed folder: up to four of its servers in a 2×2 grid.
    FolderPreview(Color32, &'a [&'a Guild]),
}

fn rail_button(ui: &mut Ui, icon: RailIcon, selected: bool, unread: bool, mentions: u32, tooltip: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(72.0, 56.0), Sense::click_and_drag());
    let hovered = response.hovered();
    let tile = Rect::from_center_size(rect.center(), vec2(48.0, 48.0));
    let radius = if selected || hovered { 16.0 } else { 24.0 };

    let pill = if selected {
        40.0
    } else if hovered {
        20.0
    } else if unread {
        8.0
    } else {
        0.0
    };
    if pill > 0.0 {
        let bar = Rect::from_min_size(pos2(rect.left(), rect.center().y - pill / 2.0), vec2(4.0, pill));
        ui.painter().rect_filled(bar, CornerRadius { nw: 0, sw: 0, ne: 4, se: 4 }, Color32::WHITE);
    }

    match icon {
        RailIcon::Logo => logo(ui, tile, radius, hovered),
        RailIcon::Image(url) => {
            ui.painter().rect_filled(tile, radius, theme::CHAT);
            egui::Image::from_uri(url).corner_radius(radius).show_loading_spinner(false).paint_at(ui, tile);
        }
        RailIcon::Initials(text) => {
            let color = if selected || hovered { theme::ACCENT } else { theme::CHAT };
            ui.painter().rect_filled(tile, radius, color);
            let size = if text.chars().count() > 2 { 14.0 } else { 17.0 };
            ui.painter().text(tile.center(), Align2::CENTER_CENTER, text, theme::bold(size), theme::BRIGHT);
        }
        RailIcon::Folder(color) => {
            ui.painter().rect_filled(tile, 16.0, if hovered { theme::HOVER } else { theme::RAIL });
            paint_folder_glyph(ui.painter(), Rect::from_center_size(tile.center(), vec2(24.0, 19.0)), color);
        }
        RailIcon::FolderPreview(color, guilds) => {
            ui.painter().rect_filled(tile, 16.0, color.gamma_multiply(if hovered { 0.45 } else { 0.3 }));
            for (i, guild) in guilds.iter().take(4).enumerate() {
                let cell = vec2(if i % 2 == 0 { -9.5 } else { 9.5 }, if i < 2 { -9.5 } else { 9.5 });
                let mini = Rect::from_center_size(tile.center() + cell, vec2(16.0, 16.0));
                match guild.icon_url(32) {
                    Some(url) => {
                        egui::Image::from_uri(url).corner_radius(8.0).show_loading_spinner(false).paint_at(ui, mini);
                    }
                    None => {
                        ui.painter().rect_filled(mini, 8.0, theme::CHAT);
                        let letter: String = guild.initials().chars().take(1).collect();
                        ui.painter().text(mini.center(), Align2::CENTER_CENTER, letter, theme::bold(8.0), theme::BRIGHT);
                    }
                }
            }
        }
    }
    if mentions > 0 {
        badge(ui, tile.right_bottom() - vec2(4.0, 4.0), mentions);
    }
    response.on_hover_text(tooltip)
}

/// A green download mark under the logo once an update is installed, as Discord shows one.
fn update_button(ui: &mut Ui, version: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(72.0, 48.0), Sense::click());
    let response = response.on_hover_text(format!("Chigocord {version} is installed. Restart to use it.")).on_hover_cursor(egui::CursorIcon::PointingHand);
    let circle = Rect::from_center_size(rect.center(), vec2(48.0, 48.0));
    let fill = if response.hovered() { theme::GREEN } else { theme::SIDEBAR };
    ui.painter().rect_filled(circle, if response.hovered() { 16.0 } else { 24.0 }, fill);
    let color = if response.hovered() { Color32::WHITE } else { theme::GREEN };
    ui.painter().text(circle.center(), Align2::CENTER_CENTER, theme::glyph::DOWNLOAD, theme::icon(20.0), color);
    response
}

fn rail(app: &mut App, ui: &mut Ui) {
    let mut actions: Vec<RailAction> = Vec::new();
    egui::ScrollArea::vertical()
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            ui.add_space(8.0);
            let home = matches!(app.view, View::Home { .. });
            if rail_button(ui, RailIcon::Logo, home, false, app.store.dm_mentions(), "Direct Messages").clicked() {
                actions.push(RailAction::Open(None));
            }
            if let Some(version) = app.update_ready() {
                ui.add_space(8.0);
                if update_button(ui, &version).clicked() {
                    actions.push(RailAction::Restart);
                }
            }
            let (line, _) = ui.allocate_exact_size(vec2(72.0, 10.0), Sense::hover());
            ui.painter().rect_filled(Rect::from_center_size(line.center(), vec2(32.0, 2.0)), 1.0, theme::SELECTED);
            let folders: Vec<(u64, String)> = app.folders.folders().map(|f| (f.id, folder_title(f, &app.store))).collect();
            for entry in &app.folders.entries {
                match entry {
                    Entry::Guild(id) => {
                        if let Some(guild) = app.store.guild(*id) {
                            guild_item(ui, &app.store, &app.view, guild, None, &folders, &mut actions);
                        }
                    }
                    Entry::Folder(folder) => folder_item(ui, &app.store, &app.view, folder, &folders, &mut actions),
                }
            }
            if servers::add_button(ui).clicked() {
                actions.push(RailAction::Join);
            }
            ui.add_space(8.0);
        });
    drag_preview(ui, app);
    let mut changed = false;
    for action in actions {
        match action {
            RailAction::Restart => app.restart_for_update(ui.ctx()),
            RailAction::Join => app.join = Some(servers::JoinDialog::default()),
            RailAction::Mute(guild, muted) => app.mute_guild(guild, muted),
            RailAction::Leave(guild, name) => app.confirm = Some(friends::Confirm::LeaveServer { guild, name }),
            RailAction::Open(None) => app.open_home(),
            RailAction::Open(Some(guild)) => app.open_guild(guild),
            RailAction::Toggle(folder) => {
                app.folders.toggle(folder);
                changed = true;
            }
            RailAction::Drop(drag, spot, place) => {
                app.folders.drop(drag, spot, place);
                changed = true;
            }
            RailAction::NewFolder(guild) => {
                if let Some(folder) = app.folders.new_folder(guild) {
                    app.folder_rename = Some((folder, String::new()));
                }
                changed = true;
            }
            RailAction::MoveToFolder(guild, folder) => {
                app.folders.move_to_folder(guild, folder);
                changed = true;
            }
            RailAction::RemoveFromFolder(guild) => {
                app.folders.remove_from_folder(guild);
                changed = true;
            }
            RailAction::Ungroup(folder) => {
                app.folders.ungroup(folder);
                changed = true;
            }
            RailAction::Rename(folder) => {
                let name = app.folders.folder(folder).map(|f| f.name.clone()).unwrap_or_default();
                app.folder_rename = Some((folder, name));
            }
            RailAction::Color(folder, color) => {
                app.folders.set_color(folder, color);
                changed = true;
            }
        }
    }
    if changed {
        app.save_folders();
    }
    rename_folder_dialog(app, ui);
}

enum RailAction {
    Open(Option<Id>),
    Restart,
    Join,
    Mute(Id, bool),
    Leave(Id, String),
    Toggle(u64),
    Drop(Drag, Spot, Place),
    NewFolder(Id),
    MoveToFolder(Id, u64),
    RemoveFromFolder(Id),
    Ungroup(u64),
    Rename(u64),
    Color(u64, u32),
}

fn folder_title(folder: &Folder, store: &Store) -> String {
    if !folder.name.is_empty() {
        return folder.name.clone();
    }
    let names: Vec<&str> = folder.guilds.iter().filter_map(|g| store.guild(*g)).map(|g| g.name.as_str()).take(3).collect();
    if names.is_empty() { "Folder".to_owned() } else { names.join(", ") }
}

fn guild_icon(guild: &Guild) -> RailIcon<'_> {
    match guild.icon_url(96) {
        Some(url) => RailIcon::Image(url),
        None => RailIcon::Initials(guild.initials()),
    }
}

#[allow(clippy::too_many_arguments)]
fn guild_item(
    ui: &mut Ui,
    store: &Store,
    view: &View,
    guild: &Guild,
    in_folder: Option<u64>,
    folders: &[(u64, String)],
    actions: &mut Vec<RailAction>,
) {
    let (unread, mentions) = store.guild_badge(guild);
    let selected = view.guild() == Some(guild.id);
    let response = rail_button(ui, guild_icon(guild), selected, unread, mentions, &guild.name);
    response.dnd_set_drag_payload(Drag::Guild(guild.id));
    if response.clicked() {
        actions.push(RailAction::Open(Some(guild.id)));
    }
    drop_target(ui, &response, Spot::Guild(guild.id), actions);
    response.context_menu(|ui| {
        menus::look(ui);
        if in_folder.is_none() && ui.button("New folder").clicked() {
            actions.push(RailAction::NewFolder(guild.id));
            ui.close();
        }
        let others: Vec<&(u64, String)> = folders.iter().filter(|(id, _)| Some(*id) != in_folder).collect();
        if !others.is_empty() {
            ui.menu_button("Move to folder", |ui| {
                menus::look(ui);
                for (id, name) in others {
                    if ui.button(name).clicked() {
                        actions.push(RailAction::MoveToFolder(guild.id, *id));
                        ui.close();
                    }
                }
            });
        }
        if in_folder.is_some() && ui.button("Remove from folder").clicked() {
            actions.push(RailAction::RemoveFromFolder(guild.id));
            ui.close();
        }
        ui.separator();
        let label = if guild.muted { "Unmute Server" } else { "Mute Server" };
        if ui.button(label).clicked() {
            actions.push(RailAction::Mute(guild.id, !guild.muted));
            ui.close();
        }
        ui.separator();
        if ui.button("Copy Server ID").clicked() {
            ui.ctx().copy_text(guild.id.to_string());
        }
        // The owner can't leave without handing the server over, as in Discord.
        let owner = guild.owner_id.is_some() && guild.owner_id == store.me_id();
        let leave = ui.add_enabled(!owner, egui::Button::new(RichText::new("Leave Server").color(theme::RED)));
        if leave.on_disabled_hover_text("You own this server.").clicked() {
            actions.push(RailAction::Leave(guild.id, guild.name.clone()));
            ui.close();
        }
    });
}

fn folder_item(ui: &mut Ui, store: &Store, view: &View, folder: &Folder, folders: &[(u64, String)], actions: &mut Vec<RailAction>) {
    let guilds: Vec<&Guild> = folder.guilds.iter().filter_map(|g| store.guild(*g)).collect();
    if guilds.is_empty() {
        return;
    }
    let color = theme::role_color(folder.color).unwrap_or(theme::ACCENT);
    let title = folder_title(folder, store);
    let (unread, mentions) = guilds.iter().fold((false, 0), |(u, m), g| {
        let (gu, gm) = store.guild_badge(g);
        (u || gu, m + gm)
    });
    let holds_selected = guilds.iter().any(|g| view.guild() == Some(g.id));

    // The open folder's column background is drawn behind its contents once their size is known.
    let background = ui.painter().add(egui::Shape::Noop);
    let top = ui.cursor().top();
    let icon = if folder.open { RailIcon::Folder(color) } else { RailIcon::FolderPreview(color, &guilds) };
    let response = rail_button(ui, icon, holds_selected && !folder.open, unread && !folder.open, if folder.open { 0 } else { mentions }, &title);
    response.dnd_set_drag_payload(Drag::Folder(folder.id));
    if response.clicked() {
        actions.push(RailAction::Toggle(folder.id));
    }
    drop_target(ui, &response, Spot::Folder(folder.id), actions);
    response.context_menu(|ui| {
        menus::look(ui);
        if ui.button("Rename folder").clicked() {
            actions.push(RailAction::Rename(folder.id));
            ui.close();
        }
        ui.menu_button("Color", |ui| {
            menus::look(ui);
            for (value, name) in crate::folders::COLORS {
                let swatch = RichText::new("⬤ ").color(theme::role_color(value).unwrap_or(theme::ACCENT));
                let mut job = LayoutJob::default();
                swatch.append_to(&mut job, ui.style(), egui::FontSelection::Default, Align::Center);
                RichText::new(name).append_to(&mut job, ui.style(), egui::FontSelection::Default, Align::Center);
                if ui.button(job).clicked() {
                    actions.push(RailAction::Color(folder.id, value));
                    ui.close();
                }
            }
        });
        if ui.button("Remove folder (keep servers)").clicked() {
            actions.push(RailAction::Ungroup(folder.id));
            ui.close();
        }
    });
    if folder.open {
        for guild in &guilds {
            guild_item(ui, store, view, guild, Some(folder.id), folders, actions);
        }
        let column = Rect::from_x_y_ranges(response.rect.center().x - 28.0..=response.rect.center().x + 28.0, top + 2.0..=ui.cursor().top() - 2.0);
        ui.painter().set(background, egui::Shape::rect_filled(column, 16.0, color.gamma_multiply(0.18)));
    }
}

/// Where a drop lands on a rail tile: its top part is "before", the bottom "after", the middle
/// "into" (folders cannot go into anything).
fn drop_target(ui: &Ui, response: &egui::Response, spot: Spot, actions: &mut Vec<RailAction>) {
    let Some(pointer) = ui.ctx().pointer_latest_pos() else { return };
    let place_for = |drag: &Drag| {
        let t = (pointer.y - response.rect.top()) / response.rect.height().max(1.0);
        let can_merge = matches!(drag, Drag::Guild(_));
        if can_merge && (0.3..=0.7).contains(&t) {
            Place::Into
        } else if t < 0.5 {
            Place::Before
        } else {
            Place::After
        }
    };
    if let Some(drag) = response.dnd_hover_payload::<Drag>() {
        let itself = match (*drag, spot) {
            (Drag::Guild(a), Spot::Guild(b)) => a == b,
            (Drag::Folder(a), Spot::Folder(b)) => a == b,
            _ => false,
        };
        if !itself {
            let tile = Rect::from_center_size(response.rect.center(), vec2(48.0, 48.0));
            match place_for(&drag) {
                Place::Into => {
                    ui.painter().rect_stroke(tile.expand(3.0), 18.0, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Outside);
                }
                Place::Before => {
                    ui.painter().hline(tile.x_range(), response.rect.top(), Stroke::new(3.0, theme::ACCENT));
                }
                Place::After => {
                    ui.painter().hline(tile.x_range(), response.rect.bottom(), Stroke::new(3.0, theme::ACCENT));
                }
            }
        }
    }
    if let Some(drag) = response.dnd_release_payload::<Drag>() {
        actions.push(RailAction::Drop(*drag, spot, place_for(&drag)));
    }
}

/// The dragged server or folder follows the pointer.
fn drag_preview(ui: &Ui, app: &App) {
    let Some(drag) = egui::DragAndDrop::payload::<Drag>(ui.ctx()) else { return };
    let Some(pointer) = ui.ctx().pointer_latest_pos() else { return };
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("rail-drag")));
    let tile = Rect::from_center_size(pointer + vec2(10.0, 10.0), vec2(40.0, 40.0));
    match *drag {
        Drag::Guild(id) => {
            let Some(guild) = app.store.guild(id) else { return };
            painter.rect_filled(tile, 14.0, theme::ACCENT.gamma_multiply(0.85));
            match guild.icon_url(96) {
                Some(url) => {
                    egui::Image::from_uri(url).corner_radius(14.0).tint(Color32::from_white_alpha(220)).paint_at(ui, tile);
                }
                None => {
                    painter.text(tile.center(), Align2::CENTER_CENTER, guild.initials(), theme::bold(13.0), theme::BRIGHT);
                }
            }
        }
        Drag::Folder(id) => {
            let color = app.folders.folder(id).and_then(|f| theme::role_color(f.color)).unwrap_or(theme::ACCENT);
            painter.rect_filled(tile, 14.0, color.gamma_multiply(0.85));
            paint_folder_glyph(&painter, tile.shrink(10.0), theme::BRIGHT);
        }
    }
}

fn paint_folder_glyph(painter: &egui::Painter, rect: Rect, color: Color32) {
    let tab = Rect::from_min_size(rect.min, vec2(rect.width() * 0.45, rect.height() * 0.3));
    painter.rect_filled(tab, 2.0, color);
    let body = Rect::from_min_max(pos2(rect.left(), rect.top() + rect.height() * 0.18), rect.max);
    painter.rect_filled(body, 3.0, color);
}

fn rename_folder_dialog(app: &mut App, ui: &Ui) {
    let Some((folder, mut name)) = app.folder_rename.take() else { return };
    let mut done = None;
    let modal = egui::Modal::new(egui::Id::unique("rename-folder")).frame(theme::dialog()).show(ui.ctx(), |ui| {
        ui.set_width(300.0);
        ui.label(RichText::new("Folder name").font(theme::bold(16.0)).color(theme::BRIGHT));
        ui.add_space(8.0);
        let edit = ui.add(egui::TextEdit::singleline(&mut name).hint_text("Name this folder").desired_width(f32::INFINITY));
        edit.request_focus();
        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if ui.button("Save").clicked() || enter {
                done = Some(true);
            }
            if ui.button("Cancel").clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            app.folders.rename(folder, &name);
            app.save_folders();
        }
        Some(false) => {}
        None if modal.should_close() => {}
        None => app.folder_rename = Some((folder, name)),
    }
}

// ---- Channel sidebar ---------------------------------------------------------------------------

fn sidebar(app: &mut App, ui: &mut Ui) {
    egui::Panel::bottom("me")
        .exact_size(56.0)
        .show_separator_line(false)
        .frame(fill(theme::PANEL).inner_margin(Margin::symmetric(8, 0)))
        .show(ui, |ui| user_panel(app, ui));
    if app.call.is_some() {
        egui::Panel::bottom("voice")
            .exact_size(54.0)
            .show_separator_line(false)
            .frame(fill(theme::PANEL).inner_margin(Margin::symmetric(8, 0)))
            .show(ui, |ui| call::voice_panel(app, ui));
    }
    if app.streaming.is_some() {
        egui::Panel::bottom("stream")
            .exact_size(48.0)
            .show_separator_line(false)
            .frame(fill(theme::PANEL).inner_margin(Margin::symmetric(8, 0)))
            .show(ui, |ui| share::stream_panel(app, ui));
    }

    let title = match app.view.guild().and_then(|g| app.store.guild(g)) {
        Some(guild) => guild.name.clone(),
        None => "Direct Messages".to_owned(),
    };
    egui::Panel::top("sidebar-header")
        .exact_size(48.0)
        .show_separator_line(false)
        .frame(fill(theme::SIDEBAR).inner_margin(Margin::symmetric(16, 0)))
        .show(ui, |ui| {
            let rect = ui.max_rect();
            paint_text(ui, pos2(rect.left(), rect.center().y), &title, theme::bold(15.0), theme::BRIGHT, rect.width());
            ui.painter().hline(rect.x_range().expand(16.0), rect.bottom(), Stroke::new(1.0, theme::RAIL));
        });

    egui::CentralPanel::no_frame().show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            ui.add_space(8.0);
            match app.view.guild() {
                Some(guild) => guild_channels(app, ui, guild),
                None => dm_list(app, ui),
            }
            ui.add_space(8.0);
        });
    });
}

fn channel_icon(channel: &Channel) -> &'static str {
    use channel_kind::*;
    match channel.kind {
        VOICE => "🔊",
        STAGE => "📡",
        ANNOUNCEMENT => "📢",
        FORUM | MEDIA => "💬",
        _ => "#",
    }
}

#[allow(clippy::too_many_arguments)]
fn channel_row(ui: &mut Ui, icon: &str, name: &str, selected: bool, unread: bool, mentions: u32, enabled: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let hovered = response.hovered();
    let row = rect.shrink2(vec2(8.0, 0.0));
    if selected {
        ui.painter().rect_filled(row, 4.0, theme::SELECTED);
    } else if hovered && enabled {
        ui.painter().rect_filled(row, 4.0, theme::HOVER);
    }
    if unread && !selected {
        let dot = Rect::from_min_size(pos2(rect.left(), rect.center().y - 4.0), vec2(4.0, 8.0));
        ui.painter().rect_filled(dot, CornerRadius { nw: 0, sw: 0, ne: 4, se: 4 }, Color32::WHITE);
    }
    let color = if selected || unread {
        theme::BRIGHT
    } else if hovered && enabled {
        theme::TEXT
    } else {
        theme::MUTED
    };
    let icon_font = if icon == "#" { theme::bold(19.0) } else { FontId::proportional(15.0) };
    ui.painter().text(pos2(row.left() + 10.0, row.center().y), Align2::LEFT_CENTER, icon, icon_font, theme::FAINT);
    let font = if unread || selected { theme::bold(15.0) } else { FontId::proportional(15.0) };
    let badge_room = if mentions > 0 { 28.0 } else { 0.0 };
    paint_text(ui, pos2(row.left() + 32.0, row.center().y), name, font, color, row.width() - 40.0 - badge_room);
    if mentions > 0 {
        badge(ui, pos2(row.right() - 16.0, row.center().y), mentions);
    }
    response
}

fn guild_channels(app: &mut App, ui: &mut Ui, guild_id: Id) {
    let Some(guild) = app.store.guild(guild_id) else { return };
    let selected = app.view.channel();
    let mut open = None;
    let mut join = None;
    let mut toggle = None;
    let mut mark_read = None;
    let mut mute = None;
    let mut collapsed_category = false;
    let in_call = app.call.as_ref().map(|c| c.channel);
    for item in &guild.tree {
        match item {
            TreeItem::Category(id) => {
                let name = guild.channel(*id).and_then(|c| c.name.clone()).unwrap_or_default().to_uppercase();
                collapsed_category = app.collapsed.contains(id);
                ui.add_space(12.0);
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
                let color = if response.hovered() { theme::TEXT } else { theme::MUTED };
                let arrow = if collapsed_category { "›" } else { "⌄" };
                ui.painter().text(pos2(rect.left() + 8.0, rect.center().y), Align2::LEFT_CENTER, arrow, FontId::proportional(12.0), color);
                paint_text(ui, pos2(rect.left() + 20.0, rect.center().y), &name, theme::bold(12.0), color, rect.width() - 28.0);
                if response.clicked() {
                    toggle = Some(*id);
                }
            }
            TreeItem::Channel(id) => {
                let Some(channel) = guild.channel(*id) else { continue };
                let voice = channel.is_voice();
                let is_selected = selected == Some(*id) || (voice && in_call == Some(*id));
                let unread = !guild.muted && app.store.is_unread(channel);
                let mentions = app.store.mentions(*id);
                let occupied = voice && !app.store.voice_in(*id).is_empty();
                if collapsed_category && !is_selected && !unread && mentions == 0 && !occupied {
                    continue;
                }
                let name = channel.name.as_deref().unwrap_or("unknown");
                let readable = channel.is_text();
                let response = channel_row(ui, channel_icon(channel), name, is_selected, unread, mentions, readable || voice);
                let response = if readable {
                    response
                } else if voice {
                    let tip = if in_call == Some(*id) { "Connected" } else { "Join voice" };
                    response.on_hover_text(tip)
                } else {
                    response.on_hover_text("Forums are not supported yet")
                };
                let muted = app.store.muted_channels.contains(id);
                channel_menu(&response, Some(guild_id), channel, unread, muted, &mut mark_read, &mut mute);
                if response.clicked() && readable {
                    open = Some(*id);
                }
                if response.clicked() && voice {
                    // As in Discord: join it (if not in it already) and show its view.
                    join = Some(*id);
                    open = Some(*id);
                }
                if voice {
                    call::voice_members(app, ui, Some(guild_id), *id);
                }
            }
        }
    }
    if guild.tree.is_empty() {
        ui.add_space(16.0);
        ui.vertical_centered(|ui| ui.label(RichText::new("No channels you can see").color(theme::MUTED)));
    }
    if let Some(id) = toggle
        && !app.collapsed.remove(&id) {
            app.collapsed.insert(id);
        }
    if let Some(channel) = open {
        app.open_channel(channel);
    }
    if let Some(channel) = join {
        app.join_voice(Some(guild_id), channel);
    }
    if let Some(channel) = mark_read {
        app.mark_read(channel);
    }
    if let Some((channel, muted)) = mute {
        app.mute_channel(Some(guild_id), channel, muted);
    }
}

/// Mark As Read, Copy Channel Link and Copy Channel ID.
fn channel_menu(response: &egui::Response, guild: Option<Id>, channel: &Channel, unread: bool, muted: bool, mark_read: &mut Option<Id>, mute: &mut Option<(Id, bool)>) {
    response.context_menu(|ui| {
        menus::look(ui);
        if ui.add_enabled(unread, egui::Button::new("Mark As Read")).clicked() {
            *mark_read = Some(channel.id);
        }
        if channel.is_text() || guild.is_none() {
            let label = match (muted, guild) {
                (true, Some(_)) => "Unmute Channel",
                (false, Some(_)) => "Mute Channel",
                (true, None) => "Unmute Conversation",
                (false, None) => "Mute Conversation",
            };
            if ui.button(label).clicked() {
                *mute = Some((channel.id, !muted));
            }
        }
        ui.separator();
        let place = guild.map(|g| g.to_string()).unwrap_or_else(|| "@me".into());
        if ui.button("Copy Channel Link").clicked() {
            ui.ctx().copy_text(format!("https://discord.com/channels/{place}/{}", channel.id));
        }
        if ui.button("Copy Channel ID").clicked() {
            ui.ctx().copy_text(channel.id.to_string());
        }
    });
}

fn dm_list(app: &mut App, ui: &mut Ui) {
    friends_row(app, ui);
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.add_space(16.0);
        ui.label(RichText::new("DIRECT MESSAGES").font(theme::bold(12.0)).color(theme::MUTED));
    });
    ui.add_space(4.0);
    let selected = app.view.channel();
    let mut open = None;
    let mut mark_read = None;
    let mut mute = None;
    for (index, channel) in app.store.dms.iter().enumerate() {
        let name = app.store.dm_name(channel);
        let is_selected = selected == Some(channel.id);
        let unread = app.store.is_unread(channel);
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
        let row = rect.shrink2(vec2(8.0, 1.0));
        let resting = if index % 2 == 1 { theme::striped(theme::SIDEBAR) } else { theme::SIDEBAR };
        let background = if is_selected { theme::SELECTED } else if response.hovered() { theme::HOVER } else { resting };
        if background != theme::SIDEBAR {
            ui.painter().rect_filled(row, theme::radius::SMALL, background);
        }
        let face = Rect::from_center_size(pos2(row.left() + 24.0, row.center().y), vec2(32.0, 32.0));
        match app.store.dm_icon(channel) {
            Some(url) => egui::Image::from_uri(url).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face),
            None => {
                ui.painter().circle_filled(face.center(), 16.0, theme::ACCENT);
                ui.painter().text(face.center(), Align2::CENTER_CENTER, "#", theme::bold(14.0), Color32::WHITE);
            }
        }
        if let [person] = channel.recipients.as_slice() {
            let status = app.store.status(person.id);
            if status != Status::Offline {
                members::status_mark(ui, face.right_bottom() - vec2(4.0, 4.0), 5.0, status, background);
            }
        }
        let muted = app.store.muted_channels.contains(&channel.id);
        channel_menu(&response, None, channel, unread, muted, &mut mark_read, &mut mute);
        let color = if is_selected || unread || response.hovered() { theme::BRIGHT } else { theme::MUTED };
        let font = if unread { theme::bold(15.0) } else { FontId::proportional(15.0) };
        paint_text(ui, pos2(row.left() + 50.0, row.center().y), &name, font, color, row.width() - 60.0);
        if unread && !is_selected {
            badge(ui, pos2(row.right() - 16.0, row.center().y), app.store.mentions(channel.id).max(1));
        }
        if response.clicked() {
            open = Some(channel.id);
        }
    }
    if let Some(channel) = open {
        app.open_channel(channel);
    }
    if let Some(channel) = mark_read {
        app.mark_read(channel);
    }
    if let Some((channel, muted)) = mute {
        app.mute_channel(None, channel, muted);
    }
}

/// The Friends row above the direct messages, with the friend requests waiting.
fn friends_row(app: &mut App, ui: &mut Ui) {
    ui.add_space(8.0);
    let selected = app.view == (View::Home { dm: None });
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::click());
    let row = rect.shrink2(vec2(8.0, 1.0));
    if selected {
        ui.painter().rect_filled(row, 4.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(row, 4.0, theme::HOVER);
    }
    let color = if selected || response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().text(pos2(row.left() + 24.0, row.center().y), Align2::CENTER_CENTER, theme::glyph::PEOPLE, theme::icon(20.0), color);
    paint_text(ui, pos2(row.left() + 50.0, row.center().y), "Friends", theme::bold(15.0), color, row.width() - 90.0);
    let requests = app.store.relations(&[crate::discord::model::relationship_kind::INCOMING]).len();
    if requests > 0 {
        badge(ui, pos2(row.right() - 16.0, row.center().y), requests as u32);
    }
    if response.clicked() {
        app.view = View::Home { dm: None };
    }
}

fn user_panel(app: &mut App, ui: &mut Ui) {
    let Some(me) = app.store.me.clone() else { return };
    let rect = ui.max_rect();
    let face = Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(32.0, 32.0));
    egui::Image::from_uri(me.avatar_url(64)).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face);
    let (dot_color, status) = match &app.connection {
        Connection::Online => (theme::GREEN, "Online".to_owned()),
        Connection::Connecting => (theme::YELLOW, "Connecting…".to_owned()),
        Connection::Reconnecting(_) => (theme::YELLOW, "Reconnecting…".to_owned()),
        Connection::Failed(_) => (theme::RED, "Disconnected".to_owned()),
        Connection::Offline => (theme::FAINT, "Offline".to_owned()),
    };
    ui.painter().circle(face.right_bottom() - vec2(3.0, 3.0), 5.0, dot_color, Stroke::new(3.0, theme::PANEL));

    let button = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(32.0, 32.0));
    let buttons_left = call::device_buttons(app, ui, button.left() - 2.0, rect.center().y);
    let width = buttons_left - face.right() - 14.0;
    paint_text(ui, pos2(face.right() + 10.0, rect.center().y - 8.0), me.display_name(), theme::bold(14.0), theme::BRIGHT, width);
    paint_text(ui, pos2(face.right() + 10.0, rect.center().y + 9.0), &status, FontId::proportional(12.0), theme::MUTED, width);

    settings::button(app, ui, button);
}

// ---- Chat ------------------------------------------------------------------------------------

fn chat(app: &mut App, ui: &mut Ui) {
    if app.view == (View::Home { dm: None }) {
        friends::page(app, ui);
        return;
    }
    let Some(channel_id) = app.view.channel() else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("Pick a conversation").size(16.0).color(theme::MUTED));
        });
        return;
    };
    let (title, icon, topic) = match app.store.channel(channel_id) {
        Some(c) if c.guild_id.is_none() => (app.store.dm_name(c), "@", None),
        Some(c) => (c.name.clone().unwrap_or_default(), channel_icon(c), c.topic.clone()),
        None => ("unknown".to_owned(), "#", None),
    };
    let is_dm = icon == "@";
    let guild = app.view.guild();
    if app.store.channel(channel_id).is_some_and(Channel::is_voice) {
        egui::Panel::top("chat-header")
            .exact_size(48.0)
            .show_separator_line(false)
            .frame(fill(theme::CHAT).inner_margin(Margin::symmetric(theme::GUTTER as i8, 0)))
            .show(ui, |ui| chat_header(app, ui, icon, &title, None, 0.0));
        egui::CentralPanel::no_frame().show(ui, |ui| call::stage(app, ui, guild, channel_id));
        return;
    }
    let is_group = app.store.dm(channel_id).is_some_and(|c| c.kind == channel_kind::GROUP_DM);
    // Server text channels and groups have people to list; a one-to-one chat doesn't.
    let has_members = (guild.is_some() && app.store.channel(channel_id).is_some_and(Channel::is_text)) || is_group;

    egui::Panel::top("chat-header")
        .exact_size(48.0)
        .show_separator_line(false)
        .frame(fill(theme::CHAT).inner_margin(Margin::symmetric(theme::GUTTER as i8, 0)))
        .show(ui, |ui| {
            let buttons = usize::from(is_dm) + usize::from(has_members) + usize::from(is_group);
            chat_header(app, ui, icon, &title, topic.as_deref(), 40.0 * buttons as f32);
            let rect = ui.max_rect();
            let mut x = rect.right() - 16.0;
            if has_members {
                members::toggle(app, ui, pos2(x, rect.center().y));
                x -= 40.0;
            }
            if is_group {
                friends::add_members_button(app, ui, pos2(x, rect.center().y), channel_id);
                x -= 40.0;
            }
            if is_dm {
                call::call_button(app, ui, pos2(x, rect.center().y), channel_id);
            }
        });
    if is_dm && call::has_call(app, channel_id) {
        egui::Panel::top("call-area")
            .exact_size(190.0)
            .show_separator_line(false)
            .frame(fill(theme::RAIL))
            .show(ui, |ui| call::call_area(app, ui, channel_id));
    }

    if has_members && app.settings.show_members {
        egui::Panel::right("members")
            .exact_size(240.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(fill(theme::SIDEBAR).inner_margin(Margin { left: 0, right: 0, top: 8, bottom: 0 }))
            .show(ui, |ui| members::panel(app, ui, guild, channel_id));
    }

    egui::Panel::bottom("composer")
        .show_separator_line(false)
        .frame(fill(theme::CHAT).inner_margin(Margin { left: theme::GUTTER as i8, right: theme::GUTTER as i8, top: 0, bottom: 2 }))
        .show(ui, |ui| composer(app, ui, channel_id, icon, &title));

    egui::CentralPanel::no_frame().show(ui, |ui| messages(app, ui, channel_id, &title));

    // Files dragged onto the window go with the next message here.
    let dropped: Vec<crate::uploads::OutgoingFile> = ui.input(|i| {
        i.raw.dropped_files.iter().filter_map(|f| crate::uploads::OutgoingFile::from_path(f.path())).collect()
    });
    if !dropped.is_empty() {
        app.attach(channel_id, dropped);
    }
    if ui.input(|i| !i.raw.hovered_files.is_empty()) {
        let area = ui.max_rect();
        let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop-overlay")));
        painter.rect_filled(area, 0.0, Color32::from_black_alpha(150));
        let card = Rect::from_center_size(area.center(), vec2(320.0, 150.0));
        painter.rect_filled(card, 12.0, theme::ACCENT);
        let prefix = if icon == "@" { "@" } else { "#" };
        painter.text(card.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, format!("Upload to {prefix}{title}"), theme::bold(20.0), Color32::WHITE);
        painter.text(card.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER, "Drop the files to attach them", FontId::proportional(14.0), Color32::WHITE);
    }
}

/// `right_room` is kept free at the right edge for buttons.
fn chat_header(app: &App, ui: &mut Ui, icon: &str, title: &str, topic: Option<&str>, right_room: f32) {
    let full = ui.max_rect();
    let rect = Rect::from_min_max(full.min, pos2(full.right() - right_room, full.bottom()));
    let y = rect.center().y;
    ui.painter().text(pos2(rect.left(), y), Align2::LEFT_CENTER, icon, theme::bold(20.0), theme::FAINT);
    let name_rect = paint_text(ui, pos2(rect.left() + 24.0, y), title, theme::bold(16.0), theme::BRIGHT, 300.0);

    if let Some(topic) = topic.filter(|t| !t.is_empty()) {
        let x = name_rect.right() + 12.0;
        ui.painter().vline(x, (y - 10.0)..=(y + 10.0), Stroke::new(1.0, theme::SELECTED));
        let first_line = topic.lines().next().unwrap_or_default();
        paint_text(ui, pos2(x + 12.0, y), first_line, FontId::proportional(14.0), theme::MUTED, rect.right() - x - 24.0);
    }
    ui.painter().hline(full.x_range().expand(theme::GUTTER), full.bottom(), Stroke::new(1.0, theme::RAIL));
    match &app.connection {
        Connection::Reconnecting(reason) => {
            ui.interact(rect, egui::Id::unique("conn"), Sense::hover()).on_hover_text(reason);
        }
        Connection::Failed(reason) => {
            ui.interact(rect, egui::Id::unique("conn"), Sense::hover()).on_hover_text(reason);
        }
        _ => {}
    }
}

/// An `http` or `https` link, the only kind Chigocord opens.
pub fn is_web_link(url: &str) -> bool {
    let url = url.trim_start();
    ["https://", "http://"].iter().any(|scheme| url.get(..scheme.len()).is_some_and(|start| start.eq_ignore_ascii_case(scheme)))
}

/// A dialog, the picture viewer or settings is over the chat: a paste is not for the composer.
fn overlay_open(app: &App) -> bool {
    app.viewer.is_some()
        || app.settings_open
        || app.join.is_some()
        || app.full_profile.is_some()
        || app.confirm.is_some()
        || app.group_picker.is_some()
        || app.emoji_picker.is_some()
        || app.expressions.is_some()
        || app.share.is_some()
        || app.whats_new.is_some()
}

/// What a paste into the message box brought, handled once the box is drawn.
enum Pasted {
    /// Files or a picture, read from the clipboard.
    Media(Vec<crate::uploads::OutgoingFile>),
    /// Text, now in the draft; this was the draft before it.
    Text { before: String },
}

/// Attaches pasted files, or keeps pasted text, replacing the last paste of the other kind when
/// nothing was typed since (see `clipboard::LastPaste`).
fn after_paste(app: &mut App, channel: Id, pasted: Pasted) {
    use crate::ui::clipboard::{LastPaste, files_to_take_back, inserted, take_back_text};
    match pasted {
        Pasted::Media(files) => {
            if files.is_empty() {
                return;
            }
            let draft = app.drafts.entry(channel).or_default();
            take_back_text(draft, app.last_paste.get(&channel));
            let draft = draft.clone();
            let from = app.attachments.get(&channel).map_or(0, Vec::len);
            app.attach(channel, files);
            let to = app.attachments.get(&channel).map_or(0, Vec::len);
            app.last_paste.insert(channel, LastPaste::Files { draft, from, to });
        }
        Pasted::Text { before } => {
            let draft = app.drafts.entry(channel).or_default().clone();
            if draft == before {
                return;
            }
            let attached = app.attachments.get(&channel).map_or(0, Vec::len);
            if let Some(range) = files_to_take_back(&before, attached, app.last_paste.get(&channel))
                && let Some(files) = app.attachments.get_mut(&channel)
            {
                files.drain(range);
            }
            let (start, end) = inserted(&before, &draft);
            app.last_paste.insert(channel, LastPaste::Text { draft, start, end });
        }
    }
}

/// The message box's text field, so a paste can tell it has focus before it is drawn.
pub fn composer_id(channel: Id) -> egui::Id {
    egui::Id::unique(("composer", channel))
}

/// The round "+" at the left of the composer.
fn plus_button(ui: &mut Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let color = if response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().circle_filled(rect.center(), 12.0, color);
    let c = rect.center();
    ui.painter().line_segment([c - vec2(5.5, 0.0), c + vec2(5.5, 0.0)], Stroke::new(2.0, theme::INPUT));
    ui.painter().line_segment([c - vec2(0.0, 5.5), c + vec2(0.0, 5.5)], Stroke::new(2.0, theme::INPUT));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The files waiting to be sent, as cards; returns the one whose × was clicked.
fn attachment_cards(ui: &mut Ui, files: &[crate::uploads::OutgoingFile]) -> Option<usize> {
    let mut remove = None;
    egui::ScrollArea::horizontal().id_salt("attachments").show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            for (i, file) in files.iter().enumerate() {
                let (card, _) = ui.allocate_exact_size(vec2(150.0, 150.0), Sense::hover());
                ui.painter().rect_filled(card, 6.0, theme::SIDEBAR);
                let picture = Rect::from_min_max(card.min + vec2(8.0, 8.0), pos2(card.right() - 8.0, card.bottom() - 34.0));
                match file.preview(i) {
                    Some(source) => {
                        egui::Image::new(source).maintain_aspect_ratio(true).corner_radius(4.0).paint_at(ui, picture);
                    }
                    None => {
                        let page = Rect::from_center_size(picture.center(), vec2(44.0, 56.0));
                        ui.painter().rect_filled(page, 4.0, theme::SELECTED);
                        let ext = file.name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).unwrap_or_default();
                        ui.painter().text(page.center(), Align2::CENTER_CENTER, ext, theme::bold(11.0), theme::MUTED);
                    }
                }
                let label = format!("{} · {}", file.name, human_size(file.size));
                paint_text(ui, pos2(card.left() + 8.0, card.bottom() - 17.0), &label, FontId::proportional(12.5), theme::TEXT, card.width() - 16.0);
                let close = Rect::from_center_size(card.right_top() + vec2(-14.0, 14.0), vec2(22.0, 22.0));
                let response = ui.interact(close, ui.scope_id().with(("remove-file", i)), Sense::click());
                let color = if response.hovered() { theme::RED } else { theme::MUTED };
                ui.painter().text(close.center(), Align2::CENTER_CENTER, "✕", FontId::proportional(14.0), color);
                if response.on_hover_text("Remove").clicked() {
                    remove = Some(i);
                }
            }
        });
    });
    remove
}

fn composer(app: &mut App, ui: &mut Ui, channel: Id, icon: &str, title: &str) {
    let hint = if icon == "@" { format!("Message @{title}") } else { format!("Message #{title}") };
    let mut send = None;
    let mut typed = false;
    let focus = std::mem::take(&mut app.focus_composer);
    let mut pick = false;
    let mut pasted = None;
    let mut remove = None;
    let mut open_tab = None;
    let edit_id = composer_id(channel);
    // Ctrl+V with nothing focused still lands in the composer, as in Discord.
    let loose_paste = !overlay_open(app) && ui.ctx().memory(|memory| memory.focused().is_none());
    let focused = ui.ctx().memory(|memory| memory.has_focus(edit_id));
    // A paste takes the clipboard's files or picture over its text (Ctrl+Shift+V: the text).
    let paste = if focused || loose_paste { ui.input(|i| clipboard::paste(&i.events)) } else { None };
    let mut media = Vec::new();
    if paste.is_some() && !(app.paste_plain && matches!(paste, Some(clipboard::Paste::Text(_)))) {
        media = crate::uploads::OutgoingFile::from_clipboard();
        if !media.is_empty() {
            ui.ctx().input_mut(|i| i.events.retain(|event| !matches!(event, egui::Event::Paste(_))));
        }
    }
    let frame = fill(theme::INPUT).corner_radius(8.0).inner_margin(Margin::symmetric(16, 11)).show(ui, |ui| {
        if let Some(files) = app.attachments.get(&channel).filter(|f| !f.is_empty()) {
            remove = attachment_cards(ui, files);
            ui.add_space(8.0);
            ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top() - 4.0, Stroke::new(1.0, theme::SELECTED));
        }
        ui.horizontal(|ui| {
            if plus_button(ui).on_hover_text("Upload a file").clicked() {
                pick = true;
            }
            ui.add_space(12.0);
            let draft = app.drafts.entry(channel).or_default();
            let before = (paste.is_some() && media.is_empty()).then(|| draft.clone());
            let response = ui.add(
                TextEdit::multiline(draft)
                    .id(edit_id)
                    .hint_text(RichText::new(hint).color(theme::FAINT))
                    .frame(Frame::NONE)
                    .desired_rows(1)
                    .desired_width(ui.available_width() - expressions::BUTTONS_WIDTH)
                    .font(FontId::proportional(15.0))
                    .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
            );
            open_tab = expressions::buttons(ui);
            if menus::text_box(&response, draft) {
                pasted = Some(Pasted::Media(crate::uploads::OutgoingFile::from_clipboard()));
            }
            if focus {
                response.request_focus();
            }
            if response.changed() && !draft.trim().is_empty() {
                typed = true;
            }
            if response.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && !i.modifiers.shift) {
                send = Some(std::mem::take(draft));
                response.request_focus();
            }
            // Ctrl+V: files or a picture are attached; text goes into the box (egui does that
            // while it has focus).
            if !media.is_empty() {
                pasted = Some(Pasted::Media(std::mem::take(&mut media)));
            } else if let (Some(clipboard::Paste::Text(text)), Some(before)) = (&paste, before) {
                if !focused {
                    draft.push_str(text);
                    let mut state = TextEdit::load_state(ui.ctx(), response.id).unwrap_or_default();
                    let end = egui::text::CCursor::new(draft.chars().count());
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
                    state.store(ui.ctx(), response.id);
                    response.request_focus();
                    typed = true;
                }
                pasted = Some(Pasted::Text { before });
            }
        });
    });
    if pick {
        app.send(crate::session::Command::PickFiles(channel));
    }
    if let Some(pasted) = pasted {
        after_paste(app, channel, pasted);
    }
    expressions::follow(app, channel, frame.response.rect);
    if let Some(tab) = open_tab {
        expressions::toggle(app, ui.ctx(), channel, tab, frame.response.rect);
    }
    if let Some(index) = remove
        && let Some(files) = app.attachments.get_mut(&channel)
    {
        files.remove(index);
    }
    if typed {
        app.typing(channel);
    }
    if let Some(content) = send {
        app.send_message(channel, content);
    }
    let typing = app.store.typing_in(channel);
    let line = match typing.as_slice() {
        [] => String::new(),
        [one] => format!("{one} is typing…"),
        [a, b] => format!("{a} and {b} are typing…"),
        _ => "Several people are typing…".to_owned(),
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    if !line.is_empty() {
        paint_text(ui, pos2(rect.left(), rect.center().y), &line, theme::bold(12.5), theme::TEXT, rect.width());
    }
}

enum Action {
    LoadOlder,
    Retry,
}

fn messages(app: &mut App, ui: &mut Ui, channel: Id, title: &str) {
    let mut action = None;
    let guild = app.view.guild();
    let store = &app.store;
    let viewer = &mut app.viewer;
    let log = store.logs.get(&channel);
    egui::ScrollArea::vertical()
        .id_salt(("messages", channel))
        .stick_to_bottom(true)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
            let Some(log) = log else {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| ui.add(egui::Spinner::new().size(24.0).color(theme::FAINT)));
                return;
            };
            if log.reached_start {
                channel_intro(ui, guild.is_some(), title);
            } else if log.loading {
                ui.add_space(16.0);
                ui.vertical_centered(|ui| ui.add(egui::Spinner::new().size(22.0).color(theme::FAINT)));
            } else if !log.messages.is_empty() {
                ui.add_space(12.0);
                ui.vertical_centered(|ui| {
                    if ui.link(RichText::new("Load older messages").size(13.0).color(theme::LINK)).clicked() {
                        action = Some(Action::LoadOlder);
                    }
                });
            }
            if let Some(error) = &log.error {
                ui.add_space(8.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new(error).color(theme::RED));
                    if ui.link("Retry").clicked() {
                        action = Some(Action::Retry);
                    }
                });
            }

            let guild = guild.and_then(|g| store.guild(g));
            let heights_id = egui::Id::unique("message-heights");
            let mut heights = ui.data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<Heights>(heights_id)));
            let width = ui.available_width();
            if heights.channel != channel || heights.width != width {
                heights = Heights { channel, width, rows: HashMap::new() };
            }
            // A screen above and below what shows is drawn, so scrolling finds it ready.
            let clip = ui.clip_rect();
            let near = egui::Rangef::new(clip.top() - clip.height(), clip.bottom() + clip.height());
            let mut previous: Option<&Message> = None;
            for message in log.messages.values() {
                if let Some(day) = day_of(message.id)
                    && previous.and_then(|p| day_of(p.id)) != Some(day) {
                        date_divider(ui, day);
                        previous = None;
                    }
                let grouped = previous.is_some_and(|p| {
                    p.author.id == message.author.id
                        && message.id.timestamp_ms().saturating_sub(p.id.timestamp_ms()) < 7 * 60 * 1000
                        && message.referenced_message.is_none()
                        && is_regular(p)
                        && is_regular(message)
                });
                let top = ui.cursor().top();
                match heights.rows.get(&message.id) {
                    Some(&height) if !near.intersects(egui::Rangef::new(top, top + height)) => ui.add_space(height),
                    _ => {
                        message_view(ui, store, guild, message, grouped, viewer);
                        heights.rows.insert(message.id, ui.cursor().top() - top);
                    }
                }
                previous = Some(message);
            }
            ui.data_mut(|d| d.insert_temp(heights_id, heights));
            for pending in &log.pending {
                let me = store.me.clone().unwrap_or_default();
                let fake = Message { author: me, content: pending.content.clone(), id: Id::now(), ..Default::default() };
                let grouped = previous.is_some_and(|p| Some(p.author.id) == store.me_id());
                let color = if pending.error.is_some() { theme::RED } else { theme::FAINT };
                message_body(ui, store, guild, &fake, grouped, color, viewer);
                if let Some(progress) = pending.progress.as_ref().filter(|_| pending.error.is_none()) {
                    ui.horizontal(|ui| {
                        ui.add_space(TEXT_LEFT);
                        fill(theme::EMBED).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
                            ui.set_width(380.0);
                            ui.label(RichText::new(pending.files.join(", ")).size(13.0).color(theme::TEXT));
                            ui.add(egui::ProgressBar::new(progress.fraction()).desired_height(6.0).fill(theme::ACCENT));
                        });
                    });
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
                if let Some(error) = &pending.error {
                    ui.horizontal(|ui| {
                        ui.add_space(TEXT_LEFT);
                        ui.label(RichText::new(format!("Not sent: {error}")).size(12.0).color(theme::RED));
                    });
                }
            }
            ui.add_space(14.0);
        });
    match action {
        Some(Action::LoadOlder) => app.load_older(channel),
        Some(Action::Retry) => {
            app.store.log(channel).error = None;
            app.store.log(channel).loading = true;
            app.send(crate::session::Command::LoadMessages { channel, before: None });
        }
        None => {}
    }
}

/// The measured height of each message of the open channel: those far from the screen take
/// their space without being laid out every frame.
#[derive(Clone, Default)]
struct Heights {
    channel: Id,
    width: f32,
    rows: HashMap<Id, f32>,
}

fn is_regular(message: &Message) -> bool {
    matches!(message.kind, 0 | 19 | 20)
}

fn channel_intro(ui: &mut Ui, in_guild: bool, title: &str) {
    ui.add_space(24.0);
    ui.horizontal(|ui| {
        ui.add_space(theme::GUTTER);
        ui.vertical(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(68.0, 68.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 34.0, theme::SELECTED);
            let mark = if in_guild { "#" } else { "@" };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, mark, theme::bold(40.0), theme::BRIGHT);
            ui.add_space(8.0);
            let heading = if in_guild { format!("Welcome to #{title}!") } else { title.to_owned() };
            ui.label(RichText::new(heading).font(theme::bold(28.0)).color(theme::BRIGHT));
            let sub = if in_guild {
                format!("This is the start of the #{title} channel.")
            } else {
                format!("This is the beginning of your direct message history with {title}.")
            };
            ui.label(RichText::new(sub).size(15.0).color(theme::MUTED));
        });
    });
    ui.add_space(8.0);
}

fn date_divider(ui: &mut Ui, day: chrono::NaiveDate) {
    ui.add_space(14.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 14.0), Sense::hover());
    let text = format!("{} {}, {}", month(day.month()), day.day(), day.year());
    let galley = ui.painter().layout_no_wrap(text, theme::bold(12.0), theme::MUTED);
    let center = rect.center();
    let half = galley.size().x / 2.0 + 8.0;
    let line = Stroke::new(1.0, theme::SELECTED);
    ui.painter().hline((rect.left() + theme::GUTTER)..=(center.x - half), center.y, line);
    ui.painter().hline((center.x + half)..=(rect.right() - theme::GUTTER), center.y, line);
    ui.painter().galley(center - galley.size() / 2.0, galley, theme::MUTED);
}

fn month(n: u32) -> &'static str {
    [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
    ]
    .get(n.saturating_sub(1) as usize)
    .copied()
    .unwrap_or("")
}

fn resolver<'a>(store: &'a Store, guild: Option<&'a Guild>, message: &'a Message) -> impl Fn(Ref) -> String + 'a {
    move |r| match r {
        Ref::User(id) => message
            .mentions
            .iter()
            .find(|u| u.id == id)
            .map(|u| format!("@{}", u.display_name()))
            .unwrap_or_else(|| "@unknown-user".to_owned()),
        Ref::Role(id) => guild
            .and_then(|g| g.roles.iter().find(|r| r.id == id))
            .map(|r| format!("@{}", r.name))
            .unwrap_or_else(|| "@deleted-role".to_owned()),
        Ref::Channel(id) => store
            .channel(id)
            .and_then(|c| c.name.clone())
            .map(|n| format!("#{n}"))
            .unwrap_or_else(|| "#unknown".to_owned()),
    }
}

/// The color of the author's highest colored role. Live messages carry the author's roles;
/// older ones need the roles asked for with op 8 (`App::ask_members`).
fn author_color(store: &Store, guild: Option<&Guild>, message: &Message) -> Color32 {
    let Some(guild) = guild else { return theme::BRIGHT };
    let color = store.role_color(guild, message.author.id).or_else(|| {
        let roles = &message.member.as_ref()?.roles;
        guild.roles.iter().filter(|r| roles.contains(&r.id) && r.color != 0).max_by_key(|r| r.position).map(|r| r.color)
    });
    color.and_then(theme::role_color).unwrap_or(theme::BRIGHT)
}

/// The author's nickname in the server when there is one, else their display name.
fn author_name<'a>(store: &'a Store, guild: Option<&Guild>, message: &'a Message) -> &'a str {
    message
        .member
        .as_ref()
        .and_then(|m| m.nick.as_deref())
        .or_else(|| guild.and_then(|g| store.member(g.id, message.author.id)).and_then(|m| m.nick.as_deref()))
        .filter(|nick| !nick.is_empty())
        .unwrap_or_else(|| message.author.display_name())
}

/// A click on a message's author (name or picture): left opens their profile, right shows their
/// menu instead of the message's.
fn author_click(ui: &Ui, response: &egui::Response, message: &Message, guild: Option<&Guild>) {
    if response.clicked() {
        let action = profile::Action::Profile { user: message.author.clone(), guild: guild.map(|g| g.id), anchor: response.rect };
        profile::request(ui.ctx(), action);
    }
    if response.secondary_clicked() {
        menus::set_target(ui, message.id, menus::Target::User(Box::new(message.author.clone()), response.rect));
    }
}

/// Where message text starts: the margin, the 40-point picture and the gap after it.
const TEXT_LEFT: f32 = theme::GUTTER + 56.0;

fn message_view(ui: &mut Ui, store: &Store, guild: Option<&Guild>, message: &Message, grouped: bool, viewer: &mut Option<Viewer>) {
    let response = message_body(ui, store, guild, message, grouped, theme::TEXT, viewer);
    if ui.rect_contains_pointer(response.rect) {
        reactions::hover_button(ui, response.rect, message);
    }
    menus::message(&response, message, guild.map(|g| g.id), store.me_id(), viewer);
}

/// A message whose text is only the link of its GIF or picture shows just the picture, as in Discord.
fn only_media_link(message: &Message) -> bool {
    let content = message.content.trim();
    !content.is_empty()
        && !content.contains(char::is_whitespace)
        && message.embeds.iter().any(|e| matches!(e.kind.as_deref(), Some("gifv" | "image")) && e.url.as_deref() == Some(content))
}

/// Returns the message's area, for its menu.
fn message_body(
    ui: &mut Ui,
    store: &Store,
    guild: Option<&Guild>,
    message: &Message,
    grouped: bool,
    text_color: Color32,
    viewer: &mut Option<Viewer>,
) -> egui::Response {
    if !grouped {
        ui.add_space(14.0);
    }
    let top = ui.cursor().min;
    // Painted under the message once its height is known.
    let background = ui.painter().add(egui::Shape::Noop);
    let width = ui.available_width();
    let content_rect = Rect::from_min_size(pos2(top.x + TEXT_LEFT, top.y), vec2((width - TEXT_LEFT - theme::GUTTER).max(100.0), f32::INFINITY));
    let response = ui.scope_builder(UiBuilder::new().max_rect(content_rect), |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        if let Some(reply) = &message.referenced_message {
            reply_line(ui, store, guild, reply);
        }
        if !grouped {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let name = RichText::new(author_name(store, guild, message)).font(theme::bold(15.5)).color(author_color(store, guild, message));
                let response = ui.add(egui::Label::new(name).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                author_click(ui, &response, message, guild);
                if message.author.bot {
                    ui.label(RichText::new(" APP ").font(theme::bold(10.0)).color(Color32::WHITE).background_color(theme::ACCENT));
                }
                ui.label(RichText::new(time_label(message.id)).size(12.0).color(theme::FAINT));
            });
        }
        if let Some(system) = system_text(message) {
            ui.label(RichText::new(system).italics().color(theme::MUTED));
        } else if !message.content.is_empty() && !only_media_link(message) {
            let resolve = resolver(store, guild, message);
            let blocks = markup::parse(&message.content, &resolve);
            if let Some(link) = markup::show(ui, &blocks, text_color) {
                menus::set_target(ui, message.id, menus::Target::Link(link));
            }
            if message.edited_timestamp.is_some() {
                ui.label(RichText::new("(edited)").size(11.0).color(theme::FAINT));
            }
        }
        for attachment in &message.attachments {
            attachment_view(ui, message.id, attachment, viewer);
        }
        for embed in &message.embeds {
            embed_view(ui, store, guild, message, embed, viewer);
        }
        for sticker in &message.sticker_items {
            sticker_view(ui, sticker);
        }
        if !message.reactions.is_empty() {
            reactions::strip(ui, message);
        }
    });
    let body = response.response.rect;
    let row = Rect::from_min_max(pos2(top.x, top.y - if grouped { 1.0 } else { 2.0 }), pos2(top.x + width, body.bottom() + 2.0));
    let hovered = ui.rect_contains_pointer(row);
    if hovered {
        ui.painter().set(background, egui::Shape::rect_filled(row, 0.0, Color32::from_rgb(0x2e, 0x30, 0x35)));
    }
    if !grouped {
        let face = Rect::from_min_size(pos2(top.x + theme::GUTTER, top.y + 2.0 + if message.referenced_message.is_some() { 22.0 } else { 0.0 }), vec2(40.0, 40.0));
        paint_visible(ui, egui::Image::from_uri(message.author.avatar_url(80)).corner_radius(20.0).show_loading_spinner(false), face);
        let response = ui.interact(face, egui::Id::unique(("author-face", message.id)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        author_click(ui, &response, message, guild);
    } else if hovered
        && let Some(time) = Local.timestamp_millis_opt(message.id.timestamp_ms() as i64).single() {
            ui.painter().text(
                pos2(top.x + theme::GUTTER + 20.0, top.y + 10.0),
                Align2::CENTER_CENTER,
                time.format("%H:%M").to_string(),
                FontId::proportional(11.0),
                theme::FAINT,
            );
        }
    // Reserve the height of the scoped content in the parent layout.
    let area = Rect::from_min_max(top, pos2(top.x + width, body.bottom().max(top.y + if grouped { 20.0 } else { 44.0 })));
    ui.allocate_rect(area, Sense::hover())
}

fn system_text(message: &Message) -> Option<String> {
    let who = message.author_name();
    Some(match message.kind {
        0 | 19 | 20 => return None,
        1 => format!("{who} added someone to the group."),
        2 => format!("{who} removed someone from the group."),
        3 => format!("{who} started a call."),
        4 => format!("{who} changed the channel name."),
        5 => format!("{who} changed the channel icon."),
        6 => format!("{who} pinned a message to this channel."),
        7 => format!("{who} joined the server. Say hi!"),
        8 => format!("{who} boosted the server!"),
        9..=11 => format!("{who} boosted the server! The server reached a new level."),
        18 => format!("{who} started a thread: {}", message.content),
        _ => return if message.content.is_empty() { Some("System message".into()) } else { None },
    })
}

fn reply_line(ui: &mut Ui, store: &Store, guild: Option<&Guild>, reply: &Message) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new("↱").size(14.0).color(theme::FAINT));
        let face = egui::Image::from_uri(reply.author.avatar_url(32)).corner_radius(8.0).show_loading_spinner(false);
        sized_picture(ui, face, vec2(16.0, 16.0), Sense::hover());
        let color = if guild.is_some() { author_color(store, guild, reply) } else { theme::MUTED };
        ui.label(RichText::new(format!("@{}", author_name(store, guild, reply))).font(theme::bold(13.0)).color(color));
        let snippet: String = reply.content.lines().next().unwrap_or("Click to see attachment").chars().take(120).collect();
        ui.add(egui::Label::new(RichText::new(snippet).size(13.0).color(theme::MUTED)).truncate());
    });
}

fn fit(width: Option<u32>, height: Option<u32>, max: Vec2) -> Vec2 {
    let (w, h) = (width.unwrap_or(400) as f32, height.unwrap_or(300) as f32);
    let scale = (max.x / w).min(max.y / h).min(1.0);
    vec2((w * scale).max(16.0), (h * scale).max(16.0))
}

fn resized(url: &str, size: Vec2) -> String {
    let joiner = if url.contains('?') { '&' } else { '?' };
    format!("{url}{joiner}width={}&height={}", size.x.round() as u32, size.y.round() as u32)
}

/// A picture in a message: a click opens the viewer, a right-click offers to copy or save it, and
/// on hover a button saves the file given in `save` (its address and name) to Downloads.
fn picture(ui: &mut Ui, message: Id, image: egui::Image<'_>, size: Vec2, open: impl Fn() -> Viewer, viewer: &mut Option<Viewer>, save: Option<(&str, &str)>) {
    let response = sized_picture(ui, image, size, Sense::click());
    if response.secondary_clicked() {
        menus::set_target(ui, message, menus::Target::Picture(open()));
    }
    let running = save.is_some_and(|(url, _)| crate::downloads::state(url).is_some());
    let mut over_button = false;
    if let Some((url, name)) = save
        && (response.hovered() || running || ui.rect_contains_pointer(response.rect))
    {
        let rect = Rect::from_min_size(pos2(response.rect.right() - 40.0, response.rect.top() + 8.0), vec2(32.0, 32.0));
        let button = download_button(ui, rect, url, name, true);
        over_button = button.hovered();
    }
    if !over_button && response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        *viewer = Some(open());
    }
}

/// The file name at the end of an address, without its query; `image` when it has none.
fn file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = path.rsplit('/').next().unwrap_or_default();
    if name.is_empty() { "image".to_owned() } else { name.to_owned() }
}

/// The download button of a file or picture: a download arrow, the progress while it saves, a
/// folder once saved (a click shows it in File Explorer) and a retry arrow if it failed.
/// `floating` draws it on a dark tile, for use over pictures.
fn download_button(ui: &mut Ui, rect: Rect, url: &str, name: &str, floating: bool) -> egui::Response {
    use crate::downloads::State;
    let state = crate::downloads::state(url);
    let tip = match &state {
        None => "Download".to_owned(),
        Some(State::Running { .. }) => "Downloading…".to_owned(),
        Some(State::Done(path)) => format!("Saved as {}. Click to show it in File Explorer.", path.display()),
        Some(State::Failed(error)) => format!("The download failed: {error}. Click to try again."),
    };
    let response = ui
        .interact(rect, egui::Id::unique(("download", url)), Sense::click())
        .on_hover_text(tip)
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = response.hovered();
    let fill = match (floating, hovered) {
        (true, false) => Color32::from_black_alpha(170),
        (true, true) => Color32::from_black_alpha(220),
        (false, true) => theme::SELECTED,
        (false, false) => Color32::TRANSPARENT,
    };
    ui.painter().rect_filled(rect, theme::radius::MEDIUM, fill);
    let color = if hovered || floating { theme::BRIGHT } else { theme::MUTED };
    match &state {
        Some(state @ State::Running { .. }) => match state.fraction() {
            Some(fraction) => {
                let text = format!("{}%", (fraction * 100.0).round() as u32);
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, theme::bold(11.0), color);
            }
            None => {
                ui.put(Rect::from_center_size(rect.center(), vec2(16.0, 16.0)), egui::Spinner::new().size(16.0).color(color));
            }
        },
        Some(State::Done(_)) => {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, theme::glyph::FOLDER, theme::icon(16.0), theme::GREEN);
        }
        Some(State::Failed(_)) => {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, theme::glyph::RETRY, theme::icon(16.0), theme::RED);
        }
        None => {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, theme::glyph::DOWNLOAD, theme::icon(16.0), color);
        }
    }
    if response.clicked() {
        match &state {
            Some(State::Done(path)) => crate::downloads::show_in_folder(path),
            Some(State::Running { .. }) => {}
            None | Some(State::Failed(_)) => crate::downloads::start(url, name),
        }
    }
    response
}

/// A file that is not a picture: its icon, name and size, and the download button; the progress
/// shows under the name while it saves.
fn file_card(ui: &mut Ui, attachment: &Attachment) {
    use crate::downloads::State;
    let state = crate::downloads::state(&attachment.url);
    fill(theme::EMBED).corner_radius(theme::radius::MEDIUM).stroke(Stroke::new(1.0, theme::RAIL)).inner_margin(Margin::same(theme::space::M as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width().min(432.0));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::space::M;
            let (icon, _) = ui.allocate_exact_size(vec2(32.0, 40.0), Sense::hover());
            ui.painter().text(icon.center(), Align2::CENTER_CENTER, theme::glyph::DOCUMENT, theme::icon(28.0), theme::MUTED);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 48.0);
                ui.spacing_mut().item_spacing.y = theme::space::XS;
                // The name it is saved under; a long one is cut before its extension, so the real
                // one always shows.
                let name = crate::downloads::clean_name(&attachment.filename);
                let (stem, extension) = crate::downloads::split_extension(&name);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    let font = theme::bold(14.5);
                    let extension_width = ui.painter().layout_no_wrap(extension.to_owned(), font.clone(), theme::LINK).size().x;
                    ui.scope(|ui| {
                        ui.set_max_width((ui.available_width() - extension_width).max(24.0));
                        ui.add(egui::Label::new(RichText::new(stem).font(font.clone()).color(theme::LINK)).truncate());
                    });
                    ui.label(RichText::new(extension).font(font).color(theme::LINK));
                });
                match &state {
                    Some(state @ State::Running { done, total }) => {
                        let fraction = state.fraction().unwrap_or(0.0);
                        ui.add(egui::ProgressBar::new(fraction).desired_height(4.0).fill(theme::ACCENT).corner_radius(2.0));
                        let of = total.map(|t| format!(" of {}", human_size(t))).unwrap_or_default();
                        ui.label(RichText::new(format!("{}{of}", human_size(*done))).size(12.0).color(theme::FAINT));
                    }
                    Some(State::Done(_)) => {
                        ui.label(RichText::new(format!("{} · Saved to Downloads", human_size(attachment.size))).size(12.0).color(theme::GREEN));
                    }
                    Some(State::Failed(_)) => {
                        ui.label(RichText::new("The download failed").size(12.0).color(theme::RED));
                    }
                    None => {
                        ui.label(RichText::new(human_size(attachment.size)).size(12.0).color(theme::FAINT));
                    }
                }
            });
            let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
            download_button(ui, rect, &attachment.url, &attachment.filename, false);
        });
    });
}

fn attachment_view(ui: &mut Ui, message: Id, attachment: &Attachment, viewer: &mut Option<Viewer>) {
    ui.add_space(4.0);
    if attachment.is_image() {
        let size = fit(attachment.width, attachment.height, vec2(400.0, 300.0));
        let source = attachment.proxy_url.as_deref().unwrap_or(&attachment.url);
        let uri = crate::media::attachment_animation(attachment).unwrap_or_else(|| resized(source, size));
        let save = Some((attachment.url.as_str(), attachment.filename.as_str()));
        let image = egui::Image::from_uri(uri).corner_radius(theme::radius::MEDIUM);
        picture(ui, message, image, size, || viewer::for_attachment(attachment), viewer, save);
    } else {
        file_card(ui, attachment);
    }
}

fn embed_view(ui: &mut Ui, store: &Store, guild: Option<&Guild>, message: &Message, embed: &Embed, viewer: &mut Option<Viewer>) {
    let kind = embed.kind.as_deref().unwrap_or("rich");
    if matches!(kind, "image" | "gifv")
        && let Some(media) = embed.thumbnail.as_ref().or(embed.image.as_ref())
    {
        let size = fit(media.width, media.height, vec2(400.0, 300.0));
        let source = media.proxy_url.as_deref().unwrap_or(&media.url);
        let animation = crate::media::gifv(embed).or_else(|| crate::media::embed_picture(media));
        let uri = animation.clone().unwrap_or_else(|| resized(source, size));
        ui.add_space(4.0);
        let open = || viewer::for_media(media, animation.clone(), embed.url.as_deref());
        // A GIF from a site saves as its video, the file Discord keeps of it.
        let file = embed.video.as_ref().filter(|_| kind == "gifv").unwrap_or(media);
        let file_url = file.proxy_url.as_deref().unwrap_or(&file.url);
        let name = file_name(&file.url);
        let image = egui::Image::from_uri(uri).corner_radius(theme::radius::MEDIUM);
        picture(ui, message.id, image, size, open, viewer, Some((file_url, &name)));
        return;
    }
    let accent = embed.color.and_then(theme::role_color).unwrap_or(theme::FAINT);
    ui.add_space(4.0);
    let response = fill(theme::EMBED)
        .corner_radius(4.0)
        .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 12 })
        .show(ui, |ui| {
            ui.set_max_width(480.0);
            ui.spacing_mut().item_spacing = vec2(0.0, 4.0);
            if let Some(author) = embed.author.as_ref().filter(|a| !a.name.is_empty()) {
                ui.label(RichText::new(&author.name).font(theme::bold(13.0)).color(theme::BRIGHT));
            }
            if let Some(title) = &embed.title {
                match &embed.url {
                    Some(url) => {
                        ui.hyperlink_to(RichText::new(title).font(theme::bold(15.0)).color(theme::LINK), url);
                    }
                    None => {
                        ui.label(RichText::new(title).font(theme::bold(15.0)).color(theme::BRIGHT));
                    }
                }
            }
            let resolve = resolver(store, guild, message);
            if let Some(description) = &embed.description {
                markup::show(ui, &markup::parse(description, &resolve), theme::TEXT);
            }
            for field in &embed.fields {
                ui.label(RichText::new(&field.name).font(theme::bold(13.5)).color(theme::BRIGHT));
                markup::show(ui, &markup::parse(&field.value, &resolve), theme::TEXT);
            }
            if let Some(media) = embed.image.as_ref().or(embed.thumbnail.as_ref()) {
                let size = fit(media.width, media.height, vec2(440.0, 260.0));
                let source = media.proxy_url.as_deref().unwrap_or(&media.url);
                let animation = crate::media::embed_picture(media);
                let uri = animation.clone().unwrap_or_else(|| resized(source, size));
                ui.add_space(4.0);
                let open = || viewer::for_media(media, animation.clone(), None);
                let name = file_name(&media.url);
                let image = egui::Image::from_uri(uri).corner_radius(theme::radius::SMALL);
                picture(ui, message.id, image, size, open, viewer, Some((source, &name)));
            }
            if let Some(footer) = embed.footer.as_ref().filter(|f| !f.name.is_empty()) {
                ui.label(RichText::new(&footer.name).size(12.0).color(theme::MUTED));
            }
        });
    let rect = response.response.rect;
    ui.painter().rect_filled(
        Rect::from_min_size(rect.min, vec2(4.0, rect.height())),
        CornerRadius { nw: 4, sw: 4, ne: 0, se: 0 },
        accent,
    );
}

fn sticker_view(ui: &mut Ui, sticker: &StickerItem) {
    // Lottie stickers (format 3) need a vector renderer; their name stands in.
    let Some(url) = crate::media::sticker(sticker) else {
        ui.label(RichText::new(format!("[sticker: {}]", sticker.name)).color(theme::MUTED));
        return;
    };
    sized_picture(ui, egui::Image::from_uri(url), vec2(160.0, 160.0), Sense::hover()).on_hover_text(&sticker.name);
}


#[cfg(test)]
mod tests {
    use crate::ui::{cover_uv, is_web_link};
    use egui::vec2;

    #[test]
    fn covers_frames_of_any_shape() {
        // Same shape: the whole picture.
        let uv = cover_uv(vec2(680.0, 240.0), vec2(340.0, 120.0));
        assert!((uv.min.x).abs() < 1e-4 && (uv.max.x - 1.0).abs() < 1e-4);
        // A square in a wide frame: the middle band, full width.
        let uv = cover_uv(vec2(500.0, 500.0), vec2(300.0, 100.0));
        assert!((uv.width() - 1.0).abs() < 1e-4);
        assert!((uv.height() - 1.0 / 3.0).abs() < 1e-4 && (uv.center().y - 0.5).abs() < 1e-4);
        // A very wide picture: the middle part, full height.
        let uv = cover_uv(vec2(1200.0, 100.0), vec2(300.0, 100.0));
        assert!((uv.height() - 1.0).abs() < 1e-4 && (uv.width() - 0.25).abs() < 1e-4);
    }

    #[test]
    fn only_web_links_open() {
        assert!(is_web_link("https://discord.com/invite/x"));
        assert!(is_web_link("HTTP://example.com"));
        assert!(!is_web_link("file:///C:/Windows/System32/cmd.exe"));
        assert!(!is_web_link("search-ms:query=x&crumb=location:\\\\host\\share"));
        assert!(!is_web_link("ms-msdt:/id PCWDiagnostic"));
        assert!(!is_web_link("javascript:alert(1)"));
        assert!(!is_web_link("https"));
        assert!(!is_web_link("ñ"));
    }
}
