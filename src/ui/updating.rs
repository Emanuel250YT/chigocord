//! The update toast at the bottom right: "Updating Chigocord" with the download's percentage,
//! then the version ready with a restart button. Hidden with its X; the rail's restart button
//! stays.

use egui::{Align2, Color32, Margin, RichText, Sense, vec2};

use crate::app::App;
use crate::theme;
use crate::update::Status;

const WIDTH: f32 = 320.0;

pub fn toast(app: &mut App, ctx: &egui::Context) {
    let Some(status) = app.updater.as_ref().map(|updater| updater.status()) else { return };
    let (title, line, fraction, version) = match &status {
        Status::Downloading { version, done, total } => {
            let fraction = total.map(|total| (*done as f32 / total.max(1) as f32).clamp(0.0, 1.0));
            let line = match fraction {
                Some(fraction) => t!("Downloading {version} · {percent}%", version = version, percent = (fraction * 100.0).round()),
                None => t!("Downloading {version} · {size} MB", version = version, size = format!("{:.1}", *done as f32 / 1_048_576.0)),
            };
            (t!("Updating Chigocord"), line, Some(fraction.unwrap_or(0.0)), version)
        }
        Status::Installing(version) => (t!("Updating Chigocord"), t!("Checking and installing {version}…", version = version), Some(1.0), version),
        Status::Ready(version) => (t!("Update ready"), t!("Chigocord {version} is installed. Restart to use it.", version = version), None, version),
        _ => return,
    };
    // Hiding it lasts for that stage: a download hidden still shows its "ready".
    let stage = format!("{}-{version}", if fraction.is_some() { "downloading" } else { "ready" });
    if app.update_toast_hidden.as_deref() == Some(stage.as_str()) {
        return;
    }
    let mut hide = false;
    let mut restart = false;
    egui::Area::new(egui::Id::unique("update-toast"))
        .anchor(Align2::RIGHT_BOTTOM, vec2(-theme::space::XL, -theme::space::XL))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::MENU)
                .stroke(egui::Stroke::new(1.0, theme::MENU_BORDER))
                .corner_radius(theme::radius::MEDIUM)
                .inner_margin(Margin::same(theme::space::L as i8))
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    ui.set_width(WIDTH);
                    ui.spacing_mut().item_spacing = vec2(theme::space::M, theme::space::XS);
                    ui.horizontal(|ui| {
                        let (icon, color) = if fraction.is_some() { (theme::glyph::DOWNLOAD, theme::ACCENT) } else { (theme::glyph::RETRY, theme::GREEN) };
                        let (badge, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                        ui.painter().circle_filled(badge.center(), 18.0, color.gamma_multiply(0.18));
                        ui.painter().text(badge.center(), Align2::CENTER_CENTER, icon, theme::icon(16.0), color);
                        ui.vertical(|ui| {
                            ui.set_width(WIDTH - 36.0 - theme::space::M - 28.0);
                            ui.label(RichText::new(title).font(theme::bold(14.5)).color(theme::BRIGHT));
                            ui.label(RichText::new(&line).size(13.0).color(theme::MUTED));
                        });
                        let (close, response) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                        let response = response.on_hover_text(t!("Hide"));
                        let tint = if response.hovered() { theme::BRIGHT } else { theme::FAINT };
                        ui.painter().text(close.center(), Align2::CENTER_CENTER, theme::glyph::CLOSE, theme::icon(11.0), tint);
                        hide = response.clicked();
                    });
                    if let Some(fraction) = fraction {
                        ui.add_space(theme::space::M);
                        let (bar, _) = ui.allocate_exact_size(vec2(WIDTH, 4.0), Sense::hover());
                        ui.painter().rect_filled(bar, 2.0, theme::SELECTED);
                        let mut done = bar;
                        done.set_width(bar.width() * fraction);
                        ui.painter().rect_filled(done, 2.0, theme::ACCENT);
                    } else {
                        ui.add_space(theme::space::M);
                        ui.horizontal(|ui| {
                            ui.add_space(36.0 + theme::space::M);
                            let button = egui::Button::new(RichText::new(t!("Restart now")).color(Color32::WHITE)).fill(theme::GREEN).min_size(vec2(108.0, 32.0));
                            restart = ui.add(button).clicked();
                            hide |= ui.add(egui::Button::new(t!("Later")).min_size(vec2(72.0, 32.0))).clicked();
                        });
                    }
                });
        });
    if hide {
        app.update_toast_hidden = Some(stage);
    }
    if restart {
        app.restart_for_update(ctx);
    }
}

/// Shows the toast in the demo: `--demo-update <percent>`, or `ready`.
pub fn demo_status(arg: &str) -> Status {
    let version = "0.3.0".to_owned();
    match arg.parse::<u64>() {
        Ok(percent) => Status::Downloading { version, done: percent.min(100) * 113_246, total: Some(11_324_600) },
        Err(_) => Status::Ready(version),
    }
}
