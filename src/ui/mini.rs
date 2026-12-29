//! The mini player: what the account is watching in its call (a stream, or people's cameras) in
//! a small window over the others while Chigocord is not in front, in the bottom-right corner of
//! the screen in use. It never takes the focus; it can be dragged elsewhere, where it stays, and
//! goes away with its X until the next time Chigocord is left.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align2, Color32, CursorIcon, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use serde::{Deserialize, Serialize};

use crate::app::{App, StreamSource};
use crate::discord::model::Id;
use crate::theme::{self, glyph};
use crate::ui::{call, paint_text};

/// Its window's title, which also finds it to place it.
pub const TITLE: &str = "Chigocord Mini Player";
/// Chigocord has to be away this long: a click on the taskbar is not leaving it.
const AWAY: Duration = Duration::from_millis(400);
/// While it could show and does not, how often that is looked at again.
const LOOK: Duration = Duration::from_millis(250);
/// More cameras than this are too small to see: the ones who spoke last show.
const MOST_CAMERAS: usize = 4;
/// A video narrower than this in Chigocord's own window is not being watched there.
const WATCHABLE: f32 = 240.0;

/// Where the window is made, as Windows puts minimized ones.
const OUT_OF_SIGHT: Pos2 = pos2(-32000.0, -32000.0);

/// How big the window is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::Small, Size::Medium, Size::Large];

    pub fn label(self) -> &'static str {
        match self {
            Size::Small => t!("Small"),
            Size::Medium => t!("Medium"),
            Size::Large => t!("Large"),
        }
    }

    fn points(self) -> Vec2 {
        match self {
            Size::Small => vec2(320.0, 180.0),
            Size::Medium => vec2(400.0, 225.0),
            Size::Large => vec2(560.0, 315.0),
        }
    }
}

#[derive(Default)]
pub struct Mini {
    on: bool,
    /// Closed with its X.
    closed: bool,
    /// Since when another program is in front.
    away: Option<Instant>,
    /// Where Chigocord's own window drew the video in its last frame, in points.
    in_app: Option<Rect>,
    /// The size it was last placed with, once it was.
    placed: Option<Size>,
    /// While it is dragged: the pointer and the window's corner when that began, in pixels.
    drag: Option<([i32; 2], [i32; 2])>,
    /// When each person was last heard, to choose among many cameras.
    spoke: HashMap<Id, Instant>,
    /// Demo screenshots capture the main window only: it is drawn there instead.
    pub inline: bool,
    /// The demo shows the real window too, to check it from outside.
    pub demo_window: bool,
}

impl Mini {
    /// Chigocord's own window starts a frame: nothing is drawn in it yet.
    pub fn new_frame(&mut self) {
        self.in_app = None;
    }

    /// A video that the mini player would show was drawn at `rect` in Chigocord's own window.
    pub fn drawn(&mut self, ui: &Ui, rect: Rect) {
        if ui.ctx().viewport_id() == egui::ViewportId::ROOT && rect.width() >= WATCHABLE {
            self.in_app = Some(self.in_app.map_or(rect, |before| before.union(rect)));
        }
    }
}

/// What there is to show.
#[derive(Clone, Debug, PartialEq)]
enum Showing {
    Stream(Id),
    Cameras(Vec<Id>),
}

fn showing(app: &App) -> Option<Showing> {
    if let Some(watching) = &app.watching {
        // In a window of its own already.
        let popped_out = app.stream_window.is_some_and(|(source, _)| source == StreamSource::Watched);
        return (!popped_out).then_some(Showing::Stream(watching.user));
    }
    let cameras = most_recent(app.cameras_on(), &app.mini.spoke);
    (!cameras.is_empty()).then_some(Showing::Cameras(cameras))
}

/// At most `MOST_CAMERAS` of `cameras`, the ones heard last, in the order they came.
fn most_recent(cameras: Vec<Id>, spoke: &HashMap<Id, Instant>) -> Vec<Id> {
    if cameras.len() <= MOST_CAMERAS {
        return cameras;
    }
    let mut chosen = cameras.clone();
    chosen.sort_by_key(|user| std::cmp::Reverse(spoke.get(user).copied()));
    chosen.truncate(MOST_CAMERAS);
    cameras.into_iter().filter(|user| chosen.contains(user)).collect()
}

/// Every frame, also while Chigocord is hidden: whether it shows.
pub fn logic(app: &mut App, ctx: &egui::Context) {
    if let Some(call) = &app.call {
        let now = Instant::now();
        app.mini.spoke.extend(call.speaking.iter().map(|user| (*user, now)));
    }
    if !app.settings.mini_player || showing(app).is_none() {
        let Mini { inline, demo_window, in_app, .. } = app.mini;
        app.mini = Mini { inline, demo_window, in_app, ..Default::default() };
        return;
    }
    if app.demo && !app.mini.demo_window {
        app.mini.on = app.mini.inline;
        return;
    }
    // With the overlay's chat open Chigocord has the focus, but the game is still what shows.
    if !app.overlay.open {
        let ours = crate::overlay::front().ours;
        let on = app.mini.on;
        let mini = &mut app.mini;
        if ours {
            (mini.on, mini.closed, mini.away) = (false, false, None);
        } else {
            let since = *mini.away.get_or_insert_with(Instant::now);
            let area = mini.in_app.map(|rect| rect * ctx.pixels_per_point());
            let clear = app.hwnd.zip(area).and_then(|(window, area)| crate::overlay::uncovered(window, area, TITLE));
            mini.on = !mini.closed && since.elapsed() >= AWAY && !seen_in_app(on, clear, area.is_some());
        }
    }
    if app.mini.on && ctx.input(|i| i.viewport().visible()) == Some(false) {
        // A hidden window runs no ui, and this one is drawn from it.
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
    }
    if !app.mini.on {
        app.mini.placed = None;
        ctx.request_repaint_after(LOOK);
    }
}

/// Whether the video is in plain sight in Chigocord's own window (on another screen, say), so a
/// second one would be too many. `clear` is how much of it no other program covers, `None` when
/// the mini player itself is over all of it. It takes more to change than to stay, so a window
/// half over the video does not make the mini player blink.
fn seen_in_app(on: bool, clear: Option<f32>, drawn: bool) -> bool {
    match clear {
        _ if !drawn => false,
        Some(clear) => clear >= if on { 0.95 } else { 0.5 },
        None => !on,
    }
}

/// Draws the window, or nothing.
pub fn show(app: &mut App, ctx: &egui::Context) {
    if !app.mini.on {
        return;
    }
    let Some(showing) = showing(app) else { return };
    let size = app.settings.mini_player_size;
    if app.mini.inline {
        let rect = Rect::from_min_size(ctx.content_rect().max - size.points() - vec2(16.0, 16.0), size.points());
        egui::Area::new(egui::Id::unique("mini-player-screenshot")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size.points(), Sense::hover());
            draw(app, ui, rect, &showing, true);
        });
        return;
    }
    let builder = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size(size.points())
        // Out of sight until it is placed, right after its first frame.
        .with_position(OUT_OF_SIGHT)
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_active(false)
        .with_always_on_top();
    let mut action = None;
    ctx.show_viewport_immediate(egui::ViewportId::from_hash_of("mini-player"), builder, |ui, _| {
        let rect = ui.max_rect();
        let hovered = ui.rect_contains_pointer(rect) || app.mini.drag.is_some();
        action = draw(app, ui, rect, &showing, hovered);
    });
    if app.mini.placed != Some(size) && crate::overlay::place_from_corner(TITLE, size.points(), app.settings.mini_player_offset, margin(app)) {
        app.mini.placed = Some(size);
    }
    match action {
        Some(Action::Close) => (app.mini.on, app.mini.closed) = (false, true),
        Some(Action::GoBack) => {
            // Leaving starts over too: the focus is still on its way back, and it must not show
            // again meanwhile.
            (app.mini.on, app.mini.away) = (false, None);
            app.settings_open = false;
            app.open_call_view();
            use egui::ViewportCommand;
            for command in [ViewportCommand::Visible(true), ViewportCommand::Minimized(false), ViewportCommand::Focus] {
                ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, command);
            }
        }
        None => {}
    }
}

/// Room the overlay takes in the same corner, in points.
fn margin(app: &App) -> f32 {
    let same_corner = app.settings.overlay && app.settings.overlay_corner == crate::overlay::Corner::BottomRight;
    if same_corner { crate::ui::overlay::SHOWING.x + 16.0 } else { 0.0 }
}

enum Action {
    Close,
    GoBack,
}

fn draw(app: &mut App, ui: &mut Ui, rect: Rect, showing: &Showing, hovered: bool) -> Option<Action> {
    ui.painter().rect_filled(rect, 0.0, Color32::from_gray(12));
    let title = match showing {
        Showing::Stream(user) => {
            stream(app, ui, rect);
            t!("{name}'s stream", name = name(app, *user))
        }
        Showing::Cameras(people) => {
            let tiles = call::tile_grid(rect, people.len(), 2.0);
            for (user, tile) in people.iter().zip(tiles) {
                camera(app, ui, tile, *user, people.len() > 1);
            }
            match people[..] {
                [only] => name(app, only),
                _ => String::new(),
            }
        }
    };
    ui.painter().rect_stroke(rect.shrink(0.5), 0.0, Stroke::new(1.0, Color32::from_white_alpha(20)), StrokeKind::Inside);
    let mut action = drag(app, ui, rect).then_some(Action::GoBack);
    if !hovered {
        return action;
    }
    // The strip darkens what is under it, so its text reads over any picture.
    let strip = Rect::from_min_size(rect.min, vec2(rect.width(), 36.0));
    ui.painter().rect_filled(strip, 0.0, Color32::from_black_alpha(170));
    let y = strip.center().y;
    let close = pos2(strip.right() - 20.0, y);
    let back = close - vec2(32.0, 0.0);
    paint_text(ui, pos2(strip.left() + 12.0, y), &title, theme::bold(13.0), Color32::WHITE, back.x - strip.left() - 36.0);
    if bare_button(ui, close, "mini-close", t!("Close"), glyph::CLOSE, 13.0) {
        action = Some(Action::Close);
    }
    if bare_button(ui, back, "mini-back", t!("Go back to Chigocord"), glyph::POP_OUT, 15.0) {
        action = Some(Action::GoBack);
    }
    action
}

fn name(app: &App, user: Id) -> String {
    app.store.person(user).map_or(t!("Someone").to_owned(), |user| user.display_name().to_owned())
}

/// An icon alone: brighter under the pointer, never in a box.
fn bare_button(ui: &Ui, center: Pos2, id: &str, tip: &str, icon: &str, size: f32) -> bool {
    let response = ui.interact(Rect::from_center_size(center, vec2(28.0, 28.0)), egui::Id::unique(id), Sense::click());
    let color = if response.hovered() { Color32::WHITE } else { Color32::from_white_alpha(190) };
    ui.painter().text(center, Align2::CENTER_CENTER, icon, theme::icon(size), color);
    response.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip).clicked()
}

/// How wide to ask for pictures: at least as wide as makes them come 30 times a second.
fn smooth(ui: &Ui, width: f32) -> f32 {
    width.max(crate::stream::SMOOTH as f32 / ui.ctx().pixels_per_point())
}

fn stream(app: &mut App, ui: &mut Ui, rect: Rect) {
    app.want_pictures(ui.ctx(), StreamSource::Watched, smooth(ui, rect.width()));
    match app.watched_frame(ui.ctx()) {
        Some(texture) => {
            let size = texture.resolution_vec2();
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            let picture = Rect::from_center_size(rect.center(), size * scale);
            egui::Image::new(egui::load::SizedTexture::from_handle(&texture)).paint_at(ui, picture);
        }
        None => {
            ui.put(Rect::from_center_size(rect.center() - vec2(0.0, 14.0), vec2(20.0, 20.0)), egui::Spinner::new().color(theme::MUTED));
            ui.painter().text(rect.center() + vec2(0.0, 14.0), Align2::CENTER_CENTER, t!("Waiting for the picture…"), FontId::proportional(13.0), theme::MUTED);
        }
    }
}

fn camera(app: &mut App, ui: &mut Ui, tile: Rect, user: Id, named: bool) {
    let name = name(app, user);
    match app.camera_frame(ui.ctx(), user, smooth(ui, tile.width())) {
        Some(texture) => call::camera_picture(ui, tile, &texture, 0.0),
        None => {
            ui.painter().rect_filled(tile, 0.0, theme::SIDEBAR);
            let side = (tile.height() * 0.4).min(72.0);
            call::avatar(ui, Rect::from_center_size(tile.center(), vec2(side, side)), app.store.person(user), &name);
        }
    }
    if named {
        call::name_tag(ui, tile, &name);
    }
    if app.call.as_ref().is_some_and(|call| call.speaking.contains(&user)) {
        ui.painter().rect_stroke(tile, 0.0, Stroke::new(2.0, theme::GREEN), StrokeKind::Inside);
    }
}

/// Moves the window with the pointer (Windows' own way of dragging a window would give it the
/// focus); `true` when it was double-clicked.
fn drag(app: &mut App, ui: &Ui, rect: Rect) -> bool {
    let response = ui.interact(rect, egui::Id::unique("mini-player-drag"), Sense::click_and_drag());
    if app.mini.inline {
        return false;
    }
    if response.drag_started() {
        app.mini.drag = crate::overlay::corner_of(TITLE).map(|corner| (crate::overlay::pointer(), corner));
    }
    let Some((from, corner)) = app.mini.drag else { return response.double_clicked() };
    let pointer = crate::overlay::pointer();
    let to = [corner[0] + pointer[0] - from[0], corner[1] + pointer[1] - from[1]];
    crate::overlay::move_to(TITLE, to);
    if response.dragged() {
        ui.ctx().request_repaint();
        return false;
    }
    app.mini.drag = None;
    if let Some(offset) = crate::overlay::offset_from_corner(TITLE) {
        let mut settings = app.settings.clone();
        settings.mini_player_offset = [offset[0] - margin(app), offset[1]];
        app.set_settings(settings);
    }
    false
}

#[cfg(test)]
mod tests {
    use crate::ui::mini::*;

    #[test]
    fn many_cameras_leave_the_ones_heard_last_in_their_order() {
        let people: Vec<Id> = (1..=6).map(Id).collect();
        let now = Instant::now();
        let spoke = HashMap::from([(Id(6), now), (Id(2), now - Duration::from_secs(5)), (Id(4), now - Duration::from_secs(9))]);
        assert_eq!(most_recent(people.clone(), &spoke), [Id(1), Id(2), Id(4), Id(6)]);
        assert_eq!(most_recent(people[..3].to_vec(), &spoke), people[..3]);
    }

    #[test]
    fn a_video_in_sight_in_chigocord_needs_no_mini_player() {
        // Not on that page, or all of it covered.
        assert!(!seen_in_app(false, None, false));
        assert!(!seen_in_app(false, Some(0.0), true));
        assert!(seen_in_app(false, Some(1.0), true));
        // Half covered: whatever shows, stays.
        assert!(seen_in_app(false, Some(0.6), true));
        assert!(!seen_in_app(true, Some(0.6), true));
        // Under the mini player itself nothing can be told.
        assert!(!seen_in_app(true, None, true));
    }
}
