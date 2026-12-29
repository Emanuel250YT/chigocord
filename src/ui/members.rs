//! The member list at the right of a server channel or a group, and the status marks on avatars.

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, ListGroup, ListItem, Status, User};
use crate::session::Command;
use crate::state::{Guild, UserStatus};
use crate::theme;
use crate::ui::{paint_text, profile};

const ROW: f32 = 44.0;
/// Discord sends the member list in windows of this many rows.
const WINDOW: u32 = 100;

pub fn status_color(status: Status) -> Color32 {
    match status {
        Status::Online => theme::GREEN,
        Status::Idle => theme::YELLOW,
        Status::DoNotDisturb => theme::RED,
        Status::Offline => Color32::from_rgb(0x80, 0x84, 0x8e),
    }
}

/// Discord's status marks, cut out of the avatar's corner: a dot (online), a moon (idle), a bar
/// (do not disturb) or a ring (offline).
pub fn status_mark(ui: &Ui, center: Pos2, radius: f32, status: Status, background: Color32) {
    let painter = ui.painter();
    painter.circle_filled(center, radius + 3.0, background);
    painter.circle_filled(center, radius, status_color(status));
    match status {
        Status::Online => {}
        Status::Idle => {
            painter.circle_filled(center + vec2(-radius * 0.5, -radius * 0.5), radius * 0.7, background);
        }
        Status::DoNotDisturb => {
            painter.rect_filled(Rect::from_center_size(center, vec2(radius * 1.3, radius * 0.5)), radius * 0.25, background);
        }
        Status::Offline => {
            painter.circle_filled(center, radius * 0.45, background);
        }
    }
}

/// The toggle in the chat header.
pub fn toggle(app: &mut App, ui: &mut Ui, center: Pos2) {
    let rect = Rect::from_center_size(center, vec2(32.0, 32.0));
    let shown = app.settings.show_members;
    let tip = if shown { t!("Hide Member List") } else { t!("Show Member List") };
    let response = ui.interact(rect, egui::Id::unique("member-list-toggle"), Sense::click()).on_hover_text(tip);
    let color = if shown || response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, theme::glyph::PEOPLE, theme::icon(20.0), color);
    if response.clicked() {
        let mut settings = app.settings.clone();
        settings.show_members = !shown;
        app.set_settings(settings);
    }
}

struct Person<'a> {
    user: &'a User,
    name: String,
    color: Color32,
    status: Status,
    activity: Option<&'a str>,
}

pub fn panel(app: &mut App, ui: &mut Ui, guild: Option<Id>, channel: Id) {
    match guild {
        Some(guild) => guild_list(app, ui, guild, channel),
        None => group_list(app, ui, channel),
    }
}

/// The live list Discord keeps for the channel: headings for hoisted roles, Online and Offline,
/// loaded a window at a time as it scrolls.
fn guild_list(app: &mut App, ui: &mut Ui, guild_id: Id, channel: Id) {
    let me = app.store.me_id();
    // What the account does on this PC shows at once, not when Discord sends it back.
    let own = me.map(|me| app.store.presence(me)).unwrap_or_default();
    let Some(guild) = app.store.guild(guild_id) else { return };
    let Some(list) = app.store.member_lists.get(&guild_id).filter(|l| !l.rows.is_empty()) else {
        watch(app, guild_id, channel, vec![[0, WINDOW - 1]]);
        ui.add_space(24.0);
        ui.vertical_centered(|ui| ui.add(egui::Spinner::new().size(20.0).color(theme::FAINT)));
        return;
    };
    let mut visible = 0..0;
    egui::ScrollArea::vertical().id_salt(("members", guild_id)).auto_shrink([false, false]).show_rows(ui, ROW, list.rows.len(), |ui, rows| {
        visible = rows.clone();
        for index in rows {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            match &list.rows[index] {
                Some(ListItem::Group(group)) => heading(ui, rect, &group_title(guild, group)),
                Some(ListItem::Member(member)) => {
                    let Some(user) = member.user.as_ref() else { continue };
                    let status = if Some(user.id) == me { Some(&own) } else { app.store.presences.get(&user.id) };
                    let person = Person {
                        user,
                        name: member.nick.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| user.display_name().to_owned()),
                        color: role_color(guild, &member.roles),
                        status: status.map(|s| s.status).unwrap_or_default(),
                        activity: status.and_then(|s| s.activity.as_deref()),
                    };
                    row(ui, rect, &response, &person);
                    profile::interact(&response, user, Some(guild_id), me);
                }
                None => placeholder(ui, rect),
            }
        }
    });
    // The rows on screen and the window after them stay live; the first window always does.
    let first = visible.start as u32 / WINDOW;
    let last = (visible.end as u32).saturating_sub(1) / WINDOW;
    let mut ranges = vec![[0, WINDOW - 1]];
    for window in first.max(1)..=(last + 1).max(1) {
        if ranges.len() < 3 && window * WINDOW < list.rows.len() as u32 {
            ranges.push([window * WINDOW, window * WINDOW + WINDOW - 1]);
        }
    }
    watch(app, guild_id, channel, ranges);
}

/// Asks Discord for these rows of the channel's list, once per change.
fn watch(app: &mut App, guild: Id, channel: Id, ranges: Vec<[u32; 2]>) {
    let wanted = (guild, channel, ranges);
    if app.watched_members.as_ref() != Some(&wanted) && !app.demo {
        app.send(Command::WatchMembers { guild, channel, ranges: wanted.2.clone() });
        app.watched_members = Some(wanted);
    }
}

fn group_title(guild: &Guild, group: &ListGroup) -> String {
    let name = match group.id.as_str() {
        "online" => t!("Online").to_owned(),
        "offline" => t!("Offline").to_owned(),
        id => id
            .parse()
            .ok()
            .and_then(|id: u64| guild.roles.iter().find(|r| r.id == Id(id)))
            .map(|r| r.name.clone())
            .unwrap_or_else(|| t!("Members").to_owned()),
    };
    format!("{} — {}", name.to_uppercase(), group.count)
}

fn role_color(guild: &Guild, roles: &[Id]) -> Color32 {
    guild
        .roles
        .iter()
        .filter(|r| roles.contains(&r.id) && r.color != 0)
        .max_by_key(|r| r.position)
        .and_then(|r| theme::role_color(r.color))
        .unwrap_or(theme::TEXT)
}

/// A group's people (and the account itself), online first.
fn group_list(app: &mut App, ui: &mut Ui, channel: Id) {
    let Some(dm) = app.store.dm(channel) else { return };
    let mut people: Vec<&User> = dm.recipients.iter().collect();
    if let Some(me) = app.store.me.as_ref() {
        people.push(me);
    }
    let me = app.store.me_id();
    // The account's own comes from its settings; Discord doesn't echo it.
    let own = me.map(|me| app.store.presence(me)).unwrap_or_default();
    let status_of = |user: &User| -> Option<&UserStatus> { if Some(user.id) == me { Some(&own) } else { app.store.presences.get(&user.id) } };
    let mut people: Vec<Person> = people
        .into_iter()
        .map(|user| {
            let status = status_of(user);
            Person {
                user,
                name: user.display_name().to_owned(),
                color: theme::TEXT,
                status: status.map(|s| s.status).unwrap_or_default(),
                activity: status.and_then(|s| s.activity.as_deref()),
            }
        })
        .collect();
    people.sort_by_key(|p| (p.status == Status::Offline, p.name.to_lowercase()));
    egui::ScrollArea::vertical().id_salt(("group-members", channel)).auto_shrink([false, false]).show(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
        heading(ui, rect, &t!("MEMBERS — {count}", count = people.len()));
        for person in &people {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            row(ui, rect, &response, person);
            profile::interact(&response, person.user, None, me);
        }
    });
}

fn heading(ui: &Ui, rect: Rect, text: &str) {
    paint_text(ui, pos2(rect.left() + 16.0, rect.bottom() - 12.0), text, theme::bold(12.0), theme::MUTED, rect.width() - 24.0);
}

fn placeholder(ui: &Ui, rect: Rect) {
    let face = pos2(rect.left() + 24.0, rect.center().y);
    ui.painter().circle_filled(face, 16.0, theme::HOVER);
    ui.painter().rect_filled(Rect::from_min_size(pos2(rect.left() + 50.0, rect.center().y - 5.0), vec2(110.0, 10.0)), 5.0, theme::HOVER);
}

fn row(ui: &Ui, rect: Rect, response: &egui::Response, person: &Person) {
    let row = rect.shrink2(vec2(8.0, 1.0));
    if response.hovered() {
        ui.painter().rect_filled(row, 4.0, theme::HOVER);
    }
    // Offline people are faded, as in Discord.
    let fade = if person.status == Status::Offline && !response.hovered() { 0.35 } else { 1.0 };
    let face = Rect::from_center_size(pos2(row.left() + 20.0, row.center().y), vec2(32.0, 32.0));
    egui::Image::from_uri(person.user.avatar_url(64))
        .corner_radius(16.0)
        .tint(Color32::WHITE.gamma_multiply(fade))
        .show_loading_spinner(false)
        .paint_at(ui, face);
    let background = if response.hovered() { theme::HOVER } else { theme::SIDEBAR };
    if person.status != Status::Offline {
        status_mark(ui, face.right_bottom() - vec2(4.0, 4.0), 5.0, person.status, background);
    }
    let text_left = face.right() + 12.0;
    let width = row.right() - text_left - 6.0;
    let color = person.color.gamma_multiply(fade);
    match person.activity.filter(|_| person.status != Status::Offline) {
        Some(activity) => {
            paint_text(ui, pos2(text_left, row.center().y - 8.0), &person.name, FontId::proportional(15.0), color, width);
            paint_text(ui, pos2(text_left, row.center().y + 9.0), activity, FontId::proportional(12.0), theme::MUTED, width);
        }
        None => {
            paint_text(ui, pos2(text_left, row.center().y), &person.name, FontId::proportional(15.0), color, width);
        }
    }
}
