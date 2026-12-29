//! One voice connection (a server voice channel or a direct-message call). songbird does the
//! protocol work: the voice gateway, UDP, DAVE end-to-end encryption and Opus. This module feeds
//! it the microphone, plays what others say, and tells the UI who is talking; the cameras are
//! `stream::cameras`'.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use songbird::driver::{DecodeConfig, DecodeMode};
use songbird::events::{CoreEvent, Event as DriverEvent, EventContext, EventHandler, TrackEvent};
use songbird::id::{ChannelId, GuildId, UserId};
use songbird::input::RawAdapter;
use songbird::{Config, ConnectionInfo, Driver};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::audio::{self, Buffer, Controls, MicQueue, MicSource, Resampler, Signal};
use crate::discord::gateway::GatewayCommand;
use crate::discord::model::{Id, VoiceServer, VoiceState};
use crate::stream::cameras::{self, Cameras};

#[derive(Clone, Debug, PartialEq)]
pub enum CallState {
    Connecting,
    Connected,
    Failed(String),
}

#[derive(Debug)]
pub enum VoiceEvent {
    /// The account asked to join (or Discord moved it to) this channel or call.
    Joining { guild: Option<Id>, channel: Id },
    /// Out of voice; `Some` says why when it was not the person's choice.
    Left(Option<String>),
    State(CallState),
    /// Everyone talking right now, this account included.
    Speaking(HashSet<Id>),
    /// Something worth telling the person that does not end the call (e.g. no microphone).
    Notice(String),
    /// A call begins, and these are its cameras.
    Cameras(Arc<Cameras>),
}

/// Where to connect, from the gateway's VOICE_STATE_UPDATE and VOICE_SERVER_UPDATE.
#[derive(Clone, Debug)]
pub struct Target {
    pub guild: Option<Id>,
    pub channel: Id,
    pub me: Id,
    pub session_id: String,
    pub token: String,
    pub endpoint: String,
}

#[derive(Debug)]
pub enum Control {
    /// Discord moved the call (another voice server, or the channel changed).
    Reconnect(Target),
    /// Mute or deafen changed in `Controls`.
    Refresh,
    /// The microphone or speakers changed in `Controls`: reopen them.
    Devices,
    /// A soundboard sound to play over the call: stereo at `audio::RATE`.
    Sound(Vec<f32>),
    /// A piece of the sound of `user`'s stream, being watched: stereo at `audio::RATE`.
    StreamSound { user: Id, stereo: Vec<f32> },
    Leave,
}

/// The account's own voice details, picked out of the main gateway's events.
#[derive(Debug)]
pub enum Update {
    Ready { me: Id, session_id: String },
    State(Box<VoiceState>),
    Server(VoiceServer),
}

/// Joins the main gateway's side of voice (asking to join, the session and the voice server)
/// with the voice connection itself. Lives in the session task.
pub struct Link {
    me: Option<Id>,
    gateway_session: Option<String>,
    /// The channel or call asked for, with its guild (`None` for direct messages).
    want: Option<(Option<Id>, Id)>,
    /// Discord confirmed the account is in `want` on this gateway session.
    confirmed: bool,
    server: Option<VoiceServer>,
    call: Option<UnboundedSender<Control>>,
    /// Bumped on every new call, so late events from an ended one are dropped.
    generation: Arc<AtomicU64>,
    controls: Arc<Controls>,
    events: UnboundedSender<VoiceEvent>,
}

impl Link {
    pub fn new(events: UnboundedSender<VoiceEvent>) -> Self {
        Self {
            me: None,
            gateway_session: None,
            want: None,
            confirmed: false,
            server: None,
            call: None,
            generation: Arc::default(),
            controls: Controls::new(),
            events,
        }
    }

    pub fn me(&self) -> Option<Id> {
        self.me
    }

    /// The channel or call the account is in (Discord confirmed it), with its guild.
    pub fn current(&self) -> Option<(Option<Id>, Id)> {
        self.want.filter(|_| self.confirmed)
    }

    /// The main gateway session, which voice and streams belong to.
    pub fn session_id(&self) -> Option<String> {
        self.gateway_session.clone()
    }

    fn command(&self, guild: Option<Id>, channel: Option<Id>) -> GatewayCommand {
        GatewayCommand::VoiceState {
            guild,
            channel,
            self_mute: self.controls.silenced(),
            self_deaf: self.controls.deafened.load(Ordering::Relaxed),
        }
    }

    /// Asks Discord to put the account in a voice channel or call.
    pub fn join(&mut self, guild: Option<Id>, channel: Id) -> GatewayCommand {
        if self.want.is_some_and(|(current, _)| current != guild) {
            // Another server or a call: a new voice connection.
            self.stop_call();
            self.server = None;
        }
        if self.want != Some((guild, channel)) {
            self.confirmed = false;
            self.want = Some((guild, channel));
            let _ = self.events.send(VoiceEvent::Joining { guild, channel });
        }
        self.command(guild, Some(channel))
    }

    pub fn leave(&mut self) -> Option<GatewayCommand> {
        let (guild, _) = self.want?;
        self.end(None);
        Some(self.command(guild, None))
    }

    pub fn set_mute(&mut self, muted: bool) -> Option<GatewayCommand> {
        self.controls.muted.store(muted, Ordering::Relaxed);
        self.refresh()
    }

    /// The devices and voice gate from the settings; a running call reopens changed devices.
    pub fn set_audio(&mut self, prefs: &audio::Prefs) {
        if self.controls.apply(prefs)
            && let Some(call) = &self.call
        {
            let _ = call.send(Control::Devices);
        }
    }

    /// Plays a soundboard sound (stereo at `audio::RATE`) over the call, if there is one.
    pub fn play_sound(&self, stereo: Vec<f32>) {
        if let Some(call) = &self.call {
            let _ = call.send(Control::Sound(stereo));
        }
    }

    /// Plays the next piece of the sound of `user`'s stream (stereo at `audio::RATE`).
    pub fn stream_sound(&self, user: Id, stereo: Vec<f32>) {
        if let Some(call) = &self.call {
            let _ = call.send(Control::StreamSound { user, stereo });
        }
    }

    pub fn set_deaf(&mut self, deafened: bool) -> Option<GatewayCommand> {
        self.controls.deafened.store(deafened, Ordering::Relaxed);
        self.refresh()
    }

    fn refresh(&mut self) -> Option<GatewayCommand> {
        if let Some(call) = &self.call {
            let _ = call.send(Control::Refresh);
        }
        let (guild, channel) = self.want?;
        Some(self.command(guild, Some(channel)))
    }

    pub fn update(&mut self, update: Update) {
        match update {
            Update::Ready { me, session_id } => {
                let new_session = self.gateway_session.as_ref().is_some_and(|old| *old != session_id);
                self.me = Some(me);
                self.gateway_session = Some(session_id);
                if new_session && self.want.is_some() {
                    // Voice belongs to the old gateway session, which Discord has dropped.
                    self.end(Some(t!("The connection to Discord was reset.").into()));
                }
            }
            Update::State(state) => self.own_state(*state),
            Update::Server(server) => {
                let Some((guild, channel)) = self.want else { return };
                let ours = match guild {
                    Some(guild) => server.guild_id == Some(guild),
                    None => server.channel_id == Some(channel) || server.guild_id == Some(channel) || server.guild_id.is_none(),
                };
                if !ours {
                    return;
                }
                let waiting = server.endpoint.is_none();
                self.server = Some(server);
                if waiting {
                    // Discord is moving the call to another voice server; another update follows.
                    return;
                }
                match (&self.call, self.target()) {
                    (Some(call), Some(target)) => {
                        let _ = call.send(Control::Reconnect(target));
                    }
                    _ => self.try_start(),
                }
            }
        }
    }

    fn own_state(&mut self, state: VoiceState) {
        if Some(state.user_id) != self.me {
            return;
        }
        let Some((guild, channel)) = self.want else { return };
        if Some(&state.session_id) != self.gateway_session.as_ref() {
            if state.channel_id.is_some() {
                // Discord allows one voice connection per account; another device took it.
                self.end(Some(t!("You joined voice on another device.").into()));
            }
            return;
        }
        if state.guild_id != guild {
            // E.g. the previous server confirming the account left it.
            return;
        }
        match state.channel_id {
            None => self.end(Some(t!("Disconnected from voice.").into())),
            Some(now) => {
                self.confirmed = true;
                if now != channel {
                    self.want = Some((guild, now));
                    let _ = self.events.send(VoiceEvent::Joining { guild, channel: now });
                    if let (Some(call), Some(target)) = (&self.call, self.target()) {
                        let _ = call.send(Control::Reconnect(target));
                    }
                }
                self.try_start();
            }
        }
    }

    fn target(&self) -> Option<Target> {
        let (guild, channel) = self.want?;
        let server = self.server.as_ref()?;
        if !self.confirmed {
            return None;
        }
        Some(Target {
            guild,
            channel,
            me: self.me?,
            session_id: self.gateway_session.clone()?,
            token: server.token.clone(),
            endpoint: server.endpoint.clone()?,
        })
    }

    fn try_start(&mut self) {
        if self.call.is_some() {
            return;
        }
        let Some(target) = self.target() else { return };
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, mut rx) = unbounded_channel();
        let current = self.generation.clone();
        let events = self.events.clone();
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                if current.load(Ordering::SeqCst) == generation {
                    let _ = events.send(event);
                }
            }
        });
        self.call = Some(start(target, self.controls.clone(), tx));
    }

    fn stop_call(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(call) = self.call.take() {
            let _ = call.send(Control::Leave);
        }
    }

    fn end(&mut self, reason: Option<String>) {
        self.stop_call();
        self.want = None;
        self.confirmed = false;
        self.server = None;
        let _ = self.events.send(VoiceEvent::Left(reason));
    }
}

const VOICE_BITRATE: i32 = 64_000;

/// Starts the call; it runs until `Control::Leave` or until the sender is dropped.
fn start(target: Target, controls: Arc<Controls>, events: UnboundedSender<VoiceEvent>) -> UnboundedSender<Control> {
    let (tx, rx) = unbounded_channel();
    tokio::spawn(run(target, controls, events, rx));
    tx
}

async fn run(
    mut target: Target,
    controls: Arc<Controls>,
    events: UnboundedSender<VoiceEvent>,
    mut control: tokio::sync::mpsc::UnboundedReceiver<Control>,
) {
    let _ = events.send(VoiceEvent::State(CallState::Connecting));
    let shown = Arc::new(Cameras::default());
    let _ = events.send(VoiceEvent::Cameras(shown.clone()));
    let (_cameras, video) = cameras::start(shown);
    let config = Config::default().decode_mode(DecodeMode::Decode(DecodeConfig::default())).video(video);
    let mut driver = Driver::new(config);
    // Discord's own rate for voice. songbird's default is twice that, which a slow uplink (more
    // so one with a stream on it) drops part of.
    driver.set_bitrate(songbird::driver::Bitrate::Bits(VOICE_BITRATE));
    let mic = MicQueue::new();
    let speaker = Buffer::new(2, audio::RATE);
    let receiver = Arc::new(Receiver::new(target.me, speaker.clone(), controls.clone(), events.clone()));
    for event in [
        CoreEvent::VoiceTick,
        CoreEvent::SpeakingStateUpdate,
        CoreEvent::ClientDisconnect,
        CoreEvent::DriverConnect,
        CoreEvent::DriverReconnect,
        CoreEvent::DriverDisconnect,
    ] {
        driver.add_global_event(event.into(), Handler(receiver.clone()));
    }

    let (signal_tx, mut signals) = unbounded_channel();
    let mut devices = audio::open(mic.clone(), speaker.clone(), controls.clone(), signal_tx.clone());
    // A watched stream's sound, from 48 kHz to the speakers' rate.
    let mut stream_rate: Option<(u32, Resampler)> = None;
    let track = driver.play_only_input(RawAdapter::new(MicSource::new(mic.clone()), audio::RATE, 2).into());
    let _ = track.add_event(DriverEvent::Track(TrackEvent::Error), InputFailed(events.clone()));
    // Nothing is sent until the voice gate opens.
    driver.mute(true);
    connect(&mut driver, &target, &events);
    // When the devices were last opened, and when lost ones are due to be opened again.
    let mut opened = Instant::now();
    let mut reopen: Option<tokio::time::Instant> = None;

    loop {
        let due = async {
            match reopen {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = due => {
                reopen = None;
                opened = Instant::now();
                drop(devices);
                devices = audio::open(mic.clone(), speaker.clone(), controls.clone(), signal_tx.clone());
            }
            message = control.recv() => match message {
                Some(Control::Reconnect(next)) => {
                    target = next;
                    receiver.forget_speakers();
                    connect(&mut driver, &target, &events);
                }
                Some(Control::Refresh) => {
                    if controls.silenced() {
                        driver.mute(true);
                        receiver.set_me_speaking(false);
                    }
                    if controls.deafened.load(Ordering::Relaxed) {
                        audio::flush(&speaker);
                    }
                }
                Some(Control::Sound(stereo)) => {
                    if !controls.deafened.load(Ordering::Relaxed) {
                        speaker.mix(&crate::soundboard::to_rate(&stereo, audio::RATE, speaker.rate()));
                    }
                }
                Some(Control::StreamSound { user, mut stereo }) => {
                    if !controls.deafened.load(Ordering::Relaxed) {
                        // At the streamer's volume, as set in their menu.
                        let volume = controls.volume(user.0);
                        if volume != 1.0 {
                            stereo.iter_mut().for_each(|sample| *sample *= volume);
                        }
                        let rate = speaker.rate();
                        if stream_rate.as_ref().is_none_or(|(r, _)| *r != rate) {
                            stream_rate = Some((rate, Resampler::new(audio::RATE, rate, 2)));
                        }
                        let mut out = Vec::with_capacity(stereo.len() + 16);
                        if let Some((_, resampler)) = stream_rate.as_mut() {
                            resampler.process(&stereo, &mut out);
                        }
                        speaker.queue_stream(&out);
                    }
                }
                Some(Control::Devices) => {
                    reopen = None;
                    opened = Instant::now();
                    drop(devices);
                    devices = audio::open(mic.clone(), speaker.clone(), controls.clone(), signal_tx.clone());
                }
                Some(Control::Leave) | None => break,
            },
            Some(signal) = signals.recv() => match signal {
                Signal::Speaking(on) => {
                    let on = on && !controls.silenced();
                    driver.mute(!on);
                    receiver.set_me_speaking(on);
                }
                Signal::Failed(reason) => {
                    let _ = events.send(VoiceEvent::Notice(reason));
                }
                Signal::Lost => {
                    // Soon when they worked for a while; one that keeps failing is asked for now
                    // and then.
                    let wait = if opened.elapsed() > Duration::from_secs(20) { Duration::from_millis(500) } else { Duration::from_secs(10) };
                    reopen.get_or_insert(tokio::time::Instant::now() + wait);
                    // The gate that would have closed is gone with the microphone.
                    driver.mute(true);
                    receiver.set_me_speaking(false);
                }
            },
        }
    }
    driver.leave();
    drop(devices);
}

/// Starts connecting; the result is reported as a `CallState` without blocking the call loop.
fn connect(driver: &mut Driver, target: &Target, events: &UnboundedSender<VoiceEvent>) {
    let id = |id: Id| NonZeroU64::new(id.0);
    let (Some(channel), Some(server), Some(me)) = (id(target.channel), id(target.guild.unwrap_or(target.channel)), id(target.me)) else {
        let _ = events.send(VoiceEvent::State(CallState::Failed(t!("Invalid call ids.").into())));
        return;
    };
    let info = ConnectionInfo {
        channel_id: ChannelId::from(channel),
        endpoint: target.endpoint.clone(),
        // Direct-message calls use the channel as their "server".
        guild_id: GuildId::from(server),
        session_id: target.session_id.clone(),
        token: target.token.clone(),
        user_id: UserId::from(me),
    };
    let _ = events.send(VoiceEvent::State(CallState::Connecting));
    let pending = driver.connect(info);
    let events = events.clone();
    tokio::spawn(async move {
        let state = match pending.await {
            Ok(()) => CallState::Connected,
            Err(error) => {
                crate::cache::debug_log(&format!("voice connect failed: {error:?}"));
                CallState::Failed(t!("Could not connect to voice: {error}", error = error))
            }
        };
        let _ = events.send(VoiceEvent::State(state));
    });
}

/// Plays and tracks what arrives from the call.
struct Receiver {
    me: Id,
    ssrcs: Mutex<HashMap<u32, Id>>,
    speaker: Arc<Buffer>,
    resampler: Mutex<Option<(u32, Resampler)>>,
    controls: Arc<Controls>,
    events: UnboundedSender<VoiceEvent>,
    /// Others talking in the last tick, and whether this account is.
    talking: Mutex<(HashSet<Id>, bool)>,
}

impl Receiver {
    fn new(me: Id, speaker: Arc<Buffer>, controls: Arc<Controls>, events: UnboundedSender<VoiceEvent>) -> Self {
        Self {
            me,
            ssrcs: Mutex::default(),
            speaker,
            resampler: Mutex::default(),
            controls,
            events,
            talking: Mutex::default(),
        }
    }

    fn forget_speakers(&self) {
        self.ssrcs.lock().expect("ssrc lock").clear();
    }

    fn set_me_speaking(&self, on: bool) {
        let mut talking = self.talking.lock().expect("talking lock");
        if talking.1 != on {
            talking.1 = on;
            self.publish(&talking);
        }
    }

    fn publish(&self, talking: &(HashSet<Id>, bool)) {
        let mut everyone = talking.0.clone();
        if talking.1 {
            everyone.insert(self.me);
        }
        let _ = self.events.send(VoiceEvent::Speaking(everyone));
    }

    /// Every 20 ms: mix the decoded voices, play them, and note who spoke.
    fn tick(&self, tick: &songbird::events::context_data::VoiceTick) {
        let ssrcs = self.ssrcs.lock().expect("ssrc lock");
        let mut mixed: Vec<f32> = Vec::new();
        let mut speaking = HashSet::new();
        for (ssrc, data) in &tick.speaking {
            let Some(pcm) = &data.decoded_voice else { continue };
            if mixed.len() < pcm.len() {
                mixed.resize(pcm.len(), 0.0);
            }
            let user = ssrcs.get(ssrc).copied();
            // The volume the person set for them (the speaking ring ignores it, as in Discord).
            let volume = user.map_or(1.0, |user| self.controls.volume(user.0));
            let mut energy = 0.0f32;
            for (out, sample) in mixed.iter_mut().zip(pcm) {
                let value = *sample as f32 / 32_768.0;
                *out += value * volume;
                energy += value * value;
            }
            let rms = (energy / pcm.len().max(1) as f32).sqrt();
            if rms > 0.003
                && let Some(user) = user
            {
                speaking.insert(user);
            }
        }
        drop(ssrcs);

        if !mixed.is_empty() && !self.controls.deafened.load(Ordering::Relaxed) {
            for sample in &mut mixed {
                *sample = audio::soft_clip(*sample);
            }
            let rate = self.speaker.rate();
            let mut resampler = self.resampler.lock().expect("resampler lock");
            if resampler.as_ref().is_none_or(|(r, _)| *r != rate) {
                *resampler = Some((rate, Resampler::new(audio::RATE, rate, 2)));
            }
            let mut out = Vec::with_capacity(mixed.len() + 16);
            if let Some((_, r)) = resampler.as_mut() {
                r.process(&mixed, &mut out);
            }
            self.speaker.push(&out);
        }

        let mut talking = self.talking.lock().expect("talking lock");
        if talking.0 != speaking {
            talking.0 = speaking;
            self.publish(&talking);
        }
    }
}

/// The microphone's track stopped (it could not be decoded or its source failed): without it the
/// call only sends silence, so say so.
struct InputFailed(UnboundedSender<VoiceEvent>);

#[async_trait]
impl EventHandler for InputFailed {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<DriverEvent> {
        if let EventContext::Track(tracks) = ctx {
            for (state, _) in tracks.iter() {
                crate::cache::debug_log(&format!("microphone track failed: {:?}", state.playing));
            }
            let _ = self.0.send(VoiceEvent::Notice(t!("Your microphone stopped sending in this call. Leave and join again.").into()));
        }
        None
    }
}

struct Handler(Arc<Receiver>);

#[async_trait]
impl EventHandler for Handler {
    async fn act(&self, ctx: &EventContext<'_>) -> Option<DriverEvent> {
        let receiver = &self.0;
        match ctx {
            EventContext::VoiceTick(tick) => receiver.tick(tick),
            EventContext::SpeakingStateUpdate(update) => {
                if let Some(user) = update.user_id {
                    receiver.ssrcs.lock().expect("ssrc lock").insert(update.ssrc, Id(user.0));
                }
            }
            EventContext::ClientDisconnect(gone) => {
                receiver.ssrcs.lock().expect("ssrc lock").retain(|_, user| user.0 != gone.user_id.0);
            }
            EventContext::DriverConnect(_) | EventContext::DriverReconnect(_) => {
                let _ = receiver.events.send(VoiceEvent::State(CallState::Connected));
            }
            EventContext::DriverDisconnect(data) => {
                if let Some(reason) = data.reason {
                    crate::cache::debug_log(&format!("voice disconnected: {:?} {reason:?}", data.kind));
                    let _ = receiver.events.send(VoiceEvent::State(CallState::Failed(t!("Voice connection lost ({reason}).", reason = format!("{reason:?}").replace('_', " ")))));
                }
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::unbounded_channel;

    use crate::discord::gateway::GatewayCommand;
    use crate::discord::model::{Id, VoiceServer, VoiceState};
    use crate::voice::*;

    fn own_state(guild: Option<u64>, channel: Option<u64>, session: &str) -> Box<VoiceState> {
        Box::new(VoiceState {
            guild_id: guild.map(Id),
            channel_id: channel.map(Id),
            user_id: Id(5),
            session_id: session.into(),
            ..Default::default()
        })
    }

    fn server(guild: Option<u64>, endpoint: Option<&str>) -> VoiceServer {
        VoiceServer { token: "t".into(), guild_id: guild.map(Id), channel_id: None, endpoint: endpoint.map(Into::into) }
    }

    fn link() -> (Link, tokio::sync::mpsc::UnboundedReceiver<VoiceEvent>) {
        let (tx, rx) = unbounded_channel();
        let mut link = Link::new(tx);
        link.update(Update::Ready { me: Id(5), session_id: "s1".into() });
        (link, rx)
    }

    /// songbird decodes the microphone's raw f32 stream with Symphonia's PCM codec; without it
    /// the track fails at once and the call only sends silence.
    #[test]
    fn microphone_input_decodes() {
        use songbird::input::codecs::{get_codec_registry, get_probe};
        use songbird::input::{Input, LiveInput};

        let queue = audio::MicQueue::new();
        queue.push(&[0.25; 960 * 3]);
        let input: Input = RawAdapter::new(audio::MicSource::new(queue), audio::RATE, 2).into();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let playable = input.make_playable(get_codec_registry(), get_probe(), runtime.handle());
        let Ok(Input::Live(LiveInput::Parsed(mut parsed), _)) = playable else {
            panic!("the microphone stream is not decodable: {:?}", playable.err());
        };
        let packet = parsed.format.next_packet().expect("a packet");
        let decoded = parsed.decoder.decode(&packet).expect("decoded audio");
        assert!(decoded.frames() > 0);
    }

    #[test]
    fn joining_asks_discord_with_the_mute_state() {
        let (mut link, mut events) = link();
        link.set_mute(true);
        let GatewayCommand::VoiceState { guild, channel, self_mute, self_deaf } = link.join(Some(Id(1)), Id(10)) else {
            panic!("not a voice state command");
        };
        assert_eq!((guild, channel, self_mute, self_deaf), (Some(Id(1)), Some(Id(10)), true, false));
        assert!(matches!(events.try_recv(), Ok(VoiceEvent::Joining { channel: Id(10), .. })));
    }

    #[test]
    fn connects_only_with_this_sessions_state_and_the_right_server() {
        let (mut link, _events) = link();
        link.join(Some(Id(1)), Id(10));
        // Another server's voice server and a still-moving server are not used.
        link.update(Update::Server(server(Some(2), Some("a.discord.media"))));
        link.update(Update::Server(server(Some(1), None)));
        assert!(link.target().is_none());
        link.server = Some(server(Some(1), Some("b.discord.media")));
        assert!(link.target().is_none(), "Discord has not confirmed the join yet");
        link.confirmed = true;
        let target = link.target().expect("everything is known");
        assert_eq!((target.guild, target.channel, target.session_id.as_str()), (Some(Id(1)), Id(10), "s1"));
        assert_eq!(target.endpoint, "b.discord.media");
    }

    #[test]
    fn voice_elsewhere_or_a_disconnect_ends_the_call() {
        let (mut link, mut events) = link();
        link.join(Some(Id(1)), Id(10));
        let _ = events.try_recv();
        // The previous server confirming the leave is not about this call.
        link.update(Update::State(own_state(Some(2), None, "s1")));
        assert!(link.want.is_some());
        link.update(Update::State(own_state(Some(1), Some(10), "other-device")));
        assert!(link.want.is_none());
        assert!(matches!(events.try_recv(), Ok(VoiceEvent::Left(Some(_)))));

        link.join(None, Id(50));
        let _ = events.try_recv();
        link.update(Update::State(own_state(None, None, "s1")));
        assert!(link.want.is_none());
        assert!(matches!(events.try_recv(), Ok(VoiceEvent::Left(Some(_)))));
    }
}
