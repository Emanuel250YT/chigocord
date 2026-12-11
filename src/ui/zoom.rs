//! Interface zoom, as in Discord and web browsers: Ctrl+mouse wheel and Ctrl+Plus/Minus step
//! through the zoom levels and Ctrl+0 goes back to 100%. The level is kept in `settings.json`,
//! and a short note at the top says the new level.

use std::time::{Duration, Instant};

use egui::{Align2, Event, Key, Margin, MouseWheelUnit, RichText, vec2};

use crate::app::App;
use crate::theme;

/// The levels Discord offers.
pub const LEVELS: [f32; 11] = [0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
/// How long the note stays.
const NOTE: Duration = Duration::from_millis(1500);

/// The level `steps` away from the one nearest `current` (negative steps zoom out).
pub fn step(current: f32, steps: i32) -> f32 {
    let nearest = LEVELS
        .iter()
        .enumerate()
        .min_by(|a, b| (a.1 - current).abs().total_cmp(&(b.1 - current).abs()))
        .map_or(5, |(index, _)| index);
    LEVELS[(nearest as i32 + steps).clamp(0, LEVELS.len() as i32 - 1) as usize]
}

/// A saved level as one of the levels, so an edited `settings.json` can't make the window unusable.
pub fn sanitize(level: f32) -> f32 {
    if level.is_finite() { step(level, 0) } else { 1.0 }
}

/// Mouse-wheel notches: one per click of a wheel; trackpads, which scroll in points, add up.
fn notches(unit: MouseWheelUnit, delta: f32) -> f32 {
    match unit {
        MouseWheelUnit::Line => delta,
        MouseWheelUnit::Point => delta / 50.0,
        MouseWheelUnit::Page => delta * 3.0,
    }
}

#[derive(Debug, PartialEq)]
enum Asked {
    Steps(i32),
    Reset,
}

/// Takes the zoom keys out of this frame's input and adds up Ctrl+wheel notches into `wheel`;
/// whole notches become steps.
fn read(events: &mut Vec<Event>, ctrl_held: bool, wheel: &mut f32) -> Option<Asked> {
    let mut asked = None;
    events.retain(|event| match event {
        // AltGr is Ctrl+Alt on Windows and types characters: not a shortcut.
        Event::Key { key, pressed, modifiers, .. } if modifiers.command && !modifiers.alt => {
            let change = match key {
                Key::Plus | Key::Equals => Asked::Steps(1),
                Key::Minus => Asked::Steps(-1),
                Key::Num0 => Asked::Reset,
                _ => return true,
            };
            if *pressed {
                asked = Some(match (asked.take(), change) {
                    (_, Asked::Reset) => Asked::Reset,
                    (Some(Asked::Steps(before)), Asked::Steps(more)) => Asked::Steps(before + more),
                    (_, steps) => steps,
                });
            }
            false
        }
        Event::MouseWheel { unit, delta, modifiers, .. } if modifiers.command => {
            *wheel += notches(*unit, delta.y);
            true
        }
        _ => true,
    });
    if !ctrl_held {
        *wheel = 0.0;
    }
    let whole = wheel.trunc();
    if whole != 0.0 {
        *wheel -= whole;
        let steps = whole as i32 + if let Some(Asked::Steps(keys)) = asked { keys } else { 0 };
        if asked != Some(Asked::Reset) {
            asked = Some(Asked::Steps(steps));
        }
    }
    asked
}

/// The saved level, applied when the window opens. egui's own Ctrl+Plus/Minus handling is
/// turned off: `handle` does it, with Discord's levels, and saves the result.
pub fn install(ctx: &egui::Context, level: f32) {
    ctx.options_mut(|options| options.zoom_with_keyboard = false);
    ctx.set_zoom_factor(sanitize(level));
}

/// Sets the zoom and keeps it.
pub fn set(app: &mut App, ctx: &egui::Context, level: f32) {
    let level = sanitize(level);
    ctx.set_zoom_factor(level);
    if level != app.settings.zoom {
        let mut settings = app.settings.clone();
        settings.zoom = level;
        app.set_settings(settings);
    }
    ctx.data_mut(|data| data.insert_temp(note_id(), Instant::now()));
}

fn note_id() -> egui::Id {
    egui::Id::unique("zoom-note")
}

/// Reads this frame's zoom keys and wheel, before anything else sees them.
pub fn handle(app: &mut App, ctx: &egui::Context) {
    let wheel_id = egui::Id::unique("zoom-wheel");
    let mut wheel = ctx.data(|data| data.get_temp::<f32>(wheel_id)).unwrap_or(0.0);
    let asked = ctx.input_mut(|input| {
        let ctrl = input.modifiers.command;
        read(&mut input.events, ctrl, &mut wheel)
    });
    ctx.data_mut(|data| data.insert_temp(wheel_id, wheel));
    match asked {
        Some(Asked::Reset) => set(app, ctx, 1.0),
        Some(Asked::Steps(steps)) => set(app, ctx, step(app.settings.zoom, steps)),
        None => {}
    }
}

/// The note with the new level, for a moment after it changes.
pub fn note(app: &App, ctx: &egui::Context) {
    let Some(at) = ctx.data(|data| data.get_temp::<Instant>(note_id())) else { return };
    let left = NOTE.saturating_sub(at.elapsed());
    if left.is_zero() {
        return;
    }
    egui::Area::new(egui::Id::unique("zoom-note-area"))
        .order(egui::Order::Tooltip)
        .anchor(Align2::CENTER_TOP, vec2(0.0, 14.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new().fill(theme::PANEL).corner_radius(16.0).inner_margin(Margin::symmetric(14, 7)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let percent = (app.settings.zoom * 100.0).round();
                    ui.label(RichText::new(t!("Zoom {percent}%", percent = percent)).font(theme::bold(13.5)).color(theme::BRIGHT));
                    if percent != 100.0 {
                        ui.label(RichText::new(t!("Ctrl+0 resets")).size(12.5).color(theme::MUTED));
                    }
                });
            });
        });
    ctx.request_repaint_after(left);
}

#[cfg(test)]
mod tests {
    use egui::{Event, Key, Modifiers, MouseWheelUnit, vec2};

    use crate::ui::zoom::{Asked, LEVELS, read, sanitize, step};

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
    }

    fn wheel(unit: MouseWheelUnit, y: f32) -> Event {
        Event::MouseWheel { unit, delta: vec2(0.0, y), modifiers: Modifiers::COMMAND, phase: egui::TouchPhase::Move, source: egui::MouseWheelSource::Unknown }
    }

    #[test]
    fn steps_walk_the_levels_and_stop_at_the_ends() {
        assert_eq!(step(1.0, 1), 1.1);
        assert_eq!(step(1.0, -1), 0.9);
        assert_eq!(step(1.0, 3), 1.5);
        assert_eq!(step(2.0, 1), 2.0);
        assert_eq!(step(0.5, -4), 0.5);
        assert_eq!(step(1.13, 0), 1.1, "a level in between snaps to the nearest");
        assert_eq!(sanitize(f32::NAN), 1.0);
        assert_eq!(sanitize(40.0), 2.0);
        assert!(LEVELS.windows(2).all(|pair| pair[0] < pair[1]));
    }

    #[test]
    fn ctrl_plus_minus_and_zero_are_taken_out_of_the_input() {
        let mut spare = 0.0;
        let mut events = vec![key(Key::Plus, Modifiers::COMMAND), Event::Text("a".into())];
        assert_eq!(read(&mut events, true, &mut spare), Some(Asked::Steps(1)));
        assert_eq!(events, vec![Event::Text("a".into())], "the shortcut is consumed, typing is not");
        let mut events = vec![key(Key::Equals, Modifiers::COMMAND), key(Key::Minus, Modifiers::COMMAND), key(Key::Minus, Modifiers::COMMAND)];
        assert_eq!(read(&mut events, true, &mut spare), Some(Asked::Steps(-1)));
        let mut events = vec![key(Key::Num0, Modifiers::COMMAND)];
        assert_eq!(read(&mut events, true, &mut spare), Some(Asked::Reset));
        // AltGr (Ctrl+Alt) types characters on many layouts; Minus alone is just a key.
        let mut events = vec![key(Key::Plus, Modifiers::COMMAND | Modifiers::ALT), key(Key::Minus, Modifiers::NONE)];
        assert_eq!(read(&mut events, true, &mut spare), None);
        assert_eq!(events.len(), 2);
    }

    #[test]
    fn each_wheel_click_is_a_step_and_trackpads_add_up() {
        let mut spare = 0.0;
        let mut events = vec![wheel(MouseWheelUnit::Line, 1.0)];
        assert_eq!(read(&mut events, true, &mut spare), Some(Asked::Steps(1)));
        let mut events = vec![wheel(MouseWheelUnit::Line, -2.0)];
        assert_eq!(read(&mut events, true, &mut spare), Some(Asked::Steps(-2)));
        let mut events = vec![wheel(MouseWheelUnit::Point, 30.0)];
        assert_eq!(read(&mut events, true, &mut spare), None, "less than a notch");
        let mut events = vec![wheel(MouseWheelUnit::Point, 30.0)];
        assert_eq!(read(&mut events, true, &mut spare), Some(Asked::Steps(1)));
        let mut events = vec![wheel(MouseWheelUnit::Point, 30.0)];
        assert_eq!(read(&mut events, false, &mut spare), None, "letting go of Ctrl forgets the rest");
        assert_eq!(spare, 0.0);
    }
}
