//! The keyboard side of the clipboard. eframe turns Ctrl+C, Ctrl+X and Ctrl+V into copy, cut and
//! paste events on the system clipboard (text, and pictures as `PasteImage`), but a Ctrl+V that
//! finds neither text nor a picture, such as files copied in File Explorer, sends nothing at all,
//! not even the key. `restore_paste_key` puts the key back so the composer can attach the files.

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
        Event::Key { key: Key::V, pressed: true, modifiers, .. } if modifiers.command && !modifiers.alt => Some(Paste::Media),
        _ => None,
    })
}

/// Called with each frame's input. `held` remembers whether Ctrl+V was down last frame, so a
/// held key pastes once.
pub fn restore_paste_key(held: &mut bool, input: &mut RawInput) {
    // The input of a frame comes from the window's messages, so the key state Windows keeps for
    // this thread is the one at the time of the key press. Alt is left out: Ctrl+Alt is AltGr.
    let down = input.focused && is_down(VK_CONTROL) && is_down(VK_V) && !is_down(VK_MENU);
    if down && !*held && paste(&input.events).is_none() {
        input.events.push(Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::COMMAND });
    }
    *held = down;
}

fn is_down(key: VIRTUAL_KEY) -> bool {
    let state = unsafe { GetKeyState(i32::from(key.0)) };
    state < 0
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers};

    use crate::ui::clipboard::{Paste, paste};

    #[test]
    fn text_pastes_as_text_and_the_rest_as_media() {
        assert_eq!(paste(&[Event::Paste("hi".into())]), Some(Paste::Text("hi".into())));
        let picture = egui::ColorImage::new([1, 1], vec![egui::Color32::RED]);
        assert_eq!(paste(&[Event::PasteImage(std::sync::Arc::new(picture))]), Some(Paste::Media));
        let ctrl_v = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::COMMAND };
        assert_eq!(paste(&[ctrl_v]), Some(Paste::Media));
        let just_v = Event::Key { key: Key::V, physical_key: Some(Key::V), pressed: true, repeat: false, modifiers: Modifiers::NONE };
        assert_eq!(paste(&[just_v, Event::Text("v".into())]), None);
    }
}
