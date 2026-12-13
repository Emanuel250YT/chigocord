//! Right-click menus and the clipboard: Cut, Copy, Paste and Select All in text boxes, and the
//! copy and open actions Discord offers on messages, pictures, links, people, channels and servers.

use egui::text::{CCursor, CCursorRange};
use egui::{Button, Response, RichText, TextEdit, Ui};

use crate::app::Viewer;
use crate::discord::model::{Emoji, Id, Message, User};
use crate::state::Rights;
use crate::ui::compose;
use crate::ui::reactions::{self, Request};

/// What was right-clicked inside a message, kept while its menu is open.
#[derive(Clone, Debug)]
pub enum Target {
    Picture(Viewer),
    Link(String),
    /// The author's name or picture, with where it is (for the profile card).
    User(Box<User>, egui::Rect),
}

fn target_id(message: Id) -> egui::Id {
    egui::Id::unique(("menu-target", message))
}

/// Called by pictures and links inside a message when they are right-clicked, before the
/// message's own menu opens. The frame number tells a fresh target from one of an earlier menu.
pub fn set_target(ui: &Ui, message: Id, target: Target) {
    let frame = ui.ctx().cumulative_frame_nr();
    ui.ctx().data_mut(|data| data.insert_temp(target_id(message), (target, frame)));
}

/// The menu look, called first in every menu and submenu: roomy rows, a soft highlight on hover
/// and faint separators, instead of egui's tight defaults.
pub fn look(ui: &mut Ui) {
    ui.set_min_width(200.0);
    let style = ui.style_mut();
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.interact_size.y = 32.0;
    style.spacing.item_spacing = egui::vec2(8.0, 2.0);
    let widgets = &mut style.visuals.widgets;
    for state in [&mut widgets.hovered, &mut widgets.open] {
        state.weak_bg_fill = crate::theme::MENU_HOVER;
        state.bg_stroke = egui::Stroke::NONE;
        state.expansion = 0.0;
    }
    widgets.active.weak_bg_fill = crate::theme::SELECTED;
    widgets.active.expansion = 0.0;
    widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, crate::theme::MENU_BORDER);
}

fn ctrl(key: &str) -> String {
    t!("Ctrl+{key}", key = key)
}

/// The text box menu. Returns `true` when Paste found a picture instead of text on the clipboard
/// (the composer attaches it).
pub fn text_box(response: &Response, text: &mut String) -> bool {
    let ctx = response.ctx.clone();
    let id = response.id;
    let mut picture = false;
    response.context_menu(|ui| {
        look(ui);
        let mut state = TextEdit::load_state(&ctx, id).unwrap_or_default();
        let length = text.chars().count();
        let selection = state.cursor.char_range().map(|r| r.as_sorted_char_range()).map(|r| r.start.0..r.end.0).unwrap_or(length..length);
        let selected: String = text.chars().skip(selection.start).take(selection.len()).collect();
        let mut cursor = None;
        if ui.add_enabled(!selected.is_empty(), Button::new(t!("Cut")).shortcut_text(ctrl("X"))).clicked() {
            ctx.copy_text(selected.clone());
            replace_chars(text, selection.clone(), "");
            cursor = Some(CCursorRange::one(CCursor::new(selection.start)));
        }
        if ui.add_enabled(!selected.is_empty(), Button::new(t!("Copy")).shortcut_text(ctrl("C"))).clicked() {
            ctx.copy_text(selected);
        }
        if ui.add(Button::new(t!("Paste")).shortcut_text(ctrl("V"))).clicked() {
            match clipboard_text() {
                Some(pasted) => {
                    replace_chars(text, selection.clone(), &pasted);
                    cursor = Some(CCursorRange::one(CCursor::new(selection.start + pasted.chars().count())));
                }
                None => picture = true,
            }
        }
        ui.separator();
        if ui.add_enabled(!text.is_empty(), Button::new(t!("Select All")).shortcut_text(ctrl("A"))).clicked() {
            cursor = Some(CCursorRange::select_all_str(text));
        }
        if let Some(cursor) = cursor {
            state.cursor.set_char_range(Some(cursor));
            state.store(&ctx, id);
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
    });
    picture
}

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()).ok().filter(|t| !t.is_empty())
}

/// Replaces the characters (not bytes) in `range` with `with`.
pub fn replace_chars(text: &mut String, range: std::ops::Range<usize>, with: &str) {
    let byte = |n: usize| text.char_indices().nth(n).map(|(i, _)| i).unwrap_or(text.len());
    let (start, end) = (byte(range.start), byte(range.end));
    text.replace_range(start..end, with);
}

pub fn message_link(guild: Option<Id>, channel: Id, message: Id) -> String {
    let guild = guild.map(|g| g.to_string()).unwrap_or_else(|| "@me".into());
    format!("https://discord.com/channels/{guild}/{channel}/{message}")
}

const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😭", "🔥"];

/// The menu of a message, in Discord's order: reactions, Edit Message and Reply, copying, then
/// Delete Message (Shift+click deletes without asking). `viewer` opens a picture large.
pub fn message(response: &Response, message: &Message, guild: Option<Id>, me: Option<Id>, rights: Rights, viewer: &mut Option<Viewer>) {
    let id = target_id(message.id);
    let ctx = &response.ctx;
    if response.container_secondary_clicked() {
        // A right-click on the message itself: forget a picture or link from an earlier menu.
        let frame = ctx.cumulative_frame_nr();
        if ctx.data(|data| data.get_temp::<(Target, u64)>(id)).is_some_and(|(_, at)| at != frame) {
            ctx.data_mut(|data| data.remove::<(Target, u64)>(id));
        }
    }
    let target = ctx.data(|data| data.get_temp::<(Target, u64)>(id)).map(|(target, _)| target);
    response.container_context_menu(|ui| {
        look(ui);
        if let Some(Target::User(user, anchor)) = &target {
            // A right-click on the author: the person's menu, as in Discord.
            crate::ui::profile::items(ui, user, guild, me, *anchor);
            return;
        }
        match &target {
            Some(Target::Picture(picture)) => {
                if ui.button(t!("Open Image")).clicked() {
                    *viewer = Some(picture.clone());
                }
                picture_items(ui, picture);
                ui.separator();
            }
            Some(Target::Link(url)) => {
                if ui.button(t!("Copy Link")).clicked() {
                    ui.ctx().copy_text(url.clone());
                }
                if ui.button(t!("Open Link")).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
                ui.separator();
            }
            Some(Target::User(..)) | None => {}
        }
        // Quick reactions, then the picker, as at the top of Discord's menu.
        ui.horizontal(|ui| {
            for glyph in QUICK_REACTIONS {
                let reacted = message.reactions.iter().any(|r| r.me && r.emoji.id.is_none() && r.emoji.name.as_deref() == Some(glyph));
                let button = ui.add(Button::new(RichText::new(glyph).size(20.0)).frame(false).selected(reacted));
                if button.clicked() {
                    let emoji = Emoji { id: None, name: Some(glyph.to_owned()), animated: false };
                    reactions::request(ui.ctx(), Request::Toggle { channel: message.channel_id, message: message.id, emoji, add: !reacted });
                    ui.close();
                }
            }
        });
        if ui.button(t!("Add Reaction")).clicked() {
            let at = ui.ctx().pointer_latest_pos().unwrap_or(response.rect.center());
            reactions::request(ui.ctx(), Request::Pick { channel: message.channel_id, message: message.id, at });
            ui.close();
        }
        let (channel, message_id) = (message.channel_id, message.id);
        if rights.edit && ui.button(t!("Edit Message")).clicked() {
            compose::request(ui.ctx(), compose::Request::Edit { channel, message: message_id });
        }
        if rights.reply && ui.button(t!("Reply")).clicked() {
            compose::request(ui.ctx(), compose::Request::Reply { channel, message: message_id });
        }
        ui.separator();
        if ui.add_enabled(!message.content.is_empty(), Button::new(t!("Copy Text"))).clicked() {
            ui.ctx().copy_text(message.content.clone());
        }
        if ui.button(t!("Copy Message Link")).clicked() {
            ui.ctx().copy_text(message_link(guild, message.channel_id, message.id));
        }
        if rights.delete {
            let delete = Button::new(RichText::new(t!("Delete Message")).color(crate::theme::RED));
            if ui.add(delete).clicked() {
                let ask = !ui.input(|i| i.modifiers.shift);
                compose::request(ui.ctx(), compose::Request::Delete { channel, message: message_id, ask });
            }
        }
        ui.separator();
        if ui.button(t!("Copy Username")).clicked() {
            ui.ctx().copy_text(message.author.username.clone());
        }
        if ui.button(t!("Copy User ID")).clicked() {
            ui.ctx().copy_text(message.author.id.to_string());
        }
        if ui.button(t!("Copy Message ID")).clicked() {
            ui.ctx().copy_text(message.id.to_string());
        }
    });
}

/// Copy Image, Save Image, Copy Link and Open Link for a picture.
pub fn picture_items(ui: &mut Ui, picture: &Viewer) {
    if ui.button(t!("Copy Image")).clicked() {
        copy_picture(ui.ctx(), picture);
    }
    if ui.button(t!("Save Image")).clicked() {
        save_picture(ui.ctx(), picture);
    }
    if ui.button(t!("Copy Link")).clicked() {
        ui.ctx().copy_text(picture.link.clone());
    }
    if ui.button(t!("Open in Browser")).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(&picture.link));
    }
}

/// The picture's file, as downloaded for the chat.
fn picture_file(ctx: &egui::Context, picture: &Viewer) -> Option<(Vec<u8>, Option<String>)> {
    if let Some((bytes, mime)) = crate::images::stored(&picture.uri) {
        return Some((bytes, mime.map(str::to_owned)));
    }
    match ctx.try_load_bytes(&picture.uri) {
        Ok(egui::load::BytesPoll::Ready { bytes, mime, .. }) => Some((bytes.to_vec(), mime)),
        _ => None,
    }
}

/// Puts the picture's pixels on the clipboard (the first frame of an animation), from the file
/// already downloaded for the chat.
pub fn copy_picture(ctx: &egui::Context, picture: &Viewer) {
    let Some((bytes, _)) = picture_file(ctx, picture) else { return };
    let Ok(image) = image::load_from_memory(&bytes) else { return };
    let image = image.to_rgba8();
    let data = arboard::ImageData {
        width: image.width() as usize,
        height: image.height() as usize,
        bytes: std::borrow::Cow::Owned(image.into_raw()),
    };
    let _ = arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_image(data));
}

/// Asks where to save the picture's file, as downloaded.
fn save_picture(ctx: &egui::Context, picture: &Viewer) {
    let Some((bytes, mime)) = picture_file(ctx, picture) else { return };
    let extension = match mime.as_deref() {
        Some("image/gif") => "gif",
        Some("image/webp") => "webp",
        Some("image/jpeg") => "jpg",
        _ => "png",
    };
    let name = picture
        .link
        .split(['?', '#'])
        .next()
        .and_then(|path| path.rsplit('/').next())
        .filter(|name| !name.is_empty())
        .map(|name| if name.contains('.') { name.to_owned() } else { format!("{name}.{extension}") })
        .unwrap_or_else(|| format!("image.{extension}"));
    std::thread::spawn(move || {
        if let Some(path) = rfd::FileDialog::new().set_file_name(name).save_file() {
            let _ = std::fs::write(path, bytes);
        }
    });
}

#[cfg(test)]
mod tests {
    use crate::ui::menus::*;

    #[test]
    fn replaces_characters_not_bytes() {
        let mut text = "héllo wörld".to_owned();
        replace_chars(&mut text, 1..5, "ey");
        assert_eq!(text, "hey wörld");
        replace_chars(&mut text, 9..9, "!");
        assert_eq!(text, "hey wörld!");
    }

    #[test]
    fn message_links_use_me_for_direct_messages() {
        assert_eq!(message_link(None, Id(2), Id(3)), "https://discord.com/channels/@me/2/3");
        assert_eq!(message_link(Some(Id(1)), Id(2), Id(3)), "https://discord.com/channels/1/2/3");
    }
}
