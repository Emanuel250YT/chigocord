//! People: the profile card that opens when a name or picture is clicked, and the menu of a person
//! (right-click) in the chat, the member list and voice channels.

use egui::{Color32, FontId, Rect, Response, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, User, channel_kind};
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
    ui.set_min_width(180.0);
    if ui.button("Profile").clicked() {
        request(ui.ctx(), Action::Profile { user: user.clone(), guild, anchor });
    }
    if ui.button("Mention").clicked() {
        request(ui.ctx(), Action::Mention(user.id));
    }
    if Some(user.id) != me && ui.button("Message").clicked() {
        request(ui.ctx(), Action::Message(user.id));
    }
    ui.separator();
    if ui.button("Copy Username").clicked() {
        ui.ctx().copy_text(user.username.clone());
    }
    if ui.button("Copy User ID").clicked() {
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
            app.profile = Some(Card { user, guild, anchor, opened: ctx.cumulative_frame_nr() });
        }
        Action::Mention(user) => {
            if let Some(channel) = app.view.channel() {
                let draft = app.drafts.entry(channel).or_default();
                if !draft.is_empty() && !draft.ends_with(' ') {
                    draft.push(' ');
                }
                draft.push_str(&format!("<@{user}> "));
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
    }
}

/// The open profile card: picture, names, status, roles in the server, and a button to message.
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
    let banner = guild.and_then(|g| app.store.role_color(g, user.id)).and_then(theme::role_color).unwrap_or(theme::ACCENT);
    let presence = app.store.presences.get(&user.id).cloned().unwrap_or_default();
    let name = member.as_ref().and_then(|m| m.nick.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| user.display_name().to_owned());
    let me = app.store.me_id();

    // Beside what was clicked, on the side with room, and inside the window.
    let height_guess = 230.0 + if roles.is_empty() { 0.0 } else { 40.0 + (roles.len() as f32 / 3.0).ceil() * 28.0 };
    let x = if card.anchor.right() + 8.0 + WIDTH <= screen.right() - 8.0 {
        card.anchor.right() + 8.0
    } else {
        (card.anchor.left() - 8.0 - WIDTH).max(screen.left() + 8.0)
    };
    let y = card.anchor.top().clamp(screen.top() + 8.0, (screen.bottom() - height_guess - 8.0).max(screen.top() + 8.0));

    let mut message = false;
    let area = egui::Area::new(egui::Id::unique("profile-card")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
        egui::Frame::new()
            .fill(theme::RAIL)
            .corner_radius(8.0)
            .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) })
            .show(ui, |ui| {
                ui.set_width(WIDTH);
                ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
                let (top, _) = ui.allocate_exact_size(vec2(WIDTH, 104.0), Sense::hover());
                let banner_rect = Rect::from_min_size(top.min, vec2(WIDTH, 60.0));
                ui.painter().rect_filled(banner_rect, egui::CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, banner);
                let face = Rect::from_center_size(pos2(top.left() + 56.0, top.top() + 60.0), vec2(80.0, 80.0));
                ui.painter().circle_filled(face.center(), 46.0, theme::RAIL);
                egui::Image::from_uri(user.avatar_url(160)).corner_radius(40.0).show_loading_spinner(false).paint_at(ui, face);
                if presence.status != crate::discord::model::Status::Offline {
                    status_mark(ui, face.right_bottom() - vec2(10.0, 10.0), 9.0, presence.status, theme::RAIL);
                }
                egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 16, top: 4, bottom: 16 }).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.add(egui::Label::new(RichText::new(&name).font(theme::bold(20.0)).color(theme::BRIGHT)).truncate());
                        if user.bot {
                            ui.label(RichText::new(" APP ").font(theme::bold(10.0)).color(Color32::WHITE).background_color(theme::ACCENT));
                        }
                    });
                    ui.label(RichText::new(&user.username).size(14.0).color(theme::TEXT));
                    if let Some(activity) = &presence.activity {
                        ui.add_space(4.0);
                        ui.label(RichText::new(activity).size(13.0).color(theme::MUTED));
                    }
                    if !roles.is_empty() {
                        ui.add_space(12.0);
                        ui.label(RichText::new("ROLES").font(theme::bold(12.0)).color(theme::MUTED));
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                            for (role, color) in &roles {
                                role_chip(ui, role, *color);
                            }
                        });
                    }
                    if Some(user.id) != me {
                        ui.add_space(14.0);
                        let button = egui::Button::new(RichText::new("Message").size(14.0).color(Color32::WHITE))
                            .fill(theme::ACCENT)
                            .min_size(vec2(ui.available_width(), 34.0));
                        if ui.add(button).clicked() {
                            message = true;
                        }
                    }
                });
            });
    });
    if message {
        request(ctx, Action::Message(user.id));
    }
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
        && !area.response.contains_pointer()
        && ctx.cumulative_frame_nr() > card.opened + 1;
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.profile = None;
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
