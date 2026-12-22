//! Go Live: the screen picker (one or several monitors, laid out as Windows has them, and the
//! quality) and the panel of the stream going on.

use egui::{Align2, Color32, CursorIcon, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::stream::Quality;
use crate::stream::capture::{self, Monitor};
use crate::stream::encoder::{self, Choice};
use crate::theme;
use crate::ui::paint_text;

pub struct Picker {
    pub monitors: Vec<Monitor>,
    pub chosen: Vec<bool>,
    pub quality: Quality,
}

impl Picker {
    pub fn new(quality: Quality) -> Self {
        let monitors = if cfg!(test) { Vec::new() } else { capture::monitors() };
        let chosen = monitors.iter().map(|m| m.primary).collect();
        encoder::detect();
        Self { monitors, chosen, quality }
    }

    /// For screenshots of the picker without touching the real monitors.
    pub fn demo() -> Self {
        let monitor = |n: u32, left: i32, width: u32, height: u32| Monitor {
            id: (0, n),
            device: String::new(),
            name: t!("Screen {number}", number = n + 1),
            primary: n == 0,
            left,
            top: 0,
            width,
            height,
        };
        let monitors = vec![monitor(0, 0, 2560, 1440), monitor(1, 2560, 1920, 1080), monitor(2, -1920, 1920, 1080)];
        encoder::detect();
        Self { chosen: vec![true, true, false], monitors, quality: Quality::P1080Smooth }
    }

    fn picked(&self) -> Vec<Monitor> {
        self.monitors.iter().zip(&self.chosen).filter(|(_, on)| **on).map(|(m, _)| m.clone()).collect()
    }
}

/// The monitors drawn where they sit on the desktop; a click picks or drops one.
fn desktop_map(ui: &mut Ui, picker: &mut Picker) {
    let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), 180.0), Sense::hover());
    ui.painter().rect_filled(area, 8.0, theme::RAIL);
    if picker.monitors.is_empty() {
        ui.painter().text(area.center(), Align2::CENTER_CENTER, t!("No screens found"), FontId::proportional(14.0), theme::MUTED);
        return;
    }
    let left = picker.monitors.iter().map(|m| m.left).min().unwrap_or(0) as f32;
    let top = picker.monitors.iter().map(|m| m.top).min().unwrap_or(0) as f32;
    let right = picker.monitors.iter().map(|m| m.left + m.width as i32).max().unwrap_or(1) as f32;
    let bottom = picker.monitors.iter().map(|m| m.top + m.height as i32).max().unwrap_or(1) as f32;
    let inner = area.shrink(16.0);
    let scale = (inner.width() / (right - left)).min(inner.height() / (bottom - top));
    let offset = inner.center() - vec2((right - left) * scale, (bottom - top) * scale) / 2.0;
    for (i, monitor) in picker.monitors.iter().enumerate() {
        let min = offset + vec2((monitor.left as f32 - left) * scale, (monitor.top as f32 - top) * scale);
        let rect = Rect::from_min_size(min, vec2(monitor.width as f32 * scale, monitor.height as f32 * scale)).shrink(3.0);
        let response = ui
            .interact(rect, egui::Id::unique(("share-monitor", monitor.id)), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(format!("{} · {}×{}", monitor.name, monitor.width, monitor.height));
        if response.clicked() {
            picker.chosen[i] = !picker.chosen[i];
        }
        let on = picker.chosen[i];
        let fill = match (on, response.hovered()) {
            (true, _) => theme::ACCENT.gamma_multiply(0.45),
            (false, true) => theme::HOVER,
            (false, false) => theme::SELECTED,
        };
        let stroke = if on { Stroke::new(2.0, theme::ACCENT) } else { Stroke::new(1.0, theme::FAINT) };
        ui.painter().rect(rect, 6.0, fill, stroke, egui::StrokeKind::Inside);
        let color = if on { theme::BRIGHT } else { theme::MUTED };
        ui.painter().text(rect.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, (i + 1).to_string(), theme::bold(22.0), color);
        let mut detail = format!("{}×{}", monitor.width, monitor.height);
        if monitor.primary {
            detail.push_str(" · ");
            detail.push_str(t!("Primary"));
        }
        paint_text(ui, pos2(rect.center().x - rect.width() / 2.0 + 6.0, rect.center().y + 14.0), &detail, FontId::proportional(11.5), color, rect.width() - 12.0);
        if on {
            let check = pos2(rect.right() - 12.0, rect.top() + 12.0);
            ui.painter().circle_filled(check, 8.0, theme::ACCENT);
            ui.painter().text(check, Align2::CENTER_CENTER, "✓", theme::bold(11.0), Color32::WHITE);
        }
    }
}

/// What the encoder setting means on this computer.
pub fn encoder_summary(choice: Choice) -> String {
    let Some(found) = encoder::detected() else { return t!("{encoder} · looking for encoders…", encoder = choice.label()) };
    match choice {
        Choice::Automatic => match found.iter().find(|a| a.choice != Choice::Software) {
            Some(card) => t!("Automatic · {encoder} ({card})", encoder = card.choice.label(), card = card.name),
            None => t!("Automatic · no graphics card encoder found, the CPU encodes").into(),
        },
        Choice::Software => Choice::Software.label().into(),
        wanted => match found.iter().find(|a| a.choice == wanted) {
            Some(card) => format!("{} ({})", wanted.label(), card.name),
            None => t!("{encoder} · not found on this computer", encoder = wanted.label()),
        },
    }
}

pub fn picker(app: &mut App, ctx: &egui::Context) {
    let Some(picker) = app.share.as_mut() else { return };
    let mut go = false;
    let mut cancel = false;
    let encoder_line = encoder_summary(app.settings.stream_encoder);
    let modal = egui::Modal::new(egui::Id::unique("share-picker")).frame(theme::dialog()).show(ctx, |ui| {
        ui.set_width(540.0);
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        ui.label(RichText::new(t!("Share Your Screen")).font(theme::bold(20.0)).color(theme::BRIGHT));
        ui.label(RichText::new(t!("Pick one or more screens. Several screens are put together in one stream.")).size(13.5).color(theme::MUTED));
        ui.add_space(10.0);
        desktop_map(ui, picker);
        let count = picker.chosen.iter().filter(|on| **on).count();
        ui.add_space(4.0);
        let chosen = match count {
            0 => t!("No screen chosen").to_owned(),
            1 => t!("1 screen").to_owned(),
            2 => t!("2 screens, shown side by side").to_owned(),
            n => t!("{n} screens, shown in {rows} rows", n = n, rows = n.div_ceil((n as f64).sqrt().ceil() as usize)),
        };
        ui.label(RichText::new(chosen).size(12.5).color(theme::MUTED));

        ui.add_space(12.0);
        ui.label(RichText::new(t!("STREAM QUALITY")).font(theme::bold(12.0)).color(theme::MUTED));
        ui.horizontal_wrapped(|ui| {
            for quality in Quality::ALL {
                let on = picker.quality == quality;
                let text = RichText::new(quality.label()).size(13.5).color(if on { Color32::WHITE } else { theme::TEXT });
                let button = egui::Button::new(text).fill(if on { theme::ACCENT } else { theme::SELECTED }).min_size(vec2(0.0, 30.0));
                if ui.add(button).clicked() {
                    picker.quality = quality;
                }
            }
        });
        if picker.quality.needs_nitro() {
            ui.label(RichText::new(t!("Discord gives streams above 720p 30 fps to Nitro accounts.")).size(12.5).color(theme::YELLOW));
        }

        ui.add_space(10.0);
        ui.label(RichText::new(t!("ENCODER")).font(theme::bold(12.0)).color(theme::MUTED));
        ui.label(RichText::new(&encoder_line).size(13.5).color(theme::TEXT));
        ui.label(RichText::new(t!("Change it in Settings.")).size(12.0).color(theme::FAINT));

        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new(t!("Cancel")).color(theme::TEXT)).frame(false).min_size(vec2(80.0, 34.0))).clicked() {
                cancel = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let live = egui::Button::new(RichText::new(t!("Go Live")).color(Color32::WHITE).font(theme::bold(14.0)))
                    .fill(theme::ACCENT)
                    .min_size(vec2(110.0, 34.0));
                if ui.add_enabled(count > 0, live).clicked() {
                    go = true;
                }
            });
        });
    });
    if go {
        let (monitors, quality) = (picker.picked(), picker.quality);
        app.share = None;
        app.go_live(monitors, quality);
    } else if cancel || modal.should_close() {
        app.share = None;
    }
}

/// The stream going on, above the voice panel: what is sent, who watches, and a stop button.
pub fn stream_panel(app: &mut App, ui: &mut Ui) {
    let Some(streaming) = app.streaming.clone() else { return };
    let rect = ui.max_rect();
    ui.painter().hline(rect.x_range().expand(8.0), rect.top(), Stroke::new(1.0, theme::SIDEBAR));
    let stop = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(32.0, 32.0));
    let y = rect.center().y;
    let (label, color) = if streaming.live.is_some() { (t!("LIVE"), theme::RED) } else { ("…", theme::YELLOW) };
    let pill = match app.stream_preview(ui.ctx()) {
        // What goes out, small; bigger on hover, and a click opens the call with it.
        Some(texture) => {
            let thumb = Rect::from_min_size(pos2(rect.left() + 2.0, y - 18.0), vec2(64.0, 36.0));
            // Small, and bigger while the pointer is on it (the hover shows it at 360).
            let width = if ui.rect_contains_pointer(thumb) { 360.0 } else { 64.0 };
            app.want_pictures(ui.ctx(), crate::app::StreamSource::Own, width);
            ui.painter().rect_filled(thumb, 4.0, Color32::BLACK);
            let size = texture.resolution_vec2();
            let scale = (thumb.width() / size.x).min(thumb.height() / size.y);
            let picture = Rect::from_center_size(thumb.center(), size * scale);
            egui::Image::new(egui::load::SizedTexture::from_handle(&texture)).corner_radius(4.0).paint_at(ui, picture);
            let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::bold(8.0), Color32::WHITE);
            let badge = Rect::from_min_size(thumb.min + vec2(2.0, 2.0), galley.size() + vec2(6.0, 2.0));
            ui.painter().rect_filled(badge, 2.0, color);
            ui.painter().galley(badge.center() - galley.size() / 2.0, galley, Color32::WHITE);
            let response = ui
                .interact(thumb, egui::Id::unique("stream-thumbnail"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_ui(|ui| {
                    let big = size * (360.0 / size.x).min(202.0 / size.y);
                    ui.add(egui::Image::new(egui::load::SizedTexture::from_handle(&texture)).fit_to_exact_size(big).corner_radius(6.0));
                });
            if response.clicked() {
                app.open_call_view();
            }
            thumb
        }
        None => {
            let galley = ui.painter().layout_no_wrap(label.to_owned(), theme::bold(11.0), Color32::WHITE);
            let pill = Rect::from_min_size(pos2(rect.left() + 4.0, y - 9.0), vec2(galley.size().x + 12.0, 18.0));
            ui.painter().rect_filled(pill, 9.0, color);
            ui.painter().galley(pill.center() - galley.size() / 2.0, galley, Color32::WHITE);
            pill
        }
    };
    let x = pill.right() + 8.0;
    let width = stop.left() - x - 6.0;
    let (title, detail) = match &streaming.live {
        Some(live) => {
            let screens = if streaming.screens == 1 { t!("Sharing your screen").to_owned() } else { t!("Sharing {screens} screens", screens = streaming.screens) };
            let watching = match streaming.viewers {
                0 => t!("nobody watching yet").to_owned(),
                1 => t!("1 watching").to_owned(),
                n => t!("{n} watching", n = n),
            };
            (screens, format!("{}p{} · {}", live.height, live.fps, watching))
        }
        None => (t!("Starting stream…").to_owned(), t!("Connecting to Discord").to_owned()),
    };
    let title_rect = paint_text(ui, pos2(x, y - 8.0), &title, theme::bold(13.0), theme::BRIGHT, width);
    paint_text(ui, pos2(x, y + 9.0), &detail, FontId::proportional(12.0), theme::MUTED, width);
    if let Some(live) = &streaming.live {
        let tip = if live.hardware {
            t!("{width}×{height} at {fps} fps, encoded by the graphics card ({encoder})", width = live.width, height = live.height, fps = live.fps, encoder = live.encoder)
        } else {
            t!("{width}×{height} at {fps} fps, encoded by the CPU ({encoder})", width = live.width, height = live.height, fps = live.fps, encoder = live.encoder)
        };
        ui.interact(title_rect.union(pill), egui::Id::unique("stream-details"), Sense::hover()).on_hover_text(tip);
    }
    let response = ui.interact(stop, egui::Id::unique("stream-stop"), Sense::click()).on_hover_text(t!("Stop Streaming"));
    if response.hovered() {
        ui.painter().rect_filled(stop, 4.0, theme::SELECTED);
    }
    let color = if response.hovered() { theme::RED } else { theme::MUTED };
    ui.painter().text(stop.center(), Align2::CENTER_CENTER, theme::glyph::SCREEN_STOP, theme::icon(18.0), color);
    if response.clicked() {
        app.stop_stream();
    }
}
