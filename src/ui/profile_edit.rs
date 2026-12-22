//! Settings > Profiles: everything Discord lets an account change about how it looks, with a live
//! preview. The user profile (status, name and its style, pronouns, avatar and decoration, banner,
//! nameplate, profile effect, colors, about me) and one for each server. Changes wait in a draft
//! until "Save Changes".

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use egui::{Align2, Color32, Margin, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use serde_json::{Map, Value, json};

use crate::app::App;
use crate::discord::model::{Collectible, CustomStatus, Emoji, Id, NameStyle, User, UserProfile, collectible_kind};
use crate::session::{Command, ProfileChanges};
use crate::state::OwnStatus;
use crate::theme;
use crate::ui::switcher;

const NAME_MOST: usize = 32;
const PRONOUNS_MOST: usize = 40;
const BIO_MOST: usize = 190;
const STATUS_MOST: usize = 128;
/// Bigger files are not read.
const FILE_MOST: u64 = 15 << 20;
const PREVIEW_WIDTH: f32 = 300.0;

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

/// What can be changed in the user profile or in a server's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    /// The display name, or the nickname in a server.
    pub name: String,
    pub style: Option<NameStyle>,
    pub pronouns: String,
    pub bio: String,
    pub avatar: Picture,
    pub banner: Picture,
    pub decoration: Option<Id>,
    pub nameplate: Option<Id>,
    pub effect: Option<Id>,
    /// The banner's color when it has no picture; a server profile has none of its own.
    pub accent: Option<u32>,
    /// The profile's two colors.
    pub theme: Option<[u32; 2]>,
}

/// One profile: what Discord has, to compare and reset to, and the draft.
#[derive(Clone, Debug, Default)]
struct Side {
    base: Draft,
    draft: Draft,
    /// The profile as Discord sent it; its pictures show until they are changed.
    profile: Option<Arc<UserProfile>>,
}

impl Side {
    fn changed(&self) -> bool {
        self.draft != self.base
    }

    fn picture(&mut self, shape: Shape) -> &mut Picture {
        if shape == Shape::Avatar { &mut self.draft.avatar } else { &mut self.draft.banner }
    }

    /// What Discord says now; a draft being written stays.
    fn load(&mut self, base: Draft, profile: Option<Arc<UserProfile>>) {
        if !self.changed() {
            self.draft = base.clone();
        }
        self.base = base;
        self.profile = profile;
    }

    /// What was sent is what Discord has now; pictures are shown from Discord again.
    fn saved(&mut self, ctx_images: &mut Vec<String>) {
        ctx_images.extend(previews(&self.draft));
        self.draft.avatar = Picture::Keep;
        self.draft.banner = Picture::Keep;
        self.base = self.draft.clone();
    }

    /// The changes as Discord's two routes take them: the person (name, avatar, what they wear)
    /// and the profile (pronouns, about me, banner, colors, effect).
    fn changes(&self, server: bool) -> (Map<String, Value>, Map<String, Value>) {
        let (base, draft) = (&self.base, &self.draft);
        let (mut person, mut profile) = (Map::new(), Map::new());
        let text = |value: &str| if value.is_empty() { Value::Null } else { value.into() };
        let id = |id: Option<Id>| id.map_or(Value::Null, |id| id.to_string().into());
        if draft.name != base.name {
            person.insert(if server { "nick" } else { "global_name" }.into(), text(draft.name.trim()));
        }
        if draft.style != base.style {
            let style = draft.style.as_ref();
            person.insert("display_name_font_id".into(), json!(style.map(|s| s.font_id)));
            person.insert("display_name_effect_id".into(), json!(style.map(|s| s.effect_id)));
            person.insert("display_name_colors".into(), json!(style.map(|s| s.colors.clone())));
        }
        if draft.decoration != base.decoration {
            person.insert("avatar_decoration_sku_id".into(), id(draft.decoration));
        }
        if draft.nameplate != base.nameplate {
            if server {
                let nameplate = draft.nameplate.map(|sku| json!({ "sku_id": sku.to_string() }));
                person.insert("collectibles".into(), json!({ "nameplate": nameplate }));
            } else {
                person.insert("nameplate_sku_id".into(), id(draft.nameplate));
            }
        }
        for (picture, map, name) in [(&draft.avatar, &mut person, "avatar"), (&draft.banner, &mut profile, "banner")] {
            match picture {
                Picture::Keep => {}
                Picture::Remove => {
                    map.insert(name.into(), Value::Null);
                }
                Picture::New { data_uri, .. } => {
                    map.insert(name.into(), data_uri.clone().into());
                }
            }
        }
        // Empty in a server means "as in the user profile"; in the user profile, just empty.
        let words = |value: &str| if server { text(value) } else { value.into() };
        if draft.pronouns != base.pronouns {
            profile.insert("pronouns".into(), words(draft.pronouns.trim()));
        }
        if draft.bio != base.bio {
            profile.insert("bio".into(), words(draft.bio.trim_end()));
        }
        if draft.accent != base.accent && !server {
            profile.insert("accent_color".into(), json!(draft.accent));
        }
        if draft.theme != base.theme {
            profile.insert("theme_colors".into(), json!(draft.theme));
        }
        if draft.effect != base.effect {
            profile.insert("profile_effect_id".into(), id(draft.effect));
        }
        (person, profile)
    }
}

/// When a custom status goes away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Expiry {
    /// As it is now.
    #[default]
    Keep,
    Never,
    Minutes(i64),
    Today,
}

impl Expiry {
    const ALL: [Expiry; 5] = [Expiry::Never, Expiry::Minutes(30), Expiry::Minutes(60), Expiry::Minutes(240), Expiry::Today];

    fn label(self) -> &'static str {
        match self {
            Expiry::Keep => t!("As it is now"),
            Expiry::Never => t!("Don't clear"),
            Expiry::Minutes(30) => t!("30 minutes"),
            Expiry::Minutes(60) => t!("1 hour"),
            Expiry::Minutes(_) => t!("4 hours"),
            Expiry::Today => t!("Today"),
        }
    }

    fn at(self, now: chrono::DateTime<chrono::Local>, kept: Option<String>) -> Option<String> {
        let at = match self {
            Expiry::Keep => return kept,
            Expiry::Never => return None,
            Expiry::Minutes(minutes) => now + chrono::Duration::minutes(minutes),
            Expiry::Today => now.date_naive().succ_opt()?.and_hms_opt(0, 0, 0)?.and_local_timezone(chrono::Local).earliest()?,
        };
        Some(at.to_utc().to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
struct StatusDraft {
    status: String,
    text: String,
    emoji: Option<Emoji>,
    expiry: Expiry,
}

impl StatusDraft {
    fn from_own(own: &OwnStatus) -> StatusDraft {
        let custom = own.custom().cloned().unwrap_or_default();
        StatusDraft {
            status: if own.status.is_empty() { "online".into() } else { own.status.clone() },
            text: custom.text.unwrap_or_default(),
            emoji: custom.emoji_name.map(|name| Emoji { id: custom.emoji_id, name: Some(name), animated: false }),
            expiry: Expiry::Keep,
        }
    }

    fn own(&self, before: &OwnStatus) -> OwnStatus {
        let text = self.text.trim();
        let custom = (!text.is_empty() || self.emoji.is_some()).then(|| CustomStatus {
            text: (!text.is_empty()).then(|| text.to_owned()),
            emoji_id: self.emoji.as_ref().and_then(|e| e.id),
            emoji_name: self.emoji.as_ref().and_then(|e| e.name.clone()),
            expires_at: self.expiry.at(chrono::Local::now(), before.custom().and_then(|c| c.expires_at.clone())),
        });
        OwnStatus { status: self.status.clone(), custom }
    }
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

#[derive(Default)]
pub struct Editor {
    /// The account whose profile it is.
    owner: Option<Id>,
    pub tab: Tab,
    user: Side,
    server: Side,
    guild: Option<Id>,
    status_base: StatusDraft,
    status: StatusDraft,
    emoji_search: String,
    /// The decorations, nameplates and effects the account owns, once Discord sent them.
    owned: Option<Vec<Collectible>>,
    saving: bool,
    error: Option<String>,
    /// A picture being chosen, and the profile it is for.
    picking: Option<(Tab, Receiver<Result<Picked, String>>)>,
    /// Makes each preview's address new, so an old texture is never shown.
    serial: u32,
    /// Previews no longer shown, to be dropped where there is a context.
    forget: Vec<String>,
}

impl Editor {
    fn new(app: &App) -> Editor {
        let base = app.store.me.as_ref().map(|me| user_draft(me, None)).unwrap_or_default();
        let status = StatusDraft::from_own(&app.store.own);
        Editor {
            owner: app.store.me_id(),
            user: Side { draft: base.clone(), base, profile: None },
            status_base: status.clone(),
            status,
            ..Editor::default()
        }
    }

    fn side(&mut self, tab: Tab) -> &mut Side {
        if tab == Tab::User { &mut self.user } else { &mut self.server }
    }

    fn changed(&self) -> bool {
        self.user.changed() || self.server.changed() || self.status != self.status_base
    }

    fn reset(&mut self) {
        for side in [&mut self.user, &mut self.server] {
            self.forget.extend(previews(&side.draft));
            side.draft = side.base.clone();
        }
        self.status = self.status_base.clone();
        self.error = None;
    }

    /// The changes to send, by route.
    fn changes(&self) -> ProfileChanges {
        let (account, profile) = self.user.changes(false);
        let (member, member_profile) = self.server.changes(true);
        ProfileChanges { account, profile, guild: self.guild, member, member_profile }
    }
}

fn previews(draft: &Draft) -> Vec<String> {
    [&draft.avatar, &draft.banner]
        .into_iter()
        .filter_map(|picture| if let Picture::New { preview, .. } = picture { Some(preview.clone()) } else { None })
        .collect()
}

fn two(colors: Option<&Vec<u32>>) -> Option<[u32; 2]> {
    colors.and_then(|c| <[u32; 2]>::try_from(c.as_slice()).ok())
}

/// The user profile as Discord has it.
fn user_draft(me: &User, profile: Option<&UserProfile>) -> Draft {
    let details = profile.map(|p| p.user_profile.as_ref().unwrap_or(&p.user));
    Draft {
        name: me.global_name.clone().unwrap_or_default(),
        style: me.display_name_styles.as_deref().cloned(),
        pronouns: details.and_then(|d| d.pronouns.clone()).unwrap_or_default(),
        bio: details.and_then(|d| d.bio.clone()).unwrap_or_default(),
        decoration: me.avatar_decoration_data.as_ref().and_then(|d| d.sku_id),
        nameplate: me.collectibles.as_ref().and_then(|c| c.nameplate.as_ref()).and_then(|n| n.sku_id),
        effect: details.and_then(|d| d.profile_effect.as_ref()).map(|e| e.id),
        accent: details.and_then(|d| d.accent_color).or(profile.and_then(|p| p.user.accent_color)),
        theme: two(details.and_then(|d| d.theme_colors.as_ref())),
        ..Draft::default()
    }
}

/// The profile in a server as Discord has it: only what is different there.
fn server_draft(profile: &UserProfile) -> Draft {
    let details = profile.guild_member_profile.as_ref();
    let member = profile.guild_member.as_ref();
    Draft {
        name: member.and_then(|m| m.nick.clone()).unwrap_or_default(),
        style: member.and_then(|m| m.display_name_styles.clone()),
        pronouns: details.and_then(|d| d.pronouns.clone()).unwrap_or_default(),
        bio: details.and_then(|d| d.bio.clone()).unwrap_or_default(),
        decoration: member.and_then(|m| m.avatar_decoration_data.as_ref()).and_then(|d| d.sku_id),
        nameplate: member.and_then(|m| m.collectibles.as_ref()).and_then(|c| c.nameplate.as_ref()).and_then(|n| n.sku_id),
        effect: details.and_then(|d| d.profile_effect.as_ref()).map(|e| e.id),
        theme: two(details.and_then(|d| d.theme_colors.as_ref())),
        ..Draft::default()
    }
}

/// For `--demo-unsaved`: the profile page with a change waiting.
pub fn demo_unsaved(app: &mut App) {
    let mut editor = Editor::new(app);
    demo_profile(&mut editor);
    editor.user.draft.bio.push_str(" Now with profile editing.");
    editor.user.draft.theme = Some([0x5b3a8c, 0x1f6f78]);
    editor.user.draft.style = Some(NameStyle { font_id: 11, effect_id: 2, colors: vec![0xff9ad5, 0x8ad7ff] });
    app.profile_editor = Some(editor);
}

/// The demo has no Discord to wait for.
fn demo_profile(editor: &mut Editor) {
    let base = Draft { pronouns: "they/them".into(), bio: "Writes Rust, ships native apps, reviews your PRs.".into(), ..editor.user.base.clone() };
    editor.user.load(base, Some(Arc::default()));
    editor.owned = Some(Vec::new());
}

/// The account's profile arrived: the user one, or (`guild`) the one in a server.
pub fn loaded(app: &mut App, guild: Option<Id>, result: &Result<Arc<UserProfile>, String>) {
    let Some(me) = app.store.me.clone() else { return };
    let Some(editor) = app.profile_editor.as_mut().filter(|editor| editor.owner == Some(me.id)) else { return };
    match (result, guild) {
        (Err(error), _) => editor.error = Some(error.clone()),
        (Ok(profile), None) => editor.user.load(user_draft(&me, Some(profile)), Some(profile.clone())),
        (Ok(profile), Some(guild)) if editor.guild == Some(guild) => editor.server.load(server_draft(profile), Some(profile.clone())),
        _ => {}
    }
}

/// The decorations, nameplates and effects the account owns arrived.
pub fn owned(app: &mut App, result: Result<Vec<Collectible>, String>) {
    if let Some(editor) = app.profile_editor.as_mut() {
        editor.owned = Some(result.unwrap_or_else(|error| {
            crate::cache::debug_log(&format!("collectibles: {error}"));
            Vec::new()
        }));
    }
}

/// What Discord answered to "Save Changes".
pub fn saved(app: &mut App, result: Result<(), String>) {
    let Some(editor) = app.profile_editor.as_mut() else { return };
    editor.saving = false;
    match result {
        Ok(()) => {
            editor.error = None;
            editor.user.saved(&mut editor.forget);
            editor.server.saved(&mut editor.forget);
            let guild = editor.guild;
            if let Some(me) = app.store.me.as_ref().map(|me| me.id) {
                app.profiles.remove(&me);
                app.send(Command::FetchProfile { user: me, guild: None });
                if guild.is_some() {
                    app.send(Command::FetchProfile { user: me, guild });
                }
            }
        }
        Err(error) => editor.error = Some(error),
    }
}

/// Drops the editor (the settings closed), and its previews.
pub fn close(app: &mut App, ctx: &egui::Context) {
    if let Some(editor) = app.profile_editor.take() {
        for uri in [previews(&editor.user.draft), previews(&editor.server.draft), editor.forget].concat() {
            ctx.forget_image(&uri);
        }
    }
}

pub fn page(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let Some(me) = app.store.me.clone() else { return };
    if app.profile_editor.as_ref().is_some_and(|editor| editor.owner != Some(me.id)) {
        close(app, &ctx);
    }
    if app.profile_editor.is_none() {
        let mut editor = Editor::new(app);
        if app.demo {
            demo_profile(&mut editor);
        } else {
            app.send(Command::FetchProfile { user: me.id, guild: None });
            app.send(Command::FetchCollectibles);
        }
        app.profile_editor = Some(editor);
    }
    let mut editor = app.profile_editor.take().expect("editor");
    for uri in editor.forget.drain(..) {
        ctx.forget_image(&uri);
    }
    // The status changed in the account menu or another client.
    let own = StatusDraft::from_own(&app.store.own);
    if own != editor.status_base {
        if editor.status == editor.status_base {
            editor.status = own.clone();
        }
        editor.status_base = own;
    }
    take_picked(&mut editor, &ctx);
    tabs(ui, &mut editor.tab);
    ui.add_space(theme::space::XL);
    if editor.tab == Tab::Server {
        choose_server(app, ui, &mut editor);
    }
    if editor.tab == Tab::User || editor.guild.is_some() {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = theme::space::XL;
            let form_width = (ui.available_width() - PREVIEW_WIDTH - theme::space::XL).max(280.0);
            ui.vertical(|ui| {
                ui.set_width(form_width);
                if editor.tab == Tab::User {
                    status_form(app, ui, &mut editor);
                }
                form(ui, &mut editor, &me);
            });
            ui.vertical(|ui| {
                ui.set_width(PREVIEW_WIDTH);
                section_title(ui, t!("PREVIEW"));
                preview(ui, &me, &editor);
            });
        });
    }
    if editor.changed() || editor.saving || editor.error.is_some() {
        // Room for the bar that floats over the end of the page.
        ui.add_space(96.0);
        save_bar(app, ui, &mut editor);
    }
    app.profile_editor = Some(editor);
}

/// A picture picked in the file dialog, ready.
fn take_picked(editor: &mut Editor, ctx: &egui::Context) {
    let Some((tab, picking)) = &editor.picking else { return };
    let tab = *tab;
    let result = match picking.try_recv() {
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => None,
        Ok(result) => Some(result),
    };
    editor.picking = None;
    match result {
        Some(Ok(picked)) => {
            editor.serial += 1;
            let preview = format!("bytes://profile-draft-{}.png", editor.serial);
            ctx.include_bytes(preview.clone(), picked.preview);
            let before = std::mem::replace(editor.side(tab).picture(picked.shape), Picture::New { data_uri: picked.data_uri, preview });
            if let Picture::New { preview, .. } = before {
                editor.forget.push(preview);
            }
        }
        Some(Err(error)) => editor.error = Some(error),
        None => {}
    }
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

fn status_form(app: &App, ui: &mut Ui, editor: &mut Editor) {
    section_title(ui, t!("STATUS"));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for status in switcher::STATUSES {
            let selected = editor.status.status == status;
            let button = egui::Button::new(RichText::new(switcher::status_name(status)).size(13.5).color(if selected { Color32::WHITE } else { theme::TEXT }))
                .fill(if selected { theme::ACCENT } else { theme::SELECTED })
                .min_size(vec2(0.0, 30.0));
            if ui.add(button).clicked() {
                editor.status.status = status.into();
            }
        }
    });
    ui.add_space(theme::space::XL);
    section_title(ui, t!("CUSTOM STATUS"));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::space::S;
        let (rect, response) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
        let response = response.on_hover_text(t!("Choose an emoji")).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, theme::radius::SMALL, if response.hovered() { theme::HOVER } else { theme::SELECTED });
        match &editor.status.emoji {
            Some(emoji) => match crate::media::emoji(emoji) {
                Some(url) => egui::Image::from_uri(url).show_loading_spinner(false).paint_at(ui, rect.shrink(7.0)),
                None => {
                    let text = emoji.name.as_deref().unwrap_or_default();
                    ui.painter().text(rect.center(), Align2::CENTER_CENTER, text, egui::FontId::proportional(18.0), theme::BRIGHT);
                }
            },
            None => crate::ui::reactions::smiley(ui, rect.center(), 9.0, theme::MUTED),
        }
        egui::Popup::menu(&response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_min_size(vec2(360.0, 320.0));
            ui.set_max_size(vec2(360.0, 320.0));
            ui.add(egui::TextEdit::singleline(&mut editor.emoji_search).desired_width(f32::INFINITY).hint_text(RichText::new(t!("Search")).color(theme::FAINT)));
            ui.add_space(theme::space::S);
            let search = editor.emoji_search.trim().to_lowercase();
            if let Some(emoji) = crate::ui::reactions::emoji_grid(ui, &app.store, None, &search, "custom-status") {
                editor.status.emoji = Some(emoji);
                ui.close();
            }
        });
        let clear = !editor.status.text.is_empty() || editor.status.emoji.is_some();
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width() - if clear { 64.0 } else { 0.0 });
            limited(ui, &mut editor.status.text, STATUS_MOST, t!("What's happening?"), true);
        });
        if clear && ui.add(egui::Button::new(t!("Clear")).frame(false)).clicked() {
            editor.status.text.clear();
            editor.status.emoji = None;
        }
    });
    if !editor.status.text.trim().is_empty() || editor.status.emoji.is_some() {
        ui.add_space(theme::space::S);
        ui.horizontal(|ui| {
            ui.label(RichText::new(t!("Clear after")).size(13.5).color(theme::MUTED));
            egui::ComboBox::from_id_salt("status-expiry").width(160.0).selected_text(editor.status.expiry.label()).show_ui(ui, |ui| {
                crate::ui::menus::look(ui);
                for expiry in Expiry::ALL {
                    ui.selectable_value(&mut editor.status.expiry, expiry, expiry.label());
                }
            });
        });
    }
    ui.add_space(theme::space::XL);
}

fn nitro_note(ui: &mut Ui, allowed: bool, text: &str) {
    if !allowed {
        ui.add_space(theme::space::XS);
        ui.label(RichText::new(text).size(12.5).color(theme::FAINT));
    }
}

/// The fields of the user profile or of a server's, the same ones but for the banner color.
fn form(ui: &mut Ui, editor: &mut Editor, me: &User) {
    let server = editor.tab == Tab::Server;
    let tab = editor.tab;
    let nitro = me.premium_type == Some(2);
    let any_nitro = me.premium_type.is_some_and(|tier| tier > 0);
    // In a server everything but the name and pronouns comes with Nitro.
    let own_avatar = !server || nitro;
    let guild = editor.guild;
    let side = if server { &mut editor.server } else { &mut editor.user };
    let loaded = side.profile.is_some();
    let has_avatar = if server { side.profile.as_ref().is_some_and(|p| p.guild_member.as_ref().is_some_and(|m| m.avatar.is_some())) } else { me.avatar.is_some() };
    let has_banner = side.profile.as_ref().is_some_and(|p| p.own_banner_url(me.id, guild.filter(|_| server), 600).is_some());

    section_title(ui, if server { t!("SERVER NICKNAME") } else { t!("DISPLAY NAME") });
    let hint = if server { t!("No nickname: your display name shows") } else { t!("Shown instead of your username") };
    limited(ui, &mut side.draft.name, NAME_MOST, hint, !server || loaded);
    ui.add_space(theme::space::XL);

    section_title(ui, t!("NAME STYLE"));
    style_form(ui, &mut side.draft.style, nitro && loaded);
    nitro_note(ui, nitro, t!("Name styles come with Discord Nitro."));
    ui.add_space(theme::space::XL);

    section_title(ui, t!("PRONOUNS"));
    limited(ui, &mut side.draft.pronouns, PRONOUNS_MOST, if loaded { t!("Add your pronouns") } else { t!("Loading your profile…") }, loaded);
    ui.add_space(theme::space::XL);

    section_title(ui, t!("AVATAR"));
    picture_buttons(ui, editor, tab, Shape::Avatar, own_avatar && loaded, any_nitro, has_avatar);
    nitro_note(ui, own_avatar, t!("An avatar for each server comes with Discord Nitro."));
    ui.add_space(theme::space::XL);

    section_title(ui, t!("PROFILE BANNER"));
    picture_buttons(ui, editor, tab, Shape::Banner, nitro && loaded, nitro, has_banner);
    nitro_note(ui, nitro, t!("Profile banners come with Discord Nitro."));
    ui.add_space(theme::space::XL);

    let side = if server { &mut editor.server } else { &mut editor.user };
    if !server {
        section_title(ui, t!("BANNER COLOR"));
        ui.horizontal(|ui| {
            let mut color = side.draft.accent.unwrap_or(0x5865f2);
            if color_button(ui, &mut color, loaded) {
                side.draft.accent = Some(color);
            }
            if side.draft.accent.is_some() && ui.add(egui::Button::new(t!("Use the default")).frame(false)).clicked() {
                side.draft.accent = None;
            }
        });
        ui.label(RichText::new(t!("It shows when there is no banner picture.")).size(12.5).color(theme::FAINT));
        ui.add_space(theme::space::XL);
    }

    section_title(ui, t!("PROFILE THEME"));
    ui.horizontal(|ui| {
        let mut colors = side.draft.theme.unwrap_or([0x111214, 0x111214]);
        let mut changed = false;
        for (color, label) in colors.iter_mut().zip([t!("Primary"), t!("Accent")]) {
            changed |= color_button(ui, color, nitro && loaded);
            ui.label(RichText::new(label).size(13.5).color(theme::MUTED));
            ui.add_space(theme::space::S);
        }
        if changed {
            side.draft.theme = Some(colors);
        }
        if side.draft.theme.is_some() && ui.add(egui::Button::new(t!("Use the default")).frame(false)).clicked() {
            side.draft.theme = None;
        }
    });
    nitro_note(ui, nitro, t!("Profile colors come with Discord Nitro."));
    ui.add_space(theme::space::XL);

    let owned = editor.owned.as_deref();
    section_title(ui, t!("AVATAR DECORATION"));
    collectibles(ui, owned, collectible_kind::DECORATION, &mut side.draft.decoration, own_avatar);
    ui.add_space(theme::space::XL);
    section_title(ui, t!("NAMEPLATE"));
    collectibles(ui, owned, collectible_kind::NAMEPLATE, &mut side.draft.nameplate, own_avatar);
    ui.add_space(theme::space::XL);
    section_title(ui, t!("PROFILE EFFECT"));
    collectibles(ui, owned, collectible_kind::EFFECT, &mut side.draft.effect, own_avatar);
    ui.add_space(theme::space::XL);

    section_title(ui, t!("ABOUT ME"));
    let response = ui.add_enabled(
        loaded && own_avatar,
        egui::TextEdit::multiline(&mut side.draft.bio)
            .char_limit(BIO_MOST)
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(10, 9))
            .hint_text(RichText::new(t!("Say something about yourself")).color(theme::FAINT)),
    );
    crate::ui::menus::text_box(&response, &mut side.draft.bio);
    nitro_note(ui, own_avatar, t!("An about me for each server comes with Discord Nitro."));
    ui.add_space(theme::space::XS);
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let count = side.draft.bio.chars().count();
        ui.label(RichText::new(format!("{count}/{BIO_MOST}")).size(12.0).color(if count >= BIO_MOST { theme::RED } else { theme::FAINT }));
    });
}

/// A color as a swatch that opens a picker; whether it was changed.
fn color_button(ui: &mut Ui, color: &mut u32, enabled: bool) -> bool {
    let mut rgb = [(*color >> 16) as u8, (*color >> 8) as u8, *color as u8];
    let changed = ui.add_enabled_ui(enabled, |ui| {
        ui.spacing_mut().interact_size = vec2(48.0, 30.0);
        ui.color_edit_button_srgb(&mut rgb).changed()
    });
    if changed.inner {
        *color = u32::from(rgb[0]) << 16 | u32::from(rgb[1]) << 8 | u32::from(rgb[2]);
    }
    changed.inner
}

/// Discord's fonts for names, by its number and name.
const FONTS: [(u32, &str); 11] = [
    (11, "gg sans"),
    (3, "Sakura"),
    (4, "Jellybean"),
    (6, "Modern"),
    (7, "Medieval"),
    (8, "8Bit"),
    (10, "Vampyre"),
    (12, "Tempo"),
    (13, "Monkey Bars"),
    (14, "Mainframe"),
    (16, "Journal"),
];

const EFFECTS: [u32; 7] = [1, 2, 3, 4, 5, 7, 8];

fn effect_name(effect: u32) -> &'static str {
    match effect {
        2 | 6 => t!("Gradient"),
        3 => t!("Neon"),
        4 => t!("Toon"),
        5 => t!("Pop"),
        7 => t!("Prism"),
        8 => t!("Gummy"),
        _ => t!("Solid"),
    }
}

/// How many colors an effect takes; Discord accepts two at most.
fn effect_colors(effect: u32) -> usize {
    if matches!(effect, 2 | 6 | 7 | 8) { 2 } else { 1 }
}

fn style_form(ui: &mut Ui, style: &mut Option<NameStyle>, enabled: bool) {
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(theme::space::S, theme::space::S);
            let mut draft = style.clone().unwrap_or(NameStyle { font_id: 11, effect_id: 1, colors: vec![0xffffff] });
            let font = FONTS.iter().find(|(id, _)| *id == draft.font_id).map_or("—", |(_, name)| name);
            egui::ComboBox::from_id_salt("name-font").width(130.0).selected_text(font).show_ui(ui, |ui| {
                crate::ui::menus::look(ui);
                for (id, name) in FONTS {
                    ui.selectable_value(&mut draft.font_id, id, name);
                }
            });
            egui::ComboBox::from_id_salt("name-effect").width(110.0).selected_text(effect_name(draft.effect_id)).show_ui(ui, |ui| {
                crate::ui::menus::look(ui);
                for effect in EFFECTS {
                    ui.selectable_value(&mut draft.effect_id, effect, effect_name(effect));
                }
            });
            if Some(&draft) != style.as_ref() {
                // Another effect may take more or fewer colors.
                draft.colors.resize(effect_colors(draft.effect_id), 0x5865f2);
            }
            for color in &mut draft.colors {
                color_button(ui, color, enabled);
            }
            let plain = NameStyle { font_id: 11, effect_id: 1, colors: vec![0xffffff] };
            if style.is_some() || draft != plain {
                *style = Some(draft);
            }
            if style.is_some() && ui.add(egui::Button::new(t!("Use the default")).frame(false)).clicked() {
                *style = None;
            }
        });
    });
    if style.as_ref().is_some_and(|s| s.font_id != 11) {
        ui.label(RichText::new(t!("The font shows in Discord's own apps; Chigocord shows the colors.")).size(12.5).color(theme::FAINT));
    }
}

/// The ones of a kind the account owns, to wear one or none.
fn collectibles(ui: &mut Ui, owned: Option<&[Collectible]>, kind: u32, chosen: &mut Option<Id>, enabled: bool) {
    let Some(owned) = owned else {
        ui.add(egui::Spinner::new().size(16.0).color(theme::FAINT));
        return;
    };
    let mine: Vec<&Collectible> = owned.iter().filter(|c| c.kind == kind).collect();
    if mine.is_empty() && chosen.is_none() {
        ui.label(RichText::new(t!("You don't have any yet: Discord sells them in its Shop.")).size(13.0).color(theme::MUTED));
        return;
    }
    let size = if kind == collectible_kind::NAMEPLATE { vec2(150.0, 44.0) } else { vec2(72.0, 72.0) };
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(theme::space::S, theme::space::S);
            if tile(ui, size, chosen.is_none(), None, t!("None")).clicked() {
                *chosen = None;
            }
            for item in mine {
                if tile(ui, size, *chosen == Some(item.id), item.picture.as_deref(), &item.name).clicked() {
                    *chosen = Some(item.id);
                }
            }
        });
    });
}

fn tile(ui: &mut Ui, size: egui::Vec2, selected: bool, picture: Option<&str>, name: &str) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    ui.painter().rect_filled(rect, theme::radius::MEDIUM, if response.hovered() { theme::HOVER } else { theme::SELECTED });
    match picture {
        Some(url) => crate::ui::paint_visible(ui, egui::Image::from_uri(url).show_loading_spinner(false).maintain_aspect_ratio(true), rect.shrink(4.0)),
        None => {
            crate::ui::paint_text(ui, pos2(rect.left() + 8.0, rect.center().y), name, egui::FontId::proportional(12.5), theme::TEXT, rect.width() - 14.0);
        }
    }
    if selected {
        ui.painter().rect_stroke(rect, theme::radius::MEDIUM, Stroke::new(2.0, theme::ACCENT), egui::StrokeKind::Inside);
    }
    response.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// `has_one`: the profile has this picture now (there is something to remove).
fn picture_buttons(ui: &mut Ui, editor: &mut Editor, tab: Tab, shape: Shape, allowed: bool, animated: bool, has_one: bool) {
    let what = if shape == Shape::Avatar { t!("Avatar") } else { t!("Banner") };
    let removable = match editor.side(tab).picture(shape) {
        Picture::Keep => has_one,
        Picture::Remove => false,
        Picture::New { .. } => true,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = theme::space::S;
        let change = egui::Button::new(RichText::new(t!("Change {what}", what = what)).color(Color32::WHITE)).fill(theme::ACCENT).min_size(vec2(0.0, 32.0));
        let busy = editor.picking.is_some();
        if ui.add_enabled(allowed && !busy, change).clicked() {
            editor.picking = Some((tab, pick(ui.ctx().clone(), shape, animated)));
        }
        if ui.add_enabled(allowed && removable && !busy, egui::Button::new(t!("Remove {what}", what = what)).frame(false).min_size(vec2(0.0, 32.0))).clicked() {
            // A picture not sent yet is only put away; what Discord has is removed.
            let after = if has_one { Picture::Remove } else { Picture::Keep };
            if let Picture::New { preview, .. } = std::mem::replace(editor.side(tab).picture(shape), after) {
                editor.forget.push(preview);
            }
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

/// The card as others will see it: in a server, what it doesn't change comes from the user profile.
fn preview(ui: &mut Ui, me: &User, editor: &Editor) {
    let server = editor.tab == Tab::Server;
    let guild = editor.guild.filter(|_| server);
    let (user, own) = (&editor.user, &editor.server);
    let words = |f: fn(&Draft) -> &String| Some(f(&own.draft).trim()).filter(|t| server && !t.is_empty()).unwrap_or(f(&user.draft).trim());
    // The server's when it has one, else the user profile's.
    let layers: Vec<(&Side, Option<Id>)> = if server { vec![(own, guild), (user, None)] } else { vec![(user, None)] };
    let theme_colors = layers.iter().find_map(|(side, _)| side.draft.theme);
    let style = layers.iter().find_map(|(side, _)| side.draft.style.as_ref());
    let avatar = layers
        .iter()
        .find_map(|(side, guild)| match (&side.draft.avatar, guild) {
            (Picture::New { preview, .. }, _) => Some(preview.clone()),
            (Picture::Keep, Some(guild)) => side.profile.as_ref()?.guild_member.as_ref()?.avatar_url(*guild, me.id, 160),
            (Picture::Keep, None) => Some(me.avatar_url(160)),
            (Picture::Remove, _) => None,
        })
        .unwrap_or_else(|| User { avatar: None, ..me.clone() }.avatar_url(160));
    let banner_picture = layers.iter().find_map(|(side, guild)| match &side.draft.banner {
        Picture::New { preview, .. } => Some(preview.clone()),
        Picture::Keep => side.profile.as_ref()?.own_banner_url(me.id, *guild, 600),
        Picture::Remove => None,
    });
    let picture_of = |id: Option<Id>, kind: u32| {
        let id = id?;
        editor.owned.as_ref()?.iter().find(|c| c.kind == kind && c.id == id)?.picture.clone()
    };
    let decoration = layers.iter().find_map(|(side, _)| side.draft.decoration);
    let effect = layers.iter().find_map(|(side, _)| side.draft.effect);
    let nameplate = layers.iter().find_map(|(side, _)| side.draft.nameplate);

    let (card, _) = ui.allocate_exact_size(vec2(PREVIEW_WIDTH, 340.0), Sense::hover());
    let shades = theme::profile_shades(theme_colors);
    ui.painter().add(theme::gradient(card, theme::radius::MEDIUM, shades));
    let banner = Rect::from_min_size(card.min, vec2(PREVIEW_WIDTH, 120.0));
    let corner = egui::CornerRadius { nw: theme::radius::MEDIUM, ne: theme::radius::MEDIUM, sw: 0, se: 0 };
    ui.painter().rect_filled(banner, corner, user.draft.accent.map_or(theme::ACCENT, theme::rgb));
    if let Some(url) = banner_picture {
        crate::ui::paint_cover(ui, &url, banner, corner);
    }
    let face = Rect::from_center_size(pos2(card.left() + 16.0 + 40.0, banner.bottom()), vec2(80.0, 80.0));
    ui.painter().circle_filled(face.center(), 46.0, shades[0]);
    egui::Image::from_uri(avatar).corner_radius(40.0).show_loading_spinner(false).paint_at(ui, face);
    if let Some(url) = picture_of(decoration, collectible_kind::DECORATION) {
        egui::Image::from_uri(url).show_loading_spinner(false).paint_at(ui, face.expand(8.0));
    }
    crate::ui::members::status_mark(ui, face.right_bottom() - vec2(10.0, 10.0), 8.0, crate::discord::model::Status::parse(&editor.status.status), shades[0]);

    let x = card.left() + 16.0;
    let width = PREVIEW_WIDTH - 32.0;
    let mut y = face.bottom() + 12.0;
    let name = Some(words(|d| &d.name)).filter(|n| !n.is_empty()).unwrap_or(&me.username);
    let job = crate::ui::profile::styled_name(name, style, theme::bold(20.0), theme::BRIGHT, width);
    let galley = ui.painter().layout_job(job);
    ui.painter().galley(pos2(x, y), galley, theme::BRIGHT);
    y += 26.0;
    let pronouns = words(|d| &d.pronouns);
    let second = if pronouns.is_empty() { me.username.clone() } else { format!("{} • {pronouns}", me.username) };
    crate::ui::paint_text(ui, pos2(x, y + 8.0), &second, egui::FontId::proportional(13.5), theme::TEXT, width);
    y += 22.0;
    if let Some(line) = editor.status.own(&OwnStatus::default()).custom.and_then(|c| c.activity().line()) {
        crate::ui::paint_text(ui, pos2(x, y + 8.0), &line, egui::FontId::proportional(13.5), theme::TEXT, width);
        y += 22.0;
    }
    y += 6.0;
    let bio = words(|d| &d.bio);
    if !bio.is_empty() {
        ui.painter().hline(x..=(card.right() - 16.0), y, Stroke::new(1.0, Color32::from_white_alpha(24)));
        y += 10.0;
        ui.painter().text(pos2(x, y), Align2::LEFT_TOP, t!("ABOUT ME"), theme::bold(11.5), theme::MUTED);
        y += 18.0;
        let galley = ui.painter().layout(bio.to_owned(), egui::FontId::proportional(13.5), theme::TEXT, width);
        let clip = Rect::from_min_size(pos2(x, y), vec2(width, (card.bottom() - 12.0 - y).max(0.0)));
        ui.painter().with_clip_rect(clip.intersect(ui.clip_rect())).galley(pos2(x, y), galley, theme::TEXT);
    }
    if let Some(url) = picture_of(effect, collectible_kind::EFFECT) {
        egui::Image::from_uri(url).show_loading_spinner(false).tint(Color32::from_white_alpha(200)).paint_at(ui, card);
    }

    // The nameplate goes behind the name in member lists.
    if let Some(url) = picture_of(nameplate, collectible_kind::NAMEPLATE) {
        ui.add_space(theme::space::M);
        let (row, _) = ui.allocate_exact_size(vec2(PREVIEW_WIDTH, 44.0), Sense::hover());
        ui.painter().rect_filled(row, theme::radius::MEDIUM, theme::SIDEBAR);
        crate::ui::paint_cover(ui, &url, row, egui::CornerRadius::same(theme::radius::MEDIUM));
        let job = crate::ui::profile::styled_name(name, style, theme::bold(15.0), theme::BRIGHT, width);
        let galley = ui.painter().layout_job(job);
        ui.painter().galley(pos2(row.left() + 16.0, row.center().y - galley.size().y / 2.0), galley, theme::BRIGHT);
    }
}

fn choose_server(app: &mut App, ui: &mut Ui, editor: &mut Editor) {
    ui.label(RichText::new(t!("How you look in one server, instead of your user profile.")).size(13.5).color(theme::MUTED));
    ui.add_space(theme::space::L);
    section_title(ui, t!("CHOOSE A SERVER"));
    let current = editor.guild.and_then(|id| app.store.guild(id)).map(|g| g.name.clone()).unwrap_or_else(|| t!("Pick a server").into());
    let mut picked = None;
    // Another server would lose what was written for this one.
    let waiting = editor.server.changed();
    ui.add_enabled_ui(!waiting && !editor.saving, |ui| {
        egui::ComboBox::from_id_salt("profile-server").width(360.0).selected_text(current).show_ui(ui, |ui| {
            crate::ui::menus::look(ui);
            for guild in &app.store.guilds {
                if ui.selectable_label(editor.guild == Some(guild.id), &guild.name).clicked() {
                    picked = Some(guild.id);
                }
            }
        });
    });
    if waiting {
        ui.label(RichText::new(t!("Save or reset your changes to pick another server.")).size(12.5).color(theme::FAINT));
    }
    ui.add_space(theme::space::XL);
    if let Some(guild) = picked.filter(|guild| editor.guild != Some(*guild))
        && let Some(me) = app.store.me_id()
    {
        editor.guild = Some(guild);
        editor.server = Side::default();
        if app.demo {
            editor.server.profile = Some(Arc::default());
        } else {
            app.send(Command::FetchProfile { user: me, guild: Some(guild) });
        }
    }
}

/// Floats over the bottom of the page, which is longer than the window.
fn save_bar(app: &mut App, ui: &mut Ui, editor: &mut Editor) {
    let page = ui.max_rect();
    let at = pos2(page.left(), ui.clip_rect().bottom() - theme::space::L);
    egui::Area::new(egui::Id::unique("profile-save-bar")).order(egui::Order::Middle).pivot(Align2::LEFT_BOTTOM).fixed_pos(at).show(ui.ctx(), |ui| {
        theme::menu_frame().inner_margin(Margin::symmetric(theme::space::L as i8, theme::space::M as i8)).show(ui, |ui| {
            ui.set_width(page.width() - theme::space::L * 2.0);
            if let Some(error) = &editor.error {
                ui.label(RichText::new(error).size(13.5).color(theme::RED));
            }
            if !editor.changed() && !editor.saving {
                return;
            }
            ui.horizontal(|ui| {
                ui.set_min_height(32.0);
                ui.label(RichText::new(t!("Careful — you have unsaved changes!")).size(14.5).color(theme::BRIGHT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if editor.saving { t!("Saving…") } else { t!("Save Changes") };
                    let save = egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(theme::GREEN).min_size(vec2(120.0, 32.0));
                    if ui.add_enabled(!editor.saving && editor.picking.is_none(), save).clicked() {
                        self::save(app, editor);
                    }
                    if ui.add_enabled(!editor.saving, egui::Button::new(t!("Reset")).frame(false).min_size(vec2(64.0, 32.0))).clicked() {
                        editor.reset();
                    }
                });
            });
        });
    });
}

fn save(app: &mut App, editor: &mut Editor) {
    editor.error = None;
    if editor.status != editor.status_base {
        let own = editor.status.own(&app.store.own);
        app.set_status(own);
        editor.status_base = StatusDraft::from_own(&app.store.own);
        editor.status = editor.status_base.clone();
    }
    if !editor.user.changed() && !editor.server.changed() {
        return;
    }
    if app.demo {
        // Nothing to send in the demo: it reads as saved.
        editor.user.base = editor.user.draft.clone();
        editor.server.base = editor.server.draft.clone();
    } else {
        editor.saving = true;
        app.send(Command::SaveProfile(Box::new(editor.changes())));
    }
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

    fn side(base: Draft) -> Side {
        Side { draft: base.clone(), base, profile: None }
    }

    #[test]
    fn sends_only_what_changed() {
        let mut side = side(Draft { name: "Ana".into(), pronouns: "she/her".into(), bio: "hi".into(), ..Draft::default() });
        assert!(!side.changed());
        side.draft.bio = "hello".into();
        side.draft.avatar = Picture::Remove;
        side.draft.theme = Some([1, 2]);
        side.draft.decoration = Some(Id(5));
        let (person, profile) = side.changes(false);
        assert_eq!(serde_json::Value::Object(person), json!({ "avatar": null, "avatar_decoration_sku_id": "5" }));
        assert_eq!(serde_json::Value::Object(profile), json!({ "bio": "hello", "theme_colors": [1, 2] }));
    }

    #[test]
    fn an_empty_field_in_a_server_goes_back_to_the_user_profile() {
        let mut side = side(Draft { name: "Ana".into(), pronouns: "she/her".into(), nameplate: Some(Id(9)), ..Draft::default() });
        side.draft.name.clear();
        side.draft.pronouns.clear();
        side.draft.nameplate = None;
        let (person, profile) = side.changes(true);
        assert_eq!(serde_json::Value::Object(person), json!({ "nick": null, "collectibles": { "nameplate": null } }));
        assert_eq!(serde_json::Value::Object(profile), json!({ "pronouns": null }));
    }

    #[test]
    fn a_name_style_is_sent_whole_and_taken_off_whole() {
        let mut side = side(Draft::default());
        side.draft.style = Some(NameStyle { font_id: 3, effect_id: 2, colors: vec![1, 2] });
        let sent = json!({ "display_name_font_id": 3, "display_name_effect_id": 2, "display_name_colors": [1, 2] });
        assert_eq!(serde_json::Value::Object(side.changes(false).0), sent);
        side.base = side.draft.clone();
        side.draft.style = None;
        let removed = json!({ "display_name_font_id": null, "display_name_effect_id": null, "display_name_colors": null });
        assert_eq!(serde_json::Value::Object(side.changes(false).0), removed);
    }

    #[test]
    fn what_discord_sends_late_does_not_erase_a_draft() {
        let mut side = side(Draft::default());
        side.draft.bio = "being written".into();
        side.load(Draft { bio: "old".into(), ..Draft::default() }, None);
        assert_eq!((side.base.bio.as_str(), side.draft.bio.as_str()), ("old", "being written"));
    }

    #[test]
    fn a_custom_status_keeps_or_changes_its_end() {
        let custom = CustomStatus { text: Some("brb".into()), expires_at: Some("2999-01-01T00:00:00.000Z".into()), ..Default::default() };
        let before = OwnStatus { status: "dnd".into(), custom: Some(custom) };
        let mut draft = StatusDraft::from_own(&before);
        assert_eq!(draft.own(&before), before);
        draft.expiry = Expiry::Never;
        assert_eq!(draft.own(&before).custom.unwrap().expires_at, None);
        draft.expiry = Expiry::Minutes(30);
        assert!(!draft.own(&before).custom.unwrap().expired());
        draft.text = "  ".into();
        assert_eq!(draft.own(&before).custom, None);
    }
}
