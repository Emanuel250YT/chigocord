//! The settings: a page over the whole window with Discord's categories (the account, how it
//! looks, voice and video, chat and GIF search, Windows, updates) and logging out.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use egui::{Align2, Color32, Margin, Rect, RichText, Sense, Ui, UiBuilder, pos2, vec2};

use crate::app::App;
use crate::chimes::Chime;
use crate::audio::{self, Device, DeviceList, FLOOR_DB};
use crate::settings::autostart;
use crate::stream::encoder::{self, Choice};
use crate::theme;
use crate::ui::{fill, paint_text, zoom};
use crate::update::Status;

/// The gear in the user panel.
pub fn button(app: &mut App, ui: &mut Ui, rect: Rect) {
    let response = ui.interact(rect, egui::Id::unique("settings-button"), Sense::click()).on_hover_text(t!("User Settings"));
    if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, theme::SELECTED);
    }
    let color = if response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, theme::glyph::SETTINGS, theme::icon(18.0), color);
    if response.clicked() {
        app.settings_open = true;
        app.settings_page = Page::Account;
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
        let note = if app.demo { t!("Updates are off in the demo.") } else { t!("Updates are off in development builds.") };
        ui.label(RichText::new(t!("{version}. {note}", version = version, note = note)).size(13.0).color(theme::MUTED));
        return;
    };
    let status = updater.status();
    let mut restart = false;
    let mut check = false;
    let text = match &status {
        Status::Idle => format!("{version}."),
        Status::Checking => t!("{version}. Checking for updates…", version = version),
        Status::UpToDate => t!("{version} is the latest version.", version = version),
        Status::Downloading { version: next, done, total: Some(total) } => {
            t!("{version}. Downloading {next}… {percent}%", version = version, next = next, percent = (*done as f32 * 100.0 / (*total).max(1) as f32).round())
        }
        Status::Downloading { version: next, .. } => t!("{version}. Downloading {next}…", version = version, next = next),
        Status::Installing(next) => t!("{version}. Installing {next}…", version = version, next = next),
        Status::Ready(next) => t!("Chigocord {next} is installed. Restart to use it.", next = next),
        Status::Failed(_) => format!("{version}. The last check for updates failed; details are in debug.log."),
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(text).size(13.0).color(theme::MUTED));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match status {
            Status::Ready(_) => {
                let button = egui::Button::new(RichText::new(t!("Restart")).color(Color32::WHITE)).fill(theme::GREEN).min_size(vec2(90.0, 28.0));
                restart = ui.add(button).clicked();
            }
            Status::Checking | Status::Downloading { .. } | Status::Installing(_) => {}
            _ => {
                check = ui.add(egui::Button::new(t!("Check for updates")).min_size(vec2(0.0, 28.0))).clicked();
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
            ui.label(RichText::new(t!("Zoom level")).size(15.5).color(theme::BRIGHT));
            let help = t!("Ctrl+Plus and Ctrl+Minus or Ctrl+mouse wheel change it anywhere; Ctrl+0 goes back to 100%.");
            ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let last = zoom::LEVELS[zoom::LEVELS.len() - 1];
            if ui.add_enabled(*level < last, egui::Button::new(RichText::new("+").size(16.0)).min_size(vec2(30.0, 28.0))).on_hover_text(t!("Zoom in")).clicked() {
                *level = zoom::step(*level, 1);
            }
            let (rect, _) = ui.allocate_exact_size(vec2(52.0, 28.0), Sense::hover());
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("{}%", (*level * 100.0).round()), theme::bold(14.0), theme::BRIGHT);
            if ui.add_enabled(*level > zoom::LEVELS[0], egui::Button::new(RichText::new("−").size(16.0)).min_size(vec2(30.0, 28.0))).on_hover_text(t!("Zoom out")).clicked() {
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
    let help = t!("KLIPY (what Discord's own GIF picker searches) and most boards need nothing. Adult sites are only searched in \
                age-restricted channels and direct messages. Keys stay in the Windows Credential Manager.");
    ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
    ui.add_space(10.0);
    let keyed = [
        ("Giphy", t!("A free key from developers.giphy.com.")),
        ("Rule34.xxx", t!("The API key and user id on the Options page of your rule34.xxx account.")),
        ("Gelbooru", t!("The API key and user id on the Options page of your Gelbooru account.")),
    ];
    for (name, help) in keyed {
        key_fields(app, ui, name, help, name != "Giphy");
    }

    ui.label(RichText::new(t!("Other image boards")).size(15.5).color(theme::BRIGHT));
    let help = t!("Any site running Gelbooru, Danbooru, e621 or Moebooru software, searched by tags for animated posts.");
    ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
    ui.add_space(6.0);
    let mut remove = None;
    for (index, board) in settings.gif_providers.iter().enumerate() {
        ui.horizontal(|ui| {
            let adult = if board.adult { format!(" · {}", t!("adult")) } else { String::new() };
            ui.label(RichText::new(&board.name).size(14.0).color(theme::TEXT));
            ui.label(RichText::new(format!("{} · {}{adult}", board.base, board.engine.label())).size(12.5).color(theme::MUTED));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new(t!("Remove")).size(13.0)).min_size(vec2(70.0, 24.0))).clicked() {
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
        ui.add(egui::TextEdit::singleline(&mut form.name).hint_text(t!("Name")).desired_width(110.0));
        ui.add(egui::TextEdit::singleline(&mut form.base).hint_text("https://address").desired_width(170.0));
        let chosen = form.engine.map_or(t!("Software"), |e| e.label());
        egui::ComboBox::from_id_salt("new-gif-board-engine").width(ui.available_width() - 4.0).selected_text(chosen).truncate().show_ui(ui, |ui| {
            crate::ui::menus::look(ui);
            for engine in Engine::BOARDS {
                ui.selectable_value(&mut form.engine, Some(engine), engine.label());
            }
        });
    });
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.add(egui::TextEdit::singleline(&mut form.key.key).hint_text(t!("API key (if it asks)")).password(true).desired_width(150.0));
        ui.add(egui::TextEdit::singleline(&mut form.key.user).hint_text(t!("User id or login")).desired_width(130.0));
        ui.checkbox(&mut form.adult, t!("Adult site"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            add = ui.add(egui::Button::new(RichText::new(t!("Add")).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(60.0, 26.0))).clicked();
        });
    });
    if add {
        let all = crate::gifs::all(&settings.gif_providers);
        let name = form.name.trim().to_owned();
        let base = form.base.trim().trim_end_matches('/').to_owned();
        let valid_base = reqwest::Url::parse(&base).is_ok_and(|url| url.scheme() == "https" && url.host_str().is_some());
        form.problem = if name.is_empty() {
            Some(t!("Give it a name.").into())
        } else if all.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
            Some(t!("There is a site with that name already.").into())
        } else if !valid_base {
            Some("The address has to start with https://.".into())
        } else if form.engine.is_none() {
            Some(t!("Pick the software the site runs.").into())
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
        changed |= ui.add(egui::TextEdit::singleline(&mut key.key).hint_text(t!("API key")).password(true).desired_width(width)).changed();
        if with_user {
            changed |= ui.add(egui::TextEdit::singleline(&mut key.user).hint_text(t!("User id")).desired_width(ui.available_width())).changed();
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
    ui.label(RichText::new(t!("Encoder")).size(15.5).color(theme::BRIGHT));
    ui.label(
        RichText::new(t!("Graphics card encoders (NVIDIA NVENC, AMD AMF, Intel Quick Sync) stream with almost no CPU. Automatic picks one when there is one."))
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
            let response = if present { response } else { response.on_disabled_hover_text(t!("Not found on this computer")) };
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

/// The interface's language: Windows' first, then each language in its own name.
fn language_choice(ui: &mut Ui, chosen: &mut Option<crate::i18n::Language>) {
    let automatic = t!("Same as Windows ({language})", language = crate::i18n::Language::of_windows().name());
    let selected = chosen.map_or_else(|| automatic.clone(), |language| language.name().to_owned());
    egui::ComboBox::from_id_salt("interface-language")
        .width(ui.available_width())
        .height(360.0)
        .selected_text(RichText::new(selected).size(14.0).color(theme::TEXT))
        .show_ui(ui, |ui| {
            crate::ui::menus::look(ui);
            ui.selectable_value(chosen, None, automatic);
            for language in crate::i18n::Language::ALL {
                ui.selectable_value(chosen, Some(language), language.name());
            }
        });
}

/// A device menu: Windows' default first, then every device.
fn device_choice(ui: &mut Ui, title: &str, salt: &str, devices: Option<&[Device]>, default: Option<&str>, chosen: &mut Option<String>) {
    ui.label(RichText::new(title).size(13.0).color(theme::MUTED));
    ui.add_space(4.0);
    let default_label = match default {
        Some(name) => t!("Default ({name})", name = name),
        None => t!("Default").to_owned(),
    };
    let selected = match chosen {
        None => default_label.clone(),
        Some(id) => match devices {
            None => "…".to_owned(),
            Some(list) => list
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| t!("Not connected (using default)").to_owned()),
        },
    };
    egui::ComboBox::from_id_salt(salt)
        .width(ui.available_width())
        .height(320.0)
        .selected_text(RichText::new(selected).size(14.0).color(theme::TEXT))
        .truncate()
        .show_ui(ui, |ui| {
            crate::ui::menus::look(ui);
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
        ui.label(RichText::new(t!("Input Sensitivity")).size(15.5).color(theme::BRIGHT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format!("{:.0} dB", *db)).size(13.0).color(theme::MUTED));
        });
    });
    ui.label(
        RichText::new(t!("Your voice is sent while the bar is green, past the marker. Drag the marker so it stays yellow when you are quiet."))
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

/// The settings' pages, as Discord groups them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Account,
    Profiles,
    Activity,
    Appearance,
    Voice,
    Chat,
    Notifications,
    Overlay,
    Windows,
    Updates,
}

impl Page {
    const USER: [Page; 3] = [Page::Account, Page::Profiles, Page::Activity];
    const APP: [Page; 7] = [Page::Appearance, Page::Voice, Page::Chat, Page::Notifications, Page::Overlay, Page::Windows, Page::Updates];

    pub fn title(self) -> &'static str {
        match self {
            Page::Account => t!("My Account"),
            Page::Profiles => t!("Profiles"),
            Page::Activity => t!("Activity"),
            Page::Appearance => t!("Appearance"),
            Page::Voice => t!("Voice & Video"),
            Page::Chat => t!("Chat & GIFs"),
            Page::Notifications => t!("Notifications"),
            Page::Overlay => t!("Overlay"),
            Page::Windows => t!("Windows Settings"),
            Page::Updates => t!("Updates"),
        }
    }

    /// For `--settings-page <name>` (demo screenshots).
    pub fn from_name(name: &str) -> Option<Page> {
        Page::USER.into_iter().chain(Page::APP).find(|page| format!("{page:?}").eq_ignore_ascii_case(name))
    }
}

/// The widest the settings' content gets, as in Discord.
const CONTENT_WIDTH: f32 = 740.0;
const NAV_WIDTH: f32 = 218.0;

/// The settings: a page over the whole window, with the categories at the left and the open one
/// at the right. Escape or the X goes back.
pub fn page(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    // The microphone meter runs only while its page is open.
    if app.settings_page == Page::Voice {
        let input = app.settings.input_device.clone();
        start_audio(app, &ctx, &input);
    } else if app.mic_meter.is_some() || app.audio_devices.is_some() {
        app.mic_meter = None;
        app.audio_devices = None;
    }
    let mut settings = app.settings.clone();
    let mut close = false;
    let mut log_out = false;

    let width = ui.max_rect().width();
    // The free space left of the list matches the space right of the X: the content's 40-point
    // margins, its width and the X's 72-point column, with the list's own width on the left.
    let nav_column = NAV_WIDTH + 2.0 * theme::space::S;
    let side = ((width - (40.0 + CONTENT_WIDTH + 40.0 + 72.0) + nav_column) / 2.0).clamp(nav_column, 480.0);
    egui::Panel::left("settings-nav")
        .exact_size(side)
        .resizable(false)
        .show_separator_line(false)
        .frame(fill(theme::SIDEBAR))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(60.0);
                let left = ui.max_rect().right() - NAV_WIDTH - theme::space::S;
                ui.horizontal(|ui| {
                    ui.add_space((left - ui.max_rect().left()).max(theme::space::S));
                    ui.vertical(|ui| {
                        ui.set_width(NAV_WIDTH);
                        nav_heading(ui, t!("USER SETTINGS"));
                        for page in Page::USER {
                            nav_item(ui, page.title(), app.settings_page == page, theme::TEXT).then(|| app.settings_page = page);
                        }
                        nav_separator(ui);
                        nav_heading(ui, t!("APP SETTINGS"));
                        for page in Page::APP {
                            nav_item(ui, page.title(), app.settings_page == page, theme::TEXT).then(|| app.settings_page = page);
                        }
                        nav_separator(ui);
                        if nav_item(ui, t!("Log Out"), false, theme::RED) {
                            log_out = true;
                        }
                        ui.add_space(theme::space::S);
                        ui.label(RichText::new(concat!("Chigocord ", env!("CARGO_PKG_VERSION"))).size(12.0).color(theme::FAINT));
                        ui.add_space(theme::space::XXL);
                    });
                });
            });
        });

    egui::CentralPanel::no_frame().frame(fill(theme::CHAT)).show(ui, |ui| {
        let area = ui.max_rect();
        let content_width = (area.width() - 2.0 * 40.0 - 72.0).clamp(320.0, CONTENT_WIDTH);
        // The X at the right of the content, with ESC under it.
        let close_center = pos2(area.left() + 40.0 + content_width + 40.0, area.top() + 78.0);
        if close_button(ui, close_center) {
            close = true;
        }
        let content = Rect::from_min_max(pos2(area.left() + 40.0, area.top()), pos2(area.left() + 40.0 + content_width, area.bottom()));
        ui.scope_builder(UiBuilder::new().max_rect(content), |ui| {
            egui::ScrollArea::vertical().id_salt(("settings-page", app.settings_page as u8)).auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(content_width);
                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                ui.add_space(60.0);
                ui.label(RichText::new(app.settings_page.title()).font(theme::bold(20.0)).color(theme::BRIGHT));
                ui.add_space(theme::space::XL);
                match app.settings_page {
                    Page::Account => account(app, ui, &mut log_out),
                    Page::Profiles => crate::ui::profile_edit::page(app, ui),
                    Page::Activity => activity(app, ui, &mut settings),
                    Page::Appearance => {
                        section(ui, t!("LAYOUT"));
                        row(ui, t!("Show member list"), t!("The people of a server channel or group, at the right of the chat."), &mut settings.show_members, true);
                        section(ui, t!("ZOOM"));
                        zoom_row(ui, &mut settings.zoom);
                        section(ui, t!("LANGUAGE"));
                        language_choice(ui, &mut settings.language);
                    }
                    Page::Voice => voice(app, ui, &mut settings),
                    Page::Chat => {
                        section(ui, t!("GIF SEARCH"));
                        gif_search(app, ui, &mut settings);
                    }
                    Page::Notifications => notifications(app, ui, &mut settings),
                    Page::Overlay => overlay(app, ui, &mut settings),
                    Page::Windows => windows(app, ui, &mut settings),
                    Page::Updates => {
                        row(
                            ui,
                            t!("Update automatically"),
                            t!("Downloads new versions of Chigocord from its GitHub releases, checks them and installs them for the next start."),
                            &mut settings.check_updates,
                            app.updater.is_some(),
                        );
                        updates(app, ui);
                    }
                }
                ui.add_space(80.0);
            });
        });
    });

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && !egui::Popup::is_any_open(&ctx) && ctx.memory(|m| m.focused().is_none()) {
        close = true;
    }
    if settings.zoom != app.settings.zoom {
        zoom::set(app, &ctx, settings.zoom);
    }
    app.set_settings(settings);
    if close || log_out {
        crate::ui::profile_edit::close(app, &ctx);
        app.settings_open = false;
        app.mic_meter = None;
        app.audio_devices = None;
        ctx.data_mut(|data| data.remove::<bool>(autostart_id()));
    }
    if log_out {
        app.logout();
    }
}

fn autostart_id() -> egui::Id {
    egui::Id::unique("autostart-enabled")
}

fn nav_heading(ui: &mut Ui, title: &str) {
    ui.add_space(theme::space::S);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(title).font(theme::bold(12.0)).color(theme::MUTED));
    });
    ui.add_space(theme::space::XS);
}

fn nav_separator(ui: &mut Ui) {
    ui.add_space(theme::space::S);
    let y = ui.cursor().top();
    ui.painter().hline((ui.max_rect().left() + 10.0)..=(ui.max_rect().right() - 10.0), y, egui::Stroke::new(1.0, theme::SELECTED));
    ui.add_space(theme::space::S);
}

/// A category in the settings' list. Returns whether it was clicked.
fn nav_item(ui: &mut Ui, title: &str, selected: bool, color: Color32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let fill = if selected { theme::SELECTED } else if response.hovered() { theme::HOVER } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, theme::radius::SMALL, fill);
    let text = if selected || response.hovered() { if color == theme::TEXT { theme::BRIGHT } else { color } } else if color == theme::TEXT { theme::MUTED } else { color };
    paint_text(ui, pos2(rect.left() + 10.0, rect.center().y), title, egui::FontId::proportional(15.5), text, rect.width() - 20.0);
    ui.add_space(2.0);
    response.clicked()
}

/// Discord's close button for full-screen settings: a ringed X with ESC under it.
fn close_button(ui: &mut Ui, center: egui::Pos2) -> bool {
    let rect = Rect::from_center_size(center, vec2(36.0, 36.0));
    let response = ui.interact(rect, egui::Id::unique("settings-close"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let color = if response.hovered() { theme::BRIGHT } else { theme::MUTED };
    if response.hovered() {
        ui.painter().circle_filled(center, 18.0, theme::HOVER);
    }
    ui.painter().circle_stroke(center, 17.0, egui::Stroke::new(2.0, color));
    ui.painter().text(center, Align2::CENTER_CENTER, theme::glyph::CLOSE, theme::icon(14.0), color);
    ui.painter().text(center + vec2(0.0, 32.0), Align2::CENTER_CENTER, "ESC", theme::bold(12.0), theme::MUTED);
    response.clicked()
}

/// The account logged in, and logging out.
fn account(app: &mut App, ui: &mut Ui, log_out: &mut bool) {
    let Some(me) = app.store.me.clone() else { return };
    egui::Frame::new().fill(theme::RAIL).corner_radius(theme::radius::MEDIUM).inner_margin(Margin::same(theme::space::L as i8)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::space::L;
            let (face, _) = ui.allocate_exact_size(vec2(80.0, 80.0), Sense::hover());
            egui::Image::from_uri(me.avatar_url(160)).corner_radius(40.0).show_loading_spinner(false).paint_at(ui, face);
            ui.vertical(|ui| {
                ui.add_space(theme::space::M);
                ui.label(RichText::new(me.display_name()).font(theme::bold(20.0)).color(theme::BRIGHT));
                ui.label(RichText::new(&me.username).size(14.0).color(theme::MUTED));
            });
        });
    });
    ui.add_space(theme::space::XL);
    section(ui, t!("ACCOUNTS"));
    ui.label(
        RichText::new(t!("Accounts logged in on this PC, to switch between them from your name at the bottom left. Only the one in use is connected."))
            .size(13.0)
            .color(theme::MUTED),
    );
    ui.add_space(theme::space::M);
    let mut switch = None;
    let mut forget = None;
    let others: Vec<crate::accounts::Account> = app.accounts.iter().filter(|a| a.id != me.id).cloned().collect();
    for account in &others {
        let user = account.user();
        egui::Frame::new().fill(theme::RAIL).corner_radius(theme::radius::MEDIUM).inner_margin(Margin::symmetric(theme::space::M as i8, theme::space::S as i8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::space::M;
                let (face, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
                egui::Image::from_uri(user.avatar_url(64)).corner_radius(18.0).show_loading_spinner(false).paint_at(ui, face);
                ui.vertical(|ui| {
                    ui.label(RichText::new(user.display_name()).font(theme::bold(14.5)).color(theme::BRIGHT));
                    ui.label(RichText::new(&user.username).size(12.5).color(theme::MUTED));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(t!("Log Out")).min_size(vec2(80.0, 30.0))).clicked() {
                        forget = Some(account.id);
                    }
                    let button = egui::Button::new(RichText::new(t!("Switch")).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(80.0, 30.0));
                    if ui.add(button).clicked() {
                        switch = Some(account.id);
                    }
                });
            });
        });
        ui.add_space(theme::space::S);
    }
    let full = others.len() + 1 >= crate::accounts::MOST;
    let add = ui.add_enabled(!full, egui::Button::new(t!("Add an Account")).min_size(vec2(0.0, 34.0)));
    if full {
        add.on_disabled_hover_text(t!("Discord allows up to five accounts."));
    } else if add.clicked() {
        app.add_account();
    }
    if let Some(id) = switch {
        app.switch_account(id);
    }
    if let Some(id) = forget {
        app.forget_account(id);
    }
    ui.add_space(theme::space::XL);
    section(ui, t!("SESSION"));
    ui.label(RichText::new(t!("Your token is kept in the Windows Credential Manager and only sent to Discord.")).size(13.0).color(theme::MUTED));
    ui.add_space(theme::space::M);
    let button = egui::Button::new(RichText::new(t!("Log Out of {name}", name = me.display_name())).color(Color32::WHITE)).fill(theme::RED).min_size(vec2(96.0, 34.0));
    if ui.add(button).clicked() {
        *log_out = true;
    }
}

/// Settings > Activity: whether others see what the account is doing, and which games and programs.
fn activity(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings) {
    section(ui, t!("ACTIVITY SHARING"));
    let mut share = app.store.share_activity;
    let help = t!("Others see the game you are playing and what your programs tell Discord, such as the song you are listening to. It is an option of your account, the same in all your Discord apps.");
    if row(ui, t!("Share what you are doing"), help, &mut share, !app.store.own.status.is_empty()) {
        app.share_activity(share);
    }
    section(ui, t!("GAMES AND PROGRAMS"));
    // What is running, then what was hidden before (once, whatever applications it has).
    let running: &[crate::activity::Doing] = if share { &app.sharing.doing } else { &[] };
    let hidden = &mut settings.hidden_activities;
    let listed: Vec<u64> = running.iter().flat_map(|doing| doing.entries(hidden)).collect();
    let resting: std::collections::BTreeSet<String> = hidden.iter().filter(|(id, _)| !listed.contains(id)).map(|(_, name)| name.clone()).collect();
    if running.is_empty() && resting.is_empty() {
        let text = t!("Nothing right now. Games and programs show here while they run, to choose which ones others see.");
        ui.label(RichText::new(text).size(13.0).color(theme::MUTED));
    }
    for doing in running {
        let mut shown = doing.entries(hidden).is_empty();
        if row(ui, &doing.name, &doing.activity().line().unwrap_or_default(), &mut shown, share) {
            if shown {
                doing.unhide(hidden);
            } else {
                doing.hide(hidden);
            }
        }
    }
    for name in resting {
        let mut shown = false;
        if row(ui, &name, t!("Not running now."), &mut shown, share) {
            hidden.retain(|_, other| *other != name);
        }
    }
}

fn voice(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings) {
    let devices = app.audio_devices.as_ref().and_then(|slot| slot.lock().ok().and_then(|list| list.clone()));
    let (level, problem) = match app.mic_meter.as_mut() {
        Some((_, meter)) => {
            meter.set_suppression(settings.noise_suppression);
            (Some(meter.level()), meter.problem())
        }
        None if app.demo => (Some(-28.0), None),
        None => (None, None),
    };
    section(ui, t!("VOICE"));
    ui.columns(2, |columns| {
        device_choice(
            &mut columns[0],
            t!("INPUT DEVICE"),
            "input-device",
            devices.as_ref().map(|d| d.inputs.as_slice()),
            devices.as_ref().and_then(|d| d.default_input.as_deref()),
            &mut settings.input_device,
        );
        device_choice(
            &mut columns[1],
            t!("OUTPUT DEVICE"),
            "output-device",
            devices.as_ref().map(|d| d.outputs.as_slice()),
            devices.as_ref().and_then(|d| d.default_output.as_deref()),
            &mut settings.output_device,
        );
    });
    ui.add_space(theme::space::L);
    sensitivity(ui, &mut settings.input_sensitivity, level, problem);
    ui.add_space(theme::space::L);
    section(ui, t!("VOICE PROCESSING"));
    row(
        ui,
        t!("Noise suppression"),
        t!("Takes steady background noise (fans, air conditioning, hum) out of your microphone before it is sent."),
        &mut settings.noise_suppression,
        true,
    );
    row(
        ui,
        t!("Automatic gain control"),
        t!("Evens out your microphone's level, so a quiet or loud microphone reaches others at a steady volume."),
        &mut settings.auto_gain,
        true,
    );
    section(ui, t!("SOUNDBOARD AND REACTIONS"));
    row(
        ui,
        t!("Play soundboard sounds"),
        t!("Hear the sounds others play from the soundboard in calls. Muting someone silences theirs too."),
        &mut settings.soundboard_sounds,
        true,
    );
    volume_slider(ui, t!("Soundboard Volume"), &mut settings.soundboard_volume, true);
    row(
        ui,
        t!("Show voice reactions"),
        t!("Emoji reactions others send in calls float over their tiles. Yours always show."),
        &mut settings.voice_reactions,
        true,
    );
    section(ui, t!("SCREEN SHARING"));
    encoder_choice(ui, &mut settings.stream_encoder);
}

/// A 0..1 level as Discord's volume sliders: a track filled up to a knob, the percent at the right.
fn volume_slider(ui: &mut Ui, title: &str, value: &mut f32, enabled: bool) -> egui::Response {
    ui.horizontal(|ui| {
        let color = if enabled { theme::BRIGHT } else { theme::FAINT };
        ui.label(RichText::new(title).size(15.5).color(color));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format!("{:.0}%", *value * 100.0)).size(13.0).color(theme::MUTED));
        });
    });
    ui.add_space(6.0);
    let sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
    let (rect, mut response) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), sense);
    if let Some(pointer) = response.interact_pointer_pos() {
        let new = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        if new != *value {
            *value = (new * 100.0).round() / 100.0;
            response.mark_changed();
        }
    }
    let fade = if enabled { 1.0 } else { 0.4 };
    let bar = Rect::from_min_max(pos2(rect.left(), rect.center().y - 4.0), pos2(rect.right(), rect.center().y + 4.0));
    let knob = egui::lerp(rect.left()..=rect.right(), *value);
    ui.painter().rect_filled(bar, 4.0, theme::SELECTED.gamma_multiply(fade));
    ui.painter().rect_filled(Rect::from_min_max(bar.min, pos2(knob, bar.max.y)), 4.0, theme::ACCENT.gamma_multiply(fade));
    ui.painter().circle_filled(pos2(knob, rect.center().y), 8.0, Color32::WHITE.gamma_multiply(fade));
    ui.add_space(14.0);
    response.on_hover_cursor(if enabled { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Default })
}

fn notifications(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings) {
    section(ui, t!("CALLS"));
    row(
        ui,
        t!("Ringtone"),
        t!("Plays a ringtone while someone calls you, and a soft ring back while you call someone, on the speakers chosen in Voice & Video."),
        &mut settings.call_sound,
        true,
    );
    row(
        ui,
        t!("Show incoming calls over other windows"),
        t!("While Chigocord is not in front, an incoming call shows in the bottom-right corner of the screen without taking the focus, and its taskbar button flashes. Full-screen games and presentations are left alone."),
        &mut settings.call_window,
        true,
    );
    let response = volume_slider(ui, t!("Ringtone Volume"), &mut settings.call_volume, settings.call_sound);
    let playing = app.ring_test.is_some();
    let label = if playing { t!("Stop") } else { t!("Hear It") };
    if ui.add_enabled(settings.call_sound && !app.demo, egui::Button::new(label).min_size(vec2(96.0, 32.0))).clicked() {
        app.ring_test = if playing { None } else { Some(ring_test(settings)) };
    }
    // Dragging the volume plays it again at the new level.
    if response.drag_stopped() && playing {
        app.ring_test = Some(ring_test(settings));
    }
    ui.add_space(20.0);
    row(
        ui,
        t!("Join and leave sounds"),
        t!("Plays Discord's sounds when someone comes into or leaves your call, and when you hang up."),
        &mut settings.join_sounds,
        true,
    );
    let response = volume_slider(ui, t!("Join and Leave Volume"), &mut settings.join_volume, settings.join_sounds);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (label, chime) in [(t!("Hear Joining"), Chime::Joined), (t!("Hear Leaving"), Chime::Left)] {
            let clicked = ui.add_enabled(settings.join_sounds && !app.demo, egui::Button::new(label).min_size(vec2(96.0, 32.0))).clicked();
            if clicked || (chime == Chime::Joined && response.drag_stopped() && !app.demo) {
                crate::chimes::fetch();
                crate::chimes::play(chime, settings.output_device.clone(), settings.join_volume);
            }
        }
    });
}

/// Settings > Overlay: turning it on, its key and corner, and what it shows.
fn overlay(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings) {
    section(ui, t!("OVERLAY"));
    row(
        ui,
        t!("Show the overlay"),
        t!("Shows your call and new messages over games, in a small see-through window that never takes the focus and lets clicks through. It shows over games in borderless or windowed mode; a game in exclusive full screen covers it."),
        &mut settings.overlay,
        true,
    );
    let on = settings.overlay;
    row(
        ui,
        t!("Only over full-screen programs"),
        t!("Leaves ordinary windows alone: the overlay shows over games and videos that fill the screen."),
        &mut settings.overlay_full_screen_only,
        on,
    );
    overlay_key(app, ui, settings, on);
    choices(ui, t!("Corner"), crate::overlay::Corner::ALL.map(|corner| (corner, corner.label())), &mut settings.overlay_corner, on);
    ui.add_space(20.0);
    section(ui, t!("WHAT IT SHOWS"));
    row(ui, t!("Your call"), t!("Who is in your call, lit while they talk, with their mute and deafen state."), &mut settings.overlay_voice, on);
    let voice = on && settings.overlay_voice;
    row(ui, t!("Only people talking"), t!("Lists people only while they talk."), &mut settings.overlay_voice_talking_only, voice);
    row(
        ui,
        t!("New messages"),
        t!("For a few seconds: messages in the channel open in Chigocord, your direct messages and messages that mention you. Muted channels and servers stay quiet."),
        &mut settings.overlay_messages,
        on,
    );
    volume_slider(ui, t!("Background Opacity"), &mut settings.overlay_opacity, on);
    ui.add_space(20.0);
    section(ui, t!("MINI PLAYER"));
    row(
        ui,
        t!("Keep watching in a small window"),
        t!("While you use another program, the stream you are watching or the cameras in your call go on in the bottom-right corner of the screen. Drag it to move it; double-click it to come back."),
        &mut settings.mini_player,
        true,
    );
    let mini = settings.mini_player;
    choices(ui, t!("Size"), crate::ui::mini::Size::ALL.map(|size| (size, size.label())), &mut settings.mini_player_size, mini);
}

/// A few options side by side under a title, the chosen one lit.
fn choices<T: Copy + PartialEq, const N: usize>(ui: &mut Ui, title: &str, options: [(T, &str); N], chosen: &mut T, on: bool) {
    ui.label(RichText::new(title).size(15.5).color(if on { theme::BRIGHT } else { theme::FAINT }));
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (option, label) in options {
            let selected = *chosen == option;
            let color = if selected { Color32::WHITE } else { theme::TEXT };
            let button = egui::Button::new(RichText::new(label).size(13.5).color(color))
                .fill(if selected { theme::ACCENT } else { theme::SELECTED })
                .min_size(vec2(0.0, 30.0));
            if ui.add_enabled(on, button).clicked() {
                *chosen = option;
            }
        }
    });
}

/// The overlay's key: a click, then the keys to use. Escape leaves it as it was.
fn overlay_key(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings, on: bool) {
    // Waiting for keys, and whether the last ones could not be used.
    let state_id = egui::Id::unique("overlay-key-recording");
    let (mut recording, mut refused) = ui.ctx().data(|data| data.get_temp::<(bool, bool)>(state_id)).unwrap_or_default();
    recording &= on;
    if recording {
        let pressed = ui.input(|i| {
            i.events.iter().find_map(|event| match event {
                egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } => Some((*key, *physical_key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, physical, modifiers)) = pressed {
            if key == egui::Key::Escape {
                recording = false;
            } else if let Some(hotkey) = crate::overlay::Hotkey::from_press(key, physical, modifiers) {
                settings.overlay_key = hotkey;
                recording = false;
            } else if !matches!(key, egui::Key::Enter | egui::Key::Tab) {
                refused = true;
            }
        }
    }
    let color = if on { theme::BRIGHT } else { theme::FAINT };
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width(ui.available_width() - 200.0);
            ui.label(RichText::new(t!("Chat Key")).size(15.5).color(color));
            let help = t!("Press it in a game to read and answer the chat in the overlay; press it again or Escape to go back to the game.");
            ui.label(RichText::new(help).size(13.0).color(theme::MUTED));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = if recording { t!("Press the keys…").to_owned() } else { settings.overlay_key.label() };
            let color = if recording { Color32::WHITE } else { theme::BRIGHT };
            let button = egui::Button::new(RichText::new(label).size(14.0).color(color))
                .fill(if recording { theme::ACCENT } else { theme::SELECTED })
                .min_size(vec2(180.0, 34.0));
            if ui.add_enabled(on, button).clicked() {
                recording = !recording;
                refused = false;
            }
        });
    });
    refused &= recording;
    if refused {
        ui.label(RichText::new(t!("Use Ctrl or Alt with it, or a function key alone.")).size(13.0).color(theme::YELLOW));
    } else if app.overlay.key_taken && on && !recording {
        ui.label(RichText::new(t!("Another program already uses this key: choose another.")).size(13.0).color(theme::YELLOW));
    }
    ui.ctx().data_mut(|data| data.insert_temp(state_id, (recording, refused)));
    ui.add_space(8.0);
    if ui.add_enabled(on, egui::Button::new(t!("Open the Chat")).min_size(vec2(120.0, 32.0))).clicked() {
        crate::ui::overlay::open(app);
    }
    ui.add_space(20.0);
}

fn ring_test(settings: &crate::settings::Settings) -> (crate::ringer::Ringer, std::time::Instant) {
    let ringer = crate::ringer::Ringer::start(crate::ringer::Tone::Incoming, settings.output_device.clone(), settings.call_volume);
    (ringer, std::time::Instant::now() + Duration::from_millis(2_200))
}

fn windows(app: &mut App, ui: &mut Ui, settings: &mut crate::settings::Settings) {
    let ctx = ui.ctx().clone();
    // Read from the registry when the page opens; it is the truth, not settings.json.
    let mut autostart_on = ctx.data_mut(|data| *data.get_temp_mut_or_insert_with(autostart_id(), autostart::enabled));
    let has_tray = app.tray.is_some() || app.demo;
    section(ui, t!("SYSTEM STARTUP"));
    if row(ui, t!("Open Chigocord when Windows starts"), t!("Signs in and connects as soon as you log in to Windows."), &mut autostart_on, !app.demo) {
        match autostart::set(autostart_on) {
            Ok(()) => {
                ctx.data_mut(|data| data.insert_temp(autostart_id(), autostart_on));
            }
            Err(error) => {
                crate::cache::debug_log(&format!("autostart: {error}"));
            }
        }
    }
    row(
        ui,
        t!("Start minimized"),
        t!("When Windows opens Chigocord, it waits in the notification area instead of showing its window."),
        &mut settings.start_minimized,
        autostart_on && has_tray,
    );
    section(ui, t!("SYSTEM TRAY"));
    let tray_help = if has_tray {
        t!("Closing the window keeps Chigocord running in the notification area. Quit from its icon there.")
    } else {
        t!("The notification-area icon could not be created, so closing the window quits.")
    };
    row(ui, t!("Minimize to tray"), tray_help, &mut settings.close_to_tray, has_tray);
}
