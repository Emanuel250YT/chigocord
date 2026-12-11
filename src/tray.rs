//! The icon in the notification area: it brings the window back and quits the app, which keeps
//! running there after its window is closed.

use std::sync::mpsc::{Receiver, channel};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    Quit,
}

pub struct Tray {
    _icon: TrayIcon,
    actions: Receiver<TrayAction>,
    open: MenuItem,
    quit: MenuItem,
}

impl Tray {
    /// Must run on the thread with the window's event loop (Windows delivers the icon's messages
    /// there). The handlers wake egui, which keeps running its logic while the window is hidden.
    pub fn new(ctx: &egui::Context) -> Option<Self> {
        let open = MenuItem::new(t!("Open Chigocord"), true, None);
        let quit = MenuItem::new(t!("Quit Chigocord"), true, None);
        let menu = Menu::new();
        menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit]).ok()?;
        let icon = icon()?;
        let tray = TrayIconBuilder::new()
            .with_tooltip("Chigocord")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|error| crate::cache::debug_log(&format!("tray: {error}")))
            .ok()?;

        let (sender, actions) = channel();
        let (open_id, quit_id) = (open.id().clone(), quit.id().clone());
        let (menu_sender, menu_ctx) = (sender.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = if event.id == quit_id {
                TrayAction::Quit
            } else if event.id == open_id {
                TrayAction::Show
            } else {
                return;
            };
            let _ = menu_sender.send(action);
            menu_ctx.request_repaint();
        }));
        let icon_ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            let show = matches!(
                event,
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                    | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
            );
            if show {
                let _ = sender.send(TrayAction::Show);
                icon_ctx.request_repaint();
            }
        }));
        Some(Self { _icon: tray, actions, open, quit })
    }

    /// Writes the menu again in the interface's language.
    pub fn relabel(&self) {
        self.open.set_text(t!("Open Chigocord"));
        self.quit.set_text(t!("Quit Chigocord"));
    }

    pub fn poll(&self) -> Option<TrayAction> {
        self.actions.try_recv().ok()
    }
}

fn icon() -> Option<tray_icon::Icon> {
    let data = crate::icon();
    let image = image::RgbaImage::from_raw(data.width, data.height, data.rgba)?;
    let small = image::imageops::resize(&image, 32, 32, image::imageops::FilterType::Lanczos3);
    tray_icon::Icon::from_rgba(small.into_raw(), 32, 32).ok()
}
