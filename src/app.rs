//! The application state between frames: the store, what is on screen, and the event pump that
//! applies network events before each frame.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::cache::{self, Snapshot};
use crate::chimes::Chime;
use crate::discord::gateway::GatewayEvent;
use crate::discord::model::{Id, Message, MessageDelete, MessageUpdate};
use crate::discord::rest::ReplyTo;
use crate::discord::remote_auth::QrEvent;
use crate::folders::Layout;
use crate::session::{Command, Event, PAGE};
use crate::settings::Settings;
use crate::state::{Pending, Store, View};
use crate::tray::{Tray, TrayAction};
use crate::uploads::{OutgoingFile, Progress};
use crate::stream::cameras::Cameras;
use crate::stream::capture::Monitor;
use crate::stream::{self, Quality, StreamEvent};
use crate::voice::{CallState, VoiceEvent};

#[derive(Clone, Debug, PartialEq)]
pub enum Auth {
    /// The saved login is still being read.
    Unknown,
    LoggedOut,
    LoggedIn,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Connection {
    Offline,
    Connecting,
    Online,
    Reconnecting(String),
    Failed(String),
}

#[derive(Clone, Debug, Default)]
pub enum QrState {
    #[default]
    Starting,
    Code(String),
    Scanned { username: String, avatar_url: Option<String> },
    Captcha,
    Failed(String),
}

/// How many of the channels opened lately keep their messages in memory (as many as the snapshot
/// saves).
const KEEP_LOGS: usize = 12;

/// The account's own call, as this client sees it.
#[derive(Clone, Debug)]
pub struct Call {
    /// `None` for a direct-message call.
    pub guild: Option<Id>,
    pub channel: Id,
    pub state: CallState,
    /// Who is talking in it right now.
    pub speaking: HashSet<Id>,
    /// The sound of coming in played.
    pub chimed: bool,
}

/// The sound for someone going from one voice channel to another, for an account in `call`.
fn call_chime(before: Option<Id>, now: Option<Id>, call: Id) -> Option<Chime> {
    match (before == Some(call), now == Some(call)) {
        (false, true) => Some(Chime::Joined),
        (true, false) => Some(Chime::Left),
        // Also a mute or a camera: the same channel before and after.
        _ => None,
    }
}

/// An emoji reaction floating over someone in the call.
#[derive(Clone, Debug)]
pub struct VoiceFx {
    pub user: Id,
    pub emoji: crate::discord::model::Emoji,
    pub at: Instant,
}

/// How long a reaction floats.
pub const VOICE_FX_LIFE: Duration = Duration::from_millis(3_000);

/// A picture opened large over the chat.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewer {
    /// What to draw; animated pictures keep their `#.gif`/`#.webp` mark.
    pub uri: String,
    /// The picture's own size, when Discord said it.
    pub size: Option<(u32, u32)>,
    /// The original file, for "Open in Browser".
    pub link: String,
}

/// Which stream a view shows: the account's own or the one it watches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamSource {
    Own,
    Watched,
}

/// Someone's stream being watched.
pub struct Watching {
    pub user: Id,
    /// Connected to the stream's server.
    pub connected: bool,
    /// The stream's size, once the first picture came.
    pub size: Option<(u32, u32)>,
    /// Pictures from the decoder, as big as they are drawn.
    pub preview: Arc<stream::Preview>,
    texture: Option<(u64, egui::TextureHandle)>,
}

/// The cameras of the call the account is in.
pub struct CallCameras {
    pub shared: Arc<Cameras>,
    /// Each person's newest picture on the GPU.
    textures: HashMap<Id, Option<(u64, egui::TextureHandle)>>,
}

impl CallCameras {
    pub fn new(shared: Arc<Cameras>) -> Self {
        Self { shared, textures: HashMap::new() }
    }
}

/// The account's own Go Live stream.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Streaming {
    /// Set once the stream server took it.
    pub live: Option<Live>,
    pub screens: usize,
    pub viewers: usize,
    /// Small copies of the picture, from the capture thread.
    pub preview: Arc<stream::Preview>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub encoder: String,
    pub hardware: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Startup timings, written to `startup.log` by `--bench`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub first_frame: Option<Duration>,
    pub content: Option<Duration>,
    pub ready: Option<Duration>,
    pub gateway: Option<Duration>,
}

/// The GIF picker's search: what is on screen and what is on its way.
#[derive(Default)]
pub struct GifSearch {
    /// Numbers each search, so a late answer to an older one is dropped.
    pub request: u64,
    pub query: Option<crate::gifs::Query>,
    pub page: crate::gifs::Page,
    pub loading: bool,
    pub error: Option<String>,
}

impl GifSearch {
    fn answer(&mut self, answer: crate::gifs::Answer) {
        if answer.request != self.request {
            return;
        }
        self.loading = false;
        match answer.result {
            Ok(page) if answer.page > 0 => {
                self.page.gifs.extend(page.gifs);
                self.page.more = page.more;
            }
            Ok(page) => self.page = page,
            Err(error) => self.error = Some(error),
        }
    }
}

pub struct App {
    pub started: Instant,
    pub bench: bool,
    pub timings: Timings,
    pub commands: UnboundedSender<Command>,
    events: Receiver<Event>,
    snapshot: Option<Receiver<Option<Snapshot>>>,
    pub store: Store,
    pub auth: Auth,
    pub connection: Connection,
    pub qr: QrState,
    pub qr_texture: Option<(String, egui::TextureHandle)>,
    pub token_input: String,
    pub show_token_input: bool,
    /// The password login's form.
    pub login: crate::ui::login::Form,
    /// The accounts kept on this PC to switch between (`accounts`).
    pub accounts: Vec<crate::accounts::Account>,
    /// The login screen is shown over the app to add another account.
    pub adding_account: bool,
    /// The profile settings' draft, while the settings are open.
    pub profile_editor: Option<crate::ui::profile_edit::Editor>,
    /// An account switch asked for, until its login arrives.
    pub switching: Option<Id>,
    /// The account changed: its own rail layout is loaded once READY names it.
    account_changed: bool,
    pub view: View,
    pub last_channels: HashMap<Id, Id>,
    pub collapsed: HashSet<Id>,
    pub drafts: HashMap<Id, String>,
    /// The people and roles mentioned in each draft, which shows only their names.
    pub mentions: HashMap<Id, Vec<crate::ui::mentions::Mentioned>>,
    /// The list open for the `@` being typed.
    pub mention_popup: Option<crate::ui::mentions::Popup>,
    /// The message each channel's message box answers ("Replying to …").
    pub replies: HashMap<Id, crate::ui::compose::Reply>,
    /// The message being edited in place.
    pub editing: Option<crate::ui::compose::Editing>,
    /// A deletion waiting for a yes.
    pub delete_ask: Option<crate::ui::compose::DeleteAsk>,
    /// Edits on their way, with the text and edit time before them, to put back if Discord
    /// refuses.
    edits_sent: HashMap<Id, (String, Option<String>)>,
    /// Messages taken out of their chat while their deletion is on its way, to put back if
    /// Discord refuses.
    deleting: HashMap<Id, Message>,
    /// Files waiting to go with the next message, per channel.
    pub attachments: HashMap<Id, Vec<OutgoingFile>>,
    pub notice: Option<(String, Instant)>,
    pub focus_composer: bool,
    pub screenshot: Option<std::path::PathBuf>,
    pub demo: bool,
    /// Server folders and order in the rail.
    pub folders: Layout,
    /// Whether `folders` was ever saved; until then Discord's folders from READY are used.
    folders_saved: bool,
    pub folder_rename: Option<(u64, String)>,
    pub call: Option<Call>,
    /// Incoming calls the person declined, hidden until they end.
    pub declined: HashSet<Id>,
    /// Soundboard sounds by server (`None`: Discord's own), as loaded.
    pub sounds: std::collections::BTreeMap<Option<Id>, Vec<crate::soundboard::Sound>>,
    /// Sound lists asked for, so each is asked once.
    pub sounds_asked: HashSet<Option<Id>>,
    /// Emoji reactions floating over people in the call.
    pub voice_effects: Vec<VoiceFx>,
    /// The main window, to flash its taskbar button for a call.
    pub hwnd: Option<isize>,
    /// The ringtone or ring back playing.
    pub ringer: Option<crate::ringer::Ringer>,
    /// A ringtone played from the settings, and when it stops.
    pub ring_test: Option<(crate::ringer::Ringer, Instant)>,
    /// The taskbar button is flashing for a call.
    pub flashing: bool,
    /// The incoming call shown in its own window this frame.
    pub call_window: Option<Id>,
    /// The stream shown in a window of its own, and whether it was asked to open full screen.
    pub stream_window: Option<(StreamSource, bool)>,
    /// Someone's stream being watched.
    pub watching: Option<Watching>,
    pub cameras: Option<CallCameras>,
    /// The incoming-call window was moved to its corner.
    pub call_window_placed: bool,
    /// `--demo-call-window`: the demo shows the incoming-call window too (still silent).
    pub demo_call_window: bool,
    /// `--demo-message-menu` and `--demo-message-actions`: the pointer the demo pretends.
    pub demo_pointer: Option<crate::demo::Pointer>,
    /// With `--screenshot`, that window's card is drawn in the main window, which is what a
    /// screenshot captures.
    pub call_window_inline: bool,
    /// The overlay over games: its key, its messages and its chat.
    pub overlay: crate::ui::overlay::Overlay,
    pub mini: crate::ui::mini::Mini,
    /// What the account is doing and what Discord was told of it.
    pub sharing: crate::activity::Sharing,
    pub muted: bool,
    pub deafened: bool,
    pub settings: Settings,
    pub settings_open: bool,
    /// The update toast's stage hidden with its X (`ui::updating`).
    pub update_toast_hidden: Option<String>,
    /// What changed in the versions since the last one opened, shown once after an update.
    pub whats_new: Option<Vec<crate::ui::whats_new::Release>>,
    /// The settings page open (when `settings_open`).
    pub settings_page: crate::ui::settings::Page,
    /// Ctrl+V was down in the last frame's input (see `ui::clipboard`).
    pub paste_key_held: bool,
    /// This frame's paste came from Ctrl+Shift+V: plain text, even when the clipboard also holds
    /// a picture.
    pub paste_plain: bool,
    /// The last thing pasted into each channel's message box, so the next paste of another kind
    /// replaces it (see `ui::clipboard::LastPaste`).
    pub last_paste: HashMap<Id, crate::ui::clipboard::LastPaste>,
    /// The GIF, sticker and emoji picker of the message box.
    pub expressions: Option<crate::ui::expressions::Picker>,
    pub gifs: GifSearch,
    /// Runs GIF searches; set at startup.
    pub gif_searcher: Option<crate::gifs::Searcher>,
    /// The GIF sites' API keys, by site name (from the Windows Credential Manager).
    pub gif_keys: HashMap<String, crate::gifs::ProviderKey>,
    /// Discord's own sticker packs, once loaded (asked for when the sticker picker first opens).
    pub sticker_packs: Option<Vec<crate::discord::model::StickerPack>>,
    pub packs_asked: bool,
    /// While the settings are open: the microphone level meter (with the device it measures)
    /// and the device lists, filled in by a background thread.
    pub mic_meter: Option<(Option<String>, crate::audio::Meter)>,
    pub audio_devices: Option<Arc<Mutex<Option<crate::audio::DeviceList>>>>,
    /// The notification-area icon; without it closing the window quits.
    pub tray: Option<Tray>,
    /// Hide the window on the first frame (started by Windows at sign-in).
    pub start_hidden: bool,
    /// When to hand unused memory back to Windows after hiding in the notification area.
    trim_at: Option<Instant>,
    /// Since when the window is in the background, and whether its unused memory went back to
    /// Windows since.
    away_since: Option<Instant>,
    away_trimmed: bool,
    /// The window is closing for real (tray menu, `--bench`, `--screenshot`).
    quitting: bool,
    pub viewer: Option<Viewer>,
    /// The profile card someone's name or picture opened.
    pub profile: Option<crate::ui::profile::Card>,
    /// The friends page (the home with no conversation open).
    pub friends: crate::ui::friends::Page,
    /// A removal waiting for a yes.
    pub confirm: Option<crate::ui::friends::Confirm>,
    /// Adding friends to a group, while its picker is open.
    pub group_picker: Option<crate::ui::friends::GroupPicker>,
    /// Checks GitHub for new versions; `None` in the demo and development builds.
    pub updater: Option<std::sync::Arc<crate::update::Updater>>,
    /// Profiles asked for (banner, about me, mutual servers); `None` while loading or failed.
    pub profiles: HashMap<Id, Option<Arc<crate::discord::model::UserProfile>>>,
    /// The full profile open over the window.
    pub full_profile: Option<crate::ui::profile::FullProfile>,
    /// Joining a server by invite, while its dialog is open.
    pub join: Option<crate::ui::servers::JoinDialog>,
    /// A server just joined, opened as soon as Discord sends it.
    pub opening_guild: Option<Id>,
    /// Picking an emoji to react with.
    pub emoji_picker: Option<crate::ui::reactions::Picker>,
    /// Someone to call once their direct message is opened.
    calling: Option<Id>,
    /// The screen picker, while open.
    pub share: Option<crate::ui::share::Picker>,
    pub streaming: Option<Streaming>,
    /// The stream preview on the GPU, with the serial of the picture it holds.
    pub preview_texture: Option<(u64, egui::TextureHandle)>,
    /// The member-list rows last asked for: (guild, channel, windows).
    pub watched_members: Option<(Id, Id, Vec<[u32; 2]>)>,
    /// The guild whose member list is kept and subscribed to (`Store::show_member_list`).
    listed_guild: Option<Id>,
    /// `--bench`: the measured moment happened; close after the next frame is on screen.
    bench_done: bool,
    last_typing: Option<(Id, Instant)>,
    /// The channel whose latest page was requested in this run.
    opened: HashSet<Id>,
    /// Channels opened lately, the latest first: their messages stay in memory.
    recent: VecDeque<Id>,
    save_after: Option<Instant>,
}

impl App {
    pub fn new(
        started: Instant,
        bench: bool,
        commands: UnboundedSender<Command>,
        events: Receiver<Event>,
        snapshot: Receiver<Option<Snapshot>>,
        settings: Settings,
    ) -> Self {
        let saved_folders = cache::load_folders();
        let _ = commands.send(Command::Audio(settings.audio()));
        Self {
            settings,
            settings_open: false,
            paste_key_held: false,
            settings_page: crate::ui::settings::Page::default(),
            whats_new: None,
            update_toast_hidden: None,
            paste_plain: false,
            last_paste: HashMap::new(),
            expressions: None,
            gifs: GifSearch::default(),
            gif_searcher: None,
            gif_keys: HashMap::new(),
            sticker_packs: None,
            packs_asked: false,
            mic_meter: None,
            audio_devices: None,
            tray: None,
            start_hidden: false,
            trim_at: None,
            away_since: None,
            away_trimmed: false,
            quitting: false,
            viewer: None,
            profile: None,
            friends: Default::default(),
            confirm: None,
            group_picker: None,
            updater: None,
            profiles: HashMap::new(),
            full_profile: None,
            join: None,
            opening_guild: None,
            emoji_picker: None,
            calling: None,
            share: None,
            streaming: None,
            preview_texture: None,
            watched_members: None,
            listed_guild: None,
            folders_saved: saved_folders.is_some(),
            folders: saved_folders.unwrap_or_default(),
            folder_rename: None,
            call: None,
            declined: HashSet::new(),
            sounds: Default::default(),
            sounds_asked: HashSet::new(),
            voice_effects: Vec::new(),
            hwnd: None,
            ringer: None,
            ring_test: None,
            flashing: false,
            call_window: None,
            call_window_placed: false,
            stream_window: None,
            watching: None,
            cameras: None,
            demo_call_window: false,
            demo_pointer: None,
            call_window_inline: false,
            overlay: Default::default(),
            mini: Default::default(),
            sharing: Default::default(),
            muted: false,
            deafened: false,
            started,
            bench,
            timings: Timings::default(),
            commands,
            events,
            snapshot: Some(snapshot),
            store: Store::default(),
            auth: Auth::Unknown,
            connection: Connection::Offline,
            qr: QrState::Starting,
            qr_texture: None,
            token_input: String::new(),
            show_token_input: false,
            login: crate::ui::login::Form::default(),
            accounts: if bench { Vec::new() } else { crate::accounts::load() },
            adding_account: false,
            switching: None,
            profile_editor: None,
            account_changed: false,
            view: View::default(),
            last_channels: HashMap::new(),
            collapsed: HashSet::new(),
            drafts: HashMap::new(),
            mentions: HashMap::new(),
            mention_popup: None,
            replies: HashMap::new(),
            editing: None,
            delete_ask: None,
            edits_sent: HashMap::new(),
            deleting: HashMap::new(),
            attachments: HashMap::new(),
            notice: None,
            focus_composer: false,
            screenshot: None,
            demo: false,
            bench_done: false,
            last_typing: None,
            opened: HashSet::new(),
            recent: VecDeque::new(),
            save_after: None,
        }
    }

    pub fn save_folders(&mut self) {
        self.folders_saved = true;
        if !self.demo {
            cache::save_folders(&self.folders);
        }
    }

    /// Adds servers the rail layout does not know yet; saved only once READY confirmed the list.
    fn sync_folders(&mut self, save: bool) {
        let guilds: Vec<Id> = self.store.guilds.iter().map(|g| g.id).collect();
        if self.folders.sync(&guilds) && save {
            self.save_folders();
        }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Asks Discord for the roles and nicknames of people not known yet in a guild (for the color
    /// and name of message authors), at most 100 per request as Discord allows.
    pub fn ask_members(&mut self, guild: Id, users: impl IntoIterator<Item = Id>) {
        if self.demo {
            return;
        }
        let ask = self.store.members_to_ask(guild, users);
        for users in ask.chunks(100) {
            self.send(Command::RequestMembers { guild, users: users.to_vec() });
        }
    }

    pub fn notify(&mut self, text: impl Into<String>) {
        self.notice = Some((text.into(), Instant::now() + Duration::from_secs(6)));
    }

    /// Applies everything that arrived since the last frame.
    pub fn pump(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.snapshot
            && let Ok(snapshot) = rx.try_recv() {
                self.snapshot = None;
                if let Some(snapshot) = snapshot
                    && self.store.me.is_none()
                    && self.auth != Auth::LoggedOut
                {
                        self.view = snapshot.view.clone();
                        self.last_channels = snapshot.last_channels.clone();
                        self.store.restore(snapshot);
                        self.sync_folders(false);
                        self.timings.content.get_or_insert(self.started.elapsed());
                    }
            }
        while let Ok(event) = self.events.try_recv() {
            self.apply(event, ctx);
        }
        let answers = self.gif_searcher.as_ref().map(crate::gifs::Searcher::answers).unwrap_or_default();
        for answer in answers {
            self.gifs.answer(answer);
        }
        if let Some(packs) = self.gif_searcher.as_ref().and_then(crate::gifs::Searcher::packs) {
            if let Err(error) = &packs {
                cache::debug_log(&format!("sticker packs: {error}"));
            }
            self.sticker_packs = Some(packs.unwrap_or_default());
        }
        if self.save_after.is_some_and(|at| Instant::now() >= at) {
            self.save_after = None;
            self.save_snapshot();
        }
    }

    fn apply(&mut self, event: Event, ctx: &egui::Context) {
        match event {
            Event::LoggedIn(true) => {
                // Another account than the one shown: what is on screen belongs to the old one.
                if self.switching.take().is_some() || std::mem::take(&mut self.adding_account) {
                    self.forget_account_data();
                }
                self.auth = Auth::LoggedIn;
                self.connection = Connection::Connecting;
                self.qr_texture = None;
                self.login = crate::ui::login::Form::default();
                self.show_token_input = false;
            }
            Event::Login(event) => self.login_event(event),
            Event::Sounds { guild, sounds } => {
                self.sounds.insert(guild, sounds);
            }
            Event::ProfileSaved(result) => {
                if let Ok(Some(user)) = &result
                    && let Some(me) = self.store.me.as_mut()
                {
                    // The name and picture now; the subscription stays as READY said.
                    me.username = user.username.clone();
                    me.global_name = user.global_name.clone();
                    me.avatar = user.avatar.clone();
                    me.avatar_decoration_data = user.avatar_decoration_data.clone();
                    me.display_name_styles = user.display_name_styles.clone();
                    me.collectibles = user.collectibles.clone();
                    let me = me.clone();
                    if crate::accounts::remember(&mut self.accounts, crate::accounts::Account::from_user(&me)) {
                        crate::accounts::save(&self.accounts);
                    }
                }
                crate::ui::profile_edit::saved(self, result.map(|_| ()));
            }
            Event::AccountGone(id) => {
                self.switching = None;
                let name = self.accounts.iter().find(|a| a.id == id).map(|a| a.user().display_name().to_owned()).unwrap_or_default();
                if crate::accounts::forget(&mut self.accounts, id) {
                    crate::accounts::save(&self.accounts);
                }
                self.notify(t!("{name}'s login is no longer on this PC. Log in to it again.", name = name));
            }
            Event::LoggedIn(false) => {
                self.auth = Auth::LoggedOut;
                self.connection = Connection::Offline;
                // Whatever the cache restored belongs to a login that no longer exists.
                if self.store.me.is_some() {
                    self.forget_account_data();
                }
                self.qr = QrState::Starting;
                self.send(Command::StartQr);
                if self.bench {
                    self.bench_done = true;
                }
            }
            Event::Qr(event) => match event {
                QrEvent::Code(url) => self.qr = QrState::Code(url),
                QrEvent::Scanned { username, avatar_url } => self.qr = QrState::Scanned { username, avatar_url },
                QrEvent::Expired => {
                    self.qr = QrState::Starting;
                    self.send(Command::StartQr);
                }
                QrEvent::Captcha => self.qr = QrState::Captcha,
                QrEvent::Failed(error) => self.qr = QrState::Failed(error),
                QrEvent::LoggedIn(_) => {}
            },
            Event::Gateway(event) => self.gateway(event, ctx),
            Event::Doing(doing) => self.sharing.doing = doing,
            Event::Messages { channel, before, result } => match result {
                Ok(messages) => {
                    let newest = messages.first().map(|m| m.id);
                    if let Some(guild) = self.store.channel(channel).and_then(|c| c.guild_id) {
                        let authors: Vec<Id> = messages
                            .iter()
                            .flat_map(|m| std::iter::once(m.author.id).chain(m.referenced_message.as_ref().map(|r| r.author.id)))
                            .collect();
                        self.ask_members(guild, authors);
                    }
                    self.store.messages_loaded(channel, before, messages, PAGE as usize);
                    if before.is_none() && self.view.channel() == Some(channel)
                        && let Some(newest) = newest {
                            self.acknowledge(channel, newest);
                        }
                }
                Err(error) => {
                    let log = self.store.log(channel);
                    log.loading = false;
                    log.error = Some(error);
                }
            },
            Event::Sent { channel, nonce, result } => match result {
                Ok(message) => {
                    self.store.message_create(*message, self.view.channel());
                    self.store.log(channel).pending.retain(|p| p.nonce != nonce);
                }
                Err(error) => {
                    if let Some(p) = self.store.log(channel).pending.iter_mut().find(|p| p.nonce == nonce) {
                        p.error = Some(error);
                    }
                }
            },
            Event::Edited { channel, message, result } => self.edited(channel, message, result),
            Event::Deleted { channel, message, result } => match result {
                Ok(()) => {
                    self.deleting.remove(&message);
                    // Replies to it say so, even before the gateway's MESSAGE_DELETE.
                    self.store.message_delete(MessageDelete { id: Some(message), ids: Vec::new(), channel_id: channel });
                }
                Err(error) => {
                    if let Some(taken) = self.deleting.remove(&message) {
                        self.store.put_back_message(taken);
                    }
                    self.notify(t!("Could not delete the message: {error}", error = error));
                }
            },
            Event::Notice(text) => self.notify(text),
            Event::DmOpened(channel) => {
                let id = channel.id;
                let call = self.calling.is_some_and(|user| channel.recipients.iter().any(|r| r.id == user));
                self.store.channel_upsert(*channel);
                self.open_dm(id);
                if call {
                    self.calling = None;
                    self.start_call(id);
                }
            }
            Event::Collectibles(result) => crate::ui::profile_edit::owned(self, result),
            Event::Profile { user, guild, result } => {
                if let Err(error) = &result {
                    crate::cache::debug_log(&format!("profile {user}: {error}"));
                }
                let mine = self.store.me_id() == Some(user);
                if mine {
                    crate::ui::profile_edit::loaded(self, guild, &result);
                }
                // The one asked for by the editor of server profiles is not for the cards.
                if !(mine && guild.is_some() && self.profile_editor.is_some()) {
                    self.profiles.insert(user, result.ok());
                }
            }
            Event::Invite { code, result } => {
                if let Some(join) = self.join.as_mut()
                    && join.asked.as_deref() == Some(code.as_str())
                {
                    join.preview = Some(result);
                }
            }
            Event::Joined(guild) => {
                self.join = None;
                if self.store.guild(guild).is_some() {
                    self.open_guild(guild);
                } else {
                    self.opening_guild = Some(guild);
                }
            }
            Event::FilesPicked { channel, files } => self.attach(channel, files),
            Event::Voice(event) => self.voice(event),
            Event::Stream(event) => self.stream(event),
            Event::Watch(event) => self.watch_event(event),
        }
    }

    /// Starts watching `user`'s stream in the call (one at a time).
    pub fn watch(&mut self, user: Id) {
        let preview = Arc::new(stream::Preview::default());
        self.watching = Some(Watching { user, connected: false, size: None, preview: preview.clone(), texture: None });
        if self.demo {
            crate::demo::watched_picture(&preview);
            if let Some(watching) = &mut self.watching {
                watching.connected = true;
                watching.size = Some((1920, 1080));
            }
            return;
        }
        self.send(Command::WatchStream { streamer: user, preview });
    }

    pub fn stop_watching(&mut self) {
        if self.watching.take().is_some() && !self.demo {
            self.send(Command::StopWatching);
        }
        if self.stream_window.is_some_and(|(source, _)| source == StreamSource::Watched) {
            self.stream_window = None;
        }
    }

    fn watch_event(&mut self, event: stream::watch::WatchEvent) {
        use stream::watch::WatchEvent;
        match event {
            WatchEvent::Connected => {
                if let Some(watching) = &mut self.watching {
                    watching.connected = true;
                }
            }
            WatchEvent::Showing { width, height } => {
                if let Some(watching) = &mut self.watching {
                    watching.size = Some((width, height));
                }
            }
            WatchEvent::Ended(reason) => {
                // Ending one stream to watch another reports the first one's end: keep the new one.
                if self.watching.as_ref().is_some_and(|w| w.connected || reason.is_some()) {
                    self.watching = None;
                    if self.stream_window.is_some_and(|(source, _)| source == StreamSource::Watched) {
                        self.stream_window = None;
                    }
                }
                if let Some(reason) = reason {
                    self.notify(reason);
                }
            }
        }
    }

    /// The watched stream's newest picture on the GPU.
    pub fn watched_frame(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let watching = self.watching.as_mut()?;
        let texture = refresh_texture(ctx, &watching.preview, &mut watching.texture, "watched-stream");
        if !self.demo {
            ctx.request_repaint_after(watching.preview.interval());
        }
        texture
    }

    /// Whose cameras are on in the call the account is in, in the call's order.
    pub fn cameras_on(&self) -> Vec<Id> {
        let (Some(call), Some(_)) = (&self.call, &self.cameras) else { return Vec::new() };
        let me = self.store.me_id();
        self.store.voice_in(call.channel).into_iter().filter(|state| state.self_video && Some(state.user_id) != me).map(|state| state.user_id).collect()
    }

    /// Lets go of the pictures of cameras nothing draws any more.
    pub fn forget_cameras(&mut self) {
        if let Some(cameras) = &mut self.cameras {
            let shared = &cameras.shared;
            cameras.textures.retain(|user, _| shared.of(*user).wanted_width().is_some());
        }
    }

    /// `user`'s camera's newest picture on the GPU, drawn `width` points wide: that brings it.
    pub fn camera_frame(&mut self, ctx: &egui::Context, user: Id, width: f32) -> Option<egui::TextureHandle> {
        let cameras = self.cameras.as_mut()?;
        let preview = cameras.shared.of(user);
        let texture = refresh_texture(ctx, &preview, cameras.textures.entry(user).or_default(), &format!("camera-{user}"));
        preview.want((width * ctx.pixels_per_point()).round() as u32);
        if !self.demo {
            ctx.request_repaint_after(preview.interval());
        }
        texture
    }

    /// A view draws `source`'s pictures `width` points wide: pictures are made that big.
    pub fn want_pictures(&self, ctx: &egui::Context, source: StreamSource, width: f32) {
        let pixels = (width * ctx.pixels_per_point()).round() as u32;
        match source {
            StreamSource::Own => {
                if let Some(streaming) = &self.streaming {
                    streaming.preview.want(pixels);
                }
            }
            StreamSource::Watched => {
                if let Some(watching) = &self.watching {
                    watching.preview.want(pixels);
                }
            }
        }
    }

    fn stream(&mut self, event: StreamEvent) {
        match event {
            StreamEvent::Starting => {
                let (screens, preview) = self.streaming.as_ref().map_or((1, Arc::default()), |s| (s.screens, s.preview.clone()));
                self.streaming = Some(Streaming { screens, preview, ..Streaming::default() });
            }
            StreamEvent::Live { encoder, hardware, width, height, fps } => {
                if let Some(streaming) = &mut self.streaming {
                    streaming.live = Some(Live { encoder, hardware, width, height, fps });
                }
            }
            StreamEvent::Ended(reason) => {
                self.streaming = None;
                if let Some(reason) = reason {
                    self.notify(reason);
                }
            }
        }
    }

    pub fn open_share_picker(&mut self) {
        self.share = Some(crate::ui::share::Picker::new(self.settings.stream_quality));
    }

    pub fn go_live(&mut self, monitors: Vec<Monitor>, quality: Quality) {
        let mut settings = self.settings.clone();
        settings.stream_quality = quality;
        self.set_settings(settings);
        let preview = Arc::new(stream::Preview::default());
        self.streaming = Some(Streaming { screens: monitors.len(), preview: preview.clone(), ..Streaming::default() });
        if self.demo {
            // A made-up picture: no screen is captured in the demo.
            let (width, height) = (480u32, 270u32);
            let rgba = (0..width * height)
                .flat_map(|i| {
                    let (x, y) = (i % width, i / width);
                    [(40 + x * 60 / width) as u8, (45 + y * 50 / height) as u8, (90 + x * 120 / width) as u8, 255]
                })
                .collect();
            preview.put(width, height, rgba);
            self.streaming = Some(Streaming {
                live: Some(Live { encoder: "NVIDIA H.264 Encoder MFT".into(), hardware: true, width: 1920, height: 1080, fps: 60 }),
                screens: monitors.len(),
                viewers: 2,
                preview,
            });
            return;
        }
        let request = stream::Request { monitors, quality, encoder: self.settings.stream_encoder, preview };
        self.send(Command::StartStream(request));
    }

    /// The stream preview to draw, refreshed from the capture thread's newest picture.
    pub fn stream_preview(&mut self, ctx: &egui::Context) -> Option<egui::TextureHandle> {
        let Some(streaming) = &self.streaming else {
            self.preview_texture = None;
            return None;
        };
        let texture = refresh_texture(ctx, &streaming.preview, &mut self.preview_texture, "stream-preview");
        if !self.demo {
            ctx.request_repaint_after(streaming.preview.interval());
        }
        texture
    }

    pub fn stop_stream(&mut self) {
        if self.demo {
            self.streaming = None;
            return;
        }
        self.send(Command::StopStream);
    }

    /// Who watches the account's own stream, from STREAM_CREATE and STREAM_UPDATE.
    fn stream_info(&mut self, info: &crate::discord::model::StreamInfo) {
        let (Some(call), Some(me)) = (&self.call, &self.store.me) else { return };
        if info.stream_key == stream::key(call.guild, call.channel, me.id)
            && let Some(streaming) = &mut self.streaming
        {
            streaming.viewers = info.viewer_ids.iter().filter(|id| **id != me.id).count();
        }
    }

    fn voice(&mut self, event: VoiceEvent) {
        match event {
            VoiceEvent::Joining { guild, channel } => {
                crate::chimes::fetch();
                let before = self.call.take().filter(|c| c.channel == channel);
                // Connecting again to the same call is not coming in again.
                let chimed = before.as_ref().is_some_and(|c| c.chimed);
                let speaking = before.map(|c| c.speaking).unwrap_or_default();
                self.call = Some(Call { guild, channel, state: CallState::Connecting, speaking, chimed });
            }
            VoiceEvent::Left(reason) => {
                self.cameras = None;
                if self.call.take().is_some_and(|call| call.chimed) {
                    self.chime(Chime::Disconnected);
                }
                if let Some(reason) = reason {
                    self.notify(reason);
                }
            }
            VoiceEvent::State(state) => {
                if let CallState::Failed(reason) = &state {
                    self.notify(reason.clone());
                }
                let mut came_in = false;
                if let Some(call) = &mut self.call {
                    came_in = state == CallState::Connected && !call.chimed;
                    call.chimed |= came_in;
                    call.state = state;
                }
                if came_in {
                    self.chime(Chime::Joined);
                }
            }
            VoiceEvent::Speaking(speaking) => {
                if let Some(call) = &mut self.call {
                    call.speaking = speaking;
                }
            }
            VoiceEvent::Notice(text) => self.notify(text),
            VoiceEvent::Cameras(shared) => self.cameras = Some(CallCameras::new(shared)),
        }
    }

    /// Plays a call's sound, unless the settings or being deafened say otherwise.
    fn chime(&self, chime: Chime) {
        if self.settings.join_sounds && !self.deafened && !self.demo {
            crate::chimes::play(chime, self.settings.output_device.clone(), self.settings.join_volume);
        }
    }

    /// Sets the account's status and custom status, here and in its other clients.
    pub fn set_status(&mut self, own: crate::state::OwnStatus) {
        self.store.own = own.clone();
        if !self.demo {
            self.sharing.hurry();
            self.send(Command::SetStatus { status: if own.status.is_empty() { "online".into() } else { own.status }, custom: own.custom });
        }
    }

    /// Whether others see what the account is doing, in all its clients.
    pub fn share_activity(&mut self, on: bool) {
        self.store.share_activity = on;
        self.sharing.hurry();
        if !self.demo {
            self.send(Command::ShareActivity(on));
        }
    }

    /// Joins a server voice channel, or a direct message's call (answering it if it rings).
    pub fn join_voice(&mut self, guild: Option<Id>, channel: Id) {
        if self.call.as_ref().is_some_and(|c| c.channel == channel) {
            return;
        }
        self.send(Command::JoinVoice { guild, channel });
    }

    /// Calls someone in their direct message, opening it first when there is none.
    pub fn call_person(&mut self, user: Id) {
        let existing = self
            .store
            .dms
            .iter()
            .find(|c| c.kind == crate::discord::model::channel_kind::DM && c.recipients.len() == 1 && c.recipients[0].id == user)
            .map(|c| c.id);
        match existing {
            Some(channel) => {
                self.open_dm(channel);
                if !self.demo {
                    self.start_call(channel);
                }
            }
            None if !self.demo => {
                self.calling = Some(user);
                self.send(Command::OpenDm(user));
            }
            None => {}
        }
    }

    /// Someone's soundboard sound or emoji reaction in the call: the sound plays and the emoji
    /// floats over them, unless the settings or muting that person say otherwise (this
    /// account's own always show).
    fn voice_effect(&mut self, effect: crate::discord::model::VoiceEffect) {
        if self.call.as_ref().is_none_or(|c| c.channel != effect.channel_id) {
            return;
        }
        let mine = self.store.me_id() == Some(effect.user_id);
        let muted = self.settings.muted_users.contains(&effect.user_id.0);
        if let Some(sound) = effect.sound_id
            && (mine || (self.settings.soundboard_sounds && !muted))
            && !self.deafened
        {
            let volume = effect.sound_volume.unwrap_or(1.0).clamp(0.0, 1.0) * self.settings.soundboard_volume;
            self.send(Command::PlaySound { sound, volume });
        }
        if let Some(emoji) = effect.emoji
            && (mine || (self.settings.voice_reactions && !muted))
        {
            self.voice_effects.retain(|fx| fx.at.elapsed() < VOICE_FX_LIFE);
            if self.voice_effects.len() < 32 {
                self.voice_effects.push(VoiceFx { user: effect.user_id, emoji, at: Instant::now() });
            }
        }
    }

    /// Asks once for the soundboard sounds a call can use: Discord's and its server's.
    pub fn load_sounds(&mut self, guild: Option<Id>) {
        for list in [None, guild] {
            if (list.is_none() || guild.is_some()) && self.sounds_asked.insert(list) && !self.demo {
                self.send(Command::LoadSounds(list));
            }
        }
    }

    pub fn start_call(&mut self, channel: Id) {
        let ringing = self.store.calls.contains_key(&channel);
        // A call already going on there is joined, not rung again.
        self.send(if ringing { Command::JoinVoice { guild: None, channel } } else { Command::StartCall(channel) });
    }

    pub fn toggle_mute(&mut self) {
        if self.deafened {
            // Deafened means muted too; the microphone button brings both back, as in Discord.
            self.deafened = false;
            self.muted = false;
            self.send(Command::SetDeaf(false));
        } else {
            self.muted = !self.muted;
        }
        self.send(Command::SetMute(self.muted));
    }

    pub fn toggle_deaf(&mut self) {
        self.deafened = !self.deafened;
        self.send(Command::SetDeaf(self.deafened));
    }

    fn gateway(&mut self, event: GatewayEvent, ctx: &egui::Context) {
        let viewing = self.view.channel();
        match event {
            GatewayEvent::Connecting => {
                if self.connection != Connection::Online {
                    self.connection = Connection::Connecting;
                }
            }
            GatewayEvent::Ready(ready, connect_time) => {
                if std::mem::take(&mut self.account_changed) {
                    // This account's own rail layout, if it was used on this PC before.
                    match cache::load_folders_from(&crate::accounts::folders_file(ready.user.id)) {
                        Some(layout) => {
                            self.folders = layout;
                            self.folders_saved = true;
                        }
                        None => {
                            self.folders = Layout::default();
                            self.folders_saved = false;
                        }
                    }
                }
                let discord_folders = ready.user_settings.as_ref().map(|s| s.guild_folders.clone()).unwrap_or_default();
                if !self.folders_saved && !discord_folders.is_empty() {
                    self.folders = Layout::from_discord(&discord_folders);
                }
                self.store.apply_ready(*ready);
                self.sharing.new_session();
                self.remember_account();
                // A new session has no member-list subscriptions yet.
                self.watched_members = None;
                self.listed_guild = None;
                self.sync_folders(true);
                self.connection = Connection::Online;
                self.timings.gateway.get_or_insert(connect_time);
                self.timings.ready.get_or_insert(self.started.elapsed());
                self.timings.content.get_or_insert(self.started.elapsed());
                self.fix_view();
                self.opened.clear();
                self.open_current();
                self.schedule_save(Duration::from_secs(2));
                if self.bench {
                    self.bench_done = true;
                }
            }
            GatewayEvent::Resumed => self.connection = Connection::Online,
            GatewayEvent::Reconnecting(reason) => self.connection = Connection::Reconnecting(reason),
            GatewayEvent::LoggedOut => {
                // The token is no longer valid: the kept copy goes too.
                if let Some(me) = self.store.me.as_ref().map(|me| me.id) {
                    self.forget_account(me);
                }
                self.notify(t!("Discord ended this session. Log in again."));
            }
            GatewayEvent::Fatal(reason) => self.connection = Connection::Failed(reason),
            GatewayEvent::MessageCreate(message) => {
                let channel = message.channel_id;
                let id = message.id;
                crate::ui::overlay::message(self, &message, viewing);
                self.store.message_create(*message, viewing);
                if viewing == Some(channel) && ctx.input(|i| i.focused) {
                    self.acknowledge(channel, id);
                }
            }
            GatewayEvent::MessageUpdate(update) => self.store.message_update(*update),
            GatewayEvent::MessageDelete(event) => {
                self.forget_deleted(event.id.iter().chain(&event.ids).copied().collect());
                self.store.message_delete(event);
            }
            GatewayEvent::ReactionAdd(event) => self.store.reaction(event, true),
            GatewayEvent::ReactionRemove(event) => self.store.reaction(event, false),
            GatewayEvent::Typing(event) => self.store.typing_start(event),
            GatewayEvent::MessageAck(ack) => self.store.message_ack(ack),
            GatewayEvent::GuildCreate(guild) => {
                let id = guild.id;
                self.store.guild_create(*guild);
                self.sync_folders(self.folders_saved);
                if self.opening_guild == Some(id) {
                    self.opening_guild = None;
                    self.open_guild(id);
                }
            }
            GatewayEvent::GuildUpdate(update) => self.store.guild_update(*update),
            GatewayEvent::GuildDelete(event) => {
                self.store.guild_delete(event);
                self.fix_view();
            }
            GatewayEvent::ChannelUpsert(channel) => self.store.channel_upsert(*channel),
            GatewayEvent::ChannelDelete(channel) => {
                self.store.channel_delete(*channel);
                self.fix_view();
            }
            GatewayEvent::RoleUpsert(event) => self.store.role_upsert(event),
            GatewayEvent::RoleDelete(event) => self.store.role_delete(event),
            GatewayEvent::GuildEmojis(update) => self.store.guild_emojis(*update),
            GatewayEvent::GuildStickers(update) => self.store.guild_stickers(*update),
            GatewayEvent::MemberUpdate(event) => self.store.member_update(event),
            GatewayEvent::VoiceStateUpdate(state) => {
                let before = self.store.voice.get(&(state.guild_id, state.user_id)).and_then(|s| s.channel_id);
                if let Some(call) = self.call.as_ref().filter(|c| c.state == CallState::Connected && self.store.me_id() != Some(state.user_id))
                    && let Some(chime) = call_chime(before, state.channel_id, call.channel)
                {
                    self.chime(chime);
                }
                self.store.voice_state_update(*state);
            }
            GatewayEvent::UserSettings(update) => self.store.user_settings(*update),
            GatewayEvent::Sessions(sessions) => self.store.sessions_replace(sessions),
            // Taken by the session for the voice connection.
            GatewayEvent::VoiceServerUpdate(_) => {}
            GatewayEvent::CallUpsert(call) => self.store.call_upsert(*call),
            GatewayEvent::VoiceEffect(effect) => self.voice_effect(*effect),
            GatewayEvent::CallDelete(event) => {
                self.declined.remove(&event.channel_id);
                self.store.call_delete(event);
            }
            GatewayEvent::ReadySupplemental(supplemental) => self.store.ready_supplemental(*supplemental),
            GatewayEvent::Presence(presence) => self.store.presence_update(&presence),
            GatewayEvent::MemberList(update) => self.store.member_list_update(*update),
            GatewayEvent::MembersChunk(chunk) => self.store.members_chunk(*chunk),
            GatewayEvent::RelationshipAdd(relationship) | GatewayEvent::RelationshipUpdate(relationship) => {
                self.store.relationship_upsert(*relationship);
            }
            GatewayEvent::RelationshipRemove(relationship) => self.store.relationship_remove(relationship.id),
            GatewayEvent::RecipientAdd(event) => self.store.recipient_add(*event),
            GatewayEvent::RecipientRemove(event) => {
                self.store.recipient_remove(*event);
                self.fix_view();
            }
            GatewayEvent::GuildSettingsUpdate(settings) => self.store.guild_settings_update(*settings),
            GatewayEvent::Stream(info) => self.stream_info(&info),
            // Taken by the session for the stream connection.
            GatewayEvent::StreamServer(_) | GatewayEvent::StreamDelete(_) => {}
        }
    }

    /// Writes the timings for `--bench` runs and closes the window.
    pub fn finish_bench_if_done(&mut self, ctx: &egui::Context) {
        if self.bench_done && self.timings.first_frame.is_some() {
            self.bench_done = false;
            self.finish_bench(ctx);
        }
    }

    fn finish_bench(&mut self, ctx: &egui::Context) {
        let line = format!(
            "first_frame_ms={} content_ms={} ready_ms={} gateway_ms={}\n",
            ms(self.timings.first_frame),
            ms(self.timings.content),
            ms(self.timings.ready),
            ms(self.timings.gateway)
        );
        log_startup(&line);
        print!("{line}");
        self.quit(ctx);
    }

    // ---- Window, tray and settings -----------------------------------------------------------

    /// Runs every tick, also while the window is hidden: the tray icon and the close button.
    pub fn window(&mut self, ctx: &egui::Context) {
        use egui::ViewportCommand;
        if std::mem::take(&mut self.start_hidden) {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.release_memory(ctx);
        }
        if self.trim_at.is_some_and(|at| Instant::now() >= at) {
            self.trim_at = None;
            trim_working_set();
        }
        // A while in the background (a game in front, say), the memory not in use goes back to
        // Windows too. Not in a call or a stream: their audio and video keep running.
        let away = !ctx.input(|i| i.focused) && self.call.is_none() && self.streaming.is_none();
        match self.away_since {
            _ if !away => {
                self.away_since = None;
                self.away_trimmed = false;
            }
            None => {
                self.away_since = Some(Instant::now());
                ctx.request_repaint_after(TRIM_AWAY);
            }
            Some(since) if since.elapsed() >= TRIM_AWAY && !self.away_trimmed => {
                self.away_trimmed = true;
                trim_working_set();
            }
            Some(_) => {}
        }
        // Started again while running: come to the front, as the tray's Open does.
        if crate::instance::take_show() {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
        while let Some(action) = self.tray.as_ref().and_then(Tray::poll) {
            match action {
                TrayAction::Show => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                TrayAction::Quit => self.quit(ctx),
            }
        }
        let hide = self.tray.is_some() && self.settings.close_to_tray && !self.quitting;
        if hide && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.save_snapshot();
            self.release_memory(ctx);
        }
    }

    /// Hidden in the notification area nothing is drawn: every picture leaves memory (they come
    /// back from the disk cache when the window shows), and a moment later, once the textures
    /// are gone, the memory left unused goes back to Windows.
    fn release_memory(&mut self, ctx: &egui::Context) {
        ctx.forget_all_images();
        self.preview_texture = None;
        self.trim_at = Some(Instant::now() + Duration::from_secs(3));
        ctx.request_repaint_after(Duration::from_secs(3));
    }

    pub fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// Quits, and starts the update just installed once everything is saved.
    pub fn restart_for_update(&mut self, ctx: &egui::Context) {
        crate::update::request_restart();
        self.quit(ctx);
    }

    /// The version an update installed, waiting for a restart.
    pub fn update_ready(&self) -> Option<String> {
        match self.updater.as_ref()?.status() {
            crate::update::Status::Ready(version) => Some(version),
            _ => None,
        }
    }

    /// How loud someone plays in calls; 100% is not stored.
    pub fn set_volume(&mut self, user: Id, volume: f32) {
        let mut settings = self.settings.clone();
        let volume = volume.clamp(0.0, crate::audio::MOST_VOLUME);
        if (volume - 1.0).abs() < 0.005 {
            settings.user_volumes.remove(&user.0);
        } else {
            settings.user_volumes.insert(user.0, volume);
        }
        self.set_settings(settings);
    }

    pub fn set_settings(&mut self, settings: Settings) {
        if settings != self.settings {
            if settings.audio() != self.settings.audio() {
                self.send(Command::Audio(settings.audio()));
            }
            if let Some(updater) = &self.updater {
                updater.set_enabled(settings.check_updates);
            }
            if settings.language != self.settings.language {
                crate::i18n::set(settings.language.unwrap_or_else(crate::i18n::Language::of_windows));
                if let Some(tray) = &self.tray {
                    tray.relabel();
                }
            }
            self.settings = settings;
            if !self.demo {
                crate::settings::save(&self.settings);
            }
        }
    }

    pub fn record_first_frame(&mut self) {
        if self.timings.first_frame.is_none() {
            self.timings.first_frame = Some(self.started.elapsed());
        }
    }

    // ---- Navigation ---------------------------------------------------------------------------

    /// Keeps the view on something that exists after the guild list changed.
    fn fix_view(&mut self) {
        match self.view.clone() {
            View::Guild { guild, channel } => match self.store.guild(guild) {
                None => self.view = View::Home { dm: None },
                Some(g) => {
                    let valid = channel.filter(|c| g.channel(*c).is_some());
                    if valid.is_none() {
                        self.view = View::Guild { guild, channel: g.first_text_channel() };
                    }
                }
            },
            View::Home { dm: Some(dm) } if self.store.dm(dm).is_none() => self.view = View::Home { dm: None },
            View::Home { .. } => {}
        }
    }

    pub fn open_home(&mut self) {
        let dm = self.store.dms.first().map(|c| c.id);
        let remembered = self.last_channels.get(&Id(0)).copied().filter(|id| self.store.dm(*id).is_some());
        self.view = View::Home { dm: remembered.or(dm) };
        self.open_current();
    }

    pub fn open_guild(&mut self, guild: Id) {
        let Some(g) = self.store.guild(guild) else { return };
        let remembered = self.last_channels.get(&guild).copied().filter(|c| g.channel(*c).is_some_and(|c| c.is_text()));
        self.view = View::Guild { guild, channel: remembered.or_else(|| g.first_text_channel()) };
        self.open_current();
    }

    pub fn open_dm(&mut self, channel: Id) {
        self.view = View::Home { dm: Some(channel) };
        self.open_current();
    }

    /// The view of the call the account is in: a voice channel's tiles, or the direct message.
    pub fn open_call_view(&mut self) {
        let Some(call) = self.call.clone() else { return };
        match call.guild {
            Some(guild) => {
                self.view = View::Guild { guild, channel: Some(call.channel) };
                self.open_current();
            }
            None => self.open_dm(call.channel),
        }
    }

    /// The channel's messages were asked for in this run.
    pub fn is_opened(&self, channel: Id) -> bool {
        self.opened.contains(&channel)
    }

    pub fn open_channel(&mut self, channel: Id) {
        self.view = match self.view {
            View::Home { .. } => View::Home { dm: Some(channel) },
            View::Guild { guild, .. } => View::Guild { guild, channel: Some(channel) },
        };
        self.open_current();
    }

    /// Loads the channel on screen (once per run) and remembers it.
    fn open_current(&mut self) {
        let Some(channel) = self.view.channel() else { return };
        if self.store.channel(channel).is_some_and(|c| c.is_voice()) {
            // A voice channel's view has no messages to load.
            return;
        }
        self.last_channels.insert(self.view.guild().unwrap_or(Id(0)), channel);
        self.remember(channel);
        self.focus_composer = true;
        if self.auth != Auth::LoggedIn || self.connection != Connection::Online {
            return;
        }
        let guild = self.view.guild();
        if self.listed_guild != guild {
            // Another guild: only its member list stays in memory, and it is subscribed to again
            // (the gateway unsubscribes the one left).
            self.listed_guild = guild;
            self.store.show_member_list(guild);
            self.watched_members = None;
            if let Some(guild) = guild.filter(|_| self.opened.contains(&channel)) {
                // `OpenChannel` below, which subscribes, runs only for channels not opened yet.
                self.send(Command::WatchMembers { guild, channel, ranges: vec![[0, 99]] });
            }
        }
        if self.opened.insert(channel) {
            self.store.log(channel).loading = true;
            self.send(Command::OpenChannel { guild: self.view.guild(), channel });
        } else if let Some(last) = self.store.log(channel).messages.keys().next_back().copied() {
            self.acknowledge(channel, last);
        }
        self.schedule_save(Duration::from_secs(3));
    }

    /// Keeps the messages of the channels opened lately; those of older ones leave memory and
    /// load again when opened. The channel left keeps only its latest page.
    fn remember(&mut self, channel: Id) {
        if let Some(left) = self.recent.front().copied().filter(|c| *c != channel) {
            self.store.trim_log(left, PAGE as usize);
        }
        self.recent.retain(|c| *c != channel);
        self.recent.push_front(channel);
        while self.recent.len() > KEEP_LOGS {
            let Some(old) = self.recent.pop_back() else { break };
            if self.store.forget_log(old) {
                self.opened.remove(&old);
            }
        }
    }

    pub fn load_older(&mut self, channel: Id) {
        let log = self.store.log(channel);
        if log.loading || log.reached_start {
            return;
        }
        let Some(oldest) = log.messages.keys().next().copied() else { return };
        log.loading = true;
        self.send(Command::LoadMessages { channel, before: Some(oldest) });
    }

    /// "Mark As Read" from a channel's menu: up to its latest message.
    /// Adds or takes back the account's reaction, shown at once.
    pub fn react(&mut self, channel: Id, message: Id, emoji: crate::discord::model::Emoji, add: bool) {
        let Some(me) = self.store.me_id() else { return };
        let event = crate::discord::model::ReactionEvent { user_id: me, channel_id: channel, message_id: message, emoji: emoji.clone() };
        self.store.reaction(event, add);
        if !self.demo {
            self.send(Command::React { channel, message, emoji, add });
        }
    }

    /// Mutes or unmutes a server's notifications.
    pub fn mute_guild(&mut self, guild: Id, muted: bool) {
        self.store.set_guild_muted(guild, muted);
        if !self.demo {
            self.send(Command::SetMuted { guild: Some(guild), channel: None, muted });
        }
    }

    /// Mutes or unmutes a channel, or a direct message (`guild: None`).
    pub fn mute_channel(&mut self, guild: Option<Id>, channel: Id, muted: bool) {
        self.store.set_channel_muted(channel, muted);
        if !self.demo {
            self.send(Command::SetMuted { guild, channel: Some(channel), muted });
        }
    }

    /// Mutes or unmutes someone in calls, for this account only.
    pub fn mute_user(&mut self, user: Id, muted: bool) {
        let mut settings = self.settings.clone();
        if muted {
            settings.muted_users.insert(user.0);
        } else {
            settings.muted_users.remove(&user.0);
        }
        self.set_settings(settings);
    }

    /// Asks for someone's profile unless it is known or on its way.
    pub fn ask_profile(&mut self, user: Id, guild: Option<Id>) {
        if self.demo || self.profiles.contains_key(&user) {
            return;
        }
        // A handful at most; they are only for the cards opened.
        if self.profiles.len() >= 32 {
            self.profiles.clear();
        }
        self.profiles.insert(user, None);
        self.send(Command::FetchProfile { user, guild });
    }

    pub fn mark_read(&mut self, channel: Id) {
        if let Some(last) = self.store.channel(channel).and_then(|c| c.last_message_id) {
            self.acknowledge(channel, last);
        }
    }

    fn acknowledge(&mut self, channel: Id, message: Id) {
        let unread = self.store.channel(channel).is_some_and(|c| self.store.is_unread(c)) || self.store.mentions(channel) > 0;
        self.store.mark_read(channel, message);
        if unread {
            self.send(Command::Ack { channel, message });
        }
    }

    // ---- Composer -----------------------------------------------------------------------------

    pub fn send_message(&mut self, channel: Id, content: String) {
        let mentions = self.mentions.remove(&channel).unwrap_or_default();
        let content = crate::ui::mentions::wire(content.trim(), &mentions);
        let files = self.attachments.remove(&channel).unwrap_or_default();
        self.last_paste.remove(&channel);
        if content.is_empty() && files.is_empty() {
            return;
        }
        let nonce = Id::now().to_string();
        let progress = Progress::new(files.iter().map(|f| f.size).sum());
        let (reply, answered) = self.take_reply(channel);
        self.store.log(channel).pending.push(Pending {
            nonce: nonce.clone(),
            content: content.clone(),
            error: None,
            files: files.iter().map(|f| f.name.clone()).collect(),
            progress: (!files.is_empty()).then(|| progress.clone()),
            reply: answered,
        });
        self.last_typing = None;
        self.send(Command::Send { channel, content, nonce, files, stickers: Vec::new(), progress, reply });
    }

    /// Posts a GIF's link on its own, leaving the draft and its files for the next message, as
    /// Discord's picker does; it answers the message being replied to.
    pub fn send_link(&mut self, channel: Id, link: String) {
        let nonce = Id::now().to_string();
        let (reply, answered) = self.take_reply(channel);
        self.store.log(channel).pending.push(Pending { nonce: nonce.clone(), content: link.clone(), reply: answered, ..Default::default() });
        self.last_typing = None;
        self.send(Command::Send { channel, content: link, nonce, files: Vec::new(), stickers: Vec::new(), progress: Progress::new(0), reply });
    }

    /// Sends a sticker as a message of its own, as a reply when one is being written.
    pub fn send_sticker(&mut self, channel: Id, sticker: &crate::discord::model::Sticker) {
        let nonce = Id::now().to_string();
        let shown = t!("Sticker: {name}", name = sticker.name);
        let (reply, answered) = self.take_reply(channel);
        self.store.log(channel).pending.push(Pending { nonce: nonce.clone(), content: shown, reply: answered, ..Default::default() });
        self.last_typing = None;
        let progress = Progress::new(0);
        self.send(Command::Send { channel, content: String::new(), nonce, files: Vec::new(), stickers: vec![sticker.id], progress, reply });
    }

    /// The reply the next message of a channel carries, and the message it answers (shown above
    /// it while it is sent); the message box is no longer replying after it.
    fn take_reply(&mut self, channel: Id) -> (Option<ReplyTo>, Option<Box<Message>>) {
        let Some(reply) = self.replies.remove(&channel) else { return (None, None) };
        let guild = self.store.channel(channel).and_then(|c| c.guild_id);
        (Some(reply.target(guild)), Some(reply.message))
    }

    /// Up in an empty message box: the account's newest message there goes into editing.
    pub fn edit_last(&mut self, channel: Id) -> bool {
        let Some(message) = self.store.last_editable(channel) else { return false };
        self.editing = Some(crate::ui::compose::Editing::new(message));
        true
    }

    /// Enter or Escape in the message being edited.
    pub fn finish_edit(&mut self, done: crate::ui::compose::Done) {
        use crate::ui::compose::{DeleteAsk, Done, Outcome};
        let Some(editing) = self.editing.take() else { return };
        match (done, editing.outcome()) {
            (Done::Cancel, _) | (Done::Save, Outcome::Unchanged) => {}
            (Done::Save, Outcome::Save(content)) => self.save_edit(editing.channel, editing.message, content),
            (Done::Save, Outcome::AskDelete) => {
                // Saving nothing deletes the message, as in Discord: ask first, and go on editing
                // if the answer is no.
                if let Some(message) = self.store.message(editing.channel, editing.message) {
                    self.delete_ask = Some(DeleteAsk::new(message));
                }
                self.editing = Some(editing);
                return;
            }
        }
        self.focus_composer = true;
    }

    /// Changes a message's text at once (as Discord does), then on Discord; the old text comes
    /// back if Discord refuses.
    pub fn save_edit(&mut self, channel: Id, message: Id, content: String) {
        let Some(old) = self.store.message(channel, message) else { return };
        let before = (old.content.clone(), old.edited_timestamp.clone());
        let now = chrono::Utc::now().to_rfc3339();
        self.store.message_update(MessageUpdate { id: message, channel_id: channel, content: Some(content.clone()), edited_timestamp: Some(now), ..Default::default() });
        if !self.demo {
            self.edits_sent.insert(message, before);
            self.send(Command::EditMessage { channel, message, content });
        }
    }

    fn edited(&mut self, channel: Id, message: Id, result: Result<Box<Message>, String>) {
        let before = self.edits_sent.remove(&message);
        match result {
            // Discord's copy: the edit time it keeps and embeds of new links.
            Ok(saved) => self.store.message_update(MessageUpdate {
                id: message,
                channel_id: channel,
                content: Some(saved.content),
                edited_timestamp: saved.edited_timestamp,
                embeds: Some(saved.embeds),
                attachments: Some(saved.attachments),
            }),
            Err(error) => {
                if let Some((content, edited)) = before {
                    self.store.message_update(MessageUpdate { id: message, channel_id: channel, content: Some(content), ..Default::default() });
                    if let Some(shown) = self.store.logs.get_mut(&channel).and_then(|log| log.messages.get_mut(&message)) {
                        shown.edited_timestamp = edited;
                    }
                }
                self.notify(t!("Could not edit the message: {error}", error = error));
            }
        }
    }

    /// Deletes a message: it leaves the chat at once, and comes back if Discord refuses.
    pub fn delete_message(&mut self, channel: Id, message: Id) {
        self.forget_deleted(vec![message]);
        if self.demo {
            self.store.message_delete(MessageDelete { id: Some(message), ids: Vec::new(), channel_id: channel });
            return;
        }
        if let Some(taken) = self.store.take_message(channel, message) {
            self.deleting.insert(message, taken);
        }
        self.send(Command::DeleteMessage { channel, message });
    }

    /// Messages gone: no reply, edit or question about them stays open.
    fn forget_deleted(&mut self, ids: Vec<Id>) {
        self.replies.retain(|_, reply| !ids.contains(&reply.message.id));
        if self.editing.as_ref().is_some_and(|editing| ids.contains(&editing.message)) {
            self.editing = None;
            self.focus_composer = true;
        }
        if self.delete_ask.as_ref().is_some_and(|ask| ids.contains(&ask.message.id)) {
            self.delete_ask = None;
        }
        for id in &ids {
            self.deleting.remove(id);
        }
    }

    /// Starts a GIF search, unless the same one is already showing or on its way.
    pub fn search_gifs(&mut self, query: crate::gifs::Query) {
        if self.gifs.query.as_ref().is_some_and(|current| current.same_search(&query)) {
            return;
        }
        let key = self.gif_keys.get(&query.provider.name).cloned();
        self.gifs.request += 1;
        self.gifs.query = Some(query.clone());
        self.gifs.page = crate::gifs::Page::default();
        self.gifs.error = None;
        self.gifs.loading = true;
        if let Some(searcher) = &self.gif_searcher {
            searcher.start(self.gifs.request, query, key);
        }
    }

    /// The next page of the GIF search on screen.
    pub fn more_gifs(&mut self) {
        if self.gifs.loading || !self.gifs.page.more {
            return;
        }
        let Some(mut query) = self.gifs.query.clone() else { return };
        query.page += 1;
        let key = self.gif_keys.get(&query.provider.name).cloned();
        self.gifs.request += 1;
        self.gifs.query = Some(query.clone());
        self.gifs.loading = true;
        if let Some(searcher) = &self.gif_searcher {
            searcher.start(self.gifs.request, query, key);
        }
    }

    /// Adds files to the next message of a channel (at most 10, as Discord allows).
    pub fn attach(&mut self, channel: Id, files: Vec<OutgoingFile>) {
        let list = self.attachments.entry(channel).or_default();
        let room = 10usize.saturating_sub(list.len());
        if files.len() > room {
            self.notice = Some((t!("Up to 10 files per message.").into(), Instant::now() + Duration::from_secs(6)));
        }
        self.attachments.entry(channel).or_default().extend(files.into_iter().take(room));
        self.focus_composer = true;
    }

    /// Tells Discord the account is typing, at most every 8 seconds, as the web client does.
    pub fn typing(&mut self, channel: Id) {
        let due = match self.last_typing {
            Some((last_channel, at)) => last_channel != channel || at.elapsed() > Duration::from_secs(8),
            None => true,
        };
        if due {
            self.last_typing = Some((channel, Instant::now()));
            self.send(Command::Typing(channel));
        }
    }

    pub fn logout(&mut self) {
        if let Some(me) = self.store.me.as_ref().map(|me| me.id) {
            self.forget_account(me);
        }
        self.send(Command::Logout);
    }

    // ---- Accounts -----------------------------------------------------------------------------

    /// Keeps the account in use in the list (its name and picture) and its token for switching.
    fn remember_account(&mut self) {
        let Some(me) = self.store.me.as_ref() else { return };
        if self.demo || self.bench {
            return;
        }
        if crate::accounts::remember(&mut self.accounts, crate::accounts::Account::from_user(me)) {
            crate::accounts::save(&self.accounts);
        }
        self.send(Command::RememberAccount(me.id));
    }

    /// Takes an account off this PC: its entry and its kept token.
    pub fn forget_account(&mut self, id: Id) {
        if crate::accounts::forget(&mut self.accounts, id) && !self.demo {
            crate::accounts::save(&self.accounts);
        }
        if !self.demo {
            let _ = std::fs::remove_file(cache::data_dir().join(crate::accounts::folders_file(id)));
            self.send(Command::ForgetAccount(id));
        }
    }

    /// Logs in to another kept account; the one in use stays kept.
    pub fn switch_account(&mut self, id: Id) {
        if self.store.me.as_ref().is_some_and(|me| me.id == id) || self.demo {
            return;
        }
        self.adding_account = false;
        self.settings_open = false;
        self.send(Command::StopQr);
        self.send(Command::CancelLogin);
        self.switching = Some(id);
        self.send(Command::SwitchAccount(id));
    }

    /// Shows the login screen over the app to add another account.
    pub fn add_account(&mut self) {
        if self.demo {
            self.adding_account = true;
            return;
        }
        self.adding_account = true;
        self.settings_open = false;
        self.login = crate::ui::login::Form::default();
        self.qr = QrState::Starting;
        self.send(Command::StartQr);
    }

    pub fn cancel_adding_account(&mut self) {
        self.adding_account = false;
        self.login = crate::ui::login::Form::default();
        self.show_token_input = false;
        self.token_input.clear();
        self.send(Command::StopQr);
        self.send(Command::CancelLogin);
    }

    fn login_event(&mut self, event: crate::session::LoginEvent) {
        use crate::session::LoginEvent;
        use crate::ui::login::Step;
        match event {
            LoginEvent::Captcha => self.login.step = Step::Captcha,
            LoginEvent::Mfa { app, sms, backup } => {
                let method = if app {
                    crate::discord::rest::MfaMethod::App
                } else if backup {
                    crate::discord::rest::MfaMethod::Backup
                } else {
                    // Only a text message: send it right away.
                    self.send(Command::MfaSendSms);
                    crate::discord::rest::MfaMethod::Sms
                };
                self.login.step = Step::Mfa { app, sms, backup, method, phone: None };
                self.login.working = false;
                self.login.error = None;
                self.login.code.clear();
            }
            LoginEvent::SmsSent(number) => {
                if let Step::Mfa { phone, .. } = &mut self.login.step {
                    *phone = Some(number);
                }
            }
            LoginEvent::Failed(message) => {
                if self.login.step == Step::Captcha {
                    self.login.step = Step::Password;
                }
                self.login.working = false;
                self.login.error = Some(message);
            }
        }
    }

    /// Clears what belongs to the account that was shown, before another one's arrives: its
    /// servers and messages, drafts, open windows and cached profiles. Its rail layout is kept
    /// for when it comes back.
    fn forget_account_data(&mut self) {
        if let Some(me) = self.store.me.as_ref().map(|me| me.id)
            && !self.demo
            && self.accounts.iter().any(|a| a.id == me)
        {
            cache::save_folders_to(&crate::accounts::folders_file(me), &self.folders);
        }
        self.account_changed = true;
        self.store = Store::default();
        self.view = View::default();
        self.last_channels.clear();
        self.drafts.clear();
        self.mentions.clear();
        // A profile being written belongs to that account, never to the next one.
        self.profile_editor = None;
        self.mention_popup = None;
        self.replies.clear();
        self.editing = None;
        self.delete_ask = None;
        self.edits_sent.clear();
        self.deleting.clear();
        self.attachments.clear();
        self.last_paste.clear();
        self.opened.clear();
        self.listed_guild = None;
        self.watched_members = None;
        self.profiles.clear();
        self.profile = None;
        self.full_profile = None;
        self.viewer = None;
        self.confirm = None;
        self.group_picker = None;
        self.join = None;
        self.opening_guild = None;
        self.emoji_picker = None;
        self.expressions = None;
        self.sticker_packs = None;
        self.packs_asked = false;
        self.share = None;
        self.call = None;
        self.declined.clear();
        self.friends = Default::default();
        if !self.demo {
            cache::clear();
        }
    }

    pub fn login_with_token(&mut self) {
        let token = std::mem::take(&mut self.token_input);
        self.send(Command::StopQr);
        self.send(Command::LoginWithToken(token));
    }

    // ---- Snapshot -----------------------------------------------------------------------------

    fn schedule_save(&mut self, after: Duration) {
        let at = Instant::now() + after;
        if self.save_after.is_none_or(|current| current > at) {
            self.save_after = Some(at);
        }
    }

    pub fn save_snapshot(&self) {
        if self.demo || self.auth != Auth::LoggedIn || self.store.me.is_none() {
            return;
        }
        let mut recent: Vec<Id> = self.last_channels.values().copied().collect();
        if let Some(current) = self.view.channel() {
            recent.retain(|c| *c != current);
            recent.insert(0, current);
        }
        let logs = recent
            .into_iter()
            .take(12)
            .filter_map(|channel| {
                let log = self.store.logs.get(&channel)?;
                let messages: Vec<Message> = log.messages.values().rev().take(PAGE as usize).rev().cloned().collect();
                (!messages.is_empty()).then_some((channel, messages))
            })
            .collect();
        cache::save(Snapshot {
            version: 0,
            me: self.store.me.clone(),
            guilds: self.store.guilds.clone(),
            dms: self.store.dms.clone(),
            reads: self.store.reads.clone(),
            muted_channels: self.store.muted_channels.clone(),
            logs,
            view: self.view.clone(),
            last_channels: self.last_channels.clone(),
        });
    }
}

fn ms(duration: Option<Duration>) -> String {
    duration.map(|d| d.as_millis().to_string()).unwrap_or_else(|| "-".into())
}

pub fn log_startup(line: &str) {
    use std::io::Write;
    let path = cache::data_dir().join("startup.log");
    let _ = std::fs::create_dir_all(cache::data_dir());
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = write!(file, "{} {line}", cache::now_secs());
    }
}

impl App {
    /// `--demo`: fills the window with made-up content and never touches the network.
    pub fn enter_demo(&mut self) {
        self.demo = true;
        self.view = crate::demo::fill(&mut self.store);
        self.accounts = crate::demo::accounts(&self.store);
        self.call = Some(crate::demo::call());
        self.sounds = crate::demo::sounds();
        self.sharing.doing = crate::demo::doing();
        self.sync_folders(false);
        if let Some(folder) = self.folders.new_folder(Id(20)) {
            self.folders.move_to_folder(Id(30), folder);
            self.folders.rename(folder, "Weekend");
        }
        self.auth = Auth::LoggedIn;
        self.connection = Connection::Online;
        self.timings.ready = Some(self.started.elapsed());
    }
}

/// How long the window stays in the background before its unused memory goes back to Windows.
const TRIM_AWAY: Duration = Duration::from_secs(30);

/// Lets Windows take back the pages the process is not using; they come back on demand. Windows
/// does the same for minimized windows, but not for hidden or background ones.
fn trim_working_set() {
    #[cfg(windows)]
    // SAFETY: the pseudo-handle of the current process is always valid; (-1, -1) only asks
    // Windows to trim, it changes no limits.
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

impl App {
    /// `--screenshot <file>`: saves the window as a PNG a few seconds after startup, then exits.
    pub fn screenshot_tick(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        if self.started.elapsed() < Duration::from_secs(4) {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        self.screenshot = None;
        self.quitting = true;
        let ctx_for_close = ctx.clone();
        let callback = egui::ScreenshotCallback::new(move |image| {
            let [w, h] = image.resolution();
            let bytes: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
            if let Some(buffer) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                let _ = buffer.save(&path);
            }
            ctx_for_close.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx_for_close.request_repaint();
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(callback));
        ctx.request_repaint();
    }
}

/// A stream's newest picture on the GPU, uploaded into `slot` when it changed. Asking keeps
/// pictures coming (small ones at least; views ask for their drawn size with `want`), and a
/// picture the stream let go of leaves the GPU too.
fn refresh_texture(ctx: &egui::Context, preview: &stream::Preview, slot: &mut Option<(u64, egui::TextureHandle)>, name: &str) -> Option<egui::TextureHandle> {
    preview.want(1);
    let seen = slot.as_ref().map_or(0, |(serial, _)| *serial);
    if let Some(frame) = preview.newer_than(seen) {
        if frame.width == 0 {
            *slot = None;
            return None;
        }
        let image = egui::ColorImage::from_rgba_unmultiplied([frame.width as usize, frame.height as usize], &frame.rgba);
        match slot {
            Some((serial, texture)) => {
                texture.set(image, egui::TextureOptions::LINEAR);
                *serial = frame.serial;
            }
            None => *slot = Some((frame.serial, ctx.load_texture(name, image, egui::TextureOptions::LINEAR))),
        }
    }
    slot.as_ref().map(|(_, texture)| texture.clone())
}

#[cfg(test)]
mod tests {
    use crate::app::call_chime;
    use crate::chimes::Chime;
    use crate::discord::model::Id;

    #[test]
    fn a_call_sounds_only_for_who_comes_and_goes() {
        let (call, other) = (Id(1), Id(2));
        assert_eq!(call_chime(None, Some(call), call), Some(Chime::Joined));
        assert_eq!(call_chime(Some(other), Some(call), call), Some(Chime::Joined));
        assert_eq!(call_chime(Some(call), None, call), Some(Chime::Left));
        assert_eq!(call_chime(Some(call), Some(other), call), Some(Chime::Left));
        // A mute, or someone in another channel.
        assert_eq!(call_chime(Some(call), Some(call), call), None);
        assert_eq!(call_chime(None, Some(other), call), None);
    }
}
