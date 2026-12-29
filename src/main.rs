//! Chigocord: a native Discord client written in Rust.
//!
//! Startup is the point. The saved login is read and the gateway dialed on a background runtime
//! while the window opens, and the last session's servers, channels and messages are read from
//! disk in parallel, so the first frame already has content.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// First, so `t!` is there for every module after it.
#[macro_use]
mod i18n;
mod activity;
mod app;
mod instance;
mod attention;
mod audio;
mod accounts;
mod cache;
mod captcha;
mod demo;
mod folders;
mod downloads;
mod gifs;
mod highlight;
mod discord;
mod images;
mod markup;
mod media;
mod overlay;
mod secrets;
mod session;
mod settings;
mod soundboard;
mod state;
mod stream;
mod chimes;
mod ringer;
mod theme;
mod tray;
mod uploads;
mod voice;
mod ui;
mod update;

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use crate::app::App;
use crate::discord::props::{ClientProps, user_agent};
use crate::discord::rest::Rest;

fn main() -> eframe::Result {
    let started = Instant::now();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let bench = args.iter().any(|a| a == "--bench");
    // Release builds have no console: a panic would close the window without a trace.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        cache::debug_log(&format!("panic: {info}"));
        default_hook(info);
    }));
    // reqwest brings aws-lc-rs and songbird brings ring; with both compiled in, rustls refuses to
    // guess and every websocket (gateway, QR login, voice) would panic on connect.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    if args.iter().any(|a| a == captcha::CHILD_FLAG) {
        captcha::child_main();
        return Ok(());
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("chigocord-net")
        .enable_all()
        .build()
        .expect("tokio runtime");

    let build = cache::load_build();
    let props = Arc::new(ClientProps::new(build.number));
    let http = reqwest::Client::builder()
        .user_agent(user_agent())
        .pool_idle_timeout(std::time::Duration::from_secs(90))
        .cookie_store(true)
        .build()
        .expect("http client");
    let rest = Rest::new(http.clone(), props.clone());

    if let Some(sitekey) = args.iter().position(|a| a == "--captcha-test").and_then(|i| args.get(i + 1)) {
        captcha::test(&runtime, sitekey);
        return Ok(());
    }
    if args.iter().any(|a| a == "--probe-qr") {
        match runtime.block_on(discord::remote_auth::probe(rest)) {
            Ok(url) => println!("remote auth ok: {url}"),
            Err(error) => {
                eprintln!("remote auth failed: {error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // `--sign-release <zip>`: the release workflow's signature (see `update::sign_release`).
    // Release builds have no console, so the outcome is the exit code.
    if let Some(zip) = args.iter().position(|a| a == "--sign-release").and_then(|i| args.get(i + 1)) {
        match update::sign_release(std::path::Path::new(zip)) {
            Ok(path) => println!("signed: {}", path.display()),
            Err(error) => {
                eprintln!("signing failed: {error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // `--probe-update <version>`: updates this executable as if it were <version>.
    if let Some(pretend) = args.iter().position(|a| a == "--probe-update").and_then(|i| args.get(i + 1)) {
        let exe = std::env::current_exe().expect("current executable");
        match runtime.block_on(update::update(pretend, &exe, |status| println!("{status:?}"))) {
            Ok(Some(version)) => println!("update ok: installed {version} at {}", exe.display()),
            Ok(None) => println!("update ok: {pretend} is the latest"),
            Err(error) => {
                eprintln!("update failed: {error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // `--probe-screen <png> [left top width height]`
    if let Some(i) = args.iter().position(|a| a == "--probe-screen") {
        let path = std::path::PathBuf::from(args.get(i + 1).map(String::as_str).unwrap_or("screen.png"));
        let numbers: Vec<u32> = args.iter().skip(i + 2).take(4).filter_map(|s| s.parse().ok()).collect();
        let area = <[u32; 4]>::try_from(numbers).ok();
        match stream::probe_screen(&path, area) {
            Ok(report) => println!("screen probe ok: {report}"),
            Err(error) => {
                eprintln!("screen probe failed: {error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    // `--probe-stream <file.h264> [seconds] [--all-screens] [--encoder nvidia|amd|intel|software]`
    if let Some(i) = args.iter().position(|a| a == "--probe-watch") {
        let path = std::path::PathBuf::from(args.get(i + 1).map(String::as_str).unwrap_or("watch.png"));
        let seconds = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(3);
        match stream::probe_watch(&path, seconds, stream::encoder::Choice::Automatic) {
            Ok(report) => println!("watch probe ok: {report}"),
            Err(error) => {
                eprintln!("watch probe failed: {error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--probe-stream") {
        let path = std::path::PathBuf::from(args.get(i + 1).map(String::as_str).unwrap_or("probe.h264"));
        let seconds = args.get(i + 2).and_then(|s| s.parse().ok()).unwrap_or(5);
        let all = args.iter().any(|a| a == "--all-screens");
        let choice = match args.iter().position(|a| a == "--encoder").and_then(|j| args.get(j + 1)).map(String::as_str) {
            Some("nvidia") => stream::encoder::Choice::Nvidia,
            Some("amd") => stream::encoder::Choice::Amd,
            Some("intel") => stream::encoder::Choice::Intel,
            Some("software") => stream::encoder::Choice::Software,
            _ => stream::encoder::Choice::Automatic,
        };
        let quality = if all { stream::Quality::P1080 } else { stream::Quality::P720 };
        match stream::probe(&path, seconds, all, quality, choice) {
            Ok(report) => println!("stream probe ok: {report}"),
            Err(error) => {
                eprintln!("stream probe failed: {error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    let demo = args.iter().any(|a| a == "--demo");
    // Demo screens for screenshots: the screen picker, a live stream, the settings, a voice
    // channel's view while streaming, a profile card, the friends page (`--demo-pending` on its
    // requests tab, `--demo-add-friend` on Add Friend), a group with its Add Friends picker open.
    let demo_screen = [
        "--demo-share",
        "--demo-live",
        "--demo-settings",
        "--demo-stage",
        "--demo-profile",
        "--demo-friends",
        "--demo-pending",
        "--demo-add-friend",
        "--demo-group",
        "--demo-full-profile",
        "--demo-picker",
        "--demo-join",
        "--demo-gifs",
        "--demo-stickers",
        "--demo-emoji",
        "--demo-settings-gifs",
        "--demo-whats-new",
        "--demo-update",
        "--demo-login",
        "--demo-mfa",
        "--demo-add-account",
        "--demo-switcher",
        "--demo-unsaved",
        "--demo-call-window",
        "--demo-group-call",
        "--demo-soundboard",
        "--demo-voice-reactions",
        "--demo-stream-window",
        "--demo-watch",
        "--demo-watch-window",
        "--demo-cameras",
        "--demo-mini",
        "--demo-mini-cameras",
        "--demo-mini-window",
        "--demo-overlay",
        "--demo-overlay-chat",
        "--demo-overlay-window",
        "--demo-mention",
        "--demo-reply",
        "--demo-edit",
        "--demo-delete",
        "--demo-message-menu",
        "--demo-message-actions",
    ]
        .into_iter()
        .find(|flag| args.iter().any(|a| a == flag));
    let settings_existed = settings::exists();
    let settings = settings::load();
    // `--language es` shows the interface in that language; the demo is in English by default, so
    // its pictures stay the same on every PC.
    let language = args.iter().position(|a| a == "--language").and_then(|i| args.get(i + 1)).and_then(|code| i18n::Language::of_code(code));
    i18n::set(language.unwrap_or_else(|| if demo { i18n::Language::English } else { settings.language.unwrap_or_else(i18n::Language::of_windows) }));
    // Started by Windows at sign-in: stay in the notification area if the person wants that.
    let start_hidden = !demo && settings.start_minimized && args.iter().any(|a| a == settings::AUTOSTART_FLAG);
    let screenshot = args.iter().position(|a| a == "--screenshot").and_then(|i| args.get(i + 1)).map(std::path::PathBuf::from);
    let ctx_slot: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    // `--probe-instance [secs]`: whether this start would run or hand over, without a window and
    // without bringing anything forward; when it runs it holds the place for `secs`.
    if let Some(i) = args.iter().position(|a| a == "--probe-instance") {
        match instance::claim(ctx_slot.clone(), true) {
            instance::Claim::Run(lock) => {
                println!("instance: runs (no other Chigocord)");
                std::thread::sleep(std::time::Duration::from_secs(args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(0)));
                drop(lock);
            }
            instance::Claim::Quit => println!("instance: another Chigocord runs; this start would hand over to it"),
        }
        return Ok(());
    }
    // One Chigocord at a time; demos and tools run beside it. Started again by the person, the
    // running one comes to the front; started by Windows at sign-in, it stays where it is.
    let lock = if demo || bench || screenshot.is_some() {
        None
    } else {
        match instance::claim(ctx_slot.clone(), args.iter().any(|a| a == settings::AUTOSTART_FLAG)) {
            instance::Claim::Run(lock) => Some(lock),
            instance::Claim::Quit => return Ok(()),
        }
    };
    // Development builds never replace themselves.
    let updater = (!demo && !bench && !cfg!(debug_assertions)).then(|| update::Updater::start(runtime.handle(), settings.check_updates, ctx_slot.clone()));
    let (snapshot, commands, events) = if demo {
        let (_, snapshot) = std::sync::mpsc::channel();
        let (commands, _) = tokio::sync::mpsc::unbounded_channel();
        let (_, events) = std::sync::mpsc::channel();
        (snapshot, commands, events)
    } else {
        let snapshot = cache::load_in_background();
        let (commands, events) = session::start(runtime.handle(), rest, props, ctx_slot.clone(), build.is_stale());
        (snapshot, commands, events)
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            // Demo windows are never taken for an older Chigocord (see `instance`).
            .with_title(if demo { "Chigocord Demo" } else { instance::TITLE })
            .with_app_id("chigocord")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([960.0, 560.0])
            .with_icon(icon())
            .with_active(screenshot.is_none() && !args.iter().any(|a| a == "--no-focus")),

        centered: true,
        ..Default::default()
    };
    let handle = runtime.handle().clone();
    let result = eframe::run_native(
        "Chigocord",
        options,
        Box::new(move |cc| {
            let _ = ctx_slot.set(cc.egui_ctx.clone());
            theme::install(&cc.egui_ctx);
            images::install(&cc.egui_ctx, handle.clone(), http.clone());
            downloads::install(&cc.egui_ctx, handle.clone(), http.clone());
            // The demo keeps screenshots at 100% unless `--zoom <level>` asks otherwise.
            let zoom = args.iter().position(|a| a == "--zoom").and_then(|i| args.get(i + 1)).and_then(|z| z.parse().ok());
            ui::zoom::install(&cc.egui_ctx, zoom.unwrap_or(if demo { 1.0 } else { settings.zoom }));
            let mut app = App::new(started, bench, commands, events, snapshot, settings);
            app.gif_searcher = Some(gifs::Searcher::new(handle, http, cc.egui_ctx.clone()));
            if !demo {
                let names = gifs::all(&app.settings.gif_providers).into_iter().map(|p| p.name);
                app.gif_keys = names.filter_map(|name| secrets::load_provider_key(&name).map(|key| (name, key))).collect();
            }
            if let Some(level) = zoom {
                app.settings.zoom = ui::zoom::sanitize(level);
            } else if demo {
                app.settings.zoom = 1.0;
            }
            if !demo && !bench {
                ui::whats_new::check(&mut app, settings_existed);
            }
            if demo {
                app.enter_demo();
                // The demo rings with a call from Leo; the other screens and `--demo-quiet`
                // (for screenshots) start with it declined.
                if (demo_screen.is_some() && demo_screen != Some("--demo-call-window")) || args.iter().any(|a| a == "--demo-quiet") {
                    app.declined.extend(app.store.incoming_call());
                }
                match demo_screen {
                    Some("--demo-mention") => {
                        if let Some(channel) = app.view.channel() {
                            app.drafts.insert(channel, "Thanks @".into());
                            app.focus_composer = true;
                        }
                    }
                    Some("--demo-share") => app.share = Some(ui::share::Picker::demo()),
                    Some("--demo-live") => {
                        let monitors = ui::share::Picker::demo().monitors;
                        app.go_live(monitors, stream::Quality::P1080Smooth);
                    }
                    Some("--demo-settings") => {
                        app.settings_open = true;
                        let page = args.iter().position(|a| a == "--settings-page").and_then(|i| args.get(i + 1));
                        if let Some(page) = page.and_then(|name| ui::settings::Page::from_name(name)) {
                            app.settings_page = page;
                        }
                    }
                    Some("--demo-update") => {
                        let arg = args.iter().position(|a| a == "--demo-update").and_then(|i| args.get(i + 1)).map_or("ready", String::as_str);
                        app.updater = Some(update::Updater::fixed(ui::updating::demo_status(arg)));
                    }
                    Some("--demo-login") | Some("--demo-mfa") => {
                        app.auth = app::Auth::LoggedOut;
                        app.qr = app::QrState::Code("https://discord.com/ra/chigocord-demo-code".into());
                        if demo_screen == Some("--demo-mfa") {
                            app.login.step = ui::login::Step::Mfa { app: true, sms: true, backup: true, method: discord::rest::MfaMethod::App, phone: None };
                        }
                    }
                    Some("--demo-add-account") => {
                        app.add_account();
                        app.qr = app::QrState::Code("https://discord.com/ra/chigocord-demo-code".into());
                    }
                    Some("--demo-call-window") => app.demo_call_window = true,
                    Some("--demo-group-call") => {
                        demo::group_call(&mut app);
                        if args.iter().any(|a| a == "--demo-cameras") {
                            demo::cameras(&mut app);
                        }
                    }
                    Some("--demo-soundboard") => {
                        app.open_call_view();
                        ui::soundboard::open(&cc.egui_ctx, "soundboard");
                    }
                    Some("--demo-stream-window") => {
                        let monitors = ui::share::Picker::demo().monitors;
                        app.go_live(monitors, stream::Quality::P1080Smooth);
                        app.open_call_view();
                        app.stream_window = Some((app::StreamSource::Own, false));
                    }
                    Some("--demo-watch") => {
                        app.open_call_view();
                        demo::watch(&mut app);
                    }
                    Some("--demo-watch-window") => {
                        app.open_call_view();
                        demo::watch(&mut app);
                        app.stream_window = Some((app::StreamSource::Watched, false));
                    }
                    Some("--demo-cameras") => {
                        app.open_call_view();
                        demo::cameras(&mut app);
                    }
                    Some("--demo-mini") => {
                        demo::watch(&mut app);
                        app.mini.inline = true;
                    }
                    Some("--demo-mini-cameras") => {
                        demo::cameras(&mut app);
                        app.mini.inline = true;
                    }
                    Some("--demo-mini-window") => {
                        // The real window, which shows while another program is in front.
                        demo::watch(&mut app);
                        app.mini.demo_window = true;
                    }
                    Some("--demo-overlay") => {
                        app.open_call_view();
                        ui::overlay::demo(&mut app, false);
                    }
                    Some("--demo-overlay-window") => {
                        // The real window over the screen, to check it from outside.
                        ui::overlay::demo(&mut app, false);
                        app.overlay.inline = false;
                        app.settings.overlay_full_screen_only = false;
                    }
                    Some("--demo-overlay-chat") => {
                        app.open_call_view();
                        ui::overlay::demo(&mut app, true);
                    }
                    Some("--demo-voice-reactions") => {
                        app.open_call_view();
                        demo::voice_reactions(&mut app);
                    }
                    Some("--demo-unsaved") => {
                        app.settings_open = true;
                        app.settings_page = ui::settings::Page::Profiles;
                        ui::profile_edit::demo_unsaved(&mut app);
                    }
                    Some("--demo-switcher") => egui::Popup::open_id(&cc.egui_ctx, ui::switcher_popup_id()),
                    Some("--demo-whats-new") => app.whats_new = Some(ui::whats_new::of(env!("CARGO_PKG_VERSION"))),
                    Some("--demo-settings-gifs") => {
                        app.settings_open = true;
                        app.settings_page = ui::settings::Page::Chat;
                    }
                    Some("--demo-stage") => {
                        let monitors = ui::share::Picker::demo().monitors;
                        app.go_live(monitors, stream::Quality::P1080Smooth);
                        app.open_call_view();
                    }
                    Some("--demo-profile") => {
                        if let Some(user) = app.store.people.values().find(|u| u.username == "ana").cloned() {
                            app.profiles.insert(user.id, Some(std::sync::Arc::new(demo::profile(&app.store, user.id))));
                            let anchor = egui::Rect::from_min_size(egui::pos2(330.0, 170.0), egui::vec2(40.0, 20.0));
                            let guild = Some(discord::model::Id(10));
                            app.profile = Some(ui::profile::Card::demo(user, guild, anchor));
                        }
                    }
                    Some("--demo-friends") => app.view = state::View::Home { dm: None },
                    Some("--demo-pending") => {
                        app.view = state::View::Home { dm: None };
                        app.friends.tab = ui::friends::Tab::Pending;
                    }
                    Some("--demo-add-friend") => {
                        app.view = state::View::Home { dm: None };
                        app.friends.tab = ui::friends::Tab::Add;
                        app.friends.username = "@ana_codes".into();
                    }
                    Some("--demo-full-profile") => {
                        if let Some(user) = app.store.people.values().find(|u| u.username == "ana").cloned() {
                            app.profiles.insert(user.id, Some(std::sync::Arc::new(demo::profile(&app.store, user.id))));
                            app.full_profile = Some(ui::profile::FullProfile { user, guild: Some(discord::model::Id(10)), tab: ui::profile::Tab::About });
                        }
                    }
                    Some("--demo-picker") => {
                        let channel = discord::model::Id(101);
                        if let Some(message) = app.store.log(channel).messages.keys().next_back().copied() {
                            let at = egui::pos2(900.0, 260.0);
                            ui::reactions::request(&cc.egui_ctx, ui::reactions::Request::Pick { channel, message, at });
                        }
                    }
                    Some("--demo-join") => {
                        let invite = demo::invite(&app.store);
                        app.join = Some(ui::servers::JoinDialog {
                            text: "https://discord.gg/night-shift".into(),
                            asked: Some(invite.code.clone()),
                            preview: Some(Ok(Box::new(invite))),
                            joining: false,
                        });
                    }
                    Some(tab @ ("--demo-gifs" | "--demo-stickers" | "--demo-emoji")) => {
                        let tab = match tab {
                            "--demo-gifs" => ui::expressions::Tab::Gifs,
                            "--demo-stickers" => ui::expressions::Tab::Stickers,
                            _ => ui::expressions::Tab::Emoji,
                        };
                        if let Some(channel) = app.view.channel() {
                            // The message box moves it into place on the first frame.
                            let anchor = egui::Rect::from_min_size(egui::pos2(300.0, 780.0), egui::vec2(760.0, 46.0));
                            // `--gif-search <text>` and `--gif-provider <name>` for screenshots of results.
                            let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
                            if let Some(provider) = flag("--gif-provider") {
                                app.settings.gif_provider = provider;
                            }
                            let search = flag("--gif-search").unwrap_or_default();
                            app.expressions = Some(ui::expressions::Picker::new(channel, tab, anchor, 0).with_search(&search));
                        }
                    }
                    Some("--demo-reply") => demo::reply(&mut app),
                    Some("--demo-edit") => demo::edit(&mut app),
                    Some("--demo-delete") => demo::delete(&mut app),
                    Some("--demo-message-menu") => demo::point_at_own_message(&mut app, &cc.egui_ctx, false, true),
                    Some("--demo-message-actions") => demo::point_at_own_message(&mut app, &cc.egui_ctx, true, false),
                    Some("--demo-group") => {
                        let group = discord::model::Id(502);
                        app.open_dm(group);
                        let mia = app.store.people.values().filter(|u| u.username == "mia").map(|u| u.id).collect();
                        app.group_picker = Some(ui::friends::GroupPicker { channel: group, search: String::new(), picked: mia });
                    }
                    _ => {}
                }
            } else {
                app.tray = tray::Tray::new(&cc.egui_ctx);
            }
            if updater.is_some() {
                app.updater = updater;
            }
            app.start_hidden = start_hidden && app.tray.is_some();
            app.call_window_inline = app.demo_call_window && screenshot.is_some();
            app.screenshot = screenshot;
            Ok(Box::new(app))
        }),
    );
    runtime.shutdown_background();
    // The new version, started next, must find the place free.
    drop(lock);
    update::restart_if_requested();
    result
}

/// The animated logo (cat-eared Clyde), shown on the login screen and in the server rail.
pub const LOGO_GIF: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/logo.gif"));
pub const ICON_PNG: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icon.png"));

/// The window icon: the logo's first frame with rounded corners.
pub fn icon() -> egui::IconData {
    let Ok(image) = image::load_from_memory(ICON_PNG) else { return egui::IconData::default() };
    let mut image = image.to_rgba8();
    let (width, height) = image.dimensions();
    let radius = width as f32 * 0.22;
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let cx = px.clamp(radius, width as f32 - radius);
        let cy = py.clamp(radius, height as f32 - radius);
        let outside = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() - radius;
        if outside > 0.0 {
            pixel[3] = (255.0 * (1.0 - outside).clamp(0.0, 1.0)) as u8;
        }
    }
    egui::IconData { rgba: image.into_raw(), width, height }
}
