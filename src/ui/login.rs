//! The login screen, as Discord's: email or phone and password at the left (then the second step
//! or the captcha), the QR code at the right, a pasted token as a last resort. Also shown over
//! the app to add another account, with a way back.

use egui::{Align2, Color32, Key, Margin, Rect, RichText, Sense, TextEdit, Ui, UiBuilder, pos2, vec2};

use crate::app::{App, QrState};
use crate::discord::rest::MfaMethod;
use crate::session::Command;
use crate::theme;
use crate::ui::{fill, logo, menus};

/// What the password side shows.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Step {
    #[default]
    Password,
    /// A captcha window is open.
    Captcha,
    /// The second step, with the ways Discord accepts and the one in use.
    Mfa { app: bool, sms: bool, backup: bool, method: MfaMethod, phone: Option<String> },
}

/// The password login's form. The password leaves it as soon as it is sent.
#[derive(Default)]
pub struct Form {
    pub login: String,
    pub password: String,
    pub code: String,
    pub step: Step,
    pub working: bool,
    pub error: Option<String>,
}

impl Form {
    fn submit(&mut self, commands: &App) {
        if self.login.trim().is_empty() || self.password.is_empty() || self.working {
            return;
        }
        self.working = true;
        self.error = None;
        commands.send(Command::PasswordLogin { login: self.login.trim().to_owned(), password: std::mem::take(&mut self.password) });
    }
}

const FORM_WIDTH: f32 = 400.0;

pub fn view(app: &mut App, ui: &mut Ui) {
    egui::CentralPanel::no_frame().frame(fill(theme::RAIL)).show(ui, |ui| {
        let others: Vec<crate::accounts::Account> =
            app.accounts.iter().filter(|account| app.store.me.as_ref().is_none_or(|me| me.id != account.id)).cloned().collect();
        let listed = !others.is_empty() && !app.adding_account && app.login.step == Step::Password;
        let extra = if listed { 40.0 + 52.0 * others.len() as f32 } else { 0.0 };
        let base = if matches!(app.login.step, Step::Password) { 452.0 } else { 400.0 };
        let height = base + extra + if app.adding_account { 28.0 } else { 0.0 };
        let card = Rect::from_center_size(ui.max_rect().center(), vec2(784.0, height.min(ui.max_rect().height() - 2.0 * theme::space::XL)));
        ui.scope_builder(UiBuilder::new().max_rect(card), |ui| {
            fill(theme::SIDEBAR).corner_radius(theme::radius::LARGE).inner_margin(Margin::same(theme::space::XXL as i8)).show(ui, |ui| {
                ui.set_min_size(card.size() - vec2(2.0 * theme::space::XXL, 2.0 * theme::space::XXL));
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(FORM_WIDTH);
                        if app.adding_account {
                            back_link(app, ui);
                        }
                        match app.login.step.clone() {
                            Step::Password => password_form(app, ui),
                            Step::Captcha => captcha(ui),
                            Step::Mfa { app: has_app, sms, backup, method, phone } => mfa_form(app, ui, has_app, sms, backup, method, phone.as_deref()),
                        }
                        if !others.is_empty() && !app.adding_account && app.login.step == Step::Password {
                            ui.add_space(theme::space::XL);
                            ui.label(RichText::new(t!("OR CONTINUE AS")).font(theme::bold(12.0)).color(theme::MUTED));
                            ui.add_space(theme::space::XS);
                            for account in &others {
                                if account_row(ui, account).clicked() {
                                    app.switch_account(account.id);
                                }
                            }
                        }
                    });
                    ui.add_space(theme::space::XXL);
                    let (line, _) = ui.allocate_exact_size(vec2(1.0, 300.0), Sense::hover());
                    ui.painter().vline(line.center().x, line.y_range(), egui::Stroke::new(1.0, theme::SELECTED));
                    ui.add_space(theme::space::XXL);
                    ui.vertical_centered(|ui| qr_panel(app, ui));
                });
            });
        });
    });
}

fn back_link(app: &mut App, ui: &mut Ui) {
    let name = app.store.me.as_ref().map(|me| me.display_name().to_owned()).unwrap_or_default();
    let response = ui.add(egui::Label::new(RichText::new(t!("← Back to {name}", name = name)).size(14.0).color(theme::LINK)).sense(Sense::click()));
    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        app.cancel_adding_account();
    }
    ui.add_space(theme::space::M);
}

fn heading(ui: &mut Ui, title: &str, line: &str) {
    ui.label(RichText::new(title).font(theme::bold(24.0)).color(theme::BRIGHT));
    ui.add_space(theme::space::XS);
    ui.label(RichText::new(line).size(15.0).color(theme::MUTED));
    ui.add_space(theme::space::XL);
}

fn field_label(ui: &mut Ui, label: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(label).font(theme::bold(12.0)).color(theme::MUTED));
        ui.label(RichText::new("*").font(theme::bold(12.0)).color(theme::RED));
    });
    ui.add_space(theme::space::S);
}

fn text_field(ui: &mut Ui, value: &mut String, password: bool, hint: &str) -> egui::Response {
    let response = ui.add(
        TextEdit::singleline(value)
            .password(password)
            .desired_width(FORM_WIDTH)
            .margin(Margin::symmetric(10, 10))
            .hint_text(RichText::new(hint).color(theme::FAINT)),
    );
    menus::text_box(&response, value);
    response
}

fn primary_button(ui: &mut Ui, text: &str, working: bool) -> bool {
    let label = if working { "…" } else { text };
    let button = egui::Button::new(RichText::new(label).font(theme::bold(15.0)).color(Color32::WHITE)).fill(theme::ACCENT).corner_radius(theme::radius::SMALL);
    let response = ui.add_sized(vec2(FORM_WIDTH, 44.0), button);
    if working {
        ui.put(Rect::from_center_size(response.rect.center(), vec2(20.0, 20.0)), egui::Spinner::new().size(18.0).color(Color32::WHITE));
    }
    response.clicked() && !working
}

fn error_line(ui: &mut Ui, error: &Option<String>) {
    if let Some(error) = error {
        ui.add_space(theme::space::S);
        ui.add(egui::Label::new(RichText::new(error).size(13.5).color(theme::RED)).wrap());
    }
}

fn link(ui: &mut Ui, text: &str) -> bool {
    ui.add(egui::Label::new(RichText::new(text).size(14.0).color(theme::LINK)).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn password_form(app: &mut App, ui: &mut Ui) {
    let (title, line) = if app.adding_account {
        (t!("Add an account"), t!("Log in to another Discord account to switch between them."))
    } else {
        (t!("Welcome back!"), t!("We're so excited to see you again!"))
    };
    heading(ui, title, line);
    field_label(ui, t!("EMAIL OR PHONE NUMBER"));
    let login = text_field(ui, &mut app.login.login, false, "");
    ui.add_space(theme::space::L);
    field_label(ui, t!("PASSWORD"));
    let password = text_field(ui, &mut app.login.password, true, "");
    let entered = (login.lost_focus() || password.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter));
    error_line(ui, &app.login.error);
    ui.add_space(theme::space::XL);
    let clicked = primary_button(ui, t!("Log In"), app.login.working);
    if clicked || entered {
        let mut form = std::mem::take(&mut app.login);
        form.submit(app);
        app.login = form;
    }
    ui.add_space(theme::space::M);
    if app.show_token_input {
        ui.add_space(theme::space::S);
        field_label(ui, t!("TOKEN"));
        let response = text_field(ui, &mut app.token_input, true, t!("Paste a token"));
        let submit = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if submit && !app.token_input.trim().is_empty() {
            app.login_with_token();
        }
    } else if link(ui, t!("Log in with a token instead")) {
        app.show_token_input = true;
    }
    ui.add_space(theme::space::S);
    ui.label(RichText::new(t!("The login goes only to Discord; the token is kept in the Windows Credential Manager.")).size(12.0).color(theme::FAINT));
}

fn captcha(ui: &mut Ui) {
    heading(ui, t!("Verify you're human"), t!("Discord wants a captcha before this login. Solve it in the window that opened."));
    ui.add(egui::Spinner::new().size(28.0).color(theme::FAINT));
}

#[allow(clippy::too_many_arguments)]
fn mfa_form(app: &mut App, ui: &mut Ui, has_app: bool, sms: bool, backup: bool, method: MfaMethod, phone: Option<&str>) {
    let line = match method {
        MfaMethod::App => t!("Enter the 6-digit code from your authenticator app.").to_owned(),
        MfaMethod::Sms => match phone {
            Some(phone) => t!("Enter the code we texted to {phone}.", phone = phone),
            None => t!("Sending a code to your phone…").to_owned(),
        },
        MfaMethod::Backup => t!("Enter one of your 8-digit backup codes.").to_owned(),
    };
    heading(ui, t!("Multi-Factor Authentication"), &line);
    field_label(ui, if method == MfaMethod::Backup { t!("BACKUP CODE") } else { "CODE" });
    let response = text_field(ui, &mut app.login.code, false, if method == MfaMethod::Backup { t!("8-digit code") } else { t!("6-digit code") });
    if !response.has_focus() && app.login.code.is_empty() && !app.login.working {
        response.request_focus();
    }
    let entered = response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    error_line(ui, &app.login.error);
    ui.add_space(theme::space::XL);
    let code: String = app.login.code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
    if (primary_button(ui, t!("Confirm"), app.login.working) || entered) && !code.is_empty() && !app.login.working {
        app.login.working = true;
        app.login.error = None;
        app.send(Command::MfaCode { method, code });
    }
    ui.add_space(theme::space::M);
    ui.spacing_mut().item_spacing.y = theme::space::S;
    let mut next = None;
    if has_app && method != MfaMethod::App && link(ui, t!("Use your authenticator app")) {
        next = Some(MfaMethod::App);
    }
    if sms && method != MfaMethod::Sms && link(ui, t!("Send the code by text message instead")) {
        next = Some(MfaMethod::Sms);
        app.send(Command::MfaSendSms);
    }
    if backup && method != MfaMethod::Backup && link(ui, t!("Use a backup code")) {
        next = Some(MfaMethod::Backup);
    }
    if link(ui, t!("Go back to login")) {
        app.send(Command::CancelLogin);
        app.login.step = Step::Password;
        app.login.code.clear();
        app.login.error = None;
        app.login.working = false;
    }
    if let Some(method) = next
        && let Step::Mfa { method: current, .. } = &mut app.login.step
    {
        *current = method;
        app.login.code.clear();
        app.login.error = None;
    }
}

/// A saved account to log back in to with a click.
fn account_row(ui: &mut Ui, account: &crate::accounts::Account) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(FORM_WIDTH, 48.0), Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_filled(rect, theme::radius::MEDIUM, theme::HOVER);
    }
    let user = account.user();
    let face = Rect::from_center_size(pos2(rect.left() + 8.0 + 16.0, rect.center().y), vec2(32.0, 32.0));
    egui::Image::from_uri(user.avatar_url(64)).corner_radius(16.0).show_loading_spinner(false).paint_at(ui, face);
    let x = face.right() + theme::space::M;
    crate::ui::paint_text(ui, pos2(x, rect.center().y - 8.0), user.display_name(), theme::bold(14.5), theme::BRIGHT, rect.right() - x - 8.0);
    crate::ui::paint_text(ui, pos2(x, rect.center().y + 9.0), &user.username, egui::FontId::proportional(12.5), theme::MUTED, rect.right() - x - 8.0);
    ui.add_space(4.0);
    response
}

fn qr_texture(ctx: &egui::Context, url: &str) -> Option<egui::TextureHandle> {
    let code = qrcode::QrCode::with_error_correction_level(url.as_bytes(), qrcode::EcLevel::M).ok()?;
    let width = code.width();
    let (quiet, scale) = (2, 8);
    let side = (width + 2 * quiet) * scale;
    let mut pixels = vec![Color32::WHITE; side * side];
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == qrcode::Color::Dark {
                for dy in 0..scale {
                    let row = ((y + quiet) * scale + dy) * side;
                    for dx in 0..scale {
                        pixels[row + (x + quiet) * scale + dx] = Color32::BLACK;
                    }
                }
            }
        }
    }
    let image = egui::ColorImage::new([side, side], pixels);
    Some(ctx.load_texture("login-qr", image, egui::TextureOptions::NEAREST))
}

fn qr_panel(app: &mut App, ui: &mut Ui) {
    let side = 176.0;
    ui.add_space(theme::space::XL);
    let (rect, _) = ui.allocate_exact_size(vec2(side + 16.0, side + 16.0), Sense::hover());
    ui.painter().rect_filled(rect, theme::radius::MEDIUM, Color32::WHITE);
    let inner = rect.shrink(8.0);
    match app.qr.clone() {
        QrState::Code(url) => {
            if app.qr_texture.as_ref().is_none_or(|(current, _)| *current != url) {
                app.qr_texture = qr_texture(ui.ctx(), &url).map(|t| (url.clone(), t));
            }
            if let Some((_, texture)) = &app.qr_texture {
                ui.painter().image(texture.id(), inner, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
                let mark = Rect::from_center_size(inner.center(), vec2(36.0, 36.0));
                ui.painter().rect_filled(mark.expand(4.0), 9.0, Color32::WHITE);
                logo(ui, mark, 8.0, true);
            }
            ui.add_space(theme::space::XL);
            ui.label(RichText::new(t!("Log in with QR Code")).font(theme::bold(20.0)).color(theme::BRIGHT));
            ui.add_space(theme::space::S);
            ui.label(RichText::new(t!("Scan this with the Discord mobile app to log in instantly.")).size(14.5).color(theme::MUTED));
        }
        QrState::Scanned { username, avatar_url } => {
            ui.painter().rect_filled(rect, theme::radius::MEDIUM, theme::SIDEBAR);
            let center = rect.center();
            if let Some(url) = avatar_url {
                egui::Image::from_uri(url).corner_radius(48.0).paint_at(ui, Rect::from_center_size(center - vec2(0.0, 20.0), vec2(96.0, 96.0)));
            }
            ui.painter().text(center + vec2(0.0, 50.0), Align2::CENTER_CENTER, &username, theme::bold(16.0), theme::BRIGHT);
            ui.add_space(theme::space::XL);
            ui.label(RichText::new(t!("Check your phone")).font(theme::bold(20.0)).color(theme::BRIGHT));
            ui.add_space(theme::space::S);
            ui.label(RichText::new(t!("Approve the login in the Discord app.")).size(14.5).color(theme::MUTED));
        }
        QrState::Captcha => {
            ui.painter().rect_filled(rect, theme::radius::MEDIUM, theme::SIDEBAR);
            ui.put(Rect::from_center_size(inner.center(), vec2(32.0, 32.0)), egui::Spinner::new().size(32.0).color(theme::FAINT));
            ui.add_space(theme::space::XL);
            ui.label(RichText::new(t!("Verify you're human")).font(theme::bold(20.0)).color(theme::BRIGHT));
            ui.add_space(theme::space::S);
            ui.label(RichText::new(t!("Discord wants a captcha. Solve it in the window that opened.")).size(14.5).color(theme::MUTED));
        }
        QrState::Starting => {
            ui.put(Rect::from_center_size(inner.center(), vec2(32.0, 32.0)), egui::Spinner::new().size(32.0).color(theme::FAINT));
            ui.add_space(theme::space::XL);
            ui.label(RichText::new(t!("Getting a code…")).size(14.5).color(theme::MUTED));
        }
        QrState::Failed(error) => {
            ui.painter().rect_filled(rect, theme::radius::MEDIUM, theme::SIDEBAR);
            ui.painter().text(inner.center(), Align2::CENTER_CENTER, "!", theme::bold(48.0), theme::RED);
            ui.add_space(theme::space::M);
            ui.label(RichText::new(error).size(13.0).color(theme::MUTED));
            ui.add_space(theme::space::S);
            if ui.button(t!("Try again")).clicked() {
                app.qr = QrState::Starting;
                app.send(Command::StartQr);
            }
        }
    }
}
