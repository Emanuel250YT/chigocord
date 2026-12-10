//! The application state between frames: the store, what is on screen, and the event pump that
//! applies network events before each frame.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::cache::{self, Snapshot};
use crate::discord::gateway::GatewayEvent;
use crate::discord::model::{Id, Message};
use crate::discord::remote_auth::QrEvent;
use crate::folders::Layout;
use crate::session::{Command, Event, PAGE};
use crate::state::{Pending, Store, View};
use crate::uploads::{OutgoingFile, Progress};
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

/// The account's own call, as this client sees it.
#[derive(Clone, Debug)]
pub struct Call {
    /// `None` for a direct-message call.
    pub guild: Option<Id>,
    pub channel: Id,
    pub state: CallState,
    /// Who is talking in it right now.
    pub speaking: HashSet<Id>,
}

/// Startup timings, shown in the header and written to `startup.log`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Timings {
    pub first_frame: Option<Duration>,
    pub content: Option<Duration>,
    pub ready: Option<Duration>,
    pub gateway: Option<Duration>,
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
    pub view: View,
    pub last_channels: HashMap<Id, Id>,
    pub collapsed: HashSet<Id>,
    pub drafts: HashMap<Id, String>,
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
    pub muted: bool,
    pub deafened: bool,
    /// `--bench`: the measured moment happened; close after the next frame is on screen.
    bench_done: bool,
    last_typing: Option<(Id, Instant)>,
    /// The channel whose latest page was requested in this run.
    opened: HashSet<Id>,
    save_after: Option<Instant>,
}

impl App {
    pub fn new(
        started: Instant,
        bench: bool,
        commands: UnboundedSender<Command>,
        events: Receiver<Event>,
        snapshot: Receiver<Option<Snapshot>>,
    ) -> Self {
        let saved_folders = cache::load_folders();
        Self {
            folders_saved: saved_folders.is_some(),
            folders: saved_folders.unwrap_or_default(),
            folder_rename: None,
            call: None,
            declined: HashSet::new(),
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
            view: View::default(),
            last_channels: HashMap::new(),
            collapsed: HashSet::new(),
            drafts: HashMap::new(),
            attachments: HashMap::new(),
            notice: None,
            focus_composer: false,
            screenshot: None,
            demo: false,
            bench_done: false,
            last_typing: None,
            opened: HashSet::new(),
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
        if self.save_after.is_some_and(|at| Instant::now() >= at) {
            self.save_after = None;
            self.save_snapshot();
        }
    }

    fn apply(&mut self, event: Event, ctx: &egui::Context) {
        match event {
            Event::LoggedIn(true) => {
                self.auth = Auth::LoggedIn;
                self.connection = Connection::Connecting;
                self.qr_texture = None;
            }
            Event::LoggedIn(false) => {
                self.auth = Auth::LoggedOut;
                self.connection = Connection::Offline;
                // Whatever the cache restored belongs to a login that no longer exists.
                if self.store.me.is_some() {
                    self.store = Store::default();
                    self.view = View::default();
                    cache::clear();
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
            Event::Messages { channel, before, result } => match result {
                Ok(messages) => {
                    let newest = messages.first().map(|m| m.id);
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
            Event::Notice(text) => self.notify(text),
            Event::FilesPicked { channel, files } => self.attach(channel, files),
            Event::Voice(event) => self.voice(event),
        }
    }

    fn voice(&mut self, event: VoiceEvent) {
        match event {
            VoiceEvent::Joining { guild, channel } => {
                let speaking = self.call.take().filter(|c| c.channel == channel).map(|c| c.speaking).unwrap_or_default();
                self.call = Some(Call { guild, channel, state: CallState::Connecting, speaking });
            }
            VoiceEvent::Left(reason) => {
                self.call = None;
                if let Some(reason) = reason {
                    self.notify(reason);
                }
            }
            VoiceEvent::State(state) => {
                if let CallState::Failed(reason) = &state {
                    self.notify(reason.clone());
                }
                if let Some(call) = &mut self.call {
                    call.state = state;
                }
            }
            VoiceEvent::Speaking(speaking) => {
                if let Some(call) = &mut self.call {
                    call.speaking = speaking;
                }
            }
            VoiceEvent::Notice(text) => self.notify(text),
        }
    }

    /// Joins a server voice channel, or a direct message's call (answering it if it rings).
    pub fn join_voice(&mut self, guild: Option<Id>, channel: Id) {
        if self.call.as_ref().is_some_and(|c| c.channel == channel) {
            return;
        }
        self.send(Command::JoinVoice { guild, channel });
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
                let discord_folders = ready.user_settings.as_ref().map(|s| s.guild_folders.clone()).unwrap_or_default();
                if !self.folders_saved && !discord_folders.is_empty() {
                    self.folders = Layout::from_discord(&discord_folders);
                }
                self.store.apply_ready(*ready);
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
            GatewayEvent::LoggedOut => self.notify("Discord ended this session. Log in again."),
            GatewayEvent::Fatal(reason) => self.connection = Connection::Failed(reason),
            GatewayEvent::MessageCreate(message) => {
                let channel = message.channel_id;
                let id = message.id;
                self.store.message_create(*message, viewing);
                if viewing == Some(channel) && ctx.input(|i| i.focused) {
                    self.acknowledge(channel, id);
                }
            }
            GatewayEvent::MessageUpdate(update) => self.store.message_update(*update),
            GatewayEvent::MessageDelete(event) => self.store.message_delete(event),
            GatewayEvent::ReactionAdd(event) => self.store.reaction(event, true),
            GatewayEvent::ReactionRemove(event) => self.store.reaction(event, false),
            GatewayEvent::Typing(event) => self.store.typing_start(event),
            GatewayEvent::MessageAck(ack) => self.store.message_ack(ack),
            GatewayEvent::GuildCreate(guild) => {
                self.store.guild_create(*guild);
                self.sync_folders(self.folders_saved);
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
            GatewayEvent::MemberUpdate(event) => self.store.member_update(event),
            GatewayEvent::VoiceStateUpdate(state) => self.store.voice_state_update(*state),
            // Taken by the session for the voice connection.
            GatewayEvent::VoiceServerUpdate(_) => {}
            GatewayEvent::CallUpsert(call) => self.store.call_upsert(*call),
            GatewayEvent::CallDelete(event) => {
                self.declined.remove(&event.channel_id);
                self.store.call_delete(event);
            }
        }
    }

    /// Writes the timings for `--bench` runs and closes the window.
    pub fn finish_bench_if_done(&mut self, ctx: &egui::Context) {
        if self.bench_done && self.timings.first_frame.is_some() {
            self.bench_done = false;
            self.finish_bench(ctx);
        }
    }

    fn finish_bench(&self, ctx: &egui::Context) {
        let line = format!(
            "first_frame_ms={} content_ms={} ready_ms={} gateway_ms={}\n",
            ms(self.timings.first_frame),
            ms(self.timings.content),
            ms(self.timings.ready),
            ms(self.timings.gateway)
        );
        log_startup(&line);
        print!("{line}");
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
        self.last_channels.insert(self.view.guild().unwrap_or(Id(0)), channel);
        self.focus_composer = true;
        if self.auth != Auth::LoggedIn || self.connection != Connection::Online {
            return;
        }
        if self.opened.insert(channel) {
            self.store.log(channel).loading = true;
            self.send(Command::OpenChannel { guild: self.view.guild(), channel });
        } else if let Some(last) = self.store.log(channel).messages.keys().next_back().copied() {
            self.acknowledge(channel, last);
        }
        self.schedule_save(Duration::from_secs(3));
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

    fn acknowledge(&mut self, channel: Id, message: Id) {
        let unread = self.store.channel(channel).is_some_and(|c| self.store.is_unread(c)) || self.store.mentions(channel) > 0;
        self.store.mark_read(channel, message);
        if unread {
            self.send(Command::Ack { channel, message });
        }
    }

    // ---- Composer -----------------------------------------------------------------------------

    pub fn send_message(&mut self, channel: Id, content: String) {
        let content = content.trim().to_owned();
        let files = self.attachments.remove(&channel).unwrap_or_default();
        if content.is_empty() && files.is_empty() {
            return;
        }
        let nonce = Id::now().to_string();
        let progress = Progress::new(files.iter().map(|f| f.size).sum());
        self.store.log(channel).pending.push(Pending {
            nonce: nonce.clone(),
            content: content.clone(),
            error: None,
            files: files.iter().map(|f| f.name.clone()).collect(),
            progress: (!files.is_empty()).then(|| progress.clone()),
        });
        self.last_typing = None;
        self.send(Command::Send { channel, content, nonce, files, progress });
    }

    /// Adds files to the next message of a channel (at most 10, as Discord allows).
    pub fn attach(&mut self, channel: Id, files: Vec<OutgoingFile>) {
        let list = self.attachments.entry(channel).or_default();
        let room = 10usize.saturating_sub(list.len());
        if files.len() > room {
            self.notice = Some(("Up to 10 files per message.".into(), Instant::now() + Duration::from_secs(6)));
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
        self.send(Command::Logout);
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
        self.call = Some(crate::demo::call());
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

impl App {
    /// `--screenshot <file>`: saves the window as a PNG a few seconds after startup, then exits.
    pub fn screenshot_tick(&mut self, ctx: &egui::Context) {
        let Some(path) = self.screenshot.clone() else { return };
        if self.started.elapsed() < Duration::from_secs(4) {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        self.screenshot = None;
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
