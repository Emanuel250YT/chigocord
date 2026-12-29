//! The network side of the app, on the tokio runtime: login, the gateway connection and REST
//! calls. The UI sends `Command`s and receives `Event`s; it never blocks on the network.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::activity::Tracker;
use crate::discord::gateway::{self, GatewayCommand, GatewayEvent};
use crate::discord::model::{Channel, Collectible, CustomStatus, Emoji, Id, Invite, Message, User, UserProfile};
use crate::discord::props::{ClientProps, fetch_build_number};
use crate::discord::remote_auth::{self, QrEvent};
use crate::discord::rest::{CaptchaAnswer, MfaMethod, ReplyTo, Rest, RestError};
use crate::secrets;
use crate::stream::{self, StreamEvent};
use crate::uploads::{self, OutgoingFile, Progress};
use crate::voice::{self, Link, VoiceEvent};

#[derive(Debug)]
pub enum Command {
    StartQr,
    StopQr,
    LoginWithToken(String),
    Logout,
    /// Logs in with an email or phone number and a password; `Event::Login` tells how it goes.
    PasswordLogin { login: String, password: String },
    /// The second step of a password login: the code, given the way it was asked for.
    MfaCode { method: MfaMethod, code: String },
    /// Asks Discord to text the second step's code.
    MfaSendSms,
    /// Gives up a password login half done.
    CancelLogin,
    /// The ticket of a login waiting for its second step (internal; it stays on this side).
    MfaTicket(String),
    /// Keeps the token in use as this account's, to switch back to it later.
    RememberAccount(Id),
    /// Logs in to an account kept with `RememberAccount`.
    SwitchAccount(Id),
    /// Deletes an account's kept token (logging out of it).
    ForgetAccount(Id),
    /// Asks for Discord's soundboard sounds (`None`) or a server's; they come back as
    /// `Event::Sounds`.
    LoadSounds(Option<Id>),
    /// Plays a soundboard sound for everyone in the call; `guild` is the sound's server.
    SendSound { channel: Id, sound: Id, guild: Option<Id> },
    /// An emoji over the account's tile for everyone in the call.
    VoiceReaction { channel: Id, emoji: Emoji },
    /// Plays a sound someone played, here only, at `volume` (0..1).
    PlaySound { sound: Id, volume: f32 },
    /// A sound downloaded and decoded, ready to play (internal).
    SoundReady(Vec<f32>),
    /// Saves profile changes; the answer comes back as `Event::ProfileSaved`.
    SaveProfile(Box<ProfileChanges>),
    OpenChannel { guild: Option<Id>, channel: Id },
    /// Which rows of a channel's member list to keep live (Discord sends at most these windows).
    WatchMembers { guild: Id, channel: Id, ranges: Vec<[u32; 2]> },
    /// Roles and nicknames of these people in a guild.
    RequestMembers { guild: Id, users: Vec<Id> },
    /// The members of a guild whose name starts like this, to mention them.
    SearchMembers { guild: Id, query: String },
    /// The account's status (`online`, `idle`, `dnd`, `invisible`) and custom status, kept by
    /// Discord for its other clients too.
    SetStatus { status: String, custom: Option<CustomStatus> },
    /// What others see now: the status, the custom one and what the account is doing.
    Presence { status: String, custom: Option<CustomStatus>, activities: Vec<serde_json::Value> },
    /// Looks for what this account is doing on this PC, or stops; it comes back as `Event::Doing`.
    TrackActivity(Option<Box<User>>),
    /// Whether others see what the account is doing, kept by Discord for all its clients.
    ShareActivity(bool),
    /// Opens the direct message with someone; the channel comes back as `Event::DmOpened`.
    OpenDm(Id),
    /// Sends a friend request to a username.
    AddFriend(String),
    /// Accepts someone's friend request, or sends them one.
    Befriend(Id),
    /// Removes a friend, declines or cancels a request, or unblocks.
    Unfriend(Id),
    AddToGroup { channel: Id, user: Id },
    RemoveFromGroup { channel: Id, user: Id },
    Block(Id),
    /// Adds or takes back the account's reaction.
    React { channel: Id, message: Id, emoji: Emoji, add: bool },
    /// Someone's full profile; it comes back as `Event::Profile`.
    FetchProfile { user: Id, guild: Option<Id> },
    /// The decorations, nameplates and effects the account owns; they come back as
    /// `Event::Collectibles`.
    FetchCollectibles,
    /// Mutes or unmutes a server, a channel, or (`guild: None`) a direct message.
    SetMuted { guild: Option<Id>, channel: Option<Id>, muted: bool },
    /// What an invite leads to; it comes back as `Event::Invite`.
    PreviewInvite(String),
    /// Joins the server of an invite already previewed.
    JoinGuild(Box<Invite>),
    LeaveGuild(Id),
    LoadMessages { channel: Id, before: Option<Id> },
    /// Sends a message, as a reply when `reply` says what it answers.
    Send { channel: Id, content: String, nonce: String, files: Vec<OutgoingFile>, stickers: Vec<Id>, progress: Arc<Progress>, reply: Option<ReplyTo> },
    /// Changes the text of one of the account's messages; the answer comes back as `Event::Edited`.
    EditMessage { channel: Id, message: Id, content: String },
    /// Deletes a message; the answer comes back as `Event::Deleted`.
    DeleteMessage { channel: Id, message: Id },
    /// Opens the system file picker; the choice comes back as `Event::FilesPicked`.
    PickFiles(Id),
    Typing(Id),
    Ack { channel: Id, message: Id },
    /// Joins a voice channel, or a direct message's call (`guild: None`), including answering one.
    JoinVoice { guild: Option<Id>, channel: Id },
    /// Starts a call in a direct message and rings the others.
    StartCall(Id),
    /// Rings these people for the call going on in a group.
    Ring { channel: Id, users: Vec<Id> },
    DeclineCall(Id),
    LeaveVoice,
    SetMute(bool),
    SetDeaf(bool),
    /// Microphone, speakers and voice gate from the settings.
    Audio(crate::audio::Prefs),
    /// The account's own voice details from the gateway connection (internal).
    Voice(voice::Update),
    /// Go Live in the call the account is in.
    StartStream(stream::Request),
    StopStream,
    /// Watches `streamer`'s stream in the call the account is in; pictures go to `preview`.
    WatchStream { streamer: Id, preview: Arc<stream::Preview> },
    StopWatching,
    /// A piece of a watched stream's sound, for the call's speakers.
    StreamSound { user: Id, stereo: Vec<f32> },
    /// The account's own stream details, and the stream task's reports (internal).
    Stream(stream::Update),
}

#[derive(Debug)]
pub enum Event {
    /// Whether a saved login was found at startup, or the login state changed.
    LoggedIn(bool),
    Qr(QrEvent),
    /// How a password login goes; it ends with `LoggedIn(true)`.
    Login(LoginEvent),
    /// An account kept on this PC has no token any more: it has to log in again.
    AccountGone(Id),
    /// Profile changes saved (with the account as it is now, when its name or avatar changed),
    /// or why not.
    ProfileSaved(Result<Option<Box<User>>, String>),
    /// Discord's soundboard sounds (`guild: None`) or a server's.
    Sounds { guild: Option<Id>, sounds: Vec<crate::soundboard::Sound> },
    Gateway(GatewayEvent),
    /// What the account is doing on this PC changed.
    Doing(Vec<crate::activity::Doing>),
    Messages { channel: Id, before: Option<Id>, result: Result<Vec<Message>, String> },
    Sent { channel: Id, nonce: String, result: Result<Box<Message>, String> },
    /// An edit saved (the message as it is now), or why not.
    Edited { channel: Id, message: Id, result: Result<Box<Message>, String> },
    /// A message deleted, or why not.
    Deleted { channel: Id, message: Id, result: Result<(), String> },
    Notice(String),
    FilesPicked { channel: Id, files: Vec<OutgoingFile> },
    Voice(VoiceEvent),
    Stream(StreamEvent),
    Watch(stream::watch::WatchEvent),
    DmOpened(Box<Channel>),
    Profile { user: Id, guild: Option<Id>, result: Result<Arc<UserProfile>, String> },
    /// The decorations, nameplates and effects the account owns.
    Collectibles(Result<Vec<Collectible>, String>),
    Invite { code: String, result: Result<Box<Invite>, String> },
    /// The server just joined, to open once it arrives.
    Joined(Id),
}

/// Changes to the account's profile, by the route that takes them.
#[derive(Debug, Default)]
pub struct ProfileChanges {
    /// `PATCH /users/@me`: `global_name`, `avatar`, the name's style, the decoration and nameplate.
    pub account: serde_json::Map<String, serde_json::Value>,
    /// `PATCH /users/@me/profile`: `pronouns`, `bio`, `banner`, the colors and the effect.
    pub profile: serde_json::Map<String, serde_json::Value>,
    /// The server the last two are for.
    pub guild: Option<Id>,
    /// `PATCH /guilds/{id}/members/@me`: `nick`, `avatar` and what is worn there.
    pub member: serde_json::Map<String, serde_json::Value>,
    /// `PATCH /guilds/{id}/profile/@me`: as `profile`, there.
    pub member_profile: serde_json::Map<String, serde_json::Value>,
}

/// The steps of a password login the UI shows.
#[derive(Clone, Debug, PartialEq)]
pub enum LoginEvent {
    /// Discord wants a captcha, solved in its own window.
    Captcha,
    /// Discord wants a second step; the ways it accepts.
    Mfa { app: bool, sms: bool, backup: bool },
    /// The code was texted to this number, as Discord masks it.
    SmsSent(String),
    Failed(String),
}

pub const PAGE: u8 = 50;

/// Hands events to the UI and wakes it up.
#[derive(Clone)]
pub struct Sink {
    tx: Sender<Event>,
    ctx: Arc<OnceLock<egui::Context>>,
}

impl Sink {
    pub fn send(&self, event: Event) {
        if self.tx.send(event).is_ok()
            && let Some(ctx) = self.ctx.get() {
                ctx.request_repaint();
            }
    }
}

pub fn start(
    runtime: &tokio::runtime::Handle,
    rest: Rest,
    props: Arc<ClientProps>,
    ctx: Arc<OnceLock<egui::Context>>,
    refresh_build: bool,
) -> (UnboundedSender<Command>, Receiver<Event>) {
    let (command_tx, command_rx) = unbounded_channel();
    let (event_tx, event_rx) = channel();
    let sink = Sink { tx: event_tx, ctx };
    runtime.spawn(run(command_rx, command_tx.clone(), sink, rest, props, refresh_build));
    (command_tx, event_rx)
}

struct Connection {
    gateway: JoinHandle<()>,
    forward: JoinHandle<()>,
    commands: UnboundedSender<GatewayCommand>,
}

impl Connection {
    fn stop(self) {
        self.gateway.abort();
        self.forward.abort();
    }
}

/// A login with a password, as discord.com's form does it: a captcha when Discord asks for one,
/// then the token, or the ticket for a second step (sent back as `Command::MfaTicket`).
async fn password_login(rest: &Rest, sink: &Sink, loopback: &UnboundedSender<Command>, login: &str, password: &str) -> Result<Option<String>, String> {
    let wrong = |error: RestError| match error {
        RestError::Unauthorized => t!("Login or password is invalid.").to_owned(),
        other => other.to_string(),
    };
    rest.ensure_fingerprint().await.map_err(wrong)?;
    let answer = match rest.login(login, password, None).await {
        Ok(answer) => answer,
        Err(RestError::Captcha(challenge)) => {
            if challenge.captcha_sitekey.is_empty() {
                return Err(t!("Discord asked for a captcha it didn't describe. Try again, or log in with the QR code.").into());
            }
            sink.send(Event::Login(LoginEvent::Captcha));
            let Some(key) = crate::captcha::solve(&challenge).await else {
                return Err(t!("The captcha window closed before it was solved.").into());
            };
            let answer = CaptchaAnswer { key, rqtoken: challenge.captcha_rqtoken.clone(), session_id: challenge.captcha_session_id.clone() };
            rest.login(login, password, Some(&answer)).await.map_err(|error| match error {
                RestError::Captcha(_) => t!("Discord didn't accept the captcha. Try again.").to_owned(),
                other => wrong(other),
            })?
        }
        Err(error) => return Err(wrong(error)),
    };
    if let Some(token) = answer.token.filter(|token| !token.is_empty()) {
        return Ok(Some(token));
    }
    match answer.ticket {
        Some(ticket) if answer.mfa => {
            let _ = loopback.send(Command::MfaTicket(ticket));
            // An answer that names no method: the app and backup codes are what every account
            // with two-factor authentication has.
            let none_named = !(answer.totp || answer.sms || answer.backup);
            sink.send(Event::Login(LoginEvent::Mfa { app: answer.totp || none_named, sms: answer.sms, backup: answer.backup || none_named }));
            Ok(None)
        }
        _ => Err(t!("Discord didn't finish the login. Try again, or log in with the QR code.").into()),
    }
}

async fn run(
    mut commands: UnboundedReceiver<Command>,
    loopback: UnboundedSender<Command>,
    sink: Sink,
    rest: Rest,
    props: Arc<ClientProps>,
    refresh_build: bool,
) {
    let mut connection: Option<Connection> = None;
    let mut qr: Option<JoinHandle<()>> = None;
    let (voice_tx, mut voice_rx) = unbounded_channel();
    let mut link = Link::new(voice_tx);
    {
        let sink = sink.clone();
        tokio::spawn(async move {
            while let Some(event) = voice_rx.recv().await {
                sink.send(Event::Voice(event));
            }
        });
    }
    let (stream_tx, mut stream_rx) = unbounded_channel();
    let mut streaming = {
        let loopback = loopback.clone();
        stream::Link::new(stream_tx, move |update| {
            let _ = loopback.send(Command::Stream(update));
        })
    };
    {
        let sink = sink.clone();
        tokio::spawn(async move {
            while let Some(event) = stream_rx.recv().await {
                sink.send(Event::Stream(event));
            }
        });
    }
    let (watch_tx, mut watch_rx) = unbounded_channel();
    let mut watcher = {
        let loopback = loopback.clone();
        let sound = loopback.clone();
        stream::Watcher::new(
            watch_tx,
            move |update| {
                let _ = loopback.send(Command::Stream(update));
            },
            move |user, stereo| {
                let _ = sound.send(Command::StreamSound { user, stereo });
            },
        )
    };
    {
        let sink = sink.clone();
        tokio::spawn(async move {
            while let Some(event) = watch_rx.recv().await {
                sink.send(Event::Watch(event));
            }
        });
    }
    let to_gateway = |connection: &Option<Connection>, command: Option<GatewayCommand>| {
        if let (Some(connection), Some(command)) = (connection.as_ref(), command) {
            let _ = connection.commands.send(command);
        }
    };

    // The saved login is read and the gateway dialed while the window is still opening.
    let token = tokio::task::spawn_blocking(secrets::load_token).await.ok().flatten();
    // The token in use, kept here (never in the UI) to remember it as its account's.
    let mut current_token = token.clone();
    let mut login_task: Option<JoinHandle<()>> = None;
    let mut tracker: Option<Tracker> = None;
    let mut mfa_ticket: Option<String> = None;
    // Soundboard files played lately, so a sound played again is not downloaded again.
    let sound_files: Arc<std::sync::Mutex<std::collections::HashMap<Id, Arc<Vec<u8>>>>> = Arc::default();
    match token {
        Some(token) => {
            rest.set_token(Some(token.clone()));
            connection = Some(connect(token, props.clone(), sink.clone(), loopback.clone()));
            sink.send(Event::LoggedIn(true));
        }
        None => sink.send(Event::LoggedIn(false)),
    }

    if refresh_build {
        let http = rest.http().clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            if let Ok(number) = fetch_build_number(&http).await {
                crate::cache::save_build(number);
            }
        });
    }

    while let Some(command) = commands.recv().await {
        match command {
            Command::StartQr => {
                if let Some(task) = qr.take() {
                    task.abort();
                }
                let (tx, mut rx) = unbounded_channel();
                let rest_for_qr = rest.clone();
                let sink = sink.clone();
                let loopback = loopback.clone();
                qr = Some(tokio::spawn(async move {
                    let session = tokio::spawn(remote_auth::run(rest_for_qr, tx));
                    while let Some(event) = rx.recv().await {
                        match event {
                            // The token stays on this side: it goes to the session, not the UI.
                            QrEvent::LoggedIn(token) => {
                                let _ = loopback.send(Command::LoginWithToken(token));
                            }
                            other => sink.send(Event::Qr(other)),
                        }
                    }
                    // A crash ends the session without a final event; without this the login
                    // screen would wait for a code forever.
                    if session.await.is_err_and(|error| error.is_panic()) {
                        sink.send(Event::Qr(QrEvent::Failed("The QR login crashed. Details are in debug.log.".into())));
                    }
                }));
            }
            Command::StopQr => {
                if let Some(task) = qr.take() {
                    task.abort();
                }
            }
            Command::LoginWithToken(token) => {
                let token = token.trim().trim_matches('"').to_owned();
                if token.is_empty() {
                    continue;
                }
                to_gateway(&connection, link.leave());
                if let Some(old) = connection.take() {
                    old.stop();
                }
                let saved = token.clone();
                let stored = tokio::task::spawn_blocking(move || secrets::save_token(&saved)).await.unwrap_or(false);
                if !stored {
                    sink.send(Event::Notice(t!("Could not save the login in Windows Credential Manager; you will need to log in again next time.").into()));
                }
                rest.set_token(Some(token.clone()));
                mfa_ticket = None;
                current_token = Some(token.clone());
                connection = Some(connect(token, props.clone(), sink.clone(), loopback.clone()));
                sink.send(Event::LoggedIn(true));
            }
            Command::Logout => {
                to_gateway(&connection, link.leave());
                if let Some(old) = connection.take() {
                    old.stop();
                }
                let _ = tokio::task::spawn_blocking(secrets::delete_token).await;
                rest.set_token(None);
                current_token = None;
                sink.send(Event::LoggedIn(false));
            }
            Command::PasswordLogin { login, password } => {
                if let Some(task) = login_task.take() {
                    task.abort();
                }
                mfa_ticket = None;
                let (rest, sink, loopback) = (rest.clone(), sink.clone(), loopback.clone());
                login_task = Some(tokio::spawn(async move {
                    match password_login(&rest, &sink, &loopback, &login, &password).await {
                        Ok(Some(token)) => {
                            let _ = loopback.send(Command::LoginWithToken(token));
                        }
                        Ok(None) => {}
                        Err(message) => sink.send(Event::Login(LoginEvent::Failed(message))),
                    }
                }));
            }
            Command::MfaTicket(ticket) => mfa_ticket = Some(ticket),
            Command::MfaCode { method, code } => {
                let Some(ticket) = mfa_ticket.clone() else {
                    sink.send(Event::Login(LoginEvent::Failed(t!("This login expired. Go back and log in again.").into())));
                    continue;
                };
                let (rest, sink, loopback) = (rest.clone(), sink.clone(), loopback.clone());
                login_task = Some(tokio::spawn(async move {
                    match rest.login_mfa(method, &ticket, code.trim()).await {
                        Ok(token) => {
                            let _ = loopback.send(Command::LoginWithToken(token));
                        }
                        Err(RestError::Unauthorized) => sink.send(Event::Login(LoginEvent::Failed(t!("That code is not valid. Try again.").into()))),
                        Err(error) => sink.send(Event::Login(LoginEvent::Failed(error.to_string()))),
                    }
                }));
            }
            Command::MfaSendSms => {
                let Some(ticket) = mfa_ticket.clone() else { continue };
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    match rest.login_send_sms(&ticket).await {
                        Ok(phone) => sink.send(Event::Login(LoginEvent::SmsSent(phone))),
                        Err(error) => sink.send(Event::Login(LoginEvent::Failed(error.to_string()))),
                    }
                });
            }
            Command::CancelLogin => {
                if let Some(task) = login_task.take() {
                    task.abort();
                }
                mfa_ticket = None;
            }
            Command::RememberAccount(id) => {
                if let Some(token) = current_token.clone() {
                    tokio::task::spawn_blocking(move || {
                        if !secrets::save_account_token(id, &token) {
                            crate::cache::debug_log("accounts: could not keep the account's token in the Credential Manager");
                        }
                    });
                }
            }
            Command::SwitchAccount(id) => match tokio::task::spawn_blocking(move || secrets::load_account_token(id)).await.ok().flatten() {
                Some(token) => {
                    let _ = loopback.send(Command::LoginWithToken(token));
                }
                None => sink.send(Event::AccountGone(id)),
            },
            Command::ForgetAccount(id) => {
                tokio::task::spawn_blocking(move || secrets::delete_account_token(id));
            }
            Command::LoadSounds(guild) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = match guild {
                        None => rest.default_sounds().await,
                        Some(guild) => rest.guild_sounds(guild).await,
                    };
                    match result {
                        Ok(sounds) => sink.send(Event::Sounds { guild, sounds }),
                        Err(error) => crate::cache::debug_log(&format!("soundboard sounds: {error}")),
                    }
                });
            }
            Command::SendSound { channel, sound, guild } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.send_sound(channel, sound, guild).await {
                        sink.send(Event::Notice(t!("Couldn't play that sound: {error}", error = error)));
                    }
                });
            }
            Command::VoiceReaction { channel, emoji } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.voice_reaction(channel, &emoji).await {
                        sink.send(Event::Notice(t!("Couldn't send that reaction: {error}", error = error)));
                    }
                });
            }
            Command::PlaySound { sound, volume } => {
                let (rest, loopback, files) = (rest.clone(), loopback.clone(), sound_files.clone());
                tokio::spawn(async move {
                    let kept = files.lock().expect("sound files lock").get(&sound).cloned();
                    let bytes = match kept {
                        Some(bytes) => bytes,
                        None => match rest.sound_file(sound).await {
                            Ok(bytes) => {
                                let bytes = Arc::new(bytes);
                                let mut files = files.lock().expect("sound files lock");
                                // A handful of short files at most; the oldest go all at once.
                                if files.len() >= 24 {
                                    files.clear();
                                }
                                files.insert(sound, bytes.clone());
                                bytes
                            }
                            Err(error) => {
                                crate::cache::debug_log(&format!("soundboard: {error}"));
                                return;
                            }
                        },
                    };
                    let decoded = tokio::task::spawn_blocking(move || crate::soundboard::decode(bytes.to_vec(), volume)).await;
                    match decoded {
                        Ok(Ok(stereo)) => {
                            let _ = loopback.send(Command::SoundReady(stereo));
                        }
                        Ok(Err(error)) => crate::cache::debug_log(&format!("soundboard {sound}: {error}")),
                        Err(_) => {}
                    }
                });
            }
            Command::SoundReady(stereo) => link.play_sound(stereo),
            Command::SaveProfile(changes) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let changes = *changes;
                    let saved = async {
                        let mut user = None;
                        if !changes.account.is_empty() {
                            user = Some(Box::new(rest.update_me(&serde_json::Value::Object(changes.account)).await?));
                        }
                        if !changes.profile.is_empty() {
                            rest.update_profile(&serde_json::Value::Object(changes.profile)).await?;
                        }
                        if let Some(guild) = changes.guild {
                            if !changes.member.is_empty() {
                                rest.update_member(guild, &serde_json::Value::Object(changes.member)).await?;
                            }
                            if !changes.member_profile.is_empty() {
                                rest.update_member_profile(guild, &serde_json::Value::Object(changes.member_profile)).await?;
                            }
                        }
                        Ok::<_, RestError>(user)
                    }
                    .await;
                    sink.send(Event::ProfileSaved(saved.map_err(|error| error.to_string())));
                });
            }
            Command::OpenChannel { guild, channel } => {
                if let (Some(guild), Some(connection)) = (guild, connection.as_ref()) {
                    let _ = connection.commands.send(GatewayCommand::Subscribe { guild, channel, ranges: vec![[0, 99]] });
                }
                let _ = loopback.send(Command::LoadMessages { channel, before: None });
            }
            Command::WatchMembers { guild, channel, ranges } => {
                if let Some(connection) = connection.as_ref() {
                    let _ = connection.commands.send(GatewayCommand::Subscribe { guild, channel, ranges });
                }
            }
            Command::RequestMembers { guild, users } => {
                if let Some(connection) = connection.as_ref() {
                    let _ = connection.commands.send(GatewayCommand::RequestMembers { guild, users });
                }
            }
            Command::SearchMembers { guild, query } => {
                if let Some(connection) = connection.as_ref() {
                    let _ = connection.commands.send(GatewayCommand::SearchMembers { guild, query });
                }
            }
            Command::Presence { status, custom, activities } => {
                to_gateway(&connection, Some(GatewayCommand::Presence { status, custom, activities }));
            }
            Command::TrackActivity(user) => {
                // The old one goes first: its pipe is free for the new one.
                drop(tracker.take());
                tracker = user.map(|user| {
                    let sink = sink.clone();
                    Tracker::start(rest.clone(), &user, move |doing| sink.send(Event::Doing(doing)))
                });
            }
            Command::ShareActivity(on) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.update_settings(&serde_json::json!({ "show_current_game": on })).await {
                        sink.send(Event::Notice(t!("Could not save that on your account: {error}", error = error)));
                    }
                });
            }
            Command::SetStatus { status, custom } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let changes = serde_json::json!({ "status": status, "custom_status": custom.map(|c| c.json()) });
                    if let Err(error) = rest.update_settings(&changes).await {
                        sink.send(Event::Notice(t!("Could not change your status: {error}", error = error)));
                    }
                });
            }
            Command::LoadMessages { channel, before } => {
                let rest = rest.clone();
                let sink = sink.clone();
                tokio::spawn(async move {
                    let result = rest.messages(channel, before, PAGE).await.map_err(|e| e.to_string());
                    sink.send(Event::Messages { channel, before, result });
                });
            }
            Command::Send { channel, content, nonce, files, stickers, progress, reply } => {
                let rest = rest.clone();
                let sink = sink.clone();
                tokio::spawn(async move {
                    let result = match files.is_empty() {
                        true => rest.send_message(channel, &content, &nonce, &stickers, reply.as_ref()).await,
                        false => rest.send_with_files(channel, &content, &nonce, &files, &progress, reply.as_ref()).await,
                    };
                    let result = result.map(Box::new).map_err(|e| e.to_string());
                    sink.send(Event::Sent { channel, nonce, result });
                });
            }
            Command::EditMessage { channel, message, content } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = rest.edit_message(channel, message, &content).await.map(Box::new).map_err(|error| match error {
                        RestError::Forbidden => t!("You can't edit this message.").to_owned(),
                        error => error.to_string(),
                    });
                    sink.send(Event::Edited { channel, message, result });
                });
            }
            Command::DeleteMessage { channel, message } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = rest.delete_message(channel, message).await.map_err(|error| match error {
                        RestError::Forbidden => t!("You can't delete this message.").to_owned(),
                        error => error.to_string(),
                    });
                    sink.send(Event::Deleted { channel, message, result });
                });
            }
            Command::PickFiles(channel) => {
                let sink = sink.clone();
                std::thread::spawn(move || {
                    let files = uploads::pick_files();
                    if !files.is_empty() {
                        sink.send(Event::FilesPicked { channel, files });
                    }
                });
            }
            Command::OpenDm(user) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    match rest.open_dm(user).await {
                        Ok(channel) => sink.send(Event::DmOpened(Box::new(channel))),
                        Err(error) => sink.send(Event::Notice(t!("Could not open the conversation: {error}", error = error))),
                    }
                });
            }
            Command::AddFriend(username) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let name = username.clone();
                    let result = solving_captcha(move |answer| {
                        let (rest, username) = (rest.clone(), username.clone());
                        async move { rest.send_friend_request(&username, answer).await }
                    })
                    .await;
                    sink.send(Event::Notice(match result {
                        Ok(()) => t!("Friend request sent to {name}.", name = name),
                        Err(RestError::Api(message)) if message.contains("DiscordTag") || message.contains("Unknown User") => {
                            t!("No one is called {name}. Check the username (not the display name).", name = name)
                        }
                        Err(error) => t!("Could not send the friend request: {error}", error = error),
                    }));
                });
            }
            Command::Befriend(user) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = solving_captcha(move |answer| {
                        let rest = rest.clone();
                        async move { rest.befriend(user, answer).await }
                    })
                    .await;
                    if let Err(error) = result {
                        sink.send(Event::Notice(t!("Could not do that: {error}", error = error)));
                    }
                });
            }
            Command::Unfriend(user) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.remove_relationship(user).await {
                        sink.send(Event::Notice(t!("Could not do that: {error}", error = error)));
                    }
                });
            }
            Command::AddToGroup { channel, user } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.add_recipient(channel, user).await {
                        sink.send(Event::Notice(t!("Could not add them to the group: {error}", error = error)));
                    }
                });
            }
            Command::Block(user) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.block(user).await {
                        sink.send(Event::Notice(t!("Could not block them: {error}", error = error)));
                    }
                });
            }
            Command::React { channel, message, emoji, add } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.react(channel, message, &emoji, add).await {
                        let text = match error {
                            RestError::Forbidden => t!("You can't add reactions here.").to_owned(),
                            RestError::Api(message) if message.contains("Unknown Emoji") => t!("That emoji can't be used here.").to_owned(),
                            error => t!("Could not react: {error}", error = error),
                        };
                        sink.send(Event::Notice(text));
                    }
                });
            }
            Command::FetchProfile { user, guild } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = rest.profile(user, guild).await.map(Arc::new).map_err(|e| e.to_string());
                    sink.send(Event::Profile { user, guild, result });
                });
            }
            Command::FetchCollectibles => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    sink.send(Event::Collectibles(rest.collectibles().await.map_err(|error| error.to_string())));
                });
            }
            Command::SetMuted { guild, channel, muted } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.set_muted(guild, channel, muted).await {
                        sink.send(Event::Notice(t!("Could not change the notification settings: {error}", error = error)));
                    }
                });
            }
            Command::PreviewInvite(code) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = rest.invite(&code).await.map(Box::new).map_err(|error| match error {
                        RestError::Api(message) if message.contains("Unknown Invite") => t!("This invite is invalid or has expired.").to_owned(),
                        error => error.to_string(),
                    });
                    sink.send(Event::Invite { code, result });
                });
            }
            Command::JoinGuild(invite) => {
                let Some(session_id) = link.session_id() else {
                    sink.send(Event::Notice(t!("Not connected yet. Try again in a moment.").into()));
                    continue;
                };
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let guild = invite.guild.as_ref().map(|g| (g.id, g.name.clone()));
                    let result = solving_captcha(move |answer| {
                        let (rest, invite, session_id) = (rest.clone(), invite.clone(), session_id.clone());
                        async move { rest.join(&invite, &session_id, answer).await }
                    })
                    .await;
                    match (result, guild) {
                        (Ok(()), Some((id, _))) => sink.send(Event::Joined(id)),
                        (Ok(()), None) => {}
                        (Err(error), name) => {
                            let name = name.map(|(_, name)| name).unwrap_or_else(|| t!("the server").into());
                            sink.send(Event::Notice(t!("Could not join {name}: {error}", name = name, error = error)));
                        }
                    }
                });
            }
            Command::LeaveGuild(guild) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.leave_guild(guild).await {
                        sink.send(Event::Notice(t!("Could not leave the server: {error}", error = error)));
                    }
                });
            }
            Command::RemoveFromGroup { channel, user } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.remove_recipient(channel, user).await {
                        sink.send(Event::Notice(t!("Could not remove them from the group: {error}", error = error)));
                    }
                });
            }
            Command::Typing(channel) => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let _ = rest.typing(channel).await;
                });
            }
            Command::Ack { channel, message } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    let _ = rest.ack(channel, message).await;
                });
            }
            Command::JoinVoice { guild, channel } => {
                to_gateway(&connection, Some(link.join(guild, channel)));
            }
            Command::StartCall(channel) => {
                to_gateway(&connection, Some(link.join(None, channel)));
                let rest = rest.clone();
                tokio::spawn(async move {
                    // Joining creates the call; ring once it exists.
                    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
                    if let Err(error) = rest.ring(channel, None).await {
                        crate::cache::debug_log(&format!("ring failed: {error}"));
                    }
                });
            }
            Command::Ring { channel, users } => {
                let rest = rest.clone();
                tokio::spawn(async move {
                    if let Err(error) = rest.ring(channel, Some(users)).await {
                        crate::cache::debug_log(&format!("ring failed: {error}"));
                    }
                });
            }
            Command::DeclineCall(channel) => {
                if let Some(me) = link.me() {
                    let rest = rest.clone();
                    tokio::spawn(async move {
                        let _ = rest.stop_ringing(channel, vec![me]).await;
                    });
                }
            }
            Command::LeaveVoice => {
                to_gateway(&connection, watcher.stop());
                to_gateway(&connection, streaming.stop());
                to_gateway(&connection, link.leave());
            }
            Command::SetMute(muted) => to_gateway(&connection, link.set_mute(muted)),
            Command::SetDeaf(deafened) => to_gateway(&connection, link.set_deaf(deafened)),
            Command::Audio(prefs) => link.set_audio(&prefs),
            Command::Voice(update) => {
                link.update(update);
                // A stream lives in its call: out of the call, out of the stream.
                if streaming.active() && link.current().is_none() {
                    to_gateway(&connection, streaming.stop());
                }
                // Watching too: a stream is watched from inside its call.
                if let Some(channel) = watcher.channel()
                    && link.current().map(|(_, current)| current) != Some(channel)
                {
                    to_gateway(&connection, watcher.stop());
                }
            }
            Command::StartStream(request) => match (link.current(), link.me(), link.session_id()) {
                (Some((guild, channel)), Some(me), Some(session)) => {
                    for command in streaming.start(guild, channel, me, session, request) {
                        to_gateway(&connection, Some(command));
                    }
                }
                _ => sink.send(Event::Stream(StreamEvent::Ended(Some(t!("Join a call first to share your screen.").into())))),
            },
            Command::StopStream => to_gateway(&connection, streaming.stop()),
            Command::WatchStream { streamer, preview } => match (link.current(), link.me(), link.session_id()) {
                (Some((guild, channel)), Some(me), Some(session)) => {
                    for command in watcher.start(guild, channel, streamer, me, session, preview) {
                        to_gateway(&connection, Some(command));
                    }
                }
                _ => sink.send(Event::Watch(stream::watch::WatchEvent::Ended(Some(t!("Join the call first to watch its streams.").into())))),
            },
            Command::StopWatching => to_gateway(&connection, watcher.stop()),
            Command::StreamSound { user, stereo } => link.stream_sound(user, stereo),
            Command::Stream(update) => {
                to_gateway(&connection, streaming.update(update.clone()));
                to_gateway(&connection, watcher.update(update));
            }
        }
    }
}

fn connect(token: String, props: Arc<ClientProps>, sink: Sink, loopback: UnboundedSender<Command>) -> Connection {
    let (event_tx, mut event_rx) = unbounded_channel();
    let (command_tx, command_rx) = unbounded_channel();
    let gateway = tokio::spawn(gateway::run(token, props, event_tx, command_rx));
    let forward = tokio::spawn(async move {
        let mut me = None;
        while let Some(event) = event_rx.recv().await {
            let logged_out = matches!(event, GatewayEvent::LoggedOut);
            // The voice connection needs the account's own voice details.
            match &event {
                GatewayEvent::Ready(ready, _) => {
                    me = Some(ready.user.id);
                    let update = voice::Update::Ready { me: ready.user.id, session_id: ready.session_id.clone() };
                    let _ = loopback.send(Command::Voice(update));
                }
                GatewayEvent::VoiceStateUpdate(state) if Some(state.user_id) == me => {
                    let _ = loopback.send(Command::Voice(voice::Update::State(state.clone())));
                }
                GatewayEvent::VoiceServerUpdate(server) => {
                    // Carries the voice token; the UI does not need it.
                    let _ = loopback.send(Command::Voice(voice::Update::Server(server.clone())));
                    continue;
                }
                GatewayEvent::Stream(info) => {
                    if let Some(server_id) = &info.rtc_server_id {
                        let update = stream::Update::Created { key: info.stream_key.clone(), server_id: server_id.clone() };
                        let _ = loopback.send(Command::Stream(update));
                    }
                }
                GatewayEvent::StreamServer(server) => {
                    // Carries the stream token, like VoiceServerUpdate.
                    if let Some(endpoint) = &server.endpoint {
                        let update = stream::Update::Server {
                            key: server.stream_key.clone(),
                            endpoint: endpoint.clone(),
                            token: server.token.clone(),
                        };
                        let _ = loopback.send(Command::Stream(update));
                    }
                    continue;
                }
                GatewayEvent::StreamDelete(deleted) => {
                    let update = stream::Update::Deleted { key: deleted.stream_key.clone(), reason: deleted.reason.clone() };
                    let _ = loopback.send(Command::Stream(update));
                }
                _ => {}
            }
            sink.send(Event::Gateway(event));
            if logged_out {
                let _ = loopback.send(Command::Logout);
            }
        }
    });
    Connection { gateway, forward, commands: command_tx }
}

/// Runs a request; if Discord wants a captcha first, the person solves it in a small window and
/// the request goes again with the answer, as on discord.com.
async fn solving_captcha<F, Fut>(run: F) -> Result<(), RestError>
where
    F: Fn(Option<CaptchaAnswer>) -> Fut,
    Fut: std::future::Future<Output = Result<(), RestError>>,
{
    match run(None).await {
        Err(RestError::Captcha(challenge)) if !challenge.captcha_sitekey.is_empty() => {
            let Some(key) = crate::captcha::solve(&challenge).await else {
                return Err(RestError::Api("the captcha window closed before it was solved".into()));
            };
            let answer = CaptchaAnswer { key, rqtoken: challenge.captcha_rqtoken.clone(), session_id: challenge.captcha_session_id.clone() };
            run(Some(answer)).await
        }
        other => other,
    }
}
