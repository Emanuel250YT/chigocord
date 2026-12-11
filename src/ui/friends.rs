//! Friends: the home page when no conversation is open, as in Discord. Friends online, all of
//! them, friend requests either way, blocked people, and adding a friend by username. Also the
//! two questions asked before removing someone, and the picker that adds friends to a group.

use egui::{Align2, Color32, CursorIcon, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, Relationship, Status, relationship_kind as kind};
use crate::session::Command;
use crate::theme::{self, glyph};
use crate::ui::{fill, members, paint_text, profile};

/// Discord's limit for a group, the account included.
pub const GROUP_LIMIT: usize = 10;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Online,
    All,
    Pending,
    Blocked,
    Add,
}

/// What the friends page shows, and the username being typed in Add Friend.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub tab: Tab,
    pub username: String,
}

/// A removal waiting for a yes.
#[derive(Clone, Debug)]
pub enum Confirm {
    RemoveFriend { user: Id, name: String },
    RemoveFromGroup { channel: Id, user: Id, name: String },
    Block { user: Id, name: String },
    LeaveServer { guild: Id, name: String },
}

/// Adding friends to a group: what is typed in the search, and who is ticked.
#[derive(Clone, Debug)]
pub struct GroupPicker {
    pub channel: Id,
    pub search: String,
    pub picked: Vec<Id>,
}

const ROW: f32 = 62.0;

/// The page: tabs at the top, then the list or the Add Friend form.
pub fn page(app: &mut App, ui: &mut Ui) {
    egui::Panel::top("friends-header")
        .exact_size(48.0)
        .show_separator_line(false)
        .frame(fill(theme::CHAT).inner_margin(Margin::symmetric(16, 0)))
        .show(ui, |ui| header(app, ui));
    egui::CentralPanel::no_frame().show(ui, |ui| {
        let area = ui.max_rect();
        ui.painter().hline(area.x_range(), area.top(), Stroke::new(1.0, theme::RAIL));
        let inner = area.shrink2(vec2(24.0, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| match app.friends.tab {
            Tab::Add => add_friend(app, ui),
            tab => list(app, ui, tab),
        });
    });
}

fn header(app: &mut App, ui: &mut Ui) {
    let rect = ui.max_rect();
    let y = rect.center().y;
    ui.painter().text(pos2(rect.left() + 10.0, y), Align2::CENTER_CENTER, glyph::PEOPLE, theme::icon(20.0), theme::FAINT);
    let title = paint_text(ui, pos2(rect.left() + 30.0, y), t!("Friends"), theme::bold(16.0), theme::BRIGHT, 120.0);
    let divider = title.right() + 16.0;
    ui.painter().vline(divider, (y - 12.0)..=(y + 12.0), Stroke::new(1.0, theme::SELECTED));
    let incoming = app.store.relations(&[kind::INCOMING]).len();
    let mut x = divider + 16.0;
    for (tab, label) in [(Tab::Online, t!("Online")), (Tab::All, t!("All")), (Tab::Pending, t!("Pending")), (Tab::Blocked, t!("Blocked"))] {
        let count = if tab == Tab::Pending { incoming } else { 0 };
        x = tab_button(app, ui, pos2(x, y), tab, label, count) + 12.0;
    }
    // Add Friend stands out, as in Discord: green, or green text once open.
    let galley = ui.painter().layout_no_wrap(t!("Add Friend").into(), theme::bold(14.0), Color32::PLACEHOLDER);
    let button = Rect::from_min_size(pos2(x, y - 12.0), vec2(galley.size().x + 16.0, 24.0));
    let response = ui.interact(button, egui::Id::unique("friends-tab-add"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let open = app.friends.tab == Tab::Add;
    let (background, color) = if open { (Color32::TRANSPARENT, theme::GREEN) } else { (theme::GREEN, Color32::WHITE) };
    ui.painter().rect_filled(button, 4.0, if response.hovered() && !open { background.gamma_multiply(0.85) } else { background });
    ui.painter().galley(button.center() - galley.size() / 2.0, galley, color);
    if response.clicked() {
        app.friends.tab = Tab::Add;
    }
}

/// A tab in the header; returns its right edge.
fn tab_button(app: &mut App, ui: &mut Ui, left_center: Pos2, tab: Tab, label: &str, count: usize) -> f32 {
    let galley = ui.painter().layout_no_wrap(label.into(), FontId::proportional(15.0), Color32::PLACEHOLDER);
    let badge_room = if count > 0 { 24.0 } else { 0.0 };
    let rect = Rect::from_min_size(pos2(left_center.x, left_center.y - 12.0), vec2(galley.size().x + 16.0 + badge_room, 24.0));
    let response = ui.interact(rect, egui::Id::unique(("friends-tab", label)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let selected = app.friends.tab == tab;
    if selected {
        ui.painter().rect_filled(rect, 4.0, theme::SELECTED);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 4.0, theme::HOVER);
    }
    let color = if selected || response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().galley(pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0), galley, color);
    if count > 0 {
        crate::ui::badge(ui, pos2(rect.right() - 14.0, rect.center().y), count as u32);
    }
    if response.clicked() {
        app.friends.tab = tab;
    }
    rect.right()
}

fn list(app: &mut App, ui: &mut Ui, tab: Tab) {
    let kinds: &[u8] = match tab {
        Tab::Online | Tab::All => &[kind::FRIEND],
        Tab::Pending => &[kind::INCOMING, kind::OUTGOING],
        Tab::Blocked | Tab::Add => &[kind::BLOCKED],
    };
    let mut people: Vec<Relationship> = app.store.relations(kinds).into_iter().cloned().collect();
    if tab == Tab::Online {
        people.retain(|r| app.store.status(r.id) != Status::Offline);
    }
    if tab == Tab::Pending {
        // Requests to answer first.
        people.sort_by_key(|r| r.kind != kind::INCOMING);
    }
    let heading = match tab {
        Tab::Online => t!("ONLINE"),
        Tab::All => t!("ALL FRIENDS"),
        Tab::Pending => t!("PENDING"),
        Tab::Blocked | Tab::Add => t!("BLOCKED"),
    };
    ui.add_space(20.0);
    ui.label(RichText::new(format!("{heading} — {}", people.len())).font(theme::bold(12.0)).color(theme::MUTED));
    ui.add_space(8.0);
    if people.is_empty() {
        let empty = match tab {
            Tab::Online => t!("None of your friends is online right now."),
            Tab::All => t!("No friends here yet. Add some with their username in Add Friend."),
            Tab::Pending => t!("No friend requests waiting."),
            Tab::Blocked | Tab::Add => t!("You have not blocked anyone."),
        };
        ui.add_space(60.0);
        ui.vertical_centered(|ui| ui.label(RichText::new(empty).size(15.0).color(theme::MUTED)));
        return;
    }
    let me = app.store.me_id();
    let mut commands = Vec::new();
    let mut open = None;
    egui::ScrollArea::vertical().id_salt(("friends", tab as u8)).auto_shrink([false, false]).show_rows(ui, ROW, people.len(), |ui, rows| {
        let first = rows.start;
        for (offset, relationship) in people[rows].iter().enumerate() {
            let Some(user) = relationship.user.as_ref() else { continue };
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, theme::SELECTED));
            let row = rect.shrink2(vec2(0.0, 1.0));
            let resting = if (first + offset) % 2 == 1 { theme::striped(theme::CHAT) } else { theme::CHAT };
            let background = if response.hovered() { theme::HOVER } else { resting };
            if background != theme::CHAT {
                ui.painter().rect_filled(row.expand2(vec2(10.0, 0.0)), theme::radius::MEDIUM, background);
            }
            let status = app.store.presences.get(&user.id);
            let face = Rect::from_center_size(pos2(row.left() + 16.0, row.center().y), vec2(32.0, 32.0));
            egui::Image::from_uri(user.avatar_url(64)).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face);
            let presence = status.map(|s| s.status).unwrap_or_default();
            if presence != Status::Offline && relationship.kind == kind::FRIEND {
                members::status_mark(ui, face.right_bottom() - vec2(4.0, 4.0), 5.0, presence, background);
            }
            let name = relationship.nickname.as_deref().filter(|n| !n.is_empty()).unwrap_or(user.display_name());
            let detail = match relationship.kind {
                kind::INCOMING => t!("Incoming Friend Request").to_owned(),
                kind::OUTGOING => t!("Outgoing Friend Request").to_owned(),
                kind::BLOCKED => t!("Blocked").to_owned(),
                _ => status.and_then(|s| s.activity.clone()).unwrap_or_else(|| status_label(presence).to_owned()),
            };
            let text_left = face.right() + 12.0;
            let width = row.width() - 180.0;
            let name_rect = paint_text(ui, pos2(text_left, row.center().y - 8.0), name, theme::bold(15.0), theme::BRIGHT, width);
            if response.hovered() {
                paint_text(ui, pos2(name_rect.right() + 6.0, row.center().y - 8.0), &user.username, FontId::proportional(13.0), theme::MUTED, width - name_rect.width());
            }
            paint_text(ui, pos2(text_left, row.center().y + 10.0), &detail, FontId::proportional(13.0), theme::MUTED, width);

            let mut x = row.right() - 18.0;
            let mut button = |icon: &str, tip: &str, hover: Color32| {
                let center = pos2(x, row.center().y);
                x -= 46.0;
                action_button(ui, center, (user.id, tip), tip, icon, hover, response.hovered())
            };
            match relationship.kind {
                kind::INCOMING => {
                    if button(glyph::CLOSE, t!("Ignore"), theme::RED).clicked() {
                        commands.push(Command::Unfriend(user.id));
                    }
                    if button(glyph::CHECK, t!("Accept"), theme::GREEN).clicked() {
                        commands.push(Command::Befriend(user.id));
                    }
                }
                kind::OUTGOING => {
                    if button(glyph::CLOSE, t!("Cancel"), theme::RED).clicked() {
                        commands.push(Command::Unfriend(user.id));
                    }
                }
                kind::BLOCKED => {
                    if button(glyph::CLOSE, t!("Unblock"), theme::RED).clicked() {
                        commands.push(Command::Unfriend(user.id));
                    }
                }
                _ => {
                    let more = button(glyph::MORE, t!("More"), theme::BRIGHT);
                    let anchor = more.rect;
                    egui::Popup::menu(&more).show(|ui| profile::items(ui, user, None, me, anchor));
                    if button(glyph::MESSAGE, t!("Message"), theme::BRIGHT).clicked() {
                        open = Some(user.id);
                    }
                }
            }
            if response.clicked() && relationship.kind == kind::FRIEND {
                open = Some(user.id);
            }
            if relationship.kind != kind::FRIEND {
                profile::interact(&response, user, None, me);
            } else {
                let anchor = response.rect;
                response.context_menu(|ui| profile::items(ui, user, None, me, anchor));
            }
        }
    });
    for command in commands {
        if !app.demo {
            app.send(command);
        }
    }
    if let Some(user) = open {
        profile::request(ui.ctx(), profile::Action::Message(user));
    }
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Online => t!("Online"),
        Status::Idle => t!("Idle"),
        Status::DoNotDisturb => t!("Do Not Disturb"),
        Status::Offline => t!("Offline"),
    }
}

/// A round button at the right of a friend's row; its icon lights up in `hover` color.
fn action_button(ui: &mut Ui, center: Pos2, id: impl std::hash::Hash + std::fmt::Debug, tip: &str, icon: &str, hover: Color32, row_hovered: bool) -> egui::Response {
    let rect = Rect::from_center_size(center, vec2(36.0, 36.0));
    let response = ui.interact(rect, egui::Id::unique(("friend-action", id)), Sense::click()).on_hover_text(tip).on_hover_cursor(CursorIcon::PointingHand);
    let background = if row_hovered || response.hovered() { theme::RAIL } else { theme::SIDEBAR };
    ui.painter().circle_filled(center, 18.0, background);
    let color = if response.hovered() { hover } else { theme::MUTED };
    ui.painter().text(center, Align2::CENTER_CENTER, icon, theme::icon(16.0), color);
    response
}

fn add_friend(app: &mut App, ui: &mut Ui) {
    ui.add_space(20.0);
    ui.label(RichText::new(t!("ADD FRIEND")).font(theme::bold(16.0)).color(theme::BRIGHT));
    ui.add_space(6.0);
    ui.label(RichText::new(t!("You can add friends with their Discord username.")).size(14.0).color(theme::MUTED));
    ui.add_space(14.0);
    let mut send = false;
    egui::Frame::new().fill(theme::RAIL).corner_radius(8.0).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.horizontal(|ui| {
            let button_width = 170.0;
            let edit = ui.add(
                egui::TextEdit::singleline(&mut app.friends.username)
                    .hint_text(t!("You can add friends with their Discord username."))
                    .frame(egui::Frame::NONE)
                    .font(FontId::proportional(15.0))
                    .desired_width(ui.available_width() - button_width - 12.0)
                    .min_size(vec2(0.0, 32.0))
                    .align(Align2::LEFT_CENTER)
                    .margin(Margin::ZERO),
            );
            crate::ui::menus::text_box(&edit, &mut app.friends.username);
            send |= edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ready = !username_of(&app.friends.username).is_empty();
            let fill = if ready { theme::ACCENT } else { theme::ACCENT.gamma_multiply(0.5) };
            let button = egui::Button::new(RichText::new(t!("Send Friend Request")).font(theme::bold(14.0)).color(Color32::WHITE))
                .fill(fill)
                .corner_radius(4.0)
                .min_size(vec2(button_width, 32.0));
            send |= ui.add_enabled(ready, button).clicked();
        });
    });
    let username = username_of(&app.friends.username);
    if send && !username.is_empty() {
        if !app.demo {
            app.send(Command::AddFriend(username));
        }
        app.friends.username.clear();
    }
}

/// What to send for a typed username: no spaces or a leading @, and lowercase, as Discord's
/// usernames are.
fn username_of(typed: &str) -> String {
    typed.trim().trim_start_matches('@').trim().to_lowercase()
}

/// The question before removing a friend or someone from a group.
pub fn confirm_dialog(app: &mut App, ctx: &egui::Context) {
    let Some(confirm) = app.confirm.clone() else { return };
    let (title, text, button) = match &confirm {
        Confirm::RemoveFriend { name, .. } => (
            t!("Remove '{name}'", name = name),
            t!("Are you sure you want to remove {name} from your friends?", name = name),
            t!("Remove Friend"),
        ),
        Confirm::RemoveFromGroup { name, .. } => (
            t!("Remove '{name}'", name = name),
            t!("{name} will leave the group. They can be added back later.", name = name),
            t!("Remove From Group"),
        ),
        Confirm::Block { name, .. } => (
            t!("Block '{name}'", name = name),
            t!("{name} won't be able to message you, and their messages will be hidden. Blocking also removes them from your friends.", name = name),
            t!("Block"),
        ),
        Confirm::LeaveServer { name, .. } => (
            t!("Leave '{name}'", name = name),
            t!("Are you sure you want to leave {name}? You won't be able to rejoin it unless you are invited again.", name = name),
            t!("Leave Server"),
        ),
    };
    let mut answer = None;
    let modal = egui::Modal::new(egui::Id::unique("confirm-removal")).frame(theme::dialog()).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.label(RichText::new(title).font(theme::bold(18.0)).color(theme::BRIGHT));
        ui.add_space(10.0);
        ui.label(RichText::new(text).size(15.0).color(theme::TEXT));
        ui.add_space(18.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let remove = egui::Button::new(RichText::new(button).font(theme::bold(14.0)).color(Color32::WHITE)).fill(theme::RED).min_size(vec2(0.0, 32.0));
            if ui.add(remove).clicked() {
                answer = Some(true);
            }
            if ui.add(egui::Button::new(RichText::new(t!("Cancel")).size(14.0)).frame(false).min_size(vec2(0.0, 32.0))).clicked() {
                answer = Some(false);
            }
        });
    });
    if answer.is_some() || modal.should_close() {
        app.confirm = None;
    }
    if answer == Some(true) && !app.demo {
        app.send(match confirm {
            Confirm::RemoveFriend { user, .. } => Command::Unfriend(user),
            Confirm::RemoveFromGroup { channel, user, .. } => Command::RemoveFromGroup { channel, user },
            Confirm::Block { user, .. } => Command::Block(user),
            Confirm::LeaveServer { guild, .. } => Command::LeaveGuild(guild),
        });
    }
}

/// The header button of a group that adds friends to it.
pub fn add_members_button(app: &mut App, ui: &mut Ui, center: Pos2, channel: Id) {
    let rect = Rect::from_center_size(center, vec2(32.0, 32.0));
    let response = ui
        .interact(rect, egui::Id::unique("add-group-members"), Sense::click())
        .on_hover_text(t!("Add Friends to Group"))
        .on_hover_cursor(CursorIcon::PointingHand);
    let color = if response.hovered() { theme::BRIGHT } else { theme::MUTED };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph::ADD_FRIEND, theme::icon(20.0), color);
    if response.clicked() {
        app.group_picker = Some(GroupPicker { channel, search: String::new(), picked: Vec::new() });
    }
}

/// Picks friends to add to a group, up to Discord's limit.
pub fn group_picker(app: &mut App, ctx: &egui::Context) {
    let Some(mut picker) = app.group_picker.take() else { return };
    let Some(group) = app.store.dm(picker.channel) else { return };
    let members: Vec<Id> = group.recipients.iter().map(|u| u.id).collect();
    // The account is in the group too.
    let room = GROUP_LIMIT.saturating_sub(members.len() + 1);
    let search = picker.search.trim().to_lowercase();
    let friends: Vec<Relationship> = app
        .store
        .relations(&[kind::FRIEND])
        .into_iter()
        .filter(|r| !members.contains(&r.id))
        .filter(|r| {
            r.user.as_ref().is_some_and(|u| {
                search.is_empty() || u.username.to_lowercase().contains(&search) || u.display_name().to_lowercase().contains(&search)
            })
        })
        .cloned()
        .collect();
    let mut done = None;
    let modal = egui::Modal::new(egui::Id::unique("group-picker")).frame(theme::dialog()).show(ctx, |ui| {
        ui.set_width(420.0);
        ui.label(RichText::new(t!("Add Friends to Group")).font(theme::bold(18.0)).color(theme::BRIGHT));
        ui.add_space(4.0);
        let left = room.saturating_sub(picker.picked.len());
        let note = match room {
            0 => t!("This group is full: a group holds 10 people.").to_owned(),
            _ if left == 1 => t!("You can add 1 more friend.").to_owned(),
            _ => t!("You can add {count} more friends.", count = left),
        };
        ui.label(RichText::new(note).size(13.0).color(theme::MUTED));
        ui.add_space(10.0);
        let edit = ui.add(egui::TextEdit::singleline(&mut picker.search).hint_text(t!("Type the username of a friend")).desired_width(f32::INFINITY));
        crate::ui::menus::text_box(&edit, &mut picker.search);
        ui.add_space(8.0);
        egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
            if friends.is_empty() {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| ui.label(RichText::new(t!("No friends to add.")).color(theme::MUTED)));
            }
            for friend in &friends {
                let Some(user) = friend.user.as_ref() else { continue };
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                if response.hovered() {
                    ui.painter().rect_filled(rect, 4.0, theme::HOVER);
                }
                let face = Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(32.0, 32.0));
                egui::Image::from_uri(user.avatar_url(64)).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face);
                let name = paint_text(ui, pos2(face.right() + 10.0, rect.center().y), user.display_name(), theme::bold(15.0), theme::BRIGHT, 220.0);
                paint_text(ui, pos2(name.right() + 6.0, rect.center().y), &user.username, FontId::proportional(13.0), theme::MUTED, 150.0);
                let picked = picker.picked.contains(&user.id);
                let check = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(22.0, 22.0));
                ui.painter().rect(check, 4.0, if picked { theme::ACCENT } else { Color32::TRANSPARENT }, Stroke::new(1.5, if picked { theme::ACCENT } else { theme::MUTED }), egui::StrokeKind::Inside);
                if picked {
                    ui.painter().text(check.center(), Align2::CENTER_CENTER, glyph::CHECK, theme::icon(13.0), Color32::WHITE);
                }
                if response.clicked() {
                    if picked {
                        picker.picked.retain(|id| *id != user.id);
                    } else if picker.picked.len() < room {
                        picker.picked.push(user.id);
                    }
                }
            }
        });
        ui.add_space(12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let ready = !picker.picked.is_empty();
            let add = egui::Button::new(RichText::new(t!("Add")).font(theme::bold(14.0)).color(Color32::WHITE))
                .fill(if ready { theme::ACCENT } else { theme::ACCENT.gamma_multiply(0.5) })
                .min_size(vec2(90.0, 32.0));
            if ui.add_enabled(ready, add).clicked() {
                done = Some(true);
            }
            if ui.add(egui::Button::new(RichText::new(t!("Cancel")).size(14.0)).frame(false).min_size(vec2(0.0, 32.0))).clicked() {
                done = Some(false);
            }
        });
    });
    match done {
        Some(true) => {
            if !app.demo {
                for user in &picker.picked {
                    app.send(Command::AddToGroup { channel: picker.channel, user: *user });
                }
            }
        }
        Some(false) => {}
        None if modal.should_close() => {}
        None => app.group_picker = Some(picker),
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::friends::username_of;

    #[test]
    fn usernames_are_sent_as_discord_keeps_them() {
        assert_eq!(username_of("  @Jaime_99 "), "jaime_99");
        assert_eq!(username_of("@ "), "");
    }
}
