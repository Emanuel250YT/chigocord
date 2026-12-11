//! Reactions: the row under a message (a click adds or takes back the account's own), the button
//! that adds one, and the emoji picker with the server's emojis and the common ones.

use egui::{Align2, Color32, CursorIcon, FontId, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::{Emoji, Id, Message, Reaction};
use crate::theme;
use crate::ui::fill;

/// What a click on a reaction asked for; the app carries it out once the frame is drawn.
#[derive(Clone, Debug)]
pub enum Request {
    Toggle { channel: Id, message: Id, emoji: Emoji, add: bool },
    /// Opens the picker for a message, at a point of the window.
    Pick { channel: Id, message: Id, at: Pos2 },
}

fn request_id() -> egui::Id {
    egui::Id::unique("reaction-request")
}

pub fn request(ctx: &egui::Context, request: Request) {
    ctx.data_mut(|data| data.insert_temp(request_id(), request));
}

pub fn apply(app: &mut App, ctx: &egui::Context) {
    let Some(request) = ctx.data_mut(|data| {
        let request = data.get_temp::<Request>(request_id());
        data.remove::<Request>(request_id());
        request
    }) else {
        return;
    };
    match request {
        Request::Toggle { channel, message, emoji, add } => app.react(channel, message, emoji, add),
        Request::Pick { channel, message, at } => {
            app.emoji_picker = Some(Picker { channel, message, at, search: String::new(), opened: ctx.cumulative_frame_nr() });
        }
    }
}

/// The emoji picker, open for one message.
#[derive(Clone, Debug)]
pub struct Picker {
    pub channel: Id,
    pub message: Id,
    pub at: Pos2,
    pub search: String,
    opened: u64,
}

/// The reactions under a message: each shows its emoji and count, lit when the account reacted;
/// a click adds or takes back the account's own. The last chip adds a new one.
pub fn strip(ui: &mut Ui, message: &Message) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for reaction in &message.reactions {
            let response = chip(ui, message.id, reaction);
            let name = reaction.emoji.name.clone().unwrap_or_default();
            let tip = if reaction.emoji.id.is_some() { format!(":{name}:") } else { name };
            if response.on_hover_text(tip).clicked() {
                request(
                    ui.ctx(),
                    Request::Toggle { channel: message.channel_id, message: message.id, emoji: reaction.emoji.clone(), add: !reaction.me },
                );
            }
        }
        let (rect, response) = ui.allocate_exact_size(vec2(38.0, 28.0), Sense::click());
        let response = response.on_hover_text(t!("Add Reaction")).on_hover_cursor(CursorIcon::PointingHand);
        if response.hovered() {
            ui.painter().rect_filled(rect, theme::radius::MEDIUM, theme::EMBED);
        }
        smiley(ui, rect.center(), 8.0, if response.hovered() { theme::BRIGHT } else { theme::MUTED });
        if response.clicked() {
            request(ui.ctx(), Request::Pick { channel: message.channel_id, message: message.id, at: rect.left_bottom() });
        }
    });
}

fn chip(ui: &mut Ui, message: Id, reaction: &Reaction) -> egui::Response {
    let (background, border) = if reaction.me { (theme::ACCENT.gamma_multiply(0.15), theme::ACCENT) } else { (theme::EMBED, theme::EMBED) };
    let inner = fill(background).stroke(Stroke::new(1.0, border)).corner_radius(theme::radius::MEDIUM).inner_margin(Margin::symmetric(8, 4)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::space::S;
            emoji(ui, &reaction.emoji, 18.0);
            let color = if reaction.me { theme::ACCENT } else { theme::MUTED };
            ui.label(RichText::new(reaction.count.to_string()).font(theme::bold(13.5)).color(color));
        });
    });
    let response = ui
        .interact(inner.response.rect, egui::Id::unique(("reaction", message, reaction.emoji.id, reaction.emoji.name.clone())), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if response.hovered() && !reaction.me {
        ui.painter().rect_stroke(inner.response.rect, theme::radius::MEDIUM, Stroke::new(1.0, theme::FAINT), egui::StrokeKind::Inside);
    }
    response
}

/// An emoji at `size`: the picture of a custom one, the color font for the others.
fn emoji(ui: &mut Ui, emoji: &Emoji, size: f32) {
    match crate::media::emoji(emoji) {
        Some(url) => {
            crate::ui::sized_picture(ui, egui::Image::from_uri(url), vec2(size, size), Sense::hover());
        }
        None => {
            ui.label(RichText::new(emoji.name.clone().unwrap_or_default()).size(size - 1.0));
        }
    }
}

/// A drawn smiley with a plus, the add-reaction mark (no emoji font needed).
pub fn smiley(ui: &Ui, center: Pos2, radius: f32, color: Color32) {
    let painter = ui.painter();
    let face = center - vec2(2.0, 0.0);
    painter.circle_stroke(face, radius, Stroke::new(1.5, color));
    painter.circle_filled(face + vec2(-radius * 0.35, -radius * 0.25), 1.3, color);
    painter.circle_filled(face + vec2(radius * 0.35, -radius * 0.25), 1.3, color);
    let mouth: Vec<Pos2> = (0..=8)
        .map(|i| {
            let angle = std::f32::consts::PI * (0.15 + 0.7 * i as f32 / 8.0);
            face + vec2(angle.cos(), angle.sin()) * radius * 0.5
        })
        .collect();
    painter.add(egui::Shape::line(mouth, Stroke::new(1.3, color)));
    let plus = center + vec2(radius + 2.0, -radius + 1.0);
    painter.hline((plus.x - 3.0)..=(plus.x + 3.0), plus.y, Stroke::new(1.5, color));
    painter.vline(plus.x, (plus.y - 3.0)..=(plus.y + 3.0), Stroke::new(1.5, color));
}

/// The reaction button over a hovered message, at its top right.
pub fn hover_button(ui: &mut Ui, row: Rect, message: &Message) {
    let rect = Rect::from_min_size(pos2(row.right() - theme::GUTTER - 36.0, row.top() + 2.0), vec2(36.0, 26.0));
    let response = ui
        .interact(rect, egui::Id::unique(("react-button", message.id)), Sense::click())
        .on_hover_text(t!("Add Reaction"))
        .on_hover_cursor(CursorIcon::PointingHand);
    ui.painter().rect(rect, 6.0, theme::CHAT, Stroke::new(1.0, theme::RAIL), egui::StrokeKind::Inside);
    smiley(ui, rect.center(), 7.0, if response.hovered() { theme::BRIGHT } else { theme::MUTED });
    if response.clicked() {
        request(ui.ctx(), Request::Pick { channel: message.channel_id, message: message.id, at: rect.left_bottom() });
    }
}

const PICKER: egui::Vec2 = vec2(372.0, 420.0);
const CELL: f32 = 44.0;

/// The emoji picker: search, the server's own emojis, then the common ones by group.
pub fn picker(app: &mut App, ctx: &egui::Context) {
    let Some(mut picker) = app.emoji_picker.clone() else { return };
    let screen = ctx.content_rect();
    let x = (picker.at.x - PICKER.x + 40.0).clamp(screen.left() + 8.0, screen.right() - PICKER.x - 8.0);
    let y = if picker.at.y + PICKER.y + 8.0 <= screen.bottom() { picker.at.y + 4.0 } else { (picker.at.y - PICKER.y - 34.0).max(screen.top() + 8.0) };
    let here = app.store.channel(picker.channel).and_then(|c| c.guild_id);
    let search = picker.search.trim().to_lowercase();
    let mut chosen = None;
    let area = egui::Area::new(egui::Id::unique("emoji-picker")).order(egui::Order::Foreground).fixed_pos(pos2(x, y)).show(ctx, |ui| {
        egui::Frame::new()
            .fill(theme::RAIL)
            .corner_radius(8.0)
            .inner_margin(Margin::same(10))
            .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) })
            .show(ui, |ui| {
                ui.set_width(PICKER.x - 20.0);
                let edit = ui.add(egui::TextEdit::singleline(&mut picker.search).hint_text(t!("Find the perfect emoji")).desired_width(f32::INFINITY));
                if ctx.cumulative_frame_nr() <= picker.opened + 1 {
                    edit.request_focus();
                }
                crate::ui::menus::text_box(&edit, &mut picker.search);
                ui.add_space(6.0);
                ui.allocate_ui(vec2(ui.available_width(), PICKER.y - 60.0), |ui| {
                    chosen = emoji_grid(ui, &app.store, here, &search, "reaction");
                });
            });
    });
    if let Some(emoji) = chosen {
        let already = app.store.message(picker.channel, picker.message).is_some_and(|m| m.reactions.iter().any(|r| r.me && r.emoji.id == emoji.id && r.emoji.name == emoji.name));
        if !already {
            app.react(picker.channel, picker.message, emoji, true);
        }
        app.emoji_picker = None;
        return;
    }
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed()) && !area.response.contains_pointer() && ctx.cumulative_frame_nr() > picker.opened + 1;
    if clicked_outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.emoji_picker = None;
    } else {
        app.emoji_picker = Some(picker);
    }
}

/// Every emoji someone can pick: each server's own (this server's first; other servers' and
/// animated ones need Nitro, and are shown dimmed without it), then the common ones by group.
/// Returns the one clicked. `salt` keeps the cells of two pickers apart.
pub fn emoji_grid(ui: &mut Ui, store: &crate::state::Store, here: Option<Id>, search: &str, salt: &str) -> Option<Emoji> {
    let nitro = store.has_nitro();
    let matches = |name: Option<&str>| search.is_empty() || name.is_some_and(|n| n.to_lowercase().contains(search));
    let guilds = store.guilds.iter().filter(|g| Some(g.id) == here).chain(store.guilds.iter().filter(|g| Some(g.id) != here));
    let custom: Vec<(&str, Vec<(&Emoji, bool)>)> = guilds
        .map(|guild| {
            let is_here = Some(guild.id) == here;
            let emojis = guild.emojis.iter().filter(|e| matches(e.name.as_deref())).map(|e| (e, nitro || (is_here && !e.animated))).collect::<Vec<_>>();
            (guild.name.as_str(), emojis)
        })
        .filter(|(_, emojis)| !emojis.is_empty())
        .collect();
    let mut chosen = None;
    egui::ScrollArea::vertical().id_salt(("emoji-grid", salt)).auto_shrink([false, false]).show(ui, |ui| {
        for (guild, emojis) in &custom {
            group_title(ui, &guild.to_uppercase());
            grid(ui, emojis.len(), |ui, i, rect| {
                let (emoji, usable) = emojis[i];
                let response = cell(ui, rect, (salt, "custom", emoji.id), usable);
                if let Some(url) = crate::media::emoji(emoji) {
                    let tint = if usable { Color32::WHITE } else { Color32::from_white_alpha(70) };
                    crate::ui::paint_visible(ui, egui::Image::from_uri(url).tint(tint).show_loading_spinner(false), rect.shrink(9.0));
                }
                let name = format!(":{}:", emoji.name.as_deref().unwrap_or_default());
                let tip = match (usable, emoji.animated) {
                    (true, _) => name,
                    (false, true) => t!("{name} Nitro lets you use animated emojis.", name = name),
                    (false, false) => t!("{name} Nitro lets you use emojis from other servers.", name = name),
                };
                if response.on_hover_text(tip).clicked() && usable {
                    chosen = Some(emoji.clone());
                }
            });
        }
        for (group, list) in GROUPS {
            let list: Vec<&(&str, &str)> = list.iter().filter(|(_, name)| search.is_empty() || name.contains(search)).collect();
            if list.is_empty() {
                continue;
            }
            group_title(ui, group);
            grid(ui, list.len(), |ui, i, rect| {
                let (glyph, name) = *list[i];
                let response = cell(ui, rect, (salt, "unicode", glyph), true);
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(24.0), Color32::WHITE);
                if response.on_hover_text(format!(":{}:", name.replace(' ', "_"))).clicked() {
                    chosen = Some(Emoji { id: None, name: Some(glyph.to_owned()), animated: false });
                }
            });
        }
    });
    chosen
}

fn group_title(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).font(theme::bold(12.0)).color(theme::MUTED));
    ui.add_space(2.0);
}

/// `count` cells in rows that fill the picker's width.
fn grid(ui: &mut Ui, count: usize, mut each: impl FnMut(&mut Ui, usize, Rect)) {
    let per_row = ((ui.available_width() / CELL).floor() as usize).max(1);
    for row in 0..count.div_ceil(per_row) {
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), CELL), Sense::hover());
        for column in 0..per_row {
            let i = row * per_row + column;
            if i >= count {
                break;
            }
            let rect = Rect::from_min_size(pos2(line.left() + column as f32 * CELL, line.top()), vec2(CELL, CELL));
            if ui.is_rect_visible(rect) {
                each(ui, i, rect);
            }
        }
    }
}

fn cell(ui: &mut Ui, rect: Rect, id: impl std::hash::Hash + std::fmt::Debug, usable: bool) -> egui::Response {
    let sense = if usable { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, egui::Id::unique(("emoji-cell", id)), sense);
    if !usable {
        return response;
    }
    let response = response.on_hover_cursor(CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect.shrink(3.0), theme::radius::MEDIUM, theme::HOVER);
    }
    response
}

/// Common emojis by group, with the words a search matches.
const GROUPS: &[(&str, &[(&str, &str)])] = &[
    ("FREQUENTLY USED", &[
        ("👍", "thumbs up yes like"),
        ("❤️", "heart love red"),
        ("😂", "joy laugh crying tears"),
        ("🔥", "fire hot lit"),
        ("😭", "sob crying"),
        ("💀", "skull dead"),
        ("🙏", "pray please thanks"),
        ("👀", "eyes look"),
        ("🎉", "tada party celebrate"),
        ("✅", "check yes done"),
        ("😮", "open mouth wow surprised"),
        ("👎", "thumbs down no dislike"),
    ]),
    ("SMILEYS", &[
        ("😀", "grinning smile happy"),
        ("😃", "smiley happy"),
        ("😄", "smile happy"),
        ("😁", "grin"),
        ("😆", "laughing"),
        ("😅", "sweat smile"),
        ("🤣", "rofl rolling laughing"),
        ("🙂", "slight smile"),
        ("🙃", "upside down"),
        ("😉", "wink"),
        ("😊", "blush smile"),
        ("😇", "innocent halo angel"),
        ("🥰", "smiling hearts love"),
        ("😍", "heart eyes love"),
        ("🤩", "star struck"),
        ("😘", "kiss"),
        ("😋", "yum tongue"),
        ("😛", "tongue"),
        ("😜", "wink tongue crazy"),
        ("🤪", "zany crazy"),
        ("🤑", "money mouth"),
        ("🤗", "hug hugging"),
        ("🤭", "hand over mouth giggle"),
        ("🤫", "shush quiet"),
        ("🤔", "thinking hmm"),
        ("🤐", "zipper mouth"),
        ("🤨", "raised eyebrow sus"),
        ("😐", "neutral"),
        ("😑", "expressionless"),
        ("😶", "no mouth"),
        ("😏", "smirk"),
        ("😒", "unamused"),
        ("🙄", "eye roll"),
        ("😬", "grimace"),
        ("😌", "relieved"),
        ("😔", "pensive sad"),
        ("😪", "sleepy"),
        ("😴", "sleeping zzz"),
        ("😷", "mask sick"),
        ("🤒", "thermometer sick"),
        ("🤢", "nauseated sick"),
        ("🤮", "vomit"),
        ("🥵", "hot face"),
        ("🥶", "cold face"),
        ("🥴", "woozy"),
        ("😵", "dizzy"),
        ("🤯", "exploding head mind blown"),
        ("🤠", "cowboy"),
        ("🥳", "partying party"),
        ("😎", "sunglasses cool"),
        ("🤓", "nerd"),
        ("🧐", "monocle"),
        ("😕", "confused"),
        ("😟", "worried"),
        ("🙁", "slight frown"),
        ("😯", "hushed"),
        ("😲", "astonished"),
        ("😳", "flushed"),
        ("🥺", "pleading puppy eyes"),
        ("😦", "frowning"),
        ("😨", "fearful"),
        ("😰", "anxious sweat"),
        ("😥", "sad relieved"),
        ("😢", "cry sad tear"),
        ("😱", "scream"),
        ("😖", "confounded"),
        ("😣", "persevere"),
        ("😞", "disappointed"),
        ("😓", "sweat"),
        ("😩", "weary"),
        ("😫", "tired"),
        ("🥱", "yawn"),
        ("😤", "triumph huff"),
        ("😡", "rage angry pouting"),
        ("😠", "angry"),
        ("🤬", "cursing swearing"),
        ("😈", "smiling imp devil"),
        ("👿", "imp angry devil"),
        ("💩", "poop"),
        ("🤡", "clown"),
        ("👻", "ghost"),
        ("👽", "alien"),
        ("🤖", "robot"),
        ("😺", "smiley cat"),
        ("😹", "joy cat"),
        ("😻", "heart eyes cat"),
        ("🙈", "see no evil monkey"),
        ("🙉", "hear no evil monkey"),
        ("🙊", "speak no evil monkey"),
    ]),
    ("PEOPLE", &[
        ("👋", "wave hello bye"),
        ("🤚", "raised back of hand"),
        ("✋", "raised hand high five"),
        ("🖖", "vulcan"),
        ("👌", "ok hand"),
        ("🤌", "pinched fingers"),
        ("✌️", "victory peace"),
        ("🤞", "crossed fingers luck"),
        ("🤟", "love you gesture"),
        ("🤘", "metal rock"),
        ("🤙", "call me hand"),
        ("👈", "point left"),
        ("👉", "point right"),
        ("👆", "point up"),
        ("👇", "point down"),
        ("☝️", "index up"),
        ("👊", "punch fist bump"),
        ("✊", "raised fist"),
        ("👏", "clap applause"),
        ("🙌", "raised hands hooray"),
        ("👐", "open hands"),
        ("🤝", "handshake deal"),
        ("💪", "muscle strong flex"),
        ("🧠", "brain"),
        ("🫡", "salute"),
        ("🫠", "melting"),
        ("🤷", "shrug"),
        ("🤦", "facepalm"),
        ("🙋", "raising hand"),
        ("🙇", "bow"),
        ("💅", "nail polish"),
        ("🗿", "moai"),
    ]),
    ("HEARTS AND SYMBOLS", &[
        ("🧡", "orange heart"),
        ("💛", "yellow heart"),
        ("💚", "green heart"),
        ("💙", "blue heart"),
        ("💜", "purple heart"),
        ("🖤", "black heart"),
        ("🤍", "white heart"),
        ("💔", "broken heart"),
        ("💕", "two hearts"),
        ("💖", "sparkling heart"),
        ("💯", "hundred 100"),
        ("💢", "anger"),
        ("💥", "boom collision"),
        ("💫", "dizzy star"),
        ("💦", "sweat drops"),
        ("💤", "zzz sleep"),
        ("✨", "sparkles"),
        ("⭐", "star"),
        ("🌟", "glowing star"),
        ("⚡", "zap lightning"),
        ("❌", "x cross no"),
        ("⭕", "circle o"),
        ("❗", "exclamation"),
        ("❓", "question"),
        ("⚠️", "warning"),
        ("🚫", "no entry prohibited"),
        ("✔️", "check mark"),
        ("➕", "plus"),
        ("🆗", "ok button"),
        ("🆒", "cool button"),
        ("🆕", "new"),
        ("🔴", "red circle"),
        ("🟢", "green circle"),
        ("🔵", "blue circle"),
        ("1️⃣", "one 1"),
        ("2️⃣", "two 2"),
        ("3️⃣", "three 3"),
    ]),
    ("NATURE AND FOOD", &[
        ("🐶", "dog"),
        ("🐱", "cat"),
        ("🐭", "mouse"),
        ("🦊", "fox"),
        ("🐻", "bear"),
        ("🐼", "panda"),
        ("🐸", "frog"),
        ("🐵", "monkey"),
        ("🐔", "chicken"),
        ("🐧", "penguin"),
        ("🦀", "crab ferris rust"),
        ("🐍", "snake python"),
        ("🦄", "unicorn"),
        ("🐝", "bee"),
        ("🐛", "bug"),
        ("🌹", "rose flower"),
        ("🌻", "sunflower"),
        ("🌈", "rainbow"),
        ("☀️", "sun"),
        ("🌙", "moon"),
        ("❄️", "snowflake"),
        ("🍕", "pizza"),
        ("🍔", "hamburger burger"),
        ("🍟", "fries"),
        ("🌮", "taco"),
        ("🍣", "sushi"),
        ("🍜", "ramen noodles"),
        ("🍿", "popcorn"),
        ("🍩", "doughnut donut"),
        ("🍪", "cookie"),
        ("🎂", "birthday cake"),
        ("🍎", "apple"),
        ("🍌", "banana"),
        ("🍉", "watermelon"),
        ("☕", "coffee"),
        ("🍺", "beer"),
        ("🍷", "wine"),
        ("🧉", "mate"),
    ]),
    ("ACTIVITIES AND OBJECTS", &[
        ("⚽", "soccer football"),
        ("🏀", "basketball"),
        ("🎮", "video game controller"),
        ("🕹️", "joystick"),
        ("🎲", "dice game"),
        ("🎯", "dart bullseye"),
        ("🏆", "trophy win"),
        ("🥇", "first place gold medal"),
        ("🎵", "music note"),
        ("🎶", "notes music"),
        ("🎧", "headphones"),
        ("🎤", "microphone"),
        ("🎬", "clapper movie"),
        ("📷", "camera"),
        ("💻", "laptop computer"),
        ("🖥️", "desktop computer"),
        ("⌨️", "keyboard"),
        ("🖱️", "mouse computer"),
        ("📱", "phone mobile"),
        ("🔋", "battery"),
        ("💡", "bulb idea"),
        ("📌", "pushpin pin"),
        ("📎", "paperclip"),
        ("🔒", "lock"),
        ("🔑", "key"),
        ("🔨", "hammer"),
        ("🛠️", "tools"),
        ("⚙️", "gear"),
        ("🧪", "test tube"),
        ("💊", "pill"),
        ("💰", "money bag"),
        ("💸", "money wings"),
        ("📈", "chart up"),
        ("📉", "chart down"),
        ("🚀", "rocket ship launch"),
        ("✈️", "airplane"),
        ("🚗", "car"),
        ("🏠", "house home"),
        ("⏰", "alarm clock"),
        ("🎁", "gift present"),
        ("🎈", "balloon"),
    ]),
];

#[cfg(test)]
mod tests {
    use crate::ui::reactions::GROUPS;

    #[test]
    fn emoji_names_are_lowercase_for_search() {
        for (_, list) in GROUPS {
            for (glyph, name) in *list {
                assert!(!glyph.is_empty() && !name.is_empty());
                assert_eq!(*name, name.to_lowercase(), "{glyph}");
            }
        }
    }
}
