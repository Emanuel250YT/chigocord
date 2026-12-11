//! The message box's picker, as in Discord: GIFs (KLIPY, what Discord's own picker searches, and
//! the other GIF sites in `crate::gifs`), the servers' stickers, and emojis. A GIF or a sticker is
//! sent as soon as it is clicked; an emoji goes into the message at the cursor.

use std::time::{Duration, Instant};

use egui::text::{CCursor, CCursorRange};
use egui::{Align2, Color32, CursorIcon, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Emoji, Id, Sticker};
use crate::gifs::{Engine, Gif, Query};
use crate::theme;

/// Room the three buttons take at the right of the message box: the item spacing after the text
/// box and the extra gap (8 each), three 32-point buttons and the two 8-point gaps between them.
pub const BUTTONS_WIDTH: f32 = 8.0 + 8.0 + 3.0 * 32.0 + 2.0 * 8.0;
const SIZE: Vec2 = vec2(440.0, 480.0);
const GAP: f32 = 6.0;
/// A pause in typing this long before a GIF site is asked.
const SETTLE: Duration = Duration::from_millis(350);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Gifs,
    Stickers,
    Emoji,
}

/// The picker, open above one channel's message box.
#[derive(Clone, Debug)]
pub struct Picker {
    pub channel: Id,
    pub tab: Tab,
    /// The message box, which the picker opens above.
    anchor: Rect,
    search: String,
    /// When the search last changed.
    typed: Option<Instant>,
    /// KLIPY's trending GIFs instead of its categories.
    trending: bool,
    opened: u64,
}

impl Picker {
    pub fn new(channel: Id, tab: Tab, anchor: Rect, frame: u64) -> Self {
        Self { channel, tab, anchor, search: String::new(), typed: None, trending: false, opened: frame }
    }

    /// Opens with a search already typed (demo screenshots).
    pub fn with_search(mut self, search: &str) -> Self {
        search.clone_into(&mut self.search);
        self
    }
}

/// The GIF, sticker and emoji buttons at the right of the message box; returns the one clicked.
pub fn buttons(ui: &mut Ui) -> Option<Tab> {
    ui.add_space(8.0);
    let mut clicked = None;
    for (tab, tip) in [(Tab::Gifs, t!("Open GIF picker")), (Tab::Stickers, t!("Open sticker picker")), (Tab::Emoji, t!("Select emoji"))] {
        let (rect, response) = ui.allocate_exact_size(vec2(32.0, 24.0), Sense::click());
        let response = response.on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
        let color = if response.hovered() { theme::BRIGHT } else { theme::MUTED };
        match tab {
            Tab::Gifs => gif_mark(ui, rect, color),
            Tab::Stickers => sticker_mark(ui, rect, color),
            Tab::Emoji => face(ui, rect.center(), 9.5, color),
        }
        if response.clicked() {
            clicked = Some(tab);
        }
    }
    clicked
}

fn gif_mark(ui: &Ui, rect: Rect, color: Color32) {
    let frame = Rect::from_center_size(rect.center(), vec2(24.0, 17.0));
    ui.painter().rect_stroke(frame, 4.0, Stroke::new(1.6, color), egui::StrokeKind::Inside);
    ui.painter().text(frame.center() + vec2(0.0, 0.5), Align2::CENTER_CENTER, "GIF", theme::bold(10.0), color);
}

/// A square with a peeled corner, Discord's sticker mark.
fn sticker_mark(ui: &Ui, rect: Rect, color: Color32) {
    let r = Rect::from_center_size(rect.center(), vec2(19.0, 19.0));
    let fold = 7.0;
    let stroke = Stroke::new(1.6, color);
    let outline = vec![
        r.left_top(),
        pos2(r.right(), r.top()),
        pos2(r.right(), r.bottom() - fold),
        pos2(r.right() - fold, r.bottom()),
        r.left_bottom(),
        r.left_top(),
    ];
    ui.painter().add(egui::Shape::line(outline, stroke));
    ui.painter().add(egui::Shape::line(vec![pos2(r.right(), r.bottom() - fold), pos2(r.right() - fold, r.bottom() - fold), pos2(r.right() - fold, r.bottom())], stroke));
    face_features(ui, r.center() - vec2(1.5, 1.5), 5.0, color);
}

/// A smiley outline.
fn face(ui: &Ui, center: Pos2, radius: f32, color: Color32) {
    ui.painter().circle_stroke(center, radius, Stroke::new(1.6, color));
    face_features(ui, center, radius, color);
}

fn face_features(ui: &Ui, center: Pos2, radius: f32, color: Color32) {
    let painter = ui.painter();
    painter.circle_filled(center + vec2(-radius * 0.38, -radius * 0.25), 1.3, color);
    painter.circle_filled(center + vec2(radius * 0.38, -radius * 0.25), 1.3, color);
    let mouth: Vec<Pos2> = (0..=8)
        .map(|i| {
            let angle = std::f32::consts::PI * (0.15 + 0.7 * i as f32 / 8.0);
            center + vec2(angle.cos(), angle.sin()) * radius * 0.5
        })
        .collect();
    painter.add(egui::Shape::line(mouth, Stroke::new(1.4, color)));
}

/// Opens the picker on a tab; the open tab's button closes it.
pub fn toggle(app: &mut App, ctx: &egui::Context, channel: Id, tab: Tab, anchor: Rect) {
    let frame = ctx.cumulative_frame_nr();
    match &mut app.expressions {
        Some(picker) if picker.channel == channel && picker.tab == tab => app.expressions = None,
        Some(picker) if picker.channel == channel => {
            picker.tab = tab;
            picker.search.clear();
            picker.typed = None;
            picker.opened = frame;
        }
        _ => app.expressions = Some(Picker::new(channel, tab, anchor, frame)),
    }
}

/// Keeps the picker above the message box as the box grows.
pub fn follow(app: &mut App, channel: Id, anchor: Rect) {
    if let Some(picker) = &mut app.expressions
        && picker.channel == channel
    {
        picker.anchor = anchor;
    }
}

/// What a click in the picker asked for, carried out once it is drawn.
enum Chosen {
    Gif(String),
    Sticker(Sticker),
    Emoji { emoji: Emoji, keep_open: bool },
    Category(String),
    Trending(bool),
    Provider(String),
    MoreGifs,
    OpenSettings,
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut picker) = app.expressions.clone() else { return };
    if app.view.channel() != Some(picker.channel) {
        app.expressions = None;
        return;
    }
    let channel = app.store.channel(picker.channel);
    let here = channel.and_then(|c| c.guild_id);
    // Adult GIF sites: age-restricted channels and direct messages only.
    let adult_ok = channel.is_some_and(|c| c.guild_id.is_none() || c.nsfw);
    let providers = crate::gifs::all(&app.settings.gif_providers);
    let provider = providers.iter().find(|p| p.name == app.settings.gif_provider).unwrap_or(&providers[0]).clone();
    let has_key = app.gif_keys.get(&provider.name).is_some_and(|k| !k.is_empty());
    let blocked = if provider.adult && !adult_ok {
        Some((t!("{name} is only searched in age-restricted channels and direct messages.", name = provider.name), false))
    } else if provider.needs_key && !has_key {
        let note = if provider.engine.key_has_user() {
            t!("{name} needs your API key and user id, from your account on the site.", name = provider.name)
        } else {
            t!("{name} needs your API key, from your account on the site.", name = provider.name)
        };
        Some((note, true))
    } else {
        None
    };

    // Ask the GIF site once typing pauses.
    if picker.tab == Tab::Gifs && blocked.is_none() {
        let waited = picker.typed.map_or(SETTLE, |at| at.elapsed());
        if waited >= SETTLE {
            let text = picker.search.trim().to_owned();
            let trending = picker.trending && text.is_empty() && provider.engine == Engine::Discord;
            app.search_gifs(Query { provider: provider.clone(), text, trending, safe: !adult_ok, page: 0 });
        } else {
            ctx.request_repaint_after(SETTLE - waited);
        }
    }

    if picker.tab == Tab::Stickers && !app.packs_asked {
        app.packs_asked = true;
        if let Some(searcher) = &app.gif_searcher {
            searcher.fetch_packs();
        }
    }

    let screen = ctx.content_rect();
    let x = (picker.anchor.right() - SIZE.x).clamp(screen.left() + 8.0, (screen.right() - SIZE.x - 8.0).max(screen.left() + 8.0));
    let y = (picker.anchor.top() - SIZE.y - 8.0).max(screen.top() + 8.0);
    let mut chosen = None;
    let area = egui::Area::new(egui::Id::unique("expression-picker")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
        egui::Frame::new()
            .fill(theme::RAIL)
            .corner_radius(8.0)
            .inner_margin(Margin::same(10))
            .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) })
            .show(ui, |ui| {
                ui.set_width(SIZE.x - 20.0);
                ui.set_height(SIZE.y - 20.0);
                tabs(ui, &mut picker);
                ui.add_space(8.0);
                let hint = match picker.tab {
                    Tab::Gifs if provider.engine.by_tags() => t!("Search {name} by tags", name = provider.name),
                    Tab::Gifs => t!("Search {name}", name = provider.name),
                    Tab::Stickers => t!("Find stickers").to_owned(),
                    Tab::Emoji => t!("Find the perfect emoji").to_owned(),
                };
                let edit = ui
                    .horizontal(|ui| {
                        let width = if picker.tab == Tab::Gifs { ui.available_width() - 158.0 } else { ui.available_width() };
                        let edit = ui.add(TextEdit::singleline(&mut picker.search).hint_text(hint).desired_width(width));
                        if picker.tab == Tab::Gifs {
                            ui.add_space(8.0);
                            if let Some(name) = provider_choice(ui, &providers, &provider.name, adult_ok) {
                                chosen = Some(Chosen::Provider(name));
                            }
                        }
                        edit
                    })
                    .inner;
                if ctx.cumulative_frame_nr() <= picker.opened + 1 {
                    edit.request_focus();
                }
                crate::ui::menus::text_box(&edit, &mut picker.search);
                if edit.changed() {
                    picker.typed = Some(Instant::now());
                    picker.trending = false;
                }
                ui.add_space(8.0);
                let search = picker.search.trim().to_lowercase();
                let pick = match picker.tab {
                    Tab::Gifs => gifs_tab(ui, app, &picker, &provider, blocked.as_ref()),
                    Tab::Stickers => stickers_tab(ui, app, here, &search),
                    Tab::Emoji => crate::ui::reactions::emoji_grid(ui, &app.store, here, &search, "expressions")
                        .map(|emoji| Chosen::Emoji { emoji, keep_open: ui.input(|i| i.modifiers.shift) }),
                };
                if pick.is_some() {
                    chosen = pick;
                }
            });
    });

    let mut close = false;
    match chosen {
        Some(Chosen::Gif(link)) => {
            app.send_link(picker.channel, link);
            close = true;
        }
        Some(Chosen::Sticker(sticker)) => {
            app.send_sticker(picker.channel, &sticker);
            close = true;
        }
        Some(Chosen::Emoji { emoji, keep_open }) => {
            insert_emoji(app, ctx, picker.channel, &emoji);
            close = !keep_open;
        }
        Some(Chosen::Category(name)) => {
            picker.search = name;
            picker.typed = None;
            picker.trending = false;
        }
        Some(Chosen::Trending(on)) => {
            picker.trending = on;
            picker.search.clear();
            picker.typed = None;
        }
        Some(Chosen::Provider(name)) => {
            let mut settings = app.settings.clone();
            settings.gif_provider = name;
            app.set_settings(settings);
            picker.trending = false;
            picker.typed = None;
        }
        Some(Chosen::MoreGifs) => app.more_gifs(),
        Some(Chosen::OpenSettings) => {
            app.settings_open = true;
            app.settings_page = crate::ui::settings::Page::Chat;
            close = true;
        }
        None => {}
    }
    // The buttons that open the picker are left out: they close or switch it themselves.
    let buttons = Rect::from_min_max(pos2(picker.anchor.right() - BUTTONS_WIDTH - 16.0, picker.anchor.top()), picker.anchor.max);
    let pressed_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !buttons.contains(p)))
        && !area.response.contains_pointer()
        && !egui::Popup::is_any_open(ctx)
        && ctx.cumulative_frame_nr() > picker.opened + 1;
    if close || pressed_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.expressions = None;
        if close {
            app.focus_composer = true;
        }
    } else {
        app.expressions = Some(picker);
    }
}

fn tabs(ui: &mut Ui, picker: &mut Picker) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (tab, name) in [(Tab::Gifs, t!("GIFs")), (Tab::Stickers, t!("Stickers")), (Tab::Emoji, t!("Emoji"))] {
            let selected = picker.tab == tab;
            let galley = ui.painter().layout_no_wrap(name.to_owned(), theme::bold(14.0), Color32::WHITE);
            let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(20.0, 10.0), Sense::click());
            let response = response.on_hover_cursor(CursorIcon::PointingHand);
            if selected {
                ui.painter().rect_filled(rect, 4.0, theme::SELECTED);
            } else if response.hovered() {
                ui.painter().rect_filled(rect, 4.0, theme::HOVER);
            }
            let color = if selected || response.hovered() { theme::BRIGHT } else { theme::MUTED };
            ui.painter().galley_with_override_text_color(rect.center() - galley.size() / 2.0, galley, color);
            if response.clicked() && !selected {
                picker.tab = tab;
                picker.search.clear();
                picker.typed = None;
            }
        }
    });
}

/// The GIF site dropdown; returns the site picked. Adult sites can't be picked outside
/// age-restricted channels and direct messages.
fn provider_choice(ui: &mut Ui, providers: &[crate::gifs::Provider], current: &str, adult_ok: bool) -> Option<String> {
    let mut picked = None;
    egui::ComboBox::from_id_salt("gif-provider")
        .width(150.0)
        .height(360.0)
        .selected_text(RichText::new(current).size(13.0).color(theme::TEXT))
        .truncate()
        .show_ui(ui, |ui| {
            crate::ui::menus::look(ui);
            for provider in providers {
                let allowed = !provider.adult || adult_ok;
                let label = if allowed { provider.name.clone() } else { t!("{name} (18+ channels)", name = provider.name) };
                let response = ui.add_enabled(allowed, egui::Button::selectable(provider.name == current, label));
                let response = if provider.adult { response.on_hover_text(t!("Adult site: age-restricted channels and direct messages only.")) } else { response };
                if response.clicked() && provider.name != current {
                    picked = Some(provider.name.clone());
                }
            }
        });
    picked
}

fn centered_note(ui: &mut Ui, text: &str) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(text).size(14.0).color(theme::MUTED));
    });
}

fn gifs_tab(ui: &mut Ui, app: &App, picker: &Picker, provider: &crate::gifs::Provider, blocked: Option<&(String, bool)>) -> Option<Chosen> {
    if let Some((reason, needs_key)) = blocked {
        centered_note(ui, reason);
        if *needs_key {
            ui.add_space(10.0);
            let mut open = false;
            ui.vertical_centered(|ui| {
                open = ui.add(egui::Button::new(RichText::new(t!("Add it in Settings")).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(150.0, 32.0))).clicked();
            });
            if open {
                return Some(Chosen::OpenSettings);
            }
        }
        return None;
    }
    let state = &app.gifs;
    let mut chosen = None;
    let showing_trending = picker.trending && picker.search.trim().is_empty();
    if showing_trending {
        let back = ui.add(egui::Label::new(RichText::new(t!("‹  Trending GIFs")).font(theme::bold(14.0)).color(theme::BRIGHT)).sense(Sense::click()));
        if back.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            chosen = Some(Chosen::Trending(false));
        }
        ui.add_space(6.0);
    }
    if state.loading && state.page.gifs.is_empty() && state.page.categories.is_empty() {
        ui.add_space(60.0);
        ui.vertical_centered(|ui| ui.spinner());
        return chosen;
    }
    if let Some(error) = &state.error {
        centered_note(ui, error);
        return chosen;
    }
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        let categories = provider.engine == Engine::Discord && !showing_trending && picker.search.trim().is_empty();
        if categories {
            if let Some(pick) = category_grid(ui, state) {
                chosen = Some(pick);
            }
            return;
        }
        if state.page.gifs.is_empty() {
            centered_note(ui, t!("No GIFs found. Try other words."));
            return;
        }
        let (clicked, reached_end) = masonry(ui, &state.page.gifs);
        if let Some(index) = clicked {
            chosen = Some(Chosen::Gif(state.page.gifs[index].link.clone()));
        }
        if state.loading {
            ui.add_space(8.0);
            ui.vertical_centered(|ui| ui.spinner());
        } else if reached_end && state.page.more {
            chosen = chosen.take().or(Some(Chosen::MoreGifs));
        }
    });
    chosen
}

/// The URI that makes egui animate a moving preview.
fn preview_uri(gif: &Gif) -> String {
    if !gif.animated {
        return gif.preview.clone();
    }
    let path = gif.preview.split(['?', '#']).next().unwrap_or_default().to_ascii_lowercase();
    crate::media::animated(&gif.preview, if path.ends_with(".gif") { "gif" } else { "webp" })
}

/// GIFs in two columns, each as tall as its picture; returns the one clicked and whether the
/// last one is on screen (time for the next page).
fn masonry(ui: &mut Ui, gifs: &[Gif]) -> (Option<usize>, bool) {
    let width = ui.available_width();
    let column = (width - GAP) / 2.0;
    let mut tops = [0.0f32; 2];
    let places: Vec<(usize, f32, f32)> = gifs
        .iter()
        .map(|gif| {
            let ratio = if gif.width > 0.0 && gif.height > 0.0 { gif.height / gif.width } else { 1.0 };
            let height = (column * ratio).clamp(60.0, 360.0);
            let side = if tops[0] <= tops[1] { 0 } else { 1 };
            let top = tops[side];
            tops[side] += height + GAP;
            (side, top, height)
        })
        .collect();
    let (area, _) = ui.allocate_exact_size(vec2(width, tops[0].max(tops[1])), Sense::hover());
    let mut clicked = None;
    let mut reached_end = false;
    for (index, (gif, (side, top, height))) in gifs.iter().zip(places).enumerate() {
        let rect = Rect::from_min_size(area.min + vec2(side as f32 * (column + GAP), top), vec2(column, height));
        if !ui.is_rect_visible(rect) {
            continue;
        }
        if index + 1 == gifs.len() {
            reached_end = true;
        }
        let response = ui.interact(rect, egui::Id::unique(("gif", index, &gif.link)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, 6.0, theme::EMBED);
        egui::Image::from_uri(preview_uri(gif)).corner_radius(6.0).show_loading_spinner(false).paint_at(ui, rect);
        if !gif.animated {
            badge(ui, rect, if gif.video { t!("VIDEO") } else { "GIF" });
        }
        if response.hovered() {
            ui.painter().rect_stroke(rect, 6.0, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
        }
        let response = if gif.title.is_empty() { response } else { response.on_hover_text(&gif.title) };
        if response.clicked() {
            clicked = Some(index);
        }
    }
    (clicked, reached_end)
}

fn badge(ui: &Ui, rect: Rect, text: &str) {
    let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::bold(10.0), Color32::WHITE);
    let pill = Rect::from_min_size(rect.left_bottom() + vec2(6.0, -galley.size().y - 10.0), galley.size() + vec2(8.0, 4.0));
    ui.painter().rect_filled(pill, 3.0, Color32::from_black_alpha(170));
    ui.painter().galley(pill.min + vec2(4.0, 2.0), galley, Color32::WHITE);
}

/// KLIPY's start page: Trending GIFs, then its categories; the pictures move while hovered.
fn category_grid(ui: &mut Ui, state: &crate::app::GifSearch) -> Option<Chosen> {
    let width = ui.available_width();
    let column = (width - GAP) / 2.0;
    let height = 100.0;
    let tiles: Vec<(String, Option<String>, bool)> = std::iter::once((t!("Trending GIFs").to_owned(), state.page.gifs.first().map(preview_uri), true))
        .chain(state.page.categories.iter().map(|c| (c.name.clone(), Some(c.preview.clone()), false)))
        .collect();
    let rows = tiles.len().div_ceil(2);
    let (area, _) = ui.allocate_exact_size(vec2(width, rows as f32 * (height + GAP)), Sense::hover());
    let mut chosen = None;
    for (index, (name, preview, trending)) in tiles.iter().enumerate() {
        let rect = Rect::from_min_size(area.min + vec2((index % 2) as f32 * (column + GAP), (index / 2) as f32 * (height + GAP)), vec2(column, height));
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let response = ui.interact(rect, egui::Id::unique(("gif-category", index)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, 6.0, theme::EMBED);
        if let Some(preview) = preview {
            // Categories come as stills until hovered; "Trending GIFs" always moves.
            let uri = if response.hovered() && !trending { crate::media::animated(preview, "webp") } else { preview.clone() };
            egui::Image::from_uri(uri).corner_radius(6.0).show_loading_spinner(false).paint_at(ui, rect);
        }
        let shade = if response.hovered() { 90 } else { 140 };
        ui.painter().rect_filled(rect, 6.0, Color32::from_black_alpha(shade));
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, name, theme::bold(15.0), Color32::WHITE);
        if response.clicked() {
            chosen = Some(if *trending { Chosen::Trending(true) } else { Chosen::Category(name.clone()) });
        }
    }
    chosen
}

const STICKER_CELL: f32 = 100.0;

/// The servers' stickers, this server's first, then Discord's own packs. Without Nitro only this
/// server's and Discord's can be sent.
fn stickers_tab(ui: &mut Ui, app: &App, here: Option<Id>, search: &str) -> Option<Chosen> {
    let nitro = app.store.has_nitro();
    let matches = |s: &&Sticker| search.is_empty() || s.name.to_lowercase().contains(search) || s.tags.to_lowercase().contains(search);
    let guilds = app.store.guilds.iter().filter(|g| Some(g.id) == here).chain(app.store.guilds.iter().filter(|g| Some(g.id) != here));
    let packs = app.sticker_packs.iter().flatten().map(|pack| (pack.name.as_str(), true, pack.stickers.iter().filter(matches).collect::<Vec<_>>()));
    let sections: Vec<(&str, bool, Vec<&Sticker>)> = guilds
        .map(|guild| (guild.name.as_str(), nitro || Some(guild.id) == here, guild.stickers.iter().filter(matches).collect::<Vec<_>>()))
        .chain(packs)
        .filter(|(_, _, stickers)| !stickers.is_empty())
        .collect();
    if sections.is_empty() {
        if app.sticker_packs.is_none() {
            ui.add_space(60.0);
            ui.vertical_centered(|ui| ui.spinner());
        } else {
            centered_note(ui, if search.is_empty() { t!("No stickers to show.") } else { t!("No stickers match.") });
        }
        return None;
    }
    let mut chosen = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        for (name, allowed, stickers) in &sections {
            ui.add_space(4.0);
            ui.label(RichText::new(name.to_uppercase()).font(theme::bold(12.0)).color(theme::MUTED));
            ui.add_space(4.0);
            let per_row = ((ui.available_width() / STICKER_CELL).floor() as usize).max(1);
            for row in stickers.chunks(per_row) {
                let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), STICKER_CELL), Sense::hover());
                for (column, sticker) in row.iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(line.left() + column as f32 * STICKER_CELL, line.top()), Vec2::splat(STICKER_CELL));
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let usable = sticker.available && *allowed;
                    let response = ui.interact(rect, egui::Id::unique(("sticker", sticker.id)), if usable { Sense::click() } else { Sense::hover() });
                    if usable && response.hovered() {
                        ui.painter().rect_filled(rect.shrink(2.0), 8.0, theme::HOVER);
                    }
                    let inner = rect.shrink(10.0);
                    match crate::media::sticker(&sticker.item()) {
                        Some(url) => {
                            let tint = if usable { Color32::WHITE } else { Color32::from_white_alpha(70) };
                            egui::Image::from_uri(url).tint(tint).show_loading_spinner(false).paint_at(ui, inner);
                        }
                        None => {
                            ui.painter().text(inner.center(), Align2::CENTER_CENTER, &sticker.name, FontId::proportional(12.0), theme::MUTED);
                        }
                    }
                    let tip = if !sticker.available {
                        t!("{name}: unavailable, the server lost the boost level for it.", name = sticker.name)
                    } else if !usable {
                        t!("{name}: Nitro lets you send stickers from other servers.", name = sticker.name)
                    } else {
                        sticker.name.clone()
                    };
                    let response = response.on_hover_text(tip);
                    if usable && response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        chosen = Some(Chosen::Sticker((*sticker).clone()));
                    }
                }
            }
        }
    });
    chosen
}

/// Puts an emoji into the channel's draft at the cursor (a custom one as `<:name:id>`).
fn insert_emoji(app: &mut App, ctx: &egui::Context, channel: Id, emoji: &Emoji) {
    let name = emoji.name.clone().unwrap_or_default();
    let text = match emoji.id {
        Some(id) => format!("<{}:{name}:{id}>", if emoji.animated { "a" } else { "" }),
        None => name,
    };
    let id = crate::ui::composer_id(channel);
    let draft = app.drafts.entry(channel).or_default();
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    let length = draft.chars().count();
    let selection = state.cursor.char_range().map(|r| r.as_sorted_char_range()).map(|r| r.start.0.min(length)..r.end.0.min(length)).unwrap_or(length..length);
    crate::ui::menus::replace_chars(draft, selection.clone(), &text);
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(selection.start + text.chars().count()))));
    state.store(ctx, id);
    app.focus_composer = true;
}
