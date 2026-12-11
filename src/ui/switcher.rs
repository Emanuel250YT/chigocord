//! The account switcher: a click on your name at the bottom left lists the accounts kept on this
//! PC, as Discord's "Switch Accounts", with adding one and managing them in the settings.

use egui::{Align2, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::accounts::{Account, MOST};
use crate::app::App;
use crate::discord::model::Id;
use crate::theme;
use crate::ui::{menus, paint_text};

pub fn popup_id() -> egui::Id {
    egui::Id::unique("account-switcher")
}

/// What the switcher asked for.
enum Pick {
    Switch(Id),
    Add,
    Manage,
}

pub fn show(app: &mut App, response: &egui::Response) {
    let me = app.store.me.as_ref().map(|me| me.id);
    let mut accounts: Vec<Account> = app.accounts.clone();
    // The account in use first, even before READY put it in the list.
    if let Some(user) = app.store.me.as_ref() {
        if !accounts.iter().any(|a| a.id == user.id) {
            accounts.insert(0, Account::from_user(user));
        }
        if let Some(at) = accounts.iter().position(|a| a.id == user.id) {
            let current = accounts.remove(at);
            accounts.insert(0, current);
        }
    }
    let mut pick = None;
    egui::Popup::menu(response).id(popup_id()).align(egui::RectAlign::TOP_START).gap(theme::space::S).width(280.0).show(|ui| {
        menus::look(ui);
        ui.set_min_width(280.0);
        ui.add_space(theme::space::XS);
        ui.horizontal(|ui| {
            ui.add_space(theme::space::S);
            ui.label(RichText::new(t!("SWITCH ACCOUNTS")).font(theme::bold(12.0)).color(theme::MUTED));
        });
        ui.add_space(theme::space::XS);
        for account in &accounts {
            if row(ui, account, Some(account.id) == me).clicked() && Some(account.id) != me {
                pick = Some(Pick::Switch(account.id));
            }
        }
        ui.separator();
        let full = accounts.len() >= MOST;
        let add = ui.add_enabled(!full, egui::Button::new(t!("Add an Account")));
        let add = if full { add.on_disabled_hover_text(t!("Discord allows up to five accounts.")) } else { add };
        if add.clicked() {
            pick = Some(Pick::Add);
        }
        if ui.button(t!("Manage Accounts")).clicked() {
            pick = Some(Pick::Manage);
        }
    });
    match pick {
        Some(Pick::Switch(id)) => app.switch_account(id),
        Some(Pick::Add) => app.add_account(),
        Some(Pick::Manage) => {
            app.settings_open = true;
            app.settings_page = crate::ui::settings::Page::Account;
        }
        None => {}
    }
}

/// An account: picture, names, and a check on the one in use.
fn row(ui: &mut Ui, account: &Account, current: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
    let response = if current { response } else { response.on_hover_cursor(egui::CursorIcon::PointingHand) };
    if response.hovered() && !current {
        ui.painter().rect_filled(rect, theme::radius::SMALL, theme::MENU_HOVER);
    }
    let user = account.user();
    let face = Rect::from_center_size(pos2(rect.left() + theme::space::S + 14.0, rect.center().y), vec2(28.0, 28.0));
    egui::Image::from_uri(user.avatar_url(64)).corner_radius(14.0).show_loading_spinner(false).paint_at(ui, face);
    let x = face.right() + theme::space::M;
    let width = rect.right() - x - 36.0;
    paint_text(ui, pos2(x, rect.center().y - 8.0), user.display_name(), theme::bold(14.0), theme::BRIGHT, width);
    paint_text(ui, pos2(x, rect.center().y + 9.0), &user.username, egui::FontId::proportional(12.0), theme::MUTED, width);
    if current {
        let center = pos2(rect.right() - 18.0, rect.center().y);
        ui.painter().circle_filled(center, 9.0, theme::GREEN);
        ui.painter().text(center, Align2::CENTER_CENTER, theme::glyph::CHECK, theme::icon(10.0), egui::Color32::WHITE);
    }
    response
}
