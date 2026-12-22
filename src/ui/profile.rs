//! People: the profile card that opens when a name or picture is clicked, the full profile, and
//! the menu of a person (right-click) in the chat, the member list and voice channels.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use egui::{Color32, FontId, Rect, Response, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::{App, Viewer};
use crate::discord::model::{Id, NameStyle, User, UserProfile, channel_kind, relationship_kind};
use crate::ui::activity;
use crate::ui::friends::Confirm;
use crate::session::Command;
use crate::theme;
use crate::ui::members::status_mark;
use crate::ui::paint_text;

const WIDTH: f32 = 300.0;

/// What a click on a person asked for; the app carries it out once the frame is drawn.
#[derive(Clone, Debug)]
pub enum Action {
    /// The profile card, next to `anchor` (what was clicked).
    Profile { user: User, guild: Option<Id>, anchor: Rect },
    /// Puts `@person` in the message box.
    Mention(Id),
    /// Opens the direct message with the person, creating it when there is none.
    Message(Id),
    /// How loud the person plays in calls (1.0 as they send it).
    Volume { user: Id, volume: f32 },
    /// Sends a friend request, or accepts theirs.
    Befriend(Id),
    /// Declines or cancels a friend request, or unblocks.
    Unfriend(Id),
    /// Asks before removing a friend.
    AskRemoveFriend { user: Id, name: String },
    /// Asks before removing someone from the group on screen.
    AskRemoveFromGroup { channel: Id, user: Id, name: String },
    /// Asks before blocking someone.
    AskBlock { user: Id, name: String },
    /// Calls the person in their direct message.
    Call(Id),
    /// Mutes or unmutes the person in calls, for this account only.
    Mute { user: Id, muted: bool },
    /// The full profile over the window.
    FullProfile { user: User, guild: Option<Id> },
    /// The person's picture, large.
    ViewAvatar(User),
}

/// What the person menu needs from the app. The menu is drawn where only the person is at hand,
/// so the app leaves this in egui's memory every frame.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The others in the account's call.
    pub in_call: HashSet<Id>,
    pub volumes: BTreeMap<u64, f32>,
    /// What each person is to the account (`relationship_kind`).
    pub relationships: HashMap<Id, u8>,
    /// The group on screen when the account made it, with who is in it.
    pub own_group: Option<(Id, Vec<Id>)>,
    /// People muted in calls.
    pub muted: BTreeSet<u64>,
}

fn facts_id() -> egui::Id {
    egui::Id::unique("person-facts")
}

/// Leaves this frame's `Facts` for the person menus.
pub fn publish(app: &App, ctx: &egui::Context) {
    let me = app.store.me_id();
    let in_call = match &app.call {
        Some(call) => app
            .store
            .voice
            .values()
            .filter(|state| state.channel_id == Some(call.channel) && Some(state.user_id) != me)
            .map(|state| state.user_id)
            .collect(),
        None => HashSet::new(),
    };
    let own_group = app
        .view
        .channel()
        .and_then(|channel| app.store.dm(channel))
        .filter(|group| group.kind == channel_kind::GROUP_DM && group.owner_id.is_some() && group.owner_id == me)
        .map(|group| (group.id, group.recipients.iter().map(|u| u.id).collect()));
    let facts = Facts {
        in_call,
        volumes: app.settings.user_volumes.clone(),
        muted: app.settings.muted_users.clone(),
        relationships: app.store.relationships.iter().map(|(id, r)| (*id, r.kind)).collect(),
        own_group,
    };
    ctx.data_mut(|data| data.insert_temp(facts_id(), Arc::new(facts)));
}

fn facts(ctx: &egui::Context) -> Arc<Facts> {
    ctx.data(|data| data.get_temp::<Arc<Facts>>(facts_id())).unwrap_or_default()
}

/// An open profile card.
#[derive(Clone, Debug)]
pub struct Card {
    pub user: User,
    pub guild: Option<Id>,
    pub anchor: Rect,
    /// The frame it opened in, so the click that opened it does not close it.
    opened: u64,
}

impl Card {
    /// A card open from the start, for `--demo-profile`.
    pub fn demo(user: User, guild: Option<Id>, anchor: Rect) -> Self {
        Self { user, guild, anchor, opened: 0 }
    }
}

fn action_id() -> egui::Id {
    egui::Id::unique("person-action")
}

pub fn request(ctx: &egui::Context, action: Action) {
    ctx.data_mut(|data| data.insert_temp(action_id(), action));
}

/// A left click on a person's name or picture opens their profile; a right click their menu.
pub fn interact(response: &Response, user: &User, guild: Option<Id>, me: Option<Id>) {
    if response.clicked() {
        request(&response.ctx, Action::Profile { user: user.clone(), guild, anchor: response.rect });
    }
    let anchor = response.rect;
    response.context_menu(|ui| items(ui, user, guild, me, anchor));
}

/// The menu of a person.
pub fn items(ui: &mut Ui, user: &User, guild: Option<Id>, me: Option<Id>, anchor: Rect) {
    crate::ui::menus::look(ui);
    if ui.button(t!("Profile")).clicked() {
        request(ui.ctx(), Action::Profile { user: user.clone(), guild, anchor });
    }
    if ui.button(t!("Mention")).clicked() {
        request(ui.ctx(), Action::Mention(user.id));
    }
    if Some(user.id) != me && ui.button(t!("Message")).clicked() {
        request(ui.ctx(), Action::Message(user.id));
    }
    if Some(user.id) != me && !user.bot && ui.button(t!("Call")).clicked() {
        request(ui.ctx(), Action::Call(user.id));
    }
    if ui.button(t!("View Full Profile")).clicked() {
        request(ui.ctx(), Action::FullProfile { user: user.clone(), guild });
    }
    let facts = facts(ui.ctx());
    if facts.in_call.contains(&user.id) {
        ui.separator();
        let mut muted = facts.muted.contains(&user.id.0);
        if ui.checkbox(&mut muted, t!("Mute User")).changed() {
            request(ui.ctx(), Action::Mute { user: user.id, muted });
        }
        ui.label(RichText::new(t!("User Volume")).size(13.0).color(theme::MUTED));
        let mut percent = facts.volumes.get(&user.id.0).copied().unwrap_or(1.0) * 100.0;
        let slider = egui::Slider::new(&mut percent, 0.0..=crate::audio::MOST_VOLUME * 100.0).suffix("%").fixed_decimals(0);
        if ui.add(slider).changed() {
            request(ui.ctx(), Action::Volume { user: user.id, volume: percent / 100.0 });
        }
    }
    if Some(user.id) != me && !user.bot {
        ui.separator();
        let name = user.display_name().to_owned();
        match facts.relationships.get(&user.id).copied() {
            Some(relationship_kind::FRIEND) => {
                if ui.button(RichText::new(t!("Remove Friend")).color(theme::RED)).clicked() {
                    request(ui.ctx(), Action::AskRemoveFriend { user: user.id, name });
                }
            }
            Some(relationship_kind::INCOMING) => {
                if ui.button(t!("Accept Friend Request")).clicked() {
                    request(ui.ctx(), Action::Befriend(user.id));
                }
                if ui.button(t!("Ignore Friend Request")).clicked() {
                    request(ui.ctx(), Action::Unfriend(user.id));
                }
            }
            Some(relationship_kind::OUTGOING) => {
                if ui.button(t!("Cancel Friend Request")).clicked() {
                    request(ui.ctx(), Action::Unfriend(user.id));
                }
            }
            Some(relationship_kind::BLOCKED) => {
                if ui.button(t!("Unblock")).clicked() {
                    request(ui.ctx(), Action::Unfriend(user.id));
                }
            }
            _ => {
                if ui.button(t!("Add Friend")).clicked() {
                    request(ui.ctx(), Action::Befriend(user.id));
                }
            }
        }
    }
    if let Some((channel, members)) = &facts.own_group
        && members.contains(&user.id)
        && Some(user.id) != me
        && ui.button(t!("Remove From Group")).clicked()
    {
        request(ui.ctx(), Action::AskRemoveFromGroup { channel: *channel, user: user.id, name: user.display_name().to_owned() });
    }
    if Some(user.id) != me
        && facts.relationships.get(&user.id) != Some(&relationship_kind::BLOCKED)
        && ui.button(RichText::new(t!("Block")).color(theme::RED)).clicked()
    {
        request(ui.ctx(), Action::AskBlock { user: user.id, name: user.display_name().to_owned() });
    }
    ui.separator();
    if ui.button(t!("Copy Username")).clicked() {
        ui.ctx().copy_text(user.username.clone());
    }
    if ui.button(t!("Copy User ID")).clicked() {
        ui.ctx().copy_text(user.id.to_string());
    }
}

/// Carries out what a person's click or menu asked for this frame.
pub fn apply(app: &mut App, ctx: &egui::Context) {
    let Some(action) = ctx.data_mut(|data| {
        let action = data.get_temp::<Action>(action_id());
        data.remove::<Action>(action_id());
        action
    }) else {
        return;
    };
    match action {
        Action::Profile { user, guild, anchor } => {
            if let Some(guild) = guild {
                app.ask_members(guild, [user.id]);
            }
            app.ask_profile(user.id, guild);
            app.profile = Some(Card { user, guild, anchor, opened: ctx.cumulative_frame_nr() });
        }
        Action::FullProfile { user, guild } => {
            app.profile = None;
            app.ask_profile(user.id, guild);
            app.full_profile = Some(FullProfile { user, guild, tab: Tab::About });
        }
        Action::ViewAvatar(user) => {
            app.profile = None;
            let uri = user.avatar_url(1024);
            app.viewer = Some(Viewer { uri: uri.clone(), size: None, link: uri });
        }
        Action::Call(user) => {
            app.profile = None;
            app.full_profile = None;
            app.call_person(user);
        }
        Action::Mute { user, muted } => app.mute_user(user, muted),
        Action::AskBlock { user, name } => app.confirm = Some(Confirm::Block { user, name }),
        Action::Mention(user) => {
            if let Some(channel) = app.view.channel() {
                crate::ui::mentions::append(app, channel, user);
                app.focus_composer = true;
            }
            app.profile = None;
        }
        Action::Message(user) => {
            app.profile = None;
            let existing = app
                .store
                .dms
                .iter()
                .find(|c| c.kind == channel_kind::DM && c.recipients.len() == 1 && c.recipients[0].id == user)
                .map(|c| c.id);
            match existing {
                Some(channel) => app.open_dm(channel),
                None if !app.demo => app.send(Command::OpenDm(user)),
                None => {}
            }
        }
        Action::Volume { user, volume } => app.set_volume(user, volume),
        Action::Befriend(user) if !app.demo => app.send(Command::Befriend(user)),
        Action::Unfriend(user) if !app.demo => app.send(Command::Unfriend(user)),
        Action::Befriend(_) | Action::Unfriend(_) => {}
        Action::AskRemoveFriend { user, name } => app.confirm = Some(Confirm::RemoveFriend { user, name }),
        Action::AskRemoveFromGroup { channel, user, name } => app.confirm = Some(Confirm::RemoveFromGroup { channel, user, name }),
    }
}

/// The open profile card: banner, picture, names, status, about me, member since, roles in the
/// server, and buttons to message, call and open the person's menu or full profile.
pub fn card(app: &mut App, ctx: &egui::Context) {
    let Some(card) = app.profile.clone() else { return };
    let screen = ctx.content_rect();
    let user = &card.user;
    let guild = card.guild.and_then(|g| app.store.guild(g));
    let member = card.guild.and_then(|g| app.store.member(g, user.id)).cloned();
    let roles: Vec<(String, Color32)> = match guild {
        Some(guild) => {
            let held = app.store.roles_of(guild, user.id).map(<[Id]>::to_vec).unwrap_or_default();
            let mut roles: Vec<_> = guild.roles.iter().filter(|r| held.contains(&r.id) && r.id != guild.id).collect();
            roles.sort_by_key(|r| std::cmp::Reverse(r.position));
            roles.into_iter().map(|r| (r.name.clone(), theme::role_color(r.color).unwrap_or(theme::MUTED))).collect()
        }
        None => Vec::new(),
    };
    let details = app.profiles.get(&user.id).cloned().flatten();
    let role_color = guild.and_then(|g| app.store.role_color(g, user.id)).and_then(theme::role_color);
    let presence = app.store.presence(user.id);
    let name = member.as_ref().and_then(|m| m.nick.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| user.display_name().to_owned());
    let me = app.store.me_id();
    let in_guild = card.guild.is_some();

    // Beside what was clicked, on the side with room, and inside the window. The height is the
    // card's own from the frame before, once it has been drawn.
    let height_id = egui::Id::unique(("profile-card-height", user.id));
    let height = ctx.data(|data| data.get_temp::<f32>(height_id)).unwrap_or(320.0);
    let x = if card.anchor.right() + 8.0 + WIDTH <= screen.right() - 8.0 {
        card.anchor.right() + 8.0
    } else {
        (card.anchor.left() - 8.0 - WIDTH).max(screen.left() + 8.0)
    };
    let y = card.anchor.top().clamp(screen.top() + 8.0, (screen.bottom() - height - 8.0).max(screen.top() + 8.0));

    let mut action = None;
    let area = egui::Area::new(egui::Id::unique("profile-card")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
        // The profile's colors go behind everything once its height is known.
        let backdrop = ui.painter().add(egui::Shape::Noop);
        let shown = egui::Frame::new()
            .corner_radius(8.0)
            .show(ui, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                if header(ui, user, card.guild, details.as_deref(), role_color, presence.status, WIDTH, 60.0) {
                    action = Some(Action::ViewAvatar(user.clone()));
                }
                egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 16, top: 4, bottom: 16 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let style = details.as_deref().filter(|_| in_guild).and_then(|d| d.guild_member.as_ref()?.display_name_styles.as_ref());
                        let style = style.or(user.display_name_styles.as_deref());
                        ui.add(egui::Label::new(styled_name(&name, style, theme::bold(20.0), theme::BRIGHT, ui.available_width())));
                        if user.bot {
                            ui.label(RichText::new(t!(" APP ")).font(theme::bold(10.0)).color(Color32::WHITE).background_color(theme::ACCENT));
                        }
                    });
                    let pronouns = details.as_deref().and_then(UserProfile::pronouns);
                    let handle = match pronouns {
                        Some(pronouns) => t!("{username} · {pronouns}", username = user.username, pronouns = pronouns),
                        None => user.username.clone(),
                    };
                    ui.label(RichText::new(handle).size(14.0).color(theme::TEXT));
                    if let Some(custom) = activity::custom(&presence) {
                        ui.add_space(4.0);
                        ui.label(RichText::new(custom).size(13.5).color(theme::TEXT));
                    }
                    if activity::any(&presence) {
                        ui.add_space(10.0);
                        activity::cards(ui, &presence);
                    }
                    if let Some(bio) = details.as_deref().and_then(UserProfile::bio) {
                        ui.add_space(10.0);
                        section(ui, t!("ABOUT ME"));
                        let bio: String = bio.lines().take(8).collect::<Vec<_>>().join("\n");
                        ui.label(RichText::new(bio).size(13.5).color(theme::TEXT));
                    }
                    ui.add_space(10.0);
                    section(ui, t!("MEMBER SINCE"));
                    ui.label(RichText::new(member_since(user.id, in_guild.then_some(details.as_deref()).flatten())).size(13.5).color(theme::TEXT));
                    if !roles.is_empty() {
                        ui.add_space(10.0);
                        section(ui, t!("ROLES"));
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                            for (role, color) in &roles {
                                role_chip(ui, role, *color);
                            }
                        });
                    }
                    ui.add_space(14.0);
                    if Some(user.id) != me {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let room = ui.available_width() - if user.bot { 0.0 } else { 42.0 } - 42.0;
                            let button = egui::Button::new(RichText::new(t!("Message")).size(14.0).color(Color32::WHITE))
                                .fill(theme::ACCENT)
                                .min_size(vec2(room, 34.0));
                            if ui.add(button).clicked() {
                                action = Some(Action::Message(user.id));
                            }
                            if !user.bot && icon_button(ui, theme::glyph::PHONE, t!("Call")).clicked() {
                                action = Some(Action::Call(user.id));
                            }
                            let more = icon_button(ui, theme::glyph::MORE, t!("More"));
                            let anchor = more.rect;
                            egui::Popup::menu(&more).show(|ui| items(ui, user, card.guild, me, anchor));
                        });
                        ui.add_space(6.0);
                    }
                    let link = ui.add(egui::Label::new(RichText::new(t!("View Full Profile")).size(13.0).color(theme::MUTED)).sense(Sense::click()));
                    if link.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        action = Some(Action::FullProfile { user: user.clone(), guild: card.guild });
                    }
                });
            });
        let shadow = egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) };
        let rect = shown.response.rect;
        let colors = theme::gradient(rect, 8, theme::profile_shades(details.as_deref().and_then(UserProfile::theme_colors)));
        ui.painter().set(backdrop, egui::Shape::Vec(vec![shadow.as_shape(rect, 8.0).into(), colors]));
    });
    ctx.data_mut(|data| data.insert_temp(height_id, area.response.rect.height()));
    if let Some(action) = action {
        request(ctx, action);
    }
    // A click on the card's own menu is not a click outside.
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
        && !area.response.contains_pointer()
        && !egui::Popup::is_any_open(ctx)
        && ctx.cumulative_frame_nr() > card.opened + 1;
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.profile = None;
    }
}

/// The banner (the person's picture, else their accent or role color) and their picture over its
/// bottom edge, with their status. Returns whether the picture was clicked.
#[allow(clippy::too_many_arguments)]
fn header(ui: &mut Ui, user: &User, guild: Option<Id>, details: Option<&UserProfile>, role_color: Option<Color32>, status: crate::discord::model::Status, width: f32, face_radius: f32) -> bool {
    // Big enough to stay sharp on the full profile (600 points wide) at 150% scaling.
    let banner_url = details.and_then(|d| d.banner_url(user.id, if width > 400.0 { 1024 } else { 600 }));
    let banner_height = if banner_url.is_some() { width * 0.35 } else { face_radius };
    let (top, _) = ui.allocate_exact_size(vec2(width, banner_height + face_radius * 0.75), Sense::hover());
    let banner_rect = Rect::from_min_size(top.min, vec2(width, banner_height));
    let color = details.and_then(UserProfile::accent_color).map(|c| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)).or(role_color).unwrap_or(theme::ACCENT);
    let background = theme::profile_shades(details.and_then(UserProfile::theme_colors))[0];
    let corner = egui::CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
    ui.painter().rect_filled(banner_rect, corner, color);
    if let Some(url) = banner_url {
        crate::ui::paint_cover(ui, &url, banner_rect, corner);
    }
    let face = Rect::from_center_size(pos2(top.left() + 16.0 + face_radius * 0.7, banner_rect.bottom()), vec2(face_radius * 1.35, face_radius * 1.35));
    ui.painter().circle_filled(face.center(), face.width() / 2.0 + 6.0, background);
    let member = details.and_then(|d| d.guild_member.as_ref()).filter(|_| guild.is_some());
    let avatar = guild.and_then(|guild| member?.avatar_url(guild, user.id, 256)).unwrap_or_else(|| user.avatar_url(256));
    egui::Image::from_uri(avatar).corner_radius(face.width() / 2.0).show_loading_spinner(false).paint_at(ui, face);
    if let Some(decoration) = member.and_then(|m| m.avatar_decoration_data.as_ref()).or(user.avatar_decoration_data.as_deref()) {
        egui::Image::from_uri(decoration.url()).show_loading_spinner(false).paint_at(ui, face.expand(face.width() * 0.1));
    }
    let response = ui
        .interact(face, egui::Id::unique(("profile-face", user.id, width as u32)), Sense::click())
        .on_hover_text(t!("View picture"))
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if status != crate::discord::model::Status::Offline {
        let radius = face.width() * 0.11;
        status_mark(ui, face.right_bottom() - vec2(radius * 1.2, radius * 1.2), radius, status, background);
    }
    response.clicked()
}

/// A name in the colors of its style, on one line: one color, or a gradient letter by letter.
pub fn styled_name(name: &str, style: Option<&NameStyle>, font: FontId, plain: Color32, width: f32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob { wrap: egui::text::TextWrapping::truncate_at_width(width), ..Default::default() };
    let format = |color| egui::TextFormat::simple(font.clone(), color);
    let colors: Vec<Color32> = style.map(|s| s.colors.iter().map(|c| theme::rgb(*c)).collect()).unwrap_or_default();
    match colors.as_slice() {
        [] => job.append(name, 0.0, format(plain)),
        [one] => job.append(name, 0.0, format(*one)),
        many => {
            let last = name.chars().count().saturating_sub(1).max(1) as f32;
            for (index, letter) in name.chars().enumerate() {
                let at = index as f32 / last * (many.len() - 1) as f32;
                let from = (at as usize).min(many.len() - 2);
                job.append(letter.encode_utf8(&mut [0; 4]), 0.0, format(many[from].lerp_to_gamma(many[from + 1], at - from as f32)));
            }
        }
    }
    job
}

fn section(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(theme::bold(12.0)).color(theme::MUTED));
    ui.add_space(2.0);
}

/// A round icon button beside the Message button.
fn icon_button(ui: &mut Ui, icon: &str, tip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    let response = response.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    ui.painter().rect_filled(rect, 6.0, if response.hovered() { theme::HOVER } else { theme::SELECTED });
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, theme::icon(16.0), theme::BRIGHT);
    response
}

/// When the person joined Discord, and the server when the profile says so.
fn member_since(user: Id, server: Option<&UserProfile>) -> String {
    let discord = chrono::DateTime::from_timestamp_millis(user.timestamp_ms() as i64).map(|d| crate::i18n::date(&d)).unwrap_or_default();
    let joined = server
        .and_then(|p| p.guild_member.as_ref())
        .and_then(|m| m.joined_at.as_deref())
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|d| crate::i18n::date(&d));
    match joined {
        Some(joined) => t!("Discord: {discord}   ·   This server: {joined}", discord = discord, joined = joined),
        None => discord,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    About,
    Servers,
    Friends,
}

/// The full profile, as Discord opens it over the window.
#[derive(Clone, Debug)]
pub struct FullProfile {
    pub user: User,
    pub guild: Option<Id>,
    pub tab: Tab,
}

/// The full profile: a big banner and picture, names, the buttons, then about me, mutual servers
/// and mutual friends.
pub fn full_profile(app: &mut App, ctx: &egui::Context) {
    let Some(mut open) = app.full_profile.clone() else { return };
    let user = open.user.clone();
    let details = app.profiles.get(&user.id).cloned().flatten();
    let loading = app.profiles.get(&user.id).is_some_and(Option::is_none);
    let presence = app.store.presence(user.id);
    let role_color = open.guild.and_then(|g| app.store.guild(g)).and_then(|g| app.store.role_color(g, user.id)).and_then(theme::role_color);
    let me = app.store.me_id();
    let relationship = app.store.relationships.get(&user.id).map(|r| r.kind);
    let mutual_guilds: Vec<(Id, String, Option<String>, Option<String>)> = details
        .as_deref()
        .map(|d| {
            d.mutual_guilds
                .iter()
                .filter_map(|m| app.store.guild(m.id).map(|g| (g.id, g.name.clone(), g.icon_url(64), m.nick.clone())))
                .collect()
        })
        .unwrap_or_default();
    let mutual_friends: Vec<User> = details.as_deref().map(|d| d.mutual_friends.clone()).unwrap_or_default();
    let width = 600.0;
    let mut action = None;
    let mut open_guild = None;
    let modal = egui::Modal::new(egui::Id::unique("full-profile")).frame(egui::Frame::new().fill(theme::RAIL).corner_radius(8.0)).show(ctx, |ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        let backdrop = ui.painter().add(egui::Shape::Noop);
        if header(ui, &user, open.guild, details.as_deref(), role_color, presence.status, width, 80.0) {
            action = Some(Action::ViewAvatar(user.clone()));
        }
        egui::Frame::new().inner_margin(egui::Margin { left: 24, right: 24, top: 4, bottom: 20 }).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    let style = user.display_name_styles.as_deref();
                    ui.label(styled_name(user.display_name(), style, theme::bold(22.0), theme::BRIGHT, 300.0));
                    let pronouns = details.as_deref().and_then(UserProfile::pronouns);
                    let handle = match pronouns {
                        Some(pronouns) => t!("{username} · {pronouns}", username = user.username, pronouns = pronouns),
                        None => user.username.clone(),
                    };
                    ui.label(RichText::new(handle).size(14.0).color(theme::TEXT));
                    if let Some(custom) = activity::custom(&presence) {
                        ui.label(RichText::new(custom).size(13.5).color(theme::TEXT));
                    }
                });
                if Some(user.id) != me {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let more = icon_button(ui, theme::glyph::MORE, t!("More"));
                        let anchor = more.rect;
                        egui::Popup::menu(&more).show(|ui| items(ui, &user, open.guild, me, anchor));
                        if !user.bot && icon_button(ui, theme::glyph::PHONE, t!("Call")).clicked() {
                            action = Some(Action::Call(user.id));
                        }
                        let friend_button = match relationship {
                            Some(relationship_kind::FRIEND) | Some(relationship_kind::BLOCKED) => None,
                            Some(relationship_kind::OUTGOING) => Some((t!("Friend Request Sent"), false)),
                            Some(relationship_kind::INCOMING) => Some((t!("Accept Friend Request"), true)),
                            _ if !user.bot => Some((t!("Add Friend"), true)),
                            _ => None,
                        };
                        if let Some((label, enabled)) = friend_button {
                            let button = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(theme::GREEN).min_size(vec2(0.0, 34.0));
                            if ui.add_enabled(enabled, button).clicked() {
                                action = Some(Action::Befriend(user.id));
                            }
                        }
                        let message = egui::Button::new(RichText::new(t!("Message")).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(0.0, 34.0));
                        if ui.add(message).clicked() {
                            action = Some(Action::Message(user.id));
                        }
                    });
                }
            });
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                let tabs = [
                    (Tab::About, t!("About Me").to_owned()),
                    (Tab::Servers, t!("Mutual Servers ({count})", count = mutual_guilds.len())),
                    (Tab::Friends, t!("Mutual Friends ({count})", count = mutual_friends.len())),
                ];
                for (tab, label) in tabs {
                    if Some(user.id) == me && tab != Tab::About {
                        continue;
                    }
                    let selected = open.tab == tab;
                    let text = RichText::new(label).size(14.0).color(if selected { theme::BRIGHT } else { theme::MUTED });
                    let response = ui.add(egui::Label::new(text).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                    if selected {
                        let line = response.rect;
                        ui.painter().hline(line.x_range(), line.bottom() + 4.0, Stroke::new(2.0, theme::BRIGHT));
                    }
                    if response.clicked() {
                        open.tab = tab;
                    }
                }
            });
            ui.add_space(8.0);
            let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter().hline(line.x_range(), line.center().y, Stroke::new(1.0, theme::SELECTED));
            ui.add_space(10.0);
            egui::ScrollArea::vertical().min_scrolled_height(220.0).max_height(260.0).auto_shrink([false, false]).show(ui, |ui| match open.tab {
                Tab::About => {
                    if loading {
                        ui.label(RichText::new(t!("Loading the profile…")).color(theme::MUTED));
                    }
                    activity::cards(ui, &presence);
                    if let Some(bio) = details.as_deref().and_then(UserProfile::bio) {
                        section(ui, t!("ABOUT ME"));
                        ui.label(RichText::new(bio).size(14.0).color(theme::TEXT));
                        ui.add_space(12.0);
                    }
                    section(ui, t!("MEMBER SINCE"));
                    let server = open.guild.is_some().then_some(details.as_deref()).flatten();
                    ui.label(RichText::new(member_since(user.id, server)).size(14.0).color(theme::TEXT));
                    let accounts = details.as_deref().map(|d| d.connected_accounts.as_slice()).unwrap_or_default();
                    if !accounts.is_empty() {
                        ui.add_space(12.0);
                        section(ui, t!("CONNECTIONS"));
                        for account in accounts {
                            let mark = if account.verified { "  ✔" } else { "" };
                            ui.label(RichText::new(format!("{}: {}{mark}", connection_name(&account.kind), account.name)).size(14.0).color(theme::TEXT));
                        }
                    }
                }
                Tab::Servers => {
                    if mutual_guilds.is_empty() {
                        ui.label(RichText::new(if loading { t!("Loading…") } else { t!("No servers in common.") }).color(theme::MUTED));
                    }
                    for (id, name, icon, nick) in &mutual_guilds {
                        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(rect, 4.0, theme::HOVER);
                        }
                        let face = Rect::from_center_size(pos2(rect.left() + 24.0, rect.center().y), vec2(32.0, 32.0));
                        match icon {
                            Some(url) => egui::Image::from_uri(url).corner_radius(10.0).show_loading_spinner(false).paint_at(ui, face),
                            None => {
                                ui.painter().rect_filled(face, 10.0, theme::SELECTED);
                            }
                        }
                        let label = match nick {
                            Some(nick) => t!("{name}  ·  {nick}", name = name, nick = nick),
                            None => name.clone(),
                        };
                        paint_text(ui, pos2(face.right() + 12.0, rect.center().y), &label, FontId::proportional(15.0), theme::BRIGHT, rect.width() - 70.0);
                        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            open_guild = Some(*id);
                        }
                    }
                }
                Tab::Friends => {
                    if mutual_friends.is_empty() {
                        ui.label(RichText::new(if loading { t!("Loading…") } else { t!("No friends in common.") }).color(theme::MUTED));
                    }
                    for friend in &mutual_friends {
                        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
                        if response.hovered() {
                            ui.painter().rect_filled(rect, 4.0, theme::HOVER);
                        }
                        let face = Rect::from_center_size(pos2(rect.left() + 24.0, rect.center().y), vec2(32.0, 32.0));
                        egui::Image::from_uri(friend.avatar_url(64)).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face);
                        let name = paint_text(ui, pos2(face.right() + 12.0, rect.center().y), friend.display_name(), theme::bold(15.0), theme::BRIGHT, 260.0);
                        paint_text(ui, pos2(name.right() + 8.0, rect.center().y), &friend.username, FontId::proportional(13.0), theme::MUTED, 200.0);
                        if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            action = Some(Action::FullProfile { user: friend.clone(), guild: None });
                        }
                    }
                }
            });
        });
        ui.painter().set(backdrop, theme::gradient(ui.min_rect(), 8, theme::profile_shades(details.as_deref().and_then(UserProfile::theme_colors))));
    });
    if let Some(guild) = open_guild {
        app.full_profile = None;
        app.open_guild(guild);
        return;
    }
    if modal.should_close() && !egui::Popup::is_any_open(ctx) {
        app.full_profile = None;
    } else if app.full_profile.as_ref().is_some_and(|p| p.user.id == open.user.id) {
        app.full_profile = Some(open);
    }
    if let Some(action) = action {
        request(ctx, action);
    }
}

/// A connection's service as Discord names it.
fn connection_name(kind: &str) -> String {
    match kind {
        "github" => "GitHub".into(),
        "youtube" => "YouTube".into(),
        "twitch" => "Twitch".into(),
        "steam" => "Steam".into(),
        "spotify" => "Spotify".into(),
        "xbox" => "Xbox".into(),
        "playstation" => "PlayStation".into(),
        "battlenet" => "Battle.net".into(),
        "leagueoflegends" => "League of Legends".into(),
        "riotgames" => "Riot Games".into(),
        "twitter" => "X".into(),
        "reddit" => "Reddit".into(),
        "tiktok" => "TikTok".into(),
        "instagram" => "Instagram".into(),
        "epicgames" => "Epic Games".into(),
        "roblox" => "Roblox".into(),
        "domain" => t!("Domain").into(),
        other => {
            let mut chars = other.chars();
            chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
        }
    }
}

/// A role in the card: its color as a dot, then its name.
fn role_chip(ui: &mut Ui, name: &str, color: Color32) {
    let font = FontId::proportional(12.5);
    let galley = ui.painter().layout_no_wrap(name.to_owned(), font.clone(), theme::TEXT);
    let size = vec2(galley.size().x + 28.0, 22.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 4.0, theme::SELECTED);
    ui.painter().circle_filled(pos2(rect.left() + 11.0, rect.center().y), 5.0, color);
    ui.painter().circle_stroke(pos2(rect.left() + 11.0, rect.center().y), 5.0, Stroke::new(1.0, color.gamma_multiply(0.6)));
    paint_text(ui, pos2(rect.left() + 21.0, rect.center().y), name, font, theme::TEXT, galley.size().x + 2.0);
}
