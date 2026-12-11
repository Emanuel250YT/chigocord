//! The settings window: how the app behaves on Windows, voice devices, screen sharing, GIF
//! search, and logging out.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::app::App;
use crate::audio::{self, Device, DeviceList, FLOOR_DB};
use crate::settings::autostart;
use crate::stream::encoder::{self, Choice};
use crate::theme;
use crate::ui::{paint_text, zoom};
use crate::update::Status;

/// The gear in the user panel.
pub fn button(app: &mut App, ui: &mut Ui, rect: Rect) {
    let response = ui.interact(rect, egui::Id::unique("settings-button"), Sense::click()).on_hover_text("User Settings");
    if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, theme::SELECTED);
    }
    let color = if response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, theme::glyph::SETTINGS, theme::icon(18.0), color);
    if response.clicked() {
        app.settings_open = true;
    }
}

/// Discord's on/off switch.
fn switch(ui: &mut Ui, on: &mut bool, enabled: bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(40.0, 24.0), if enabled { Sense::click() } else { Sense::hover() });
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let t = ui.ctx().animate_bool(response.id, *on);
    let track = if *on { theme::GREEN } else { Color32::from_rgb(0x72, 0x76, 0x7d) };
    let fade = if enabled { 1.0 } else { 0.4 };
    ui.painter().rect_filled(rect, 12.0, track.gamma_multiply(fade));
    let knob = pos2(egui::lerp((rect.left() + 12.0)..=(rect.right() - 12.0), t), rect.center().y);
    ui.painter().circle_filled(knob, 9.0, Color32::WHITE.gamma_multiply(fade));
    response.on_hover_cursor(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default })
}

/// A setting: its name and explanation at the left, the switch at the right.
fn row(ui: &mut Ui, title: &str, help: &str, on: &mut bool, enabled: bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width() - 56.0);
            let color = if enabled { theme::BRIGHT } else { theme::FAINT };
            ui.label(RichText::new(title).size(15.5).color(color));
            ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed = switch(ui, on, enabled).changed();
        });
    });
    ui.add_space(6.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0, theme::SELECTED));
    ui.add_space(14.0);
    changed
}

/// The version, what the updater is doing, and a button to check now or restart into an update.
fn updates(app: &mut App, ui: &mut Ui) {
    let version = concat!("Chigocord ", env!("CARGO_PKG_VERSION"));
    let Some(updater) = app.updater.as_ref() else {
        let note = if app.demo { "Updates are off in the demo." } else { "Updates are off in development builds." };
        ui.label(RichText::new(format!("{version}. {note}")).size(13.0).color(theme::MUTED));
        return;
    };
    let status = updater.status();
    let mut restart = false;
    let mut check = false;
    let text = match &status {
        Status::Idle => format!("{version}."),
        Status::Checking => format!("{version}. Checking for updates…"),
        Status::UpToDate => format!("{version} is the latest version."),
        Status::Downloading(next) => format!("{version}. Downloading {next}…"),
        Status::Ready(next) => format!("Chigocord {next} is installed. Restart to use it."),
        Status::Failed(_) => format!("{version}. The last check for updates failed; details are in debug.log."),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(text).size(13.0).color(theme::MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match status {
            Status::Ready(_) => {
                let button = egui::Button::new(RichText::new("Restart").color(Color32::WHITE)).fill(theme::GREEN).min_size(vec2(90.0, 28.0));
                restart = ui.add(button).clicked();
            }
            Status::Checking | Status::Downloading(_) => {}
            _ => {
                check = ui.add(egui::Button::new("Check for updates").min_size(vec2(0.0, 28.0))).clicked();
            }
        });
    });
    ui.add_space(10.0);
    if check {
        updater.check_now();
    }
    if restart {
        app.restart_for_update(ui.ctx());
    }
}

/// The zoom level, with buttons a step down and up.
fn zoom_row(ui: &mut Ui, level: &mut f32) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width() - 150.0);
            ui.label(RichText::new("Zoom level").size(15.5).color(theme::BRIGHT));
            let help = "Ctrl+Plus and Ctrl+Minus or Ctrl+mouse wheel change it anywhere; Ctrl+0 goes back to 100%.";
            ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let last = zoom::LEVELS[zoom::LEVELS.len() - 1];
            if ui.add_enabled(*level < last, egui::Button::new(RichText::new("+").size(16.0)).min_size(vec2(30.0, 28.0))).on_hover_text("Zoom in").clicked() {
                *level = zoom::step(*level, 1);
            }
            let (rect, _) = ui.allocate_exact_size(vec2(52.0, 28.0), Sense::hover());
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("{}%", (*level * 100.0).round()), theme::bold(14.0), theme::BRIGHT);
            if ui.add_enabled(*level > zoom::LEVELS[0], egui::Button::new(RichText::new("−").size(16.0)).min_size(vec2(30.0, 28.0))).on_hover_text("Zoom out").clicked() {
                *level = zoom::step(*level, -1);
            }
        });
    });
    ui.add_space(6.0);
    let y = ui.cursor().top();
    ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0, theme::SELECTED));
    ui.add_space(14.0);
}

/// A board being added in the GIF search settings.
#[derive(Clone, Default)]
struct NewBoard {
    name: String,
    base: String,
    engine: Option<crate::gifs::Engine>,
    adult: bool,
    key: crate::gifs::ProviderKey,
    problem: Option<String>,
}

/// API keys for the GIF sites that ask for one, and image boards someone adds.
fn gif_search(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings) {
    use crate::gifs::{Engine, Provider};
    let help = "KLIPY (what Discord's own GIF picker searches) and most boards need nothing. Adult sites are only searched in \
                age-restricted channels and direct messages. Keys stay in the Windows Credential Manager.";
    ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
    ui.add_space(10.0);
    let keyed = [
        ("Giphy", "A free key from developers.giphy.com."),
        ("Rule34.xxx", "The API key and user id on the Options page of your rule34.xxx account."),
        ("Gelbooru", "The API key and user id on the Options page of your Gelbooru account."),
    ];
    for (name, help) in keyed {
        key_fields(app, ui, name, help, name != "Giphy");
    }

    ui.label(RichText::new("Other image boards").size(15.5).color(theme::BRIGHT));
    let help = "Any site running Gelbooru, Danbooru, e621 or Moebooru software, searched by tags for animated posts.";
    ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
    ui.add_space(6.0);
    let mut remove = None;
    for (index, board) in settings.gif_providers.iter().enumerate() {
        ui.horizontal(|ui| {
            let adult = if board.adult { " · adult" } else { "" };
            ui.label(RichText::new(&board.name).size(14.0).color(theme::TEXT));
            ui.label(RichText::new(format!("{} · {}{adult}", board.base, board.engine.label())).size(12.5).color(theme::MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Remove").size(13.0)).min_size(vec2(70.0, 24.0))).clicked() {
                    remove = Some(index);
                }
            });
        });
    }
    if let Some(index) = remove {
        let board = settings.gif_providers.remove(index);
        app.gif_keys.remove(&board.name);
        if !app.demo {
            crate::secrets::save_provider_key(&board.name, &crate::gifs::ProviderKey::default());
        }
    }
    let form_id = egui::Id::unique("new-gif-board");
    let mut form = ui.data_mut(|data| data.get_temp::<NewBoard>(form_id)).unwrap_or_default();
    let mut add = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add(egui::TextEdit::singleline(&mut form.name).hint_text("Name").desired_width(110.0));
        ui.add(egui::TextEdit::singleline(&mut form.base).hint_text("https://address").desired_width(170.0));
        let chosen = form.engine.map_or("Software", |e| e.label());
        egui::ComboBox::from_id_salt("new-gif-board-engine").width(ui.available_width() - 4.0).selected_text(chosen).truncate().show_ui(ui, |ui| {
            for engine in Engine::BOARDS {
                ui.selectable_value(&mut form.engine, Some(engine), engine.label());
            }
        });
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add(egui::TextEdit::singleline(&mut form.key.key).hint_text("API key (if it asks)").password(true).desired_width(150.0));
        ui.add(egui::TextEdit::singleline(&mut form.key.user).hint_text("User id or login").desired_width(130.0));
        ui.checkbox(&mut form.adult, "Adult site");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            add = ui.add(egui::Button::new(RichText::new("Add").color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(60.0, 26.0))).clicked();
        });
    });
    if add {
        let all = crate::gifs::all(&settings.gif_providers);
        let name = form.name.trim().to_owned();
        let base = form.base.trim().trim_end_matches('/').to_owned();
        let valid_base = reqwest::Url::parse(&base).is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some());
        form.problem = if name.is_empty() {
            Some("Give it a name.".into())
        } else if all.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
            Some("There is a site with that name already.".into())
        } else if !valid_base {
            Some("The address has to start with https://.".into())
        } else if form.engine.is_none() {
            Some("Pick the software the site runs.".into())
        } else {
            None
        };
        if form.problem.is_none()
            && let Some(engine) = form.engine
        {
            if !form.key.is_empty() {
                if !app.demo {
                    crate::secrets::save_provider_key(&name, &form.key);
                }
                app.gif_keys.insert(name.clone(), form.key.clone());
            }
            settings.gif_providers.push(Provider { name, engine, base, adult: form.adult, needs_key: false });
            form = NewBoard::default();
        }
    }
    if let Some(problem) = &form.problem {
        ui.label(RichText::new(problem).size(13.0).color(theme::RED));
    }
    ui.data_mut(|data| data.insert_temp(form_id, form));
    ui.add_space(10.0);
}

/// A site's API key (and user id) fields, saved as they are typed.
fn key_fields(app: &mut App, ui: &mut Ui, name: &str, help: &str, with_user: bool) {
    ui.label(RichText::new(name).size(15.5).color(theme::BRIGHT));
    ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
    ui.add_space(4.0);
    let key = app.gif_keys.entry(name.to_owned()).or_default();
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let width = if with_user { 280.0 } else { ui.available_width() };
        changed |= ui.add(egui::TextEdit::singleline(&mut key.key).hint_text("API key").password(true).desired_width(width)).changed();
        if with_user {
            changed |= ui.add(egui::TextEdit::singleline(&mut key.user).hint_text("User id").desired_width(ui.available_width())).changed();
        }
    });
    if changed && !app.demo {
        let key = key.clone();
        if !crate::secrets::save_provider_key(name, &key) {
            crate::cache::debug_log(&format!("could not save the {name} API key in the Credential Manager"));
        }
    }
    ui.add_space(10.0);
}

fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    paint_text(ui, pos2(rect.left(), rect.center().y), title, theme::bold(12.0), theme::MUTED, rect.width());
    ui.add_space(10.0);
}

/// The H.264 encoder for screen sharing: the graphics card's (when this computer has it) or the CPU.
fn encoder_choice(ui: &mut Ui, choice: &mut Choice) {
    encoder::detect();
    let found = encoder::detected();
    ui.label(RichText::new("Encoder").size(15.5).color(theme::BRIGHT));
    ui.label(
        RichText::new("Graphics card encoders (NVIDIA NVENC, AMD AMF, Intel Quick Sync) stream with almost no CPU. Automatic picks one when there is one.")
            .size(13.0)
            .color(theme::MUTED),
    );
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for option in Choice::ALL {
            let present = match (option, found) {
                (Choice::Automatic | Choice::Software, _) | (_, None) => true,
                (wanted, Some(found)) => found.iter().any(|a| a.choice == wanted),
            };
            let on = *choice == option;
            let color = if on { Color32::WHITE } else if present { theme::TEXT } else { theme::FAINT };
            let button = egui::Button::new(RichText::new(option.label()).size(13.5).color(color))
                .fill(if on { theme::ACCENT } else { theme::SELECTED })
                .min_size(vec2(0.0, 30.0));
            let response = ui.add_enabled(present || on, button);
            let response = if present { response } else { response.on_disabled_hover_text("Not found on this computer") };
            if response.clicked() {
                *choice = option;
            }
        }
    });
    ui.add_space(4.0);
    ui.label(RichText::new(crate::ui::share::encoder_summary(*choice)).size(12.5).color(theme::MUTED));
    ui.add_space(14.0);
}

/// Lists the devices (in the background) and measures the chosen microphone while the settings
/// are open.
fn start_audio(app: &mut App, ctx: &egui::Context, input: &Option<String>) {
    if app.audio_devices.is_none() {
        let slot = Arc::new(Mutex::new(None));
        if app.demo {
            *slot.lock().expect("devices lock") = Some(demo_devices());
        } else {
            let (fill, ctx) = (slot.clone(), ctx.clone());
            std::thread::spawn(move || {
                let list = audio::list_devices();
                if let Ok(mut slot) = fill.lock() {
                    *slot = Some(list);
                }
                ctx.request_repaint();
            });
        }
        app.audio_devices = Some(slot);
    }
    if !app.demo && app.mic_meter.as_ref().is_none_or(|(id, _)| id != input) {
        let ctx = ctx.clone();
        let suppress = app.settings.noise_suppression;
        let meter = audio::Meter::open(input.clone(), suppress, move || ctx.request_repaint_after(Duration::from_millis(30)));
        app.mic_meter = Some((input.clone(), meter));
    }
}

fn demo_devices() -> DeviceList {
    let device = |id: &str, name: &str| Device { id: id.into(), name: name.into() };
    DeviceList {
        inputs: vec![device("mic-1", "Microphone (USB Audio)"), device("mic-2", "Headset Microphone (Wireless)")],
        outputs: vec![device("out-1", "Speakers (Realtek Audio)"), device("out-2", "Headphones (Wireless)")],
        default_input: Some("Microphone (USB Audio)".into()),
        default_output: Some("Speakers (Realtek Audio)".into()),
    }
}

/// A device menu: Windows' default first, then every device.
fn device_choice(ui: &mut Ui, title: &str, salt: &str, devices: Option<&[Device]>, default: Option<&str>, chosen: &mut Option<String>) {
    ui.label(RichText::new(title).size(13.0).color(theme::MUTED));
    ui.add_space(4.0);
    let default_label = match default {
        Some(name) => format!("Default ({name})"),
        None => "Default".to_owned(),
    };
    let selected = match chosen {
        None => default_label.clone(),
        Some(id) => match devices {
            None => "…".to_owned(),
            Some(list) => list
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Not connected (using default)".to_owned()),
        },
    };
    egui::ComboBox::from_id_salt(salt)
        .width(ui.available_width())
        .height(320.0)
        .selected_text(RichText::new(selected).size(14.0).color(theme::TEXT))
        .truncate()
        .show_ui(ui, |ui| {
            ui.selectable_value(chosen, None, default_label);
            for device in devices.unwrap_or_default() {
                ui.selectable_value(chosen, Some(device.id.clone()), &device.name);
            }
        });
}

/// The voice gate: a bar with the microphone's live level, and a marker the person drags. The
/// microphone sends while the level is past the marker.
fn sensitivity(ui: &mut Ui, db: &mut f32, level: Option<f32>, problem: Option<String>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Input Sensitivity").size(15.5).color(theme::BRIGHT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format!("{:.0} dB", *db)).size(13.0).color(theme::MUTED));
        });
    });
    ui.label(
        RichText::new("Your voice is sent while the bar is green, past the marker. Drag the marker so it stays yellow when you are quiet.")
            .size(13.0)
            .color(theme::MUTED),
    );
    ui.add_space(8.0);
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click_and_drag());
    let span = -FLOOR_DB;
    let x_of = |value: f32| rect.left() + ((value - FLOOR_DB) / span).clamp(0.0, 1.0) * rect.width();
    if let Some(pointer) = response.interact_pointer_pos() {
        *db = (FLOOR_DB + (pointer.x - rect.left()) / rect.width() * span).clamp(FLOOR_DB, 0.0).round();
    }
    let painter = ui.painter();
    let bar = Rect::from_min_max(pos2(rect.left(), rect.center().y - 4.0), pos2(rect.right(), rect.center().y + 4.0));
    let marker = x_of(*db);
    painter.rect_filled(Rect::from_min_max(bar.min, pos2(marker, bar.max.y)), 4.0, theme::YELLOW.gamma_multiply(0.25));
    painter.rect_filled(Rect::from_min_max(pos2(marker, bar.min.y), bar.max), 4.0, theme::GREEN.gamma_multiply(0.25));
    if let Some(level) = level {
        let color = if level >= *db { theme::GREEN } else { theme::YELLOW };
        painter.rect_filled(Rect::from_min_max(bar.min, pos2(x_of(level), bar.max.y)), 4.0, color);
    }
    painter.rect_filled(Rect::from_center_size(pos2(marker, rect.center().y), vec2(6.0, 20.0)), 3.0, Color32::WHITE);
    response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if let Some(problem) = problem {
        ui.add_space(4.0);
        ui.label(RichText::new(problem).size(13.0).color(theme::RED));
    }
    ui.add_space(14.0);
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.settings_open {
        return;
    }
    let input = app.settings.input_device.clone();
    start_audio(app, ctx, &input);
    let devices = app.audio_devices.as_ref().and_then(|slot| slot.lock().ok().and_then(|list| list.clone()));
    let (level, problem) = match app.mic_meter.as_mut() {
        Some((_, meter)) => {
            meter.set_suppression(app.settings.noise_suppression);
            (Some(meter.level()), meter.problem())
        }
        None if app.demo => (Some(-28.0), None),
        None => (None, None),
    };
    // Read from the registry when the window opens; it is the truth, not settings.json.
    let autostart_id = egui::Id::unique("autostart-enabled");
    let mut autostart_on = ctx.data_mut(|data| *data.get_temp_mut_or_insert_with(autostart_id, autostart::enabled));
    let mut settings = app.settings.clone();
    let mut done = false;
    let mut log_out = false;
    let has_tray = app.tray.is_some() || app.demo;
    let modal = egui::Modal::new(egui::Id::unique("settings")).show(ctx, |ui| {
        ui.set_width(500.0);
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        ui.label(RichText::new("Settings").font(theme::bold(20.0)).color(theme::BRIGHT));
        ui.add_space(14.0);

        // Taller than small windows: the options scroll, the title and the buttons stay.
        let room = (ctx.content_rect().height() - 170.0).max(200.0);
        egui::ScrollArea::vertical().max_height(room).auto_shrink([false, true]).show(ui, |ui| {
            section(ui, "WINDOWS SETTINGS");
            let tray_help = if has_tray {
                "Closing the window keeps Chigocord running in the notification area. Quit from its icon there."
            } else {
                "The notification-area icon could not be created, so closing the window quits."
            };
            row(ui, "Minimize to tray", tray_help, &mut settings.close_to_tray, has_tray);
            if row(ui, "Open Chigocord when Windows starts", "Signs in and connects as soon as you log in to Windows.", &mut autostart_on, !app.demo) {
                match autostart::set(autostart_on) {
                    Ok(()) => {
                        ctx.data_mut(|data| data.insert_temp(autostart_id, autostart_on));
                    }
                    Err(error) => {
                        crate::cache::debug_log(&format!("autostart: {error}"));
                        autostart_on = !autostart_on;
                    }
                }
            }
            row(
                ui,
                "Start minimized",
                "When Windows opens Chigocord, it waits in the notification area instead of showing its window.",
                &mut settings.start_minimized,
                autostart_on && has_tray,
            );

            section(ui, "APP SETTINGS");
            row(ui, "Show member list", "The people of a server channel or group, at the right of the chat.", &mut settings.show_members, true);
            zoom_row(ui, &mut settings.zoom);

            section(ui, "VOICE");
            ui.columns(2, |columns| {
                device_choice(
                    &mut columns[0],
                    "INPUT DEVICE",
                    "input-device",
                    devices.as_ref().map(|d| d.inputs.as_slice()),
                    devices.as_ref().and_then(|d| d.default_input.as_deref()),
                    &mut settings.input_device,
                );
                device_choice(
                    &mut columns[1],
                    "OUTPUT DEVICE",
                    "output-device",
                    devices.as_ref().map(|d| d.outputs.as_slice()),
                    devices.as_ref().and_then(|d| d.default_output.as_deref()),
                    &mut settings.output_device,
                );
            });
            ui.add_space(10.0);
            row(
                ui,
                "Noise suppression",
                "Takes steady background noise (fans, air conditioning, hum) out of your microphone before it is sent.",
                &mut settings.noise_suppression,
                true,
            );
            row(
                ui,
                "Automatic gain control",
                "Evens out your microphone's level, so a quiet or loud microphone reaches others at a steady volume.",
                &mut settings.auto_gain,
                true,
            );
            ui.add_space(6.0);
            sensitivity(ui, &mut settings.input_sensitivity, level, problem);

            section(ui, "SCREEN SHARING");
            encoder_choice(ui, &mut settings.stream_encoder);

            section(ui, "GIF SEARCH");
            if std::mem::take(&mut app.settings_to_gifs) {
                ui.scroll_to_cursor(Some(egui::Align::TOP));
            }
            gif_search(app, ui, &mut settings);

            section(ui, "UPDATES");
            row(
                ui,
                "Update automatically",
                "Downloads new versions of Chigocord from its GitHub releases, checks them and installs them for the next start.",
                &mut settings.check_updates,
                app.updater.is_some(),
            );
            updates(app, ui);
        });

        ui.add_space(10.0);
        ui.horizontal(|ui| {
            let logout = egui::Button::new(RichText::new("Log Out").color(Color32::WHITE)).fill(theme::RED).min_size(vec2(90.0, 32.0));
            if ui.add(logout).clicked() {
                log_out = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let close = egui::Button::new(RichText::new("Done").color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(90.0, 32.0));
                if ui.add(close).clicked() {
                    done = true;
                }
            });
        });
    });
    if settings.zoom != app.settings.zoom {
        zoom::set(app, ctx, settings.zoom);
    }
    app.set_settings(settings);
    if done || log_out || modal.should_close() {
        app.settings_open = false;
        app.mic_meter = None;
        app.audio_devices = None;
        ctx.data_mut(|data| data.remove::<bool>(autostart_id));
    }
    if log_out {
        app.logout();
    }
}
