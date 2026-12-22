//! `@` in the message box: a list of the people and roles that match what is typed, as in
//! Discord. The box keeps `@Name`, readable; the message goes out with Discord's `<@id>`.

use egui::text::{CCursor, CCursorRange};
use egui::{Align2, Color32, FontId, Key, Modifiers, Rect, RichText, Sense, TextEdit, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Id, Status, channel_kind};
use crate::session::Command;
use crate::state::Store;
use crate::theme;
use crate::ui::members::status_mark;
use crate::ui::paint_text;

/// Rows shown at once.
const MOST: usize = 8;
const ROW: f32 = 38.0;
/// Longer than any name.
const LONGEST_QUERY: usize = 32;

/// A mention picked for a draft: how it reads in the box, and what Discord gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mentioned {
    pub shown: String,
    pub wire: String,
}

/// The open list.
#[derive(Clone, Debug, Default)]
pub struct Popup {
    channel: Id,
    /// Where the `@` is, in characters.
    start: usize,
    query: String,
    selected: usize,
    /// Escape closed it for this `@`.
    dismissed: bool,
    /// The last search sent to Discord.
    asked: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Candidate {
    Person { id: Id, name: String, username: String, avatar: String, color: Color32, status: Status },
    Role { id: Id, name: String, color: Color32 },
    Everyone,
    Here,
}

impl Candidate {
    fn mentioned(&self, taken: &[Mentioned]) -> Mentioned {
        let (name, wire) = match self {
            Candidate::Person { id, name, username, .. } => {
                let wire = format!("<@{id}>");
                // Two people called the same: the second goes by username.
                let clash = taken.iter().any(|m| m.shown == format!("@{name}") && m.wire != wire);
                (if clash { username } else { name }, wire)
            }
            Candidate::Role { id, name, .. } => (name, format!("<@&{id}>")),
            Candidate::Everyone => return Mentioned { shown: "@everyone".into(), wire: "@everyone".into() },
            Candidate::Here => return Mentioned { shown: "@here".into(), wire: "@here".into() },
        };
        Mentioned { shown: format!("@{name}"), wire }
    }
}

/// The `@` being typed at `cursor` (in characters): where it is, and the text after it.
fn typed(draft: &str, cursor: usize) -> Option<(usize, String)> {
    let before: Vec<char> = draft.chars().take(cursor).collect();
    let start = before.iter().rposition(|c| *c == '@')?;
    // An email or `<@id>` is not a mention being typed.
    if start > 0 && (before[start - 1].is_alphanumeric() || before[start - 1] == '<') {
        return None;
    }
    let query: String = before[start + 1..].iter().collect();
    let fits = query.chars().count() <= LONGEST_QUERY && !query.starts_with(' ') && !query.contains('\n');
    fits.then_some((start, query))
}

/// How well `name` answers `query` (both in lower case); lower is better.
fn rank(name: &str, query: &str) -> Option<u8> {
    if name.starts_with(query) {
        Some(0)
    } else if name.split([' ', '_', '.', '-']).any(|word| word.starts_with(query)) {
        Some(1)
    } else if name.contains(query) {
        Some(2)
    } else {
        None
    }
}

fn candidates(store: &Store, channel: Id, query: &str) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let guild = store.channel(channel).and_then(|c| c.guild_id).and_then(|g| store.guild(g));
    let recent = store.recent_authors(channel);
    let mut found: Vec<((u8, usize, String), Candidate)> = Vec::new();
    for id in store.mentionable_people(channel) {
        let Some(user) = store.person(id) else { continue };
        let nick = guild.and_then(|g| store.member(g.id, id)).and_then(|m| m.nick.as_deref()).filter(|n| !n.is_empty());
        let name = nick.unwrap_or_else(|| user.display_name());
        let names = [name, user.display_name(), &user.username];
        let Some(rank) = names.iter().filter_map(|n| rank(&n.to_lowercase(), &query)).min() else { continue };
        // Whoever talked here last comes first.
        let order = recent.iter().position(|r| *r == id).unwrap_or(usize::MAX);
        let color = guild.and_then(|g| store.role_color(g, id)).and_then(theme::role_color).unwrap_or(theme::BRIGHT);
        let person = Candidate::Person {
            id,
            name: name.to_owned(),
            username: user.username.clone(),
            avatar: user.avatar_url(64),
            color,
            status: store.status(id),
        };
        found.push(((rank, order, name.to_lowercase()), person));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let mut list: Vec<Candidate> = found.into_iter().map(|(_, candidate)| candidate).take(MOST).collect();
    let anyone = store.can_mention_everyone(channel);
    if let Some(guild) = guild {
        let mut roles: Vec<_> = guild
            .roles
            .iter()
            .filter(|r| r.id != guild.id && (r.mentionable || anyone))
            .filter_map(|r| rank(&r.name.to_lowercase(), &query).map(|rank| (rank, std::cmp::Reverse(r.position), r)))
            .collect();
        roles.sort_by_key(|(rank, position, _)| (*rank, *position));
        // Roles keep some room under a long list of people.
        let room = MOST.saturating_sub(list.len()).max(2);
        for (_, _, role) in roles.into_iter().take(room) {
            list.push(Candidate::Role { id: role.id, name: role.name.clone(), color: theme::role_color(role.color).unwrap_or(theme::TEXT) });
        }
    }
    if anyone {
        list.extend([(Candidate::Everyone, "everyone"), (Candidate::Here, "here")].into_iter().filter(|(_, name)| name.starts_with(&query)).map(|(c, _)| c));
    }
    list
}

/// Notes a mention put in a channel's draft, and gives the text that shows it there.
fn remember(app: &mut App, channel: Id, candidate: &Candidate) -> String {
    let kept = app.mentions.entry(channel).or_default();
    let mentioned = candidate.mentioned(kept);
    if !kept.contains(&mentioned) {
        kept.push(mentioned.clone());
    }
    mentioned.shown
}

/// The person menu's "Mention": `@Name` at the end of the draft.
pub fn append(app: &mut App, channel: Id, user: Id) {
    let guild = app.store.channel(channel).and_then(|c| c.guild_id);
    let nick = guild.and_then(|g| app.store.member(g, user)).and_then(|m| m.nick.clone()).filter(|n| !n.is_empty());
    let text = match app.store.person(user) {
        Some(person) => {
            let candidate = Candidate::Person {
                id: user,
                name: nick.unwrap_or_else(|| person.display_name().to_owned()),
                username: person.username.clone(),
                avatar: String::new(),
                color: theme::BRIGHT,
                status: Status::Offline,
            };
            remember(app, channel, &candidate)
        }
        None => format!("<@{user}>"),
    };
    let draft = app.drafts.entry(channel).or_default();
    if !draft.is_empty() && !draft.ends_with([' ', '\n']) {
        draft.push(' ');
    }
    draft.push_str(&text);
    draft.push(' ');
}

/// The draft as Discord gets it: every `@Name` picked becomes its `<@id>`. The longest name wins
/// where one starts another, and a longer word that only begins like a name is left alone.
pub fn wire(content: &str, mentions: &[Mentioned]) -> String {
    let mut mentions: Vec<&Mentioned> = mentions.iter().collect();
    mentions.sort_by_key(|m| std::cmp::Reverse(m.shown.len()));
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let ends = |m: &&&Mentioned| {
            rest.strip_prefix(m.shown.as_str()).is_some_and(|after| !after.chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_'))
        };
        match mentions.iter().find(ends) {
            Some(mentioned) => {
                out.push_str(&mentioned.wire);
                rest = &rest[mentioned.shown.len()..];
            }
            None => {
                out.push('@');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// What the list did with this frame's keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    /// The list is open: Tab belongs to it.
    pub open: bool,
    /// Escape closed the list, so it does nothing else.
    pub escaped: bool,
}

/// Before the message box is drawn: opens or closes the list for what is typed, and takes the
/// arrows, Enter, Tab and Escape while it is open.
pub fn keys(app: &mut App, ui: &egui::Ui, channel: Id, focused: bool) -> Keys {
    let id = crate::ui::composer_id(channel);
    let ctx = ui.ctx();
    let escaping = ctx.input(|i| i.key_pressed(Key::Escape)) && ctx.memory(|m| m.had_focus_last_frame(id));
    if !focused && !escaping {
        app.mention_popup = None;
        return Keys::default();
    }
    let draft = app.drafts.get(&channel).map(String::as_str).unwrap_or_default();
    let cursor = TextEdit::load_state(ctx, id).and_then(|s| s.cursor.char_range()).filter(CCursorRange::is_empty).map(|r| r.primary.index);
    // No `@` at all is the usual case, and costs nothing.
    let Some((start, query)) = cursor.filter(|_| draft.contains('@')).and_then(|cursor| typed(draft, cursor.into())) else {
        app.mention_popup = None;
        return Keys::default();
    };
    let mut popup = app.mention_popup.take().filter(|p| p.channel == channel && p.start == start).unwrap_or_default();
    if popup.query != query {
        popup.selected = 0;
    }
    (popup.channel, popup.start, popup.query) = (channel, start, query);
    if popup.dismissed {
        app.mention_popup = Some(popup);
        return Keys::default();
    }
    if escaping {
        popup.dismissed = true;
        app.mention_popup = Some(popup);
        ctx.memory_mut(|m| m.request_focus(id));
        return Keys { open: false, escaped: true };
    }
    search(app, &mut popup);
    let list = candidates(&app.store, channel, &popup.query);
    if list.is_empty() {
        app.mention_popup = Some(popup);
        return Keys::default();
    }
    popup.selected = popup.selected.min(list.len() - 1);
    let mut picked = None;
    ctx.input_mut(|i| {
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            popup.selected = (popup.selected + 1) % list.len();
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            popup.selected = (popup.selected + list.len() - 1) % list.len();
        }
        if i.consume_key(Modifiers::NONE, Key::Enter) || i.consume_key(Modifiers::NONE, Key::Tab) {
            picked = Some(popup.selected);
        }
    });
    match picked {
        Some(index) => insert(app, ctx, &popup, &list[index]),
        None => app.mention_popup = Some(popup),
    }
    Keys { open: true, escaped: false }
}

/// Asks Discord for the members that match, once per text typed: only some of a big server's
/// people are known here.
fn search(app: &mut App, popup: &mut Popup) {
    let Some(guild) = app.store.channel(popup.channel).and_then(|c| c.guild_id) else { return };
    if popup.query.is_empty() || app.demo || popup.asked.as_deref() == Some(popup.query.as_str()) {
        return;
    }
    popup.asked = Some(popup.query.clone());
    app.send(Command::SearchMembers { guild, query: popup.query.clone() });
}

/// Puts the mention where the `@` was typed, with a space after it.
fn insert(app: &mut App, ctx: &egui::Context, popup: &Popup, candidate: &Candidate) {
    let channel = popup.channel;
    let text = format!("{} ", remember(app, channel, candidate));
    let draft = app.drafts.entry(channel).or_default();
    let mut end = popup.start + 1 + popup.query.chars().count();
    // The space that was already there is not doubled.
    if draft.chars().nth(end) == Some(' ') {
        end += 1;
    }
    crate::ui::menus::replace_chars(draft, popup.start..end, &text);
    let id = crate::ui::composer_id(channel);
    let mut state = TextEdit::load_state(ctx, id).unwrap_or_default();
    let cursor = CCursor::new(popup.start + text.chars().count());
    state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
    state.store(ctx, id);
    ctx.memory_mut(|m| m.request_focus(id));
    app.mention_popup = None;
}

/// After the message box is drawn: the list, right above it.
pub fn show(app: &mut App, ctx: &egui::Context, channel: Id, anchor: Rect) {
    let Some(mut popup) = app.mention_popup.clone().filter(|p| p.channel == channel && !p.dismissed) else { return };
    let list = candidates(&app.store, channel, &popup.query);
    if list.is_empty() {
        return;
    }
    let mut picked = None;
    egui::Area::new(egui::Id::unique("mention-list"))
        .order(egui::Order::Foreground)
        .pivot(Align2::LEFT_BOTTOM)
        .fixed_pos(pos2(anchor.left(), anchor.top() - 6.0))
        .show(ctx, |ui| {
            theme::menu_frame().show(ui, |ui| {
                ui.set_width(anchor.width().min(460.0));
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(RichText::new(t!("MEMBERS AND ROLES")).font(theme::bold(12.0)).color(theme::MUTED));
                ui.add_space(4.0);
                for (index, candidate) in list.iter().enumerate() {
                    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                    if response.hovered() && ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO) {
                        popup.selected = index;
                    }
                    row(ui, rect, candidate, popup.selected == index);
                    // On the press: letting go happens after the box lost the focus.
                    if response.is_pointer_button_down_on() && ctx.input(|i| i.pointer.primary_pressed()) {
                        picked = Some(index);
                    }
                }
            });
        });
    match picked {
        Some(index) => insert(app, ctx, &popup, &list[index]),
        None => app.mention_popup = Some(popup),
    }
}

fn row(ui: &egui::Ui, rect: Rect, candidate: &Candidate, selected: bool) {
    let background = if selected { theme::MENU_HOVER } else { theme::MENU };
    if selected {
        ui.painter().rect_filled(rect, theme::radius::SMALL, background);
    }
    let face = Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(26.0, 26.0));
    let left = face.right() + 12.0;
    let width = rect.right() - left - 12.0;
    let hint = |name: Rect, text: &str| {
        let x = name.right() + 10.0;
        paint_text(ui, pos2(x, rect.center().y), text, FontId::proportional(13.0), theme::MUTED, (rect.right() - 12.0 - x).max(0.0));
    };
    let mark = |color: Color32| {
        ui.painter().circle_filled(face.center(), 13.0, theme::SELECTED);
        ui.painter().text(face.center(), Align2::CENTER_CENTER, "@", theme::bold(14.0), color);
    };
    match candidate {
        Candidate::Person { name, username, avatar, color, status, .. } => {
            egui::Image::from_uri(avatar).corner_radius(13.0).show_loading_spinner(false).paint_at(ui, face);
            if *status != Status::Offline {
                status_mark(ui, face.right_bottom() - vec2(3.0, 3.0), 4.0, *status, background);
            }
            let name = paint_text(ui, pos2(left, rect.center().y), name, FontId::proportional(15.0), *color, width * 0.65);
            hint(name, username);
        }
        Candidate::Role { name, color, .. } => {
            mark(*color);
            let name = paint_text(ui, pos2(left, rect.center().y), &format!("@{name}"), FontId::proportional(15.0), *color, width * 0.5);
            hint(name, t!("Notifies everyone with this role"));
        }
        Candidate::Everyone => {
            mark(theme::BRIGHT);
            let name = paint_text(ui, pos2(left, rect.center().y), "@everyone", FontId::proportional(15.0), theme::BRIGHT, width);
            hint(name, t!("Notifies everyone here"));
        }
        Candidate::Here => {
            mark(theme::BRIGHT);
            let name = paint_text(ui, pos2(left, rect.center().y), "@here", FontId::proportional(15.0), theme::BRIGHT, width);
            hint(name, t!("Notifies everyone online here"));
        }
    }
}

/// Who a channel's messages can mention: a server's members known so far, or the people of a
/// direct message or group.
impl Store {
    fn mentionable_people(&self, channel: Id) -> Vec<Id> {
        let mut people = match self.channel(channel) {
            Some(c) if c.guild_id.is_some() => c.guild_id.map(|g| self.known_members(g)).unwrap_or_default(),
            Some(c) => c.recipients.iter().map(|u| u.id).collect(),
            None => Vec::new(),
        };
        if let Some(me) = self.me_id()
            && !people.contains(&me)
        {
            people.push(me);
        }
        people
    }

    /// The people who wrote in a channel, the last one first.
    fn recent_authors(&self, channel: Id) -> Vec<Id> {
        let mut recent = Vec::new();
        for message in self.logs.get(&channel).into_iter().flat_map(|log| log.messages.values().rev()).take(100) {
            if !recent.contains(&message.author.id) {
                recent.push(message.author.id);
            }
        }
        recent
    }

    fn can_mention_everyone(&self, channel: Id) -> bool {
        match self.dm(channel) {
            Some(dm) => dm.kind == channel_kind::GROUP_DM,
            None => self.can_ping_everyone(channel),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::mentions::*;

    #[test]
    fn finds_the_mention_being_typed() {
        assert_eq!(typed("hey @an", 7), Some((4, "an".into())));
        assert_eq!(typed("@", 1), Some((0, String::new())));
        // The cursor is what counts, not the end of the draft.
        assert_eq!(typed("@ana hi", 3), Some((0, "an".into())));
        assert_eq!(typed("mail me at a@b.com", 18), None);
        assert_eq!(typed("<@123", 5), None);
        assert_eq!(typed("@ana\nhi", 7), None);
        assert_eq!(typed("ñandú @ma", 9), Some((6, "ma".into())));
    }

    #[test]
    fn names_that_start_like_the_text_come_first() {
        assert_eq!(rank("ana maria", "ana"), Some(0));
        assert_eq!(rank("ana maria", "mar"), Some(1));
        assert_eq!(rank("ana maria", "ria"), Some(2));
        assert_eq!(rank("ana maria", "leo"), None);
    }

    #[test]
    fn sends_ids_for_the_names_picked() {
        let mentioned = |shown: &str, wire: &str| Mentioned { shown: shown.into(), wire: wire.into() };
        let picked = [mentioned("@Ana", "<@1>"), mentioned("@Ana Maria", "<@2>"), mentioned("@mods", "<@&3>")];
        assert_eq!(wire("@Ana Maria and @Ana, ask @mods", &picked), "<@2> and <@1>, ask <@&3>");
        // Not picked, or part of a longer word: as typed.
        assert_eq!(wire("@Anabel a@b.com @leo", &picked), "@Anabel a@b.com @leo");
        assert_eq!(wire("no mentions", &picked), "no mentions");
    }

    #[test]
    fn two_people_with_one_name_stay_apart() {
        let person = |id, username: &str| Candidate::Person {
            id: Id(id),
            name: "Ana".into(),
            username: username.into(),
            avatar: String::new(),
            color: theme::TEXT,
            status: Status::Offline,
        };
        let first = person(1, "ana1").mentioned(&[]);
        let second = person(2, "ana2").mentioned(std::slice::from_ref(&first));
        assert_eq!((first.shown.as_str(), second.shown.as_str()), ("@Ana", "@ana2"));
        assert_eq!(person(1, "ana1").mentioned(std::slice::from_ref(&first)), first);
    }
}
