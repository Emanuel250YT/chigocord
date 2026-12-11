//! The network side of the app, on the tokio runtime: login, the gateway connection and REST
//! calls. The UI sends `Command`s and receives `Event`s; it never blocks on the network.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;

use crate::discord::gateway::{self, GatewayCommand, GatewayEvent};
use crate::discord::model::{Channel, Emoji, Id, Invite, Message, UserProfile};
use crate::discord::props::{ClientProps, fetch_build_number};
use crate::discord::remote_auth::{self, QrEvent};
use crate::discord::rest::{CaptchaAnswer, Rest, RestError};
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
    OpenChannel { guild: Option<Id>, channel: Id },
    /// Which rows of a channel's member list to keep live (Discord sends at most these windows).
    WatchMembers { guild: Id, channel: Id, ranges: Vec<[u32; 2]> },
    /// Roles and nicknames of these people in a guild.
    RequestMembers { guild: Id, users: Vec<Id> },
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
    /// Mutes or unmutes a server, a channel, or (`guild: None`) a direct message.
    SetMuted { guild: Option<Id>, channel: Option<Id>, muted: bool },
    /// What an invite leads to; it comes back as `Event::Invite`.
    PreviewInvite(String),
    /// Joins the server of an invite already previewed.
    JoinGuild(Box<Invite>),
    LeaveGuild(Id),
    LoadMessages { channel: Id, before: Option<Id> },
    Send { channel: Id, content: String, nonce: String, files: Vec<OutgoingFile>, stickers: Vec<Id>, progress: Arc<Progress> },
    /// Opens the system file picker; the choice comes back as `Event::FilesPicked`.
    PickFiles(Id),
    Typing(Id),
    Ack { channel: Id, message: Id },
    /// Joins a voice channel, or a direct message's call (`guild: None`), including answering one.
    JoinVoice { guild: Option<Id>, channel: Id },
    /// Starts a call in a direct message and rings the others.
    StartCall(Id),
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
    /// The account's own stream details, and the stream task's reports (internal).
    Stream(stream::Update),
}

#[derive(Debug)]
pub enum Event {
    /// Whether a saved login was found at startup, or the login state changed.
    LoggedIn(bool),
    Qr(QrEvent),
    Gateway(GatewayEvent),
    Messages { channel: Id, before: Option<Id>, result: Result<Vec<Message>, String> },
    Sent { channel: Id, nonce: String, result: Result<Box<Message>, String> },
    Notice(String),
    FilesPicked { channel: Id, files: Vec<OutgoingFile> },
    Voice(VoiceEvent),
    Stream(StreamEvent),
    DmOpened(Box<Channel>),
    Profile { user: Id, result: Result<Box<UserProfile>, String> },
    Invite { code: String, result: Result<Box<Invite>, String> },
    /// The server just joined, to open once it arrives.
    Joined(Id),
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
    let to_gateway = |connection: &Option<Connection>, command: Option<GatewayCommand>| {
        if let (Some(connection), Some(command)) = (connection.as_ref(), command) {
            let _ = connection.commands.send(command);
        }
    };

    // The saved login is read and the gateway dialed while the window is still opening.
    let token = tokio::task::spawn_blocking(secrets::load_token).await.ok().flatten();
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
                    sink.send(Event::Notice("Could not save the login in Windows Credential Manager; you will need to log in again next time.".into()));
                }
                rest.set_token(Some(token.clone()));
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
                sink.send(Event::LoggedIn(false));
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
            Command::LoadMessages { channel, before } => {
                let rest = rest.clone();
                let sink = sink.clone();
                tokio::spawn(async move {
                    let result = rest.messages(channel, before, PAGE).await.map_err(|e| e.to_string());
                    sink.send(Event::Messages { channel, before, result });
                });
            }
            Command::Send { channel, content, nonce, files, stickers, progress } => {
                let rest = rest.clone();
                let sink = sink.clone();
                tokio::spawn(async move {
                    let result = match files.is_empty() {
                        true => rest.send_message(channel, &content, &nonce, &stickers).await,
                        false => rest.send_with_files(channel, &content, &nonce, &files, &progress).await,
                    };
                    let result = result.map(Box::new).map_err(|e| e.to_string());
                    sink.send(Event::Sent { channel, nonce, result });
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
                        Err(error) => sink.send(Event::Notice(format!("Could not open the conversation: {error}"))),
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
                        Ok(()) => format!("Friend request sent to {name}."),
                        Err(RestError::Api(message)) if message.contains("DiscordTag") || message.contains("Unknown User") => {
                            format!("No one is called {name}. Check the username (not the display name).")
                        }
                        Err(error) => format!("Could not send the friend request: {error}"),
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
                        sink.send(Event::Notice(format!("Could not do that: {error}")));
                    }
                });
            }
            Command::Unfriend(user) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.remove_relationship(user).await {
                        sink.send(Event::Notice(format!("Could not do that: {error}")));
                    }
                });
            }
            Command::AddToGroup { channel, user } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.add_recipient(channel, user).await {
                        sink.send(Event::Notice(format!("Could not add them to the group: {error}")));
                    }
                });
            }
            Command::Block(user) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.block(user).await {
                        sink.send(Event::Notice(format!("Could not block them: {error}")));
                    }
                });
            }
            Command::React { channel, message, emoji, add } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.react(channel, message, &emoji, add).await {
                        let text = match error {
                            RestError::Forbidden => "You can't add reactions here.".to_owned(),
                            RestError::Api(message) if message.contains("Unknown Emoji") => "That emoji can't be used here.".to_owned(),
                            error => format!("Could not react: {error}"),
                        };
                        sink.send(Event::Notice(text));
                    }
                });
            }
            Command::FetchProfile { user, guild } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = rest.profile(user, guild).await.map(Box::new).map_err(|e| e.to_string());
                    sink.send(Event::Profile { user, result });
                });
            }
            Command::SetMuted { guild, channel, muted } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.set_muted(guild, channel, muted).await {
                        sink.send(Event::Notice(format!("Could not change the notification settings: {error}")));
                    }
                });
            }
            Command::PreviewInvite(code) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    let result = rest.invite(&code).await.map(Box::new).map_err(|error| match error {
                        RestError::Api(message) if message.contains("Unknown Invite") => "This invite is invalid or has expired.".to_owned(),
                        error => error.to_string(),
                    });
                    sink.send(Event::Invite { code, result });
                });
            }
            Command::JoinGuild(invite) => {
                let Some(session_id) = link.session_id() else {
                    sink.send(Event::Notice("Not connected yet. Try again in a moment.".into()));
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
                            let name = name.map(|(_, name)| name).unwrap_or_else(|| "the server".into());
                            sink.send(Event::Notice(format!("Could not join {name}: {error}")));
                        }
                    }
                });
            }
            Command::LeaveGuild(guild) => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.leave_guild(guild).await {
                        sink.send(Event::Notice(format!("Could not leave the server: {error}")));
                    }
                });
            }
            Command::RemoveFromGroup { channel, user } => {
                let (rest, sink) = (rest.clone(), sink.clone());
                tokio::spawn(async move {
                    if let Err(error) = rest.remove_recipient(channel, user).await {
                        sink.send(Event::Notice(format!("Could not remove them from the group: {error}")));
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
            Command::DeclineCall(channel) => {
                if let Some(me) = link.me() {
                    let rest = rest.clone();
                    tokio::spawn(async move {
                        let _ = rest.stop_ringing(channel, vec![me]).await;
                    });
                }
            }
            Command::LeaveVoice => {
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
            }
            Command::StartStream(request) => match (link.current(), link.me(), link.session_id()) {
                (Some((guild, channel)), Some(me), Some(session)) => {
                    for command in streaming.start(guild, channel, me, session, request) {
                        to_gateway(&connection, Some(command));
                    }
                }
                _ => sink.send(Event::Stream(StreamEvent::Ended(Some("Join a call first to share your screen.".into())))),
            },
            Command::StopStream => to_gateway(&connection, streaming.stop()),
            Command::Stream(update) => to_gateway(&connection, streaming.update(update)),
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
