//! Settings > Profiles: the display name, pronouns, avatar, banner and about me of the account,
//! and its nickname in each server, with a live preview, as Discord's profile settings. Changes
//! wait in a draft until "Save Changes".

use std::sync::mpsc::{Receiver, TryRecvError, channel};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use egui::{Align2, Color32, Margin, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::app::App;
use crate::discord::model::Id;
use crate::session::{Command, ProfileChanges};
use crate::theme;

const NAME_MOST: usize = 32;
const PRONOUNS_MOST: usize = 40;
const BIO_MOST: usize = 190;
/// Bigger files are not read.
const FILE_MOST: u64 = 15 << 20;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    User,
    Server,
}

/// A picture in the draft.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Picture {
    #[default]
    Keep,
    Remove,
    /// A new picture: what goes to Discord, and the `bytes://` address of its preview.
    New { data_uri: String, preview: String },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub name: String,
    pub pronouns: String,
    pub bio: String,
    pub avatar: Picture,
    pub banner: Picture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Avatar,
    Banner,
}

impl Shape {
    /// The size it is sent at; Discord shows avatars up to 512 and banners at 5:2.
    fn size(self) -> (u32, u32) {
        match self {
            Shape::Avatar => (512, 512),
            Shape::Banner => (960, 384),
        }
    }
}

struct Picked {
    shape: Shape,
    data_uri: String,
    preview: Vec<u8>,
}

pub struct Editor {
    pub tab: Tab,
    /// What Discord has, to compare and reset to.
    base: Draft,
    pub draft: Draft,
    /// The account's profile (pronouns, about me, banner) arrived.
    loaded: bool,
    saving: bool,
    error: Option<String>,
    picking: Option<Receiver<Result<Picked, String>>>,
    guild: Option<Id>,
    nick_base: String,
    nick: String,
    /// Makes each preview's address new, so an old texture is never shown.
    serial: u32,
}

impl Editor {
    fn new(app: &App) -> Editor {
        let name = app.store.me.as_ref().and_then(|me| me.global_name.clone()).unwrap_or_default();
        let base = Draft { name, ..Draft::default() };
        Editor {
            tab: Tab::User,
            draft: base.clone(),
            base,
            loaded: false,
            saving: false,
            error: None,
            picking: None,
            guild: None,
            nick_base: String::new(),
            nick: String::new(),
            serial: 0,
        }
    }

    fn changed(&self) -> bool {
        self.draft != self.base || self.nick != self.nick_base
    }

    fn reset(&mut self, ctx: &egui::Context) {
        forget_previews(ctx, &self.draft);
        self.draft = self.base.clone();
        self.nick = self.nick_base.clone();
        self.error = None;
    }

    /// The changes to send, by route.
    fn changes(&self) -> ProfileChanges {
        let mut changes = ProfileChanges::default();
        if self.draft.name != self.base.name {
            let name = self.draft.name.trim();
            changes.account.insert("global_name".into(), if name.is_empty() { serde_json::Value::Null } else { name.into() });
        }
        match &self.draft.avatar {
            Picture::Keep => {}
            Picture::Remove => {
                changes.account.insert("avatar".into(), serde_json::Value::Null);
            }
            Picture::New { data_uri, .. } => {
                changes.account.insert("avatar".into(), data_uri.clone().into());
            }
        }
        if self.draft.pronouns != self.base.pronouns {
            changes.profile.insert("pronouns".into(), self.draft.pronouns.trim().into());
        }
        if self.draft.bio != self.base.bio {
            changes.profile.insert("bio".into(), self.draft.bio.trim_end().into());
        }
        match &self.draft.banner {
            Picture::Keep => {}
            Picture::Remove => {
                changes.profile.insert("banner".into(), serde_json::Value::Null);
            }
            Picture::New { data_uri, .. } => {
                changes.profile.insert("banner".into(), data_uri.clone().into());
            }
        }
        if let Some(guild) = self.guild
            && self.nick != self.nick_base
        {
            let nick = self.nick.trim();
            changes.nickname = Some((guild, (!nick.is_empty()).then(|| nick.to_owned())));
        }
        changes
    }
}

fn forget_previews(ctx: &egui::Context, draft: &Draft) {
    for picture in [&draft.avatar, &draft.banner] {
        if let Picture::New { preview, .. } = picture {
            ctx.forget_image(preview);
        }
    }
}

/// For `--demo-unsaved`: the profile page with a change waiting.
pub fn demo_unsaved(app: &mut App) {
    let mut editor = Editor::new(app);
    editor.loaded = true;
    editor.base.pronouns = "they/them".into();
    editor.base.bio = "Writes Rust, ships native apps, reviews your PRs.".into();
    editor.draft = editor.base.clone();
    editor.draft.bio = "Writes Rust, ships native apps, reviews your PRs. Now with profile editing.".into();
    app.profile_editor = Some(editor);
}

/// What Discord answered to "Save Changes".
pub fn saved(app: &mut App, result: Result<(), String>) {
    let Some(editor) = app.profile_editor.as_mut() else { return };
    editor.saving = false;
    match result {
        Ok(()) => {
            editor.error = None;
            // What was sent is what Discord has now; pictures are shown from Discord again.
            let mut base = editor.draft.clone();
            base.avatar = Picture::Keep;
            base.banner = Picture::Keep;
            editor.draft = base.clone();
            editor.base = base;
            editor.nick_base = editor.nick.clone();
            if let Some(me) = app.store.me.as_ref().map(|me| me.id) {
                app.profiles.remove(&me);
                app.send(Command::FetchProfile { user: me, guild: None });
            }
        }
        Err(error) => editor.error = Some(error),
    }
}

/// Drops the editor (the settings closed), and its previews.
pub fn close(app: &mut App, ctx: &egui::Context) {
    if let Some(editor) = app.profile_editor.take() {
        forget_previews(ctx, &editor.draft);
    }
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let Some(me) = app.store.me.clone() else { return };
    if app.profile_editor.is_none() {
        app.profile_editor = Some(Editor::new(app));
        if !app.demo {
            app.send(Command::FetchProfile { user: me.id, guild: None });
        }
    }
    let profile = app.profiles.get(&me.id).cloned().flatten();
    let nitro = me.premium_type.unwrap_or(0);
    let guilds: Vec<(Id, String)> = app.store.guilds.iter().map(|g| (g.id, g.name.clone())).collect();
    let mut editor = app.profile_editor.take().expect("editor");
    // The profile's own fields, once Discord sent them (the demo has none to wait for).
    if !editor.loaded && (profile.is_some() || app.demo) {
        let details = profile.as_ref().map(|p| p.user_profile.clone().unwrap_or_else(|| p.user.clone())).unwrap_or_default();
        editor.base.pronouns = details.pronouns.unwrap_or_default();
        editor.base.bio = details.bio.unwrap_or_default();
        if app.demo && editor.base.bio.is_empty() {
            editor.base.pronouns = "they/them".into();
            editor.base.bio = "Writes Rust, ships native apps, reviews your PRs.".into();
        }
        editor.draft.pronouns = editor.base.pronouns.clone();
        editor.draft.bio = editor.base.bio.clone();
        editor.loaded = true;
    }
    // A picture picked in the file dialog, ready.
    if let Some(picking) = &editor.picking {
        match picking.try_recv() {
            Ok(Ok(picked)) => {
                editor.serial += 1;
                let preview = format!("bytes://profile-draft-{}-{}.png", editor.serial, if picked.shape == Shape::Avatar { "avatar" } else { "banner" });
                ctx.include_bytes(preview.clone(), picked.preview);
                let picture = Picture::New { data_uri: picked.data_uri, preview };
                let slot = if picked.shape == Shape::Avatar { &mut editor.draft.avatar } else { &mut editor.draft.banner };
                if let Picture::New { preview, .. } = slot {
                    ctx.forget_image(preview);
                }
                *slot = picture;
                editor.picking = None;
            }
            Ok(Err(error)) => {
                editor.error = Some(error);
                editor.picking = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => editor.picking = None,
        }
    }

    tabs(ui, &mut editor.tab);
    ui.add_space(theme::space::XL);
    match editor.tab {
        Tab::User => {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = theme::space::XL;
                let form_width = (ui.available_width() - 300.0 - theme::space::XL).max(280.0);
                ui.vertical(|ui| {
                    ui.set_width(form_width);
                    let has_banner = profile.as_ref().is_some_and(|p| p.banner_url(me.id, 600).is_some());
                    user_form(ui, &mut editor, nitro, me.avatar.is_some(), has_banner);
                });
                ui.vertical(|ui| {
                    ui.set_width(300.0);
                    section_title(ui, t!("PREVIEW"));
                    preview(ui, &me, &editor.draft, profile.as_deref());
                });
            });
        }
        Tab::Server => server_form(app, ui, &mut editor, &guilds),
    }
    if let Some(error) = &editor.error {
        ui.add_space(theme::space::M);
        ui.label(RichText::new(error).size(13.5).color(theme::RED));
    }
    ui.add_space(theme::space::XL);
    if editor.changed() || editor.saving {
        save_bar(app, ui, &mut editor);
    }
    app.profile_editor = Some(editor);
}

fn tabs(ui: &mut Ui, tab: &mut Tab) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::space::XL;
        for (value, title) in [(Tab::User, t!("User Profile")), (Tab::Server, t!("Server Profiles"))] {
            let selected = *tab == value;
            let color = if selected { theme::BRIGHT } else { theme::MUTED };
            let response = ui.add(egui::Label::new(RichText::new(title).size(15.5).color(color)).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
            if selected {
                let rect = response.rect;
                ui.painter().hline(rect.x_range(), rect.bottom() + 8.0, egui::Stroke::new(2.0, theme::ACCENT));
            }
            if response.clicked() {
                *tab = value;
            }
        }
    });
    let y = ui.cursor().top() + 9.0;
    ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0, theme::SELECTED));
    ui.add_space(10.0);
}

fn section_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(theme::bold(12.0)).color(theme::MUTED));
    ui.add_space(theme::space::S);
}

fn limited(ui: &mut Ui, value: &mut String, most: usize, hint: &str, enabled: bool) {
    let response = ui.add_enabled(
        enabled,
        egui::TextEdit::singleline(value).char_limit(most).desired_width(f32::INFINITY).margin(Margin::symmetric(10, 9)).hint_text(RichText::new(hint).color(theme::FAINT)),
    );
    crate::ui::menus::text_box(&response, value);
}

fn user_form(ui: &mut Ui, editor: &mut Editor, nitro: u8, has_avatar: bool, has_banner: bool) {
    section_title(ui, t!("DISPLAY NAME"));
    let username_hint = t!("Shown instead of your username");
    limited(ui, &mut editor.draft.name, NAME_MOST, username_hint, true);
    ui.add_space(theme::space::XL);
    section_title(ui, t!("PRONOUNS"));
    limited(ui, &mut editor.draft.pronouns, PRONOUNS_MOST, if editor.loaded { t!("Add your pronouns") } else { t!("Loading your profile…") }, editor.loaded);
    ui.add_space(theme::space::XL);
    section_title(ui, t!("AVATAR"));
    picture_buttons(ui, editor, Shape::Avatar, true, nitro > 0 && nitro != 3, has_avatar);
    ui.add_space(theme::space::XL);
    section_title(ui, t!("PROFILE BANNER"));
    let banners = nitro == 2;
    picture_buttons(ui, editor, Shape::Banner, banners, banners, has_banner);
    if !banners {
        ui.add_space(theme::space::XS);
        ui.label(RichText::new(t!("Profile banners come with Discord Nitro.")).size(12.5).color(theme::FAINT));
    }
    ui.add_space(theme::space::XL);
    section_title(ui, t!("ABOUT ME"));
    let response = ui.add_enabled(
        editor.loaded,
        egui::TextEdit::multiline(&mut editor.draft.bio)
            .char_limit(BIO_MOST)
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(10, 9))
            .hint_text(RichText::new(t!("Say something about yourself")).color(theme::FAINT)),
    );
    crate::ui::menus::text_box(&response, &mut editor.draft.bio);
    ui.add_space(theme::space::XS);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let count = editor.draft.bio.chars().count();
        ui.label(RichText::new(format!("{count}/{BIO_MOST}")).size(12.0).color(if count >= BIO_MOST { theme::RED } else { theme::FAINT }));
    });
}

/// `has_one`: the account has this picture now (there is something to remove).
fn picture_buttons(ui: &mut Ui, editor: &mut Editor, shape: Shape, allowed: bool, animated: bool, has_one: bool) {
    let what = if shape == Shape::Avatar { t!("Avatar") } else { t!("Banner") };
    let current = if shape == Shape::Avatar { &editor.draft.avatar } else { &editor.draft.banner };
    let removable = match current {
        Picture::Keep => has_one,
        Picture::Remove => false,
        Picture::New { .. } => true,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::space::S;
        let change = egui::Button::new(RichText::new(t!("Change {what}", what = what)).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(0.0, 32.0));
        let busy = editor.picking.is_some();
        if ui.add_enabled(allowed && !busy, change).clicked() {
            editor.picking = Some(pick(ui.ctx().clone(), shape, animated));
        }
        if ui.add_enabled(allowed && removable && !busy, egui::Button::new(t!("Remove {what}", what = what)).frame(false).min_size(vec2(0.0, 32.0))).clicked() {
            let slot = if shape == Shape::Avatar { &mut editor.draft.avatar } else { &mut editor.draft.banner };
            if let Picture::New { preview, .. } = slot {
                ui.ctx().forget_image(preview);
            }
            *slot = Picture::Remove;
        }
        if busy {
            ui.add(egui::Spinner::new().size(16.0).color(theme::FAINT));
        }
    });
}

/// Opens the file dialog and prepares the picture on its own thread.
fn pick(ctx: egui::Context, shape: Shape, animated: bool) -> Receiver<Result<Picked, String>> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let file = rfd::FileDialog::new().add_filter(t!("Pictures"), &["png", "jpg", "jpeg", "gif", "webp"]).pick_file();
        let result = match file {
            None => Err(String::new()),
            Some(path) => read(&path).and_then(|bytes| prepare(&bytes, shape, animated)),
        };
        // Closing the dialog is not an error.
        if !matches!(&result, Err(error) if error.is_empty()) {
            let _ = tx.send(result);
        }
        ctx.request_repaint();
    });
    rx
}

fn read(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size > FILE_MOST {
        return Err(t!("That picture is over 15 MB.").into());
    }
    std::fs::read(path).map_err(|e| t!("Could not read the picture: {e}", e = e))
}

/// The picture as Discord gets it: cropped to its shape from the middle and scaled down, as
/// PNG; an animated GIF stays as it is for Nitro avatars.
fn prepare(bytes: &[u8], shape: Shape, animated: bool) -> Result<Picked, String> {
    if animated && shape == Shape::Avatar && bytes.starts_with(b"GIF8") {
        if bytes.len() > 10 << 20 {
            return Err(t!("Animated avatars can be up to 10 MB.").into());
        }
        let data_uri = format!("data:image/gif;base64,{}", STANDARD.encode(bytes));
        return Ok(Picked { shape, data_uri, preview: bytes.to_vec() });
    }
    let image = image::load_from_memory(bytes).map_err(|_| t!("That file is not a picture Chigocord can read (PNG, JPEG, GIF or WebP).").to_owned())?;
    let (width, height) = shape.size();
    let (x, y, crop_width, crop_height) = crop(image.width(), image.height(), width as f32 / height as f32);
    let cropped = image.crop_imm(x, y, crop_width, crop_height);
    let scaled = if crop_width > width { cropped.resize_exact(width, height, image::imageops::FilterType::Lanczos3) } else { cropped };
    let mut png = Vec::new();
    scaled.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).map_err(|e| t!("Could not prepare the picture: {e}", e = e))?;
    let data_uri = format!("data:image/png;base64,{}", STANDARD.encode(&png));
    Ok(Picked { shape, data_uri, preview: png })
}

/// The largest centered part of a `width`×`height` picture with the given aspect (width/height).
fn crop(width: u32, height: u32, aspect: f32) -> (u32, u32, u32, u32) {
    if width == 0 || height == 0 {
        return (0, 0, width, height);
    }
    if width as f32 / height as f32 > aspect {
        let crop_width = ((height as f32 * aspect).round() as u32).clamp(1, width);
        ((width - crop_width) / 2, 0, crop_width, height)
    } else {
        let crop_height = ((width as f32 / aspect).round() as u32).clamp(1, height);
        (0, (height - crop_height) / 2, width, crop_height)
    }
}

/// The card as others will see it.
fn preview(ui: &mut Ui, me: &crate::discord::model::User, draft: &Draft, profile: Option<&crate::discord::model::UserProfile>) {
    let width = 300.0;
    let (card, _) = ui.allocate_exact_size(vec2(width, 300.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(card, theme::radius::MEDIUM, theme::RAIL);
    let banner = Rect::from_min_size(card.min, vec2(width, 120.0));
    let corner = egui::CornerRadius { nw: theme::radius::MEDIUM, ne: theme::radius::MEDIUM, sw: 0, se: 0 };
    let accent = profile.and_then(|p| p.accent_color()).map(|c| Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)).unwrap_or(theme::ACCENT);
    painter.rect_filled(banner, corner, accent);
    match &draft.banner {
        Picture::New { preview, .. } => crate::ui::paint_cover(ui, preview, banner, corner),
        Picture::Keep => {
            if let Some(url) = profile.and_then(|p| p.banner_url(me.id, 600)) {
                crate::ui::paint_cover(ui, &url, banner, corner);
            }
        }
        Picture::Remove => {}
    }
    let face = Rect::from_center_size(pos2(card.left() + 16.0 + 40.0, banner.bottom()), vec2(80.0, 80.0));
    ui.painter().circle_filled(face.center(), 46.0, theme::RAIL);
    let avatar = match &draft.avatar {
        Picture::New { preview, .. } => preview.clone(),
        Picture::Keep => me.avatar_url(160),
        Picture::Remove => crate::discord::model::User { avatar: None, ..me.clone() }.avatar_url(160),
    };
    egui::Image::from_uri(avatar).corner_radius(40.0).show_loading_spinner(false).paint_at(ui, face);
    let x = card.left() + 16.0;
    let mut y = face.bottom() + 12.0;
    let name = if draft.name.trim().is_empty() { me.username.as_str() } else { draft.name.trim() };
    let text_width = width - 32.0;
    crate::ui::paint_text(ui, pos2(x, y + 11.0), name, theme::bold(20.0), theme::BRIGHT, text_width);
    y += 26.0;
    let mut second = me.username.clone();
    if !draft.pronouns.trim().is_empty() {
        second = format!("{second} • {}", draft.pronouns.trim());
    }
    crate::ui::paint_text(ui, pos2(x, y + 8.0), &second, egui::FontId::proportional(13.5), theme::TEXT, text_width);
    y += 26.0;
    if !draft.bio.trim().is_empty() {
        ui.painter().hline((x)..=(card.right() - 16.0), y, egui::Stroke::new(1.0, theme::SELECTED));
        y += 10.0;
        ui.painter().text(pos2(x, y), Align2::LEFT_TOP, t!("ABOUT ME"), theme::bold(11.5), theme::MUTED);
        y += 18.0;
        let galley = ui.painter().layout(draft.bio.trim().to_owned(), egui::FontId::proportional(13.5), theme::TEXT, text_width);
        let room = card.bottom() - 12.0 - y;
        if galley.size().y <= room {
            ui.painter().galley(pos2(x, y), galley, theme::TEXT);
        } else {
            let clip = Rect::from_min_size(pos2(x, y), vec2(text_width, room.max(0.0)));
            ui.painter().with_clip_rect(clip).galley(pos2(x, y), galley, theme::TEXT);
        }
    }
}

fn server_form(app: &mut App, ui: &mut Ui, editor: &mut Editor, guilds: &[(Id, String)]) {
    ui.label(RichText::new(t!("A nickname for yourself in one server, instead of your display name.")).size(13.5).color(theme::MUTED));
    ui.add_space(theme::space::L);
    section_title(ui, t!("CHOOSE A SERVER"));
    let current = editor.guild.and_then(|id| guilds.iter().find(|(g, _)| *g == id)).map(|(_, name)| name.clone()).unwrap_or_else(|| t!("Pick a server").into());
    let mut picked = None;
    egui::ComboBox::from_id_salt("profile-server").width(360.0).selected_text(current).show_ui(ui, |ui| {
        crate::ui::menus::look(ui);
        for (id, name) in guilds {
            if ui.selectable_label(editor.guild == Some(*id), name).clicked() {
                picked = Some(*id);
            }
        }
    });
    if let Some(guild) = picked
        && editor.guild != Some(guild)
    {
        editor.guild = Some(guild);
        let me = app.store.me.as_ref().map(|me| me.id);
        let nick = me.and_then(|me| app.store.member(guild, me)).and_then(|member| member.nick.clone()).unwrap_or_default();
        editor.nick_base = nick.clone();
        editor.nick = nick;
    }
    if editor.guild.is_some() {
        ui.add_space(theme::space::XL);
        section_title(ui, t!("SERVER NICKNAME"));
        ui.scope(|ui| {
            ui.set_max_width(360.0);
            limited(ui, &mut editor.nick, NAME_MOST, t!("No nickname: your display name shows"), true);
        });
    }
}

fn save_bar(app: &mut App, ui: &mut Ui, editor: &mut Editor) {
    egui::Frame::new()
        .fill(theme::MENU)
        .stroke(egui::Stroke::new(1.0, theme::MENU_BORDER))
        .corner_radius(theme::radius::MEDIUM)
        .inner_margin(Margin::symmetric(theme::space::L as i8, theme::space::S as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.label(RichText::new(t!("Careful — you have unsaved changes!")).size(14.5).color(theme::BRIGHT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if editor.saving { t!("Saving…") } else { t!("Save Changes") };
                    let save = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(theme::GREEN).min_size(vec2(120.0, 32.0));
                    if ui.add_enabled(!editor.saving && editor.picking.is_none(), save).clicked() {
                        editor.saving = true;
                        editor.error = None;
                        if app.demo {
                            // Nothing to send in the demo: it reads as saved.
                            editor.saving = false;
                            editor.base = editor.draft.clone();
                            editor.nick_base = editor.nick.clone();
                        } else {
                            app.send(Command::SaveProfile(Box::new(editor.changes())));
                        }
                    }
                    if ui.add_enabled(!editor.saving, egui::Button::new(t!("Reset")).frame(false).min_size(vec2(64.0, 32.0))).clicked() {
                        editor.reset(ui.ctx());
                    }
                });
            });
        });
}

#[cfg(test)]
mod tests {
    use crate::ui::profile_edit::*;

    #[test]
    fn crops_from_the_middle_to_the_shape() {
        // A wide photo loses its sides for an avatar, a tall one its top and bottom for a banner.
        assert_eq!(crop(1000, 500, 1.0), (250, 0, 500, 500));
        assert_eq!(crop(500, 1000, 2.5), (0, 400, 500, 200));
        assert_eq!(crop(600, 240, 2.5), (0, 0, 600, 240));
        assert_eq!(crop(0, 10, 1.0), (0, 0, 0, 10));
    }

    #[test]
    fn prepares_a_square_png_avatar() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(1200, 800).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let picked = prepare(&png, Shape::Avatar, false).unwrap();
        assert!(picked.data_uri.starts_with("data:image/png;base64,"));
        let out = image::load_from_memory(&picked.preview).unwrap();
        assert_eq!((out.width(), out.height()), (512, 512));
        // Not a picture: a plain message, no panic.
        assert!(prepare(b"not a picture", Shape::Banner, false).is_err());
    }

    #[test]
    fn sends_only_what_changed() {
        let base = Draft { name: "Ana".into(), pronouns: "she/her".into(), bio: "hi".into(), ..Draft::default() };
        let mut editor = Editor {
            tab: Tab::User,
            draft: base.clone(),
            base,
            loaded: true,
            saving: false,
            error: None,
            picking: None,
            guild: None,
            nick_base: String::new(),
            nick: String::new(),
            serial: 0,
        };
        assert!(!editor.changed());
        editor.draft.bio = "hello".into();
        editor.draft.avatar = Picture::Remove;
        let changes = editor.changes();
        assert_eq!(changes.profile.get("bio").and_then(|v| v.as_str()), Some("hello"));
        assert!(changes.profile.get("pronouns").is_none());
        assert_eq!(changes.account.get("avatar"), Some(&serde_json::Value::Null));
        assert!(changes.account.get("global_name").is_none());
        assert!(changes.nickname.is_none());
    }
}
