//! The keyboard side of the clipboard. eframe turns Ctrl+C, Ctrl+X and Ctrl+V into copy, cut and
//! paste events on the system clipboard (text, and pictures as `PasteImage`), but a Ctrl+V that
//! finds neither text nor a picture, such as files copied in File Explorer, sends nothing at all,
//! not even the key. `filter` puts the key back so the composer can attach the files, makes a
//! held Ctrl+V paste once, and turns Ctrl+Shift+V into a plain-text paste.
//!
//! A paste takes one thing, the clipboard's latest: files, else a picture, else text (as in
//! Discord, where a copy from a spreadsheet arrives as its picture; Ctrl+Shift+V pastes its text).
//! And a paste replaces the previous paste of the other kind when nothing was typed in between,
//! so pasting a picture after some text sends the picture, not both (`LastPaste`).

use egui::{Event, Key, Modifiers, RawInput};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_V};

/// What a paste brings this frame.
#[derive(Debug, PartialEq)]
pub enum Paste {
    Text(String),
    /// A picture, or something that is not text (files): read from the clipboard by the composer.
    Media,
}

pub fn paste(events: &[Event]) -> Option<Paste> {
    events.iter().find_map(|event| match event {
        Event::Paste(text) => Some(Paste::Text(text.clone())),
        Event::PasteImage(_) => Some(Paste::Media),
        Event::Key { key: Key::V, pressed: true, modifiers, .. } if modifiers.command && !modifiers.alt && !modifiers.shift => Some(Paste::Media),
        _ => None,
    })
}

fn is_paste(event: &Event) -> bool {
    matches!(event, Event::Paste(_) | Event::PasteImage(_)) || matches!(event, Event::Key { key: Key::V, pressed: true, modifiers, .. } if modifiers.command)
}

/// Called with each frame's input. `held` remembers whether Ctrl+V was down last frame, so a
/// held key pastes once; `plain` tells the composer this frame's paste is Ctrl+Shift+V's text.
pub fn filter(held: &mut bool, plain: &mut bool, input: &mut RawInput) {
    *plain = false;
    // The input of a frame comes from the window's messages, so the key state Windows keeps for
    // this thread is the one at the time of the key press. Alt is left out: Ctrl+Alt is AltGr.
    let down = input.focused && is_down(VK_CONTROL) && is_down(VK_V) && !is_down(VK_MENU);
    if down && *held {
        // Windows repeats a held key: the first press pasted already.
        input.events.retain(|event| !is_paste(event));
    } else {
        let shifted = input.events.iter().position(|event| {
            matches!(event, Event::Key { key: Key::V, pressed: true, modifiers, .. } if modifiers.command && modifiers.shift && !modifiers.alt)
        });
        if let Some(index) = shifted {
            match clipboard_text() {
                Some(text) => {
                    input.events[index] = Event::Paste(text.replace("\r\n", "\n"));
                    *plain = true;
                }
                None => {
                    input.events.remove(index);
                }
            }
        } else if down && paste(&input.events).is_none() {
            input.events.push(Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
        }
    }
    *held = down;
}

fn clipboard_text() -> Option<String> {
    arboard::Clipboard::new().and_then(|mut clipboard| clipboard.get_text()).ok().filter(|text| !text.is_empty())
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    let state = unsafe { GetKeyState(i32::from(key.0)) };
    state < 0
}

/// The last paste into a channel's message box, with the draft as it was right after it: while
/// the draft is still that, the paste is taken back when one of the other kind comes.
#[derive(Clone, Debug, PartialEq)]
pub enum LastPaste {
    /// Text, at these character positions of the draft.
    Text { draft: String, start: usize, end: usize },
    /// Files or a picture, at these positions of the attachment list.
    Files { draft: String, from: usize, to: usize },
}

/// Where a paste put its text: the characters of `after` that are not in `before`.
pub fn inserted(before: &str, after: &str) -> (usize, usize) {
    let (before, after): (Vec<char>, Vec<char>) = (before.chars().collect(), after.chars().collect());
    let prefix = before.iter().zip(&after).take_while(|(a, b)| a == b).count();
    let room = before.len().min(after.len()) - prefix;
    let suffix = before.iter().rev().zip(after.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    (prefix, after.len() - suffix)
}

/// Before files are attached: takes the text the last paste put in the draft back out, when
/// nothing was typed since.
pub fn take_back_text(draft: &mut String, last: Option<&LastPaste>) {
    if let Some(LastPaste::Text { draft: then, start, end }) = last
        && then == draft
    {
        let kept: String = draft.chars().take(*start).chain(draft.chars().skip(*end)).collect();
        *draft = kept;
    }
}

/// Before text is kept: which attachments the last paste added, to take back when nothing was
/// typed or attached since. `before` is the draft before this paste.
pub fn files_to_take_back(before: &str, attached: usize, last: Option<&LastPaste>) -> Option<std::ops::Range<usize>> {
    match last {
        Some(LastPaste::Files { draft, from, to }) if draft == before && attached == *to && from < to => Some(*from..*to),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use crate::ui::clipboard::*;

    #[test]
    fn text_pastes_as_text_and_the_rest_as_media() {
        assert_eq!(paste(&[Event::Paste("hi".into())]), Some(Paste::Text("hi".into())));
        let picture = egui::ColorImage::new([1, 1], vec![egui::Color32::RED]);
        assert_eq!(paste(&[Event::PasteImage(std::sync::Arc::new(picture))]), Some(Paste::Media));
        let ctrl_v = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
        assert_eq!(paste(&[ctrl_v]), Some(Paste::Media));
        let just_v = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::NONE };
        assert_eq!(paste(&[just_v, Event::Text("v".into())]), None);
        let shift = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::COMMAND | Modifiers::SHIFT };
        assert_eq!(paste(&[shift]), None);
    }

    #[test]
    fn finds_what_a_paste_inserted() {
        assert_eq!(inserted("", "hello"), (0, 5));
        assert_eq!(inserted("ab", "aXYb"), (1, 3));
        assert_eq!(inserted("aa", "aaa"), (2, 3));
        // A paste over a selection replaces it.
        assert_eq!(inserted("one two", "one 3"), (4, 5));
        assert_eq!(inserted("ñandú ", "ñandú 🐦"), (6, 7));
    }

    #[test]
    fn a_picture_replaces_text_pasted_just_before() {
        let last = LastPaste::Text { draft: "hi there".into(), start: 3, end: 8 };
        let mut draft = "hi there".to_owned();
        take_back_text(&mut draft, Some(&last));
        assert_eq!(draft, "hi ");
        // Typed since: the pasted text stays.
        let mut draft = "hi there!".to_owned();
        take_back_text(&mut draft, Some(&last));
        assert_eq!(draft, "hi there!");
    }

    #[test]
    fn text_replaces_a_picture_pasted_just_before() {
        let last = LastPaste::Files { draft: "hi".into(), from: 1, to: 2 };
        assert_eq!(files_to_take_back("hi", 2, Some(&last)), Some(1..2));
        assert_eq!(files_to_take_back("hi!", 2, Some(&last)), None);
        assert_eq!(files_to_take_back("hi", 3, Some(&last)), None);
        assert_eq!(files_to_take_back("hi", 2, None), None);
    }
}
