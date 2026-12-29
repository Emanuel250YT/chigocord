//! Everything the client knows about the account: servers, channels, direct messages, read
//! marks and loaded messages. Gateway events and REST answers are applied here.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::discord::model::*;

const ADMINISTRATOR: u64 = 1 << 3;
const VIEW_CHANNEL: u64 = 1 << 10;
const MANAGE_MESSAGES: u64 = 1 << 13;
const MENTION_EVERYONE: u64 = 1 << 17;
/// Messages kept in memory per channel.
const KEEP_MESSAGES: usize = 400;
/// Messages kept for a chat in memory but not on screen: one page.
const KEEP_IN_BACKGROUND: usize = 50;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Guild {
    pub id: Id,
    pub name: String,
    pub icon: Option<String>,
    pub owner_id: Option<Id>,
    pub roles: Vec<Role>,
    /// The account's roles here; `None` when Discord did not say (every channel is shown then).
    pub my_roles: Option<Vec<Id>>,
    pub channels: Vec<Channel>,
    pub muted: bool,
    #[serde(skip)]
    pub tree: Vec<TreeItem>,
    /// The server's own emojis, for reactions and messages; not in the startup snapshot.
    #[serde(skip)]
    pub emojis: Vec<Emoji>,
    /// The server's stickers, for the sticker picker; not in the startup snapshot either.
    #[serde(skip)]
    pub stickers: Vec<crate::discord::model::Sticker>,
}

impl Guild {
    pub fn icon_url(&self, size: u32) -> Option<String> {
        self.icon.as_ref().map(|hash| format!("{CDN}/icons/{}/{hash}.png?size={size}", self.id))
    }

    pub fn initials(&self) -> String {
        self.name.split_whitespace().filter_map(|w| w.chars().next()).take(3).collect()
    }

    pub fn channel(&self, id: Id) -> Option<&Channel> {
        self.channels.iter().find(|c| c.id == id)
    }

    pub fn first_text_channel(&self) -> Option<Id> {
        self.tree.iter().find_map(|item| match item {
            TreeItem::Channel(id) => self.channel(*id).filter(|c| c.is_text()).map(|c| c.id),
            TreeItem::Category(_) => None,
        })
    }
}

/// The sidebar order of a guild's visible channels.
#[derive(Clone, Debug)]
pub enum TreeItem {
    Category(Id),
    Channel(Id),
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct ReadMark {
    pub last_read: Option<Id>,
    pub mentions: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Pending {
    pub nonce: String,
    pub content: String,
    pub error: Option<String>,
    /// Names of the files going with it, and how much of them is uploaded.
    pub files: Vec<String>,
    pub progress: Option<std::sync::Arc<crate::uploads::Progress>>,
    /// The message it answers, shown above it while it is sent.
    pub reply: Option<Box<Message>>,
}

#[derive(Clone, Debug, Default)]
pub struct ChannelLog {
    pub messages: BTreeMap<Id, Message>,
    pub reached_start: bool,
    pub loading: bool,
    /// Fetched from the API in this run (cached messages may be stale).
    pub fresh: bool,
    pub pending: Vec<Pending>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum View {
    Home { dm: Option<Id> },
    Guild { guild: Id, channel: Option<Id> },
}

impl Default for View {
    fn default() -> Self {
        View::Home { dm: None }
    }
}

impl View {
    pub fn channel(&self) -> Option<Id> {
        match self {
            View::Home { dm } => *dm,
            View::Guild { channel, .. } => *channel,
        }
    }

    pub fn guild(&self) -> Option<Id> {
        match self {
            View::Home { .. } => None,
            View::Guild { guild, .. } => Some(*guild),
        }
    }
}

/// Someone's status and what they are doing.
#[derive(Clone, Debug, Default)]
pub struct UserStatus {
    pub status: Status,
    /// The line under their name.
    pub activity: Option<String>,
    /// Everything they are doing, for their profile.
    pub activities: Vec<Activity>,
}

/// The account's own status, as its settings say: Discord doesn't echo it as a presence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnStatus {
    /// `online`, `idle`, `dnd` or `invisible`; empty while unknown.
    pub status: String,
    pub custom: Option<CustomStatus>,
}

impl OwnStatus {
    /// Online until the settings say otherwise.
    pub fn status(&self) -> Status {
        if self.status.is_empty() { Status::Online } else { Status::parse(&self.status) }
    }

    pub fn custom(&self) -> Option<&CustomStatus> {
        self.custom.as_ref().filter(|custom| !custom.expired())
    }
}

/// A person's roles and nickname in one guild.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemberInfo {
    pub roles: Vec<Id>,
    pub nick: Option<String>,
}

/// The rows of one guild's member list that Discord keeps live: headings and members, in order.
/// `None` rows exist but are not loaded (outside the subscribed windows).
#[derive(Clone, Debug, Default)]
pub struct MemberList {
    pub id: String,
    pub rows: Vec<Option<ListItem>>,
    pub member_count: u32,
    pub online_count: u32,
}

impl MemberList {
    /// Discord lists at most this many rows to a client; more would only cost memory.
    const MAX_ROWS: usize = 250_000;

    fn grow(&mut self, len: usize) {
        if self.rows.len() < len {
            self.rows.resize(len.min(Self::MAX_ROWS), None);
        }
    }
}

#[derive(Default)]
pub struct Store {
    pub me: Option<User>,
    pub own: OwnStatus,
    /// Whether the account shows others what it is doing, an option of Discord's.
    pub share_activity: bool,
    /// What the account is doing on this PC (see `activity`), as others see it.
    pub doing: Vec<Activity>,
    /// This connection's own session, and the account's clients open now.
    session: String,
    sessions: Vec<ClientSession>,
    pub guilds: Vec<Guild>,
    pub dms: Vec<Channel>,
    pub reads: HashMap<Id, ReadMark>,
    pub muted_channels: HashSet<Id>,
    pub logs: HashMap<Id, ChannelLog>,
    /// Who is typing where, until when.
    pub typing: HashMap<Id, Vec<(Id, String, Instant)>>,
    /// Who is in voice, keyed by (guild, user); direct-message calls have no guild.
    pub voice: HashMap<(Option<Id>, Id), VoiceState>,
    /// Calls going on in direct messages and groups, by channel.
    pub calls: HashMap<Id, Call>,
    /// Names and avatars of everyone seen, for voice lists.
    pub people: HashMap<Id, User>,
    /// Who is online, idle or busy, and doing what. Absent means offline.
    pub presences: HashMap<Id, UserStatus>,
    /// The live part of the member list of the guild on screen (`listed_guild`).
    pub member_lists: HashMap<Id, MemberList>,
    /// The guild whose member list is kept; `None` keeps any (before a guild is opened).
    listed_guild: Option<Id>,
    /// Roles and nicknames by guild and person, for names in the chat: messages loaded from
    /// history do not carry them, only live ones do.
    members: HashMap<Id, HashMap<Id, MemberInfo>>,
    /// (guild, person) already asked for with op 8 in this run.
    asked_members: HashSet<(Id, Id)>,
    /// Guild of every guild channel, for events that only carry a channel id.
    channel_guild: HashMap<Id, Id>,
    /// Friends, friend requests and blocked people, by the other person's id.
    pub relationships: HashMap<Id, Relationship>,
}

impl Store {
    pub fn me_id(&self) -> Option<Id> {
        self.me.as_ref().map(|u| u.id)
    }

    pub fn guild(&self, id: Id) -> Option<&Guild> {
        self.guilds.iter().find(|g| g.id == id)
    }

    /// Whether the account has Nitro (any tier): custom emojis and stickers from every server,
    /// animated emojis.
    pub fn has_nitro(&self) -> bool {
        self.me.as_ref().and_then(|me| me.premium_type).is_some_and(|tier| tier > 0)
    }

    pub fn guild_emojis(&mut self, update: crate::discord::model::GuildEmojisUpdate) {
        if let Some(guild) = self.guild_mut(update.guild_id) {
            guild.emojis = update.emojis;
        }
    }

    pub fn guild_stickers(&mut self, update: crate::discord::model::GuildStickersUpdate) {
        if let Some(guild) = self.guild_mut(update.guild_id) {
            guild.stickers = update.stickers;
        }
    }

    fn guild_mut(&mut self, id: Id) -> Option<&mut Guild> {
        self.guilds.iter_mut().find(|g| g.id == id)
    }

    pub fn dm(&self, id: Id) -> Option<&Channel> {
        self.dms.iter().find(|c| c.id == id)
    }

    /// A channel anywhere: a direct message or a guild channel.
    pub fn channel(&self, id: Id) -> Option<&Channel> {
        if let Some(guild) = self.channel_guild.get(&id) {
            return self.guild(*guild).and_then(|g| g.channel(id));
        }
        self.dm(id)
    }

    pub fn dm_name(&self, channel: &Channel) -> String {
        if let Some(name) = channel.name.as_deref().filter(|n| !n.is_empty()) {
            return name.to_owned();
        }
        let names: Vec<&str> = channel.recipients.iter().map(User::display_name).collect();
        if names.is_empty() { t!("Unknown").to_owned() } else { names.join(", ") }
    }

    pub fn dm_icon(&self, channel: &Channel) -> Option<String> {
        if channel.kind == channel_kind::GROUP_DM {
            return channel.icon.as_ref().map(|hash| format!("{CDN}/channel-icons/{}/{hash}.png?size=64", channel.id));
        }
        channel.recipients.first().map(|u| u.avatar_url(64))
    }

    pub fn log(&mut self, channel: Id) -> &mut ChannelLog {
        self.logs.entry(channel).or_default()
    }

    /// Keeps a channel's newest `keep` messages; older pages load again when scrolled to.
    pub fn trim_log(&mut self, channel: Id, keep: usize) {
        // A page on its way would leave a gap.
        if let Some(log) = self.logs.get_mut(&channel).filter(|log| !log.loading) {
            while log.messages.len() > keep {
                log.messages.pop_first();
                log.reached_start = false;
            }
        }
    }

    /// Drops a channel's messages unless something is being sent or loaded there; `true` when
    /// they were dropped.
    pub fn forget_log(&mut self, channel: Id) -> bool {
        let idle = self.logs.get(&channel).is_some_and(|log| log.pending.is_empty() && !log.loading);
        if idle {
            self.logs.remove(&channel);
        }
        idle
    }

    // ---- READY and guild data -------------------------------------------------------------

    pub fn apply_ready(&mut self, ready: Ready) {
        let me = ready.user.id;
        let users: HashMap<Id, User> = ready.users.into_iter().map(|u| (u.id, u)).collect();
        let settings: Vec<GuildSettings> = ready.user_guild_settings.map(|s| s.into_entries()).unwrap_or_default();
        let muted_guilds: HashSet<Id> = settings.iter().filter(|s| s.muted).filter_map(|s| s.guild_id).collect();
        self.muted_channels =
            settings.iter().flat_map(|s| s.channel_overrides.iter()).filter(|o| o.muted).map(|o| o.channel_id).collect();

        if let Some(settings) = &ready.user_settings {
            self.own = OwnStatus { status: settings.status.clone().unwrap_or_default(), custom: settings.custom_status.clone() };
            // Only a clear yes shares anything. Without the settings, what was known stays.
            self.share_activity = settings.show_current_game == Some(true);
        }
        self.session = ready.session_id;
        self.sessions = ready.sessions;
        self.people = users.clone();
        self.relationships = ready
            .relationships
            .into_iter()
            .map(|mut relationship| {
                if relationship.user.is_none() {
                    relationship.user = users.get(&relationship.id).cloned();
                }
                (relationship.id, relationship)
            })
            .collect();
        for user in self.relationships.values().filter_map(|r| r.user.as_ref()) {
            self.people.entry(user.id).or_insert_with(|| user.clone());
        }
        self.voice.clear();
        self.calls.clear();
        self.presences.clear();
        self.member_lists.clear();
        self.asked_members.clear();
        for presence in &ready.presences {
            self.presence_update(presence);
        }

        let mut merged = ready.merged_members.into_iter();
        let mut voice = Vec::new();
        let mut presences = Vec::new();
        self.guilds = ready
            .guilds
            .into_iter()
            .map(|mut raw| {
                let members = merged.next().unwrap_or_default();
                for mut state in std::mem::take(&mut raw.voice_states) {
                    state.guild_id = Some(raw.id);
                    voice.push(state);
                }
                presences.append(&mut raw.presences);
                let mut guild = normalize_guild(raw, me, &members);
                guild.muted = muted_guilds.contains(&guild.id);
                guild
            })
            .filter(|g| !g.name.is_empty())
            .collect();
        for guild in &mut self.guilds {
            guild.tree = build_tree(guild, me);
        }
        for state in voice {
            self.voice_state_update(state);
        }
        for presence in &presences {
            self.presence_update(presence);
        }

        self.dms = ready
            .private_channels
            .into_iter()
            .map(|mut channel| {
                if channel.recipients.is_empty() {
                    channel.recipients = channel.recipient_ids.iter().filter_map(|id| users.get(id).cloned()).collect();
                }
                channel
            })
            .collect();
        self.sort_dms();

        self.reads = ready
            .read_state
            .map(|r| r.into_entries())
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.read_state_type == 0)
            .map(|e| (e.id, ReadMark { last_read: e.last_message_id, mentions: e.mention_count }))
            .collect();

        self.me = Some(ready.user);
        self.reindex();
        for log in self.logs.values_mut() {
            log.fresh = false;
        }
    }

    /// Restores what the last run saved, so the window shows content before Discord answers.
    pub fn restore(&mut self, snapshot: crate::cache::Snapshot) {
        self.me = snapshot.me;
        self.guilds = snapshot.guilds;
        self.dms = snapshot.dms;
        self.reads = snapshot.reads;
        self.muted_channels = snapshot.muted_channels;
        if let Some(me) = self.me_id() {
            for guild in &mut self.guilds {
                guild.tree = build_tree(guild, me);
            }
        }
        for (channel, messages) in snapshot.logs {
            let log = self.log(channel);
            if log.messages.is_empty() {
                log.messages = messages.into_iter().map(|m| (m.id, m)).collect();
            }
        }
        self.reindex();
    }

    pub fn reindex(&mut self) {
        self.channel_guild =
            self.guilds.iter().flat_map(|g| g.channels.iter().map(move |c| (c.id, g.id))).collect();
    }

    fn sort_dms(&mut self) {
        self.dms.sort_by_key(|c| std::cmp::Reverse(c.last_message_id.unwrap_or(c.id)));
    }

    fn rebuild_tree(&mut self, guild: Id) {
        let Some(me) = self.me_id() else { return };
        if let Some(g) = self.guild_mut(guild) {
            g.tree = build_tree(g, me);
        }
    }

    pub fn guild_create(&mut self, mut raw: RawGuild) {
        let Some(me) = self.me_id() else { return };
        if raw.unavailable {
            return;
        }
        let guild_id = raw.id;
        self.voice.retain(|(guild, _), _| *guild != Some(guild_id));
        for mut state in std::mem::take(&mut raw.voice_states) {
            state.guild_id = Some(guild_id);
            self.voice_state_update(state);
        }
        for presence in std::mem::take(&mut raw.presences) {
            self.presence_update(&presence);
        }
        let mut guild = normalize_guild(raw, me, &[]);
        if let Some(old) = self.guild(guild.id) {
            guild.muted = old.muted;
            if guild.my_roles.is_none() {
                guild.my_roles = old.my_roles.clone();
            }
        }
        guild.tree = build_tree(&guild, me);
        match self.guilds.iter().position(|g| g.id == guild.id) {
            Some(i) => self.guilds[i] = guild,
            None => self.guilds.push(guild),
        }
        self.reindex();
    }

    pub fn guild_update(&mut self, update: GuildUpdate) {
        let Some(guild) = self.guild_mut(update.id) else { return };
        if let Some(name) = update.name {
            guild.name = name;
        }
        guild.icon = update.icon;
        if update.owner_id.is_some() {
            guild.owner_id = update.owner_id;
        }
        if let Some(roles) = update.roles {
            guild.roles = roles;
        }
        self.rebuild_tree(update.id);
    }

    pub fn guild_delete(&mut self, event: GuildDelete) {
        if !event.unavailable {
            self.guilds.retain(|g| g.id != event.id);
            self.reindex();
        }
    }

    pub fn channel_upsert(&mut self, channel: Channel) {
        match channel.guild_id {
            Some(guild_id) => {
                let Some(guild) = self.guild_mut(guild_id) else { return };
                match guild.channels.iter().position(|c| c.id == channel.id) {
                    Some(i) => {
                        let last = guild.channels[i].last_message_id;
                        guild.channels[i] = channel;
                        if guild.channels[i].last_message_id.is_none() {
                            guild.channels[i].last_message_id = last;
                        }
                    }
                    None => guild.channels.push(channel),
                }
                self.rebuild_tree(guild_id);
                self.reindex();
            }
            None => {
                match self.dms.iter().position(|c| c.id == channel.id) {
                    Some(i) => self.dms[i] = channel,
                    None => self.dms.push(channel),
                }
                self.sort_dms();
            }
        }
    }

    pub fn channel_delete(&mut self, channel: Channel) {
        match channel.guild_id {
            Some(guild_id) => {
                if let Some(guild) = self.guild_mut(guild_id) {
                    guild.channels.retain(|c| c.id != channel.id);
                }
                self.rebuild_tree(guild_id);
                self.reindex();
            }
            None => self.dms.retain(|c| c.id != channel.id),
        }
        self.logs.remove(&channel.id);
    }

    pub fn role_upsert(&mut self, event: RoleEvent) {
        let Some(role) = event.role else { return };
        if let Some(guild) = self.guild_mut(event.guild_id) {
            match guild.roles.iter().position(|r| r.id == role.id) {
                Some(i) => guild.roles[i] = role,
                None => guild.roles.push(role),
            }
        }
        self.rebuild_tree(event.guild_id);
    }

    pub fn role_delete(&mut self, event: RoleEvent) {
        let Some(role_id) = event.role_id else { return };
        if let Some(guild) = self.guild_mut(event.guild_id) {
            guild.roles.retain(|r| r.id != role_id);
        }
        self.rebuild_tree(event.guild_id);
    }

    pub fn member_update(&mut self, event: MemberUpdate) {
        if let Some(user) = event.user.as_ref() {
            let info = MemberInfo { roles: event.roles.clone(), nick: event.nick.clone() };
            self.members.entry(event.guild_id).or_default().insert(user.id, info);
        }
        if event.user.as_ref().map(|u| u.id) != self.me_id() {
            return;
        }
        if let Some(guild) = self.guild_mut(event.guild_id) {
            guild.my_roles = Some(event.roles);
        }
        self.rebuild_tree(event.guild_id);
    }

    // ---- Voice --------------------------------------------------------------------------

    pub fn voice_state_update(&mut self, mut state: VoiceState) {
        if let Some(user) = state.member.as_mut().and_then(|m| m.user.take()) {
            self.people.insert(user.id, user);
        }
        let key = (state.guild_id, state.user_id);
        if state.channel_id.is_none() {
            self.voice.remove(&key);
        } else {
            self.voice.insert(key, state);
        }
    }

    pub fn call_upsert(&mut self, mut call: Call) {
        let channel = call.channel_id;
        self.voice.retain(|(guild, _), state| guild.is_some() || state.channel_id != Some(channel));
        for mut state in std::mem::take(&mut call.voice_states) {
            state.guild_id = None;
            state.channel_id = state.channel_id.or(Some(channel));
            self.voice_state_update(state);
        }
        self.calls.insert(channel, call);
    }

    pub fn call_delete(&mut self, event: CallDelete) {
        self.calls.remove(&event.channel_id);
        self.voice.retain(|(guild, _), state| guild.is_some() || state.channel_id != Some(event.channel_id));
    }

    /// Everyone in a voice channel or call, in a stable order.
    pub fn voice_in(&self, channel: Id) -> Vec<&VoiceState> {
        let mut states: Vec<&VoiceState> = self.voice.values().filter(|s| s.channel_id == Some(channel)).collect();
        states.sort_by_key(|s| s.user_id);
        states
    }

    /// A direct-message call ringing this account that it has not joined.
    pub fn incoming_call(&self) -> Option<Id> {
        let me = self.me_id()?;
        let joined = self.voice.get(&(None, me)).and_then(|s| s.channel_id);
        self.calls
            .values()
            .find(|call| call.ringing.contains(&me) && joined != Some(call.channel_id))
            .map(|call| call.channel_id)
    }

    /// What to call someone in a voice list: their server nickname, else their name.
    pub fn person_name(&self, state: &VoiceState) -> String {
        if let Some(nick) = state.member.as_ref().and_then(|m| m.nick.as_deref()).filter(|n| !n.is_empty()) {
            return nick.to_owned();
        }
        match self.person(state.user_id) {
            Some(user) => user.display_name().to_owned(),
            None => t!("Unknown user").to_owned(),
        }
    }

    // ---- Presence and member lists -----------------------------------------------------------

    // ---- Friends and groups ---------------------------------------------------------------

    /// A friend, a request or a block arrived or changed (a request accepted becomes a friend).
    pub fn relationship_upsert(&mut self, mut relationship: Relationship) {
        if relationship.user.is_none() {
            relationship.user = self.relationships.get(&relationship.id).and_then(|old| old.user.clone());
        }
        if let Some(user) = &relationship.user {
            self.people.insert(user.id, user.clone());
        }
        self.relationships.insert(relationship.id, relationship);
    }

    pub fn relationship_remove(&mut self, user: Id) {
        self.relationships.remove(&user);
    }

    /// The people with one of these relationships, by name.
    pub fn relations(&self, kinds: &[u8]) -> Vec<&Relationship> {
        let mut found: Vec<&Relationship> =
            self.relationships.values().filter(|r| kinds.contains(&r.kind) && r.user.is_some()).collect();
        found.sort_by_cached_key(|r| r.user.as_ref().map(|u| u.display_name().to_lowercase()).unwrap_or_default());
        found
    }

    /// Someone was added to a group.
    pub fn recipient_add(&mut self, event: RecipientEvent) {
        self.people.insert(event.user.id, event.user.clone());
        if let Some(group) = self.dms.iter_mut().find(|c| c.id == event.channel_id)
            && !group.recipients.iter().any(|u| u.id == event.user.id)
        {
            group.recipients.push(event.user);
        }
    }

    /// Someone left or was removed from a group; when it is the account, the group goes.
    pub fn recipient_remove(&mut self, event: RecipientEvent) {
        if Some(event.user.id) == self.me_id() {
            self.dms.retain(|c| c.id != event.channel_id);
        } else if let Some(group) = self.dms.iter_mut().find(|c| c.id == event.channel_id) {
            group.recipients.retain(|u| u.id != event.user.id);
        }
    }

    pub fn presence_update(&mut self, presence: &Presence) {
        let Some(id) = presence.user_id() else { return };
        match Status::parse(&presence.status) {
            Status::Offline => {
                self.presences.remove(&id);
            }
            status => {
                self.presences.insert(id, UserStatus { status, activity: presence.activity_line(), activities: presence.activities.clone() });
            }
        }
    }

    /// Someone's status and activities; the account's own come from its settings.
    pub fn presence(&self, user: Id) -> UserStatus {
        let mut presence = self.presences.get(&user).cloned().unwrap_or_default();
        if Some(user) == self.me_id() {
            presence.status = self.own.status();
            // What this PC says now, then what the account's other clients do (Discord may not
            // have echoed the first yet, or still echo it after it ended).
            let elsewhere = self.others().flat_map(|session| &session.activities).filter(|a| a.kind != 4);
            let mut activities: Vec<Activity> = Vec::new();
            for activity in self.doing.iter().chain(elsewhere) {
                if !activities.iter().any(|a| a.name.eq_ignore_ascii_case(&activity.name)) {
                    activities.push(activity.clone());
                }
            }
            presence.activities = activities;
            if let Some(custom) = self.own.custom() {
                presence.activities.insert(0, custom.activity());
            }
            presence.activity = presence.activities.iter().find_map(Activity::line);
        }
        presence
    }

    /// The account's other clients.
    fn others(&self) -> impl Iterator<Item = &ClientSession> {
        self.sessions.iter().filter(|session| session.session_id != self.session && session.session_id != "all")
    }

    pub fn sessions_replace(&mut self, sessions: Vec<ClientSession>) {
        self.sessions = sessions;
    }

    /// Whether another of the account's clients already tells Discord about this activity, so it
    /// doesn't show twice: Discord's app always wins, and of two like this one, the first by id.
    pub fn told_elsewhere(&self, name: &str) -> bool {
        self.others()
            .filter(|session| session.client_info.client == "desktop" || session.session_id < self.session)
            .any(|session| session.activities.iter().any(|a| a.kind != 4 && a.name.eq_ignore_ascii_case(name)))
    }

    pub fn user_settings(&mut self, update: UserSettingsUpdate) {
        if let Some(share) = update.show_current_game {
            self.share_activity = share;
        }
        if let Some(status) = update.status {
            self.own.status = status;
        }
        if let Some(custom) = update.custom_status {
            self.own.custom = custom;
        }
    }

    pub fn status(&self, user: Id) -> Status {
        self.presences.get(&user).map(|p| p.status).unwrap_or_default()
    }

    pub fn ready_supplemental(&mut self, supplemental: ReadySupplemental) {
        let Some(merged) = supplemental.merged_presences else { return };
        for presence in merged.friends.iter().chain(merged.guilds.iter().flatten()) {
            self.presence_update(presence);
        }
    }

    /// Keeps only `guild`'s member list: a big server's list is megabytes, and the guilds left
    /// are no longer subscribed to (it loads again when one is opened).
    pub fn show_member_list(&mut self, guild: Option<Id>) {
        self.listed_guild = guild;
        self.member_lists.retain(|id, _| Some(*id) == guild);
    }

    pub fn member_list_update(&mut self, update: MemberListUpdate) {
        if self.listed_guild.is_some_and(|guild| guild != update.guild_id) {
            // A guild left a moment ago, before Discord took the unsubscribe.
            return;
        }
        let list = self.member_lists.entry(update.guild_id).or_default();
        if list.id != update.id {
            *list = MemberList { id: update.id.clone(), ..Default::default() };
        }
        list.member_count = update.member_count;
        list.online_count = update.online_count;
        let mut seen = Vec::new();
        for op in update.ops {
            match op {
                ListOp::Sync { range, items } => {
                    let start = range[0] as usize;
                    list.grow(start + items.len());
                    for (offset, item) in items.into_iter().enumerate() {
                        seen.push(item.clone());
                        if let Some(row) = list.rows.get_mut(start + offset) {
                            *row = Some(item);
                        }
                    }
                }
                ListOp::Insert { index, item } => {
                    list.grow(index as usize);
                    seen.push(item.clone());
                    if index as usize <= list.rows.len() {
                        list.rows.insert(index as usize, Some(item));
                    }
                }
                ListOp::Update { index, item } => {
                    list.grow(index as usize + 1);
                    seen.push(item.clone());
                    if let Some(row) = list.rows.get_mut(index as usize) {
                        *row = Some(item);
                    }
                }
                ListOp::Delete { index } => {
                    if (index as usize) < list.rows.len() {
                        list.rows.remove(index as usize);
                    }
                }
                ListOp::Invalidate { range } => {
                    let end = (range[1] as usize + 1).min(list.rows.len());
                    for row in list.rows.iter_mut().take(end).skip(range[0] as usize) {
                        *row = None;
                    }
                }
            }
        }
        // Every heading plus its members; rows past that are gone.
        let total: usize = update.groups.iter().map(|g| g.count as usize + 1).sum();
        list.rows.resize(total.min(MemberList::MAX_ROWS), None);
        for item in seen {
            let ListItem::Member(member) = item else { continue };
            if let Some(user) = &member.user {
                let info = MemberInfo { roles: member.roles.clone(), nick: member.nick.clone() };
                self.members.entry(update.guild_id).or_default().insert(user.id, info);
            }
            if let Some(presence) = &member.presence {
                let mut presence = presence.clone();
                presence.user_id = presence.user_id.or(member.user.as_ref().map(|u| u.id));
                self.presence_update(&presence);
            }
        }
    }

    /// A person's roles and nickname in a guild, when known.
    pub fn member(&self, guild: Id, user: Id) -> Option<&MemberInfo> {
        self.members.get(&guild).and_then(|m| m.get(&user))
    }

    /// The members of a guild known so far.
    pub fn known_members(&self, guild: Id) -> Vec<Id> {
        self.members.get(&guild).map(|members| members.keys().copied().collect()).unwrap_or_default()
    }

    /// The members op 8 answered.
    pub fn members_chunk(&mut self, chunk: MembersChunk) {
        let known = self.members.entry(chunk.guild_id).or_default();
        for member in chunk.members {
            if let Some(id) = member.id() {
                known.insert(id, MemberInfo { roles: member.roles, nick: member.nick });
                // A member found by name may not have been seen anywhere else yet.
                if let Some(user) = member.user {
                    self.people.entry(id).or_insert(user);
                }
            }
        }
        for presence in &chunk.presences {
            self.presence_update(presence);
        }
    }

    /// Those of `users` whose roles are unknown and were not asked for yet (they are marked as
    /// asked now).
    pub fn members_to_ask(&mut self, guild: Id, users: impl IntoIterator<Item = Id>) -> Vec<Id> {
        let mut ask = Vec::new();
        for user in users {
            if self.member(guild, user).is_none() && self.asked_members.insert((guild, user)) {
                ask.push(user);
            }
        }
        ask
    }

    /// A person's roles in a guild: the account's own come with the guild.
    pub fn roles_of<'a>(&'a self, guild: &'a Guild, user: Id) -> Option<&'a [Id]> {
        match self.member(guild.id, user) {
            Some(info) => Some(&info.roles),
            None if Some(user) == self.me_id() => guild.my_roles.as_deref(),
            None => None,
        }
    }

    /// The color of a person's highest colored role, as Discord paints their name.
    pub fn role_color(&self, guild: &Guild, user: Id) -> Option<u32> {
        let roles = self.roles_of(guild, user)?;
        guild.roles.iter().filter(|r| roles.contains(&r.id) && r.color != 0).max_by_key(|r| r.position).map(|r| r.color)
    }

    pub fn person(&self, id: Id) -> Option<&User> {
        if let Some(me) = self.me.as_ref().filter(|me| me.id == id) {
            return Some(me);
        }
        self.people.get(&id).or_else(|| self.dms.iter().flat_map(|c| c.recipients.iter()).find(|u| u.id == id))
    }

    // ---- Messages -----------------------------------------------------------------------

    /// A new message. `viewing` is the channel on screen, which stays read.
    pub fn message_create(&mut self, message: Message, viewing: Option<Id>) {
        let channel_id = message.channel_id;
        let id = message.id;
        let mentions_me = self.mentions_me(&message);
        let author = message.author.id;
        let from_me = Some(author) == self.me_id();
        // Roles and nicknames only for chats in memory: messages in every other channel of every
        // guild would add their authors for nothing.
        if let (Some(guild), Some(member), true) = (message.guild_id, message.member.as_ref(), self.logs.contains_key(&channel_id)) {
            let info = MemberInfo { roles: member.roles.clone(), nick: member.nick.clone() };
            self.members.entry(guild).or_default().insert(author, info);
        }

        self.set_last_message(channel_id, id);
        if let Some(log) = self.logs.get_mut(&channel_id) {
            if let Some(nonce) = &message.nonce {
                log.pending.retain(|p| &p.nonce != nonce);
            }
            log.messages.insert(id, message);
            // A chat in the background keeps its latest page, as when it was left.
            let keep = if viewing == Some(channel_id) || log.loading { KEEP_MESSAGES } else { KEEP_IN_BACKGROUND };
            trim(log, keep);
        }
        if let Some(list) = self.typing.get_mut(&channel_id) {
            list.retain(|(user, _, _)| *user != author);
        }
        if viewing == Some(channel_id) || from_me {
            self.mark_read(channel_id, id);
        } else if mentions_me {
            self.reads.entry(channel_id).or_default().mentions += 1;
        }
    }

    fn mentions_me(&self, message: &Message) -> bool {
        let Some(me) = self.me_id() else { return false };
        if message.guild_id.is_none() && message.author.id != me {
            return true;
        }
        if message.mentions.iter().any(|u| u.id == me) || message.mention_everyone {
            return true;
        }
        match message.guild_id.and_then(|g| self.guild(g)).and_then(|g| g.my_roles.as_ref()) {
            Some(roles) => message.mention_roles.iter().any(|r| roles.contains(r)),
            None => false,
        }
    }

    fn set_last_message(&mut self, channel_id: Id, id: Id) {
        if let Some(guild) = self.channel_guild.get(&channel_id).copied() {
            if let Some(channel) = self.guild_mut(guild).and_then(|g| g.channels.iter_mut().find(|c| c.id == channel_id)) {
                channel.last_message_id = Some(id);
            }
        } else if let Some(channel) = self.dms.iter_mut().find(|c| c.id == channel_id) {
            channel.last_message_id = Some(id);
            self.sort_dms();
        }
    }

    /// An edit, or embeds Discord added to a message; replies to it show the new text too.
    pub fn message_update(&mut self, update: MessageUpdate) {
        let Some(log) = self.logs.get_mut(&update.channel_id) else { return };
        let apply = |message: &mut Message| {
            if let Some(content) = &update.content {
                message.content.clone_from(content);
            }
            if update.edited_timestamp.is_some() {
                message.edited_timestamp.clone_from(&update.edited_timestamp);
            }
            if let Some(embeds) = &update.embeds {
                message.embeds.clone_from(embeds);
            }
            if let Some(attachments) = &update.attachments {
                message.attachments.clone_from(attachments);
            }
        };
        for message in log.messages.values_mut() {
            if message.id == update.id {
                apply(message);
            } else if let Some(answered) = message.referenced_message.as_deref_mut().filter(|r| r.id == update.id) {
                apply(answered);
            }
        }
    }

    /// Messages deleted; replies to them say the original was deleted, as in Discord.
    pub fn message_delete(&mut self, event: MessageDelete) {
        let Some(log) = self.logs.get_mut(&event.channel_id) else { return };
        let ids: Vec<Id> = event.id.into_iter().chain(event.ids).collect();
        for id in &ids {
            log.messages.remove(id);
        }
        for message in log.messages.values_mut() {
            if message.referenced_message.as_ref().is_some_and(|r| ids.contains(&r.id)) {
                let answered = message.referenced_message.take().map(|r| r.id);
                message.message_reference.get_or_insert_with(Default::default).message_id = answered;
            }
        }
    }

    /// Takes a message out of its chat (a deletion on its way), to put back with
    /// `put_back_message` if Discord refuses.
    pub fn take_message(&mut self, channel: Id, id: Id) -> Option<Message> {
        self.logs.get_mut(&channel)?.messages.remove(&id)
    }

    pub fn put_back_message(&mut self, message: Message) {
        if let Some(log) = self.logs.get_mut(&message.channel_id) {
            log.messages.insert(message.id, message);
        }
    }

    /// Whether the account may delete other people's messages in a channel. Direct messages and
    /// groups never allow it; a server whose roles for the account are unknown counts as no.
    pub fn can_ping_everyone(&self, channel: Id) -> bool {
        let Some(me) = self.me_id() else { return false };
        let Some(guild) = self.channel_guild.get(&channel).and_then(|g| self.guild(*g)) else { return false };
        guild.channel(channel).is_some_and(|c| permissions(guild, c, me).is_some_and(|p| p & MENTION_EVERYONE != 0))
    }

    pub fn can_manage_messages(&self, channel: Id) -> bool {
        let Some(me) = self.me_id() else { return false };
        let Some(guild) = self.channel_guild.get(&channel).and_then(|g| self.guild(*g)) else { return false };
        guild.channel(channel).is_some_and(|c| permissions(guild, c, me).is_some_and(|p| p & MANAGE_MESSAGES != 0))
    }

    /// The account's newest message in a chat that can be edited: what Up in an empty message
    /// box edits.
    pub fn last_editable(&self, channel: Id) -> Option<&Message> {
        let me = self.me_id()?;
        self.logs.get(&channel)?.messages.values().rev().find(|m| Rights::of(m, Some(me), false).edit)
    }

    pub fn reaction(&mut self, event: ReactionEvent, added: bool) {
        let me = self.me_id();
        let Some(message) = self.logs.get_mut(&event.channel_id).and_then(|l| l.messages.get_mut(&event.message_id)) else {
            return;
        };
        let by_me = Some(event.user_id) == me;
        match message.reactions.iter().position(|r| r.emoji.id == event.emoji.id && r.emoji.name == event.emoji.name) {
            Some(i) => {
                let reaction = &mut message.reactions[i];
                // The account's own reactions are shown before Discord echoes them; the echo
                // must not count them twice.
                if by_me && reaction.me == added {
                    return;
                }
                if added {
                    reaction.count += 1;
                    reaction.me |= by_me;
                } else {
                    reaction.count = reaction.count.saturating_sub(1);
                    if by_me {
                        reaction.me = false;
                    }
                    if reaction.count == 0 {
                        message.reactions.remove(i);
                    }
                }
            }
            None if added => message.reactions.push(Reaction { emoji: event.emoji, count: 1, me: by_me }),
            None => {}
        }
    }

    /// A loaded message.
    pub fn message(&self, channel: Id, id: Id) -> Option<&Message> {
        self.logs.get(&channel)?.messages.get(&id)
    }

    /// Mutes or unmutes a server here, before Discord confirms it.
    pub fn set_guild_muted(&mut self, guild: Id, muted: bool) {
        if let Some(guild) = self.guilds.iter_mut().find(|g| g.id == guild) {
            guild.muted = muted;
        }
    }

    /// Mutes or unmutes a channel or direct message here, before Discord confirms it.
    pub fn set_channel_muted(&mut self, channel: Id, muted: bool) {
        if muted {
            self.muted_channels.insert(channel);
        } else {
            self.muted_channels.remove(&channel);
        }
    }

    /// `USER_GUILD_SETTINGS_UPDATE`: a server's (or the direct messages') mute settings changed.
    pub fn guild_settings_update(&mut self, settings: GuildSettings) {
        if let Some(guild) = settings.guild_id {
            self.set_guild_muted(guild, settings.muted);
        }
        for channel in &settings.channel_overrides {
            self.set_channel_muted(channel.channel_id, channel.muted);
        }
    }

    pub fn typing_start(&mut self, event: TypingStart) {
        if Some(event.user_id) == self.me_id() {
            return;
        }
        let name = event
            .member
            .as_ref()
            .and_then(|m| m.nick.clone().or_else(|| m.user.as_ref().map(|u| u.display_name().to_owned())))
            .or_else(|| {
                self.dm(event.channel_id)
                    .and_then(|c| c.recipients.iter().find(|u| u.id == event.user_id))
                    .map(|u| u.display_name().to_owned())
            })
            .unwrap_or_else(|| t!("Someone").to_owned());
        let list = self.typing.entry(event.channel_id).or_default();
        list.retain(|(user, _, _)| *user != event.user_id);
        list.push((event.user_id, name, Instant::now() + std::time::Duration::from_secs(10)));
    }

    /// Names typing in a channel right now.
    pub fn typing_in(&mut self, channel: Id) -> Vec<String> {
        let now = Instant::now();
        let Some(list) = self.typing.get_mut(&channel) else { return Vec::new() };
        list.retain(|(_, _, until)| *until > now);
        list.iter().map(|(_, name, _)| name.clone()).collect()
    }

    /// Messages fetched from the API (newest first, as Discord returns them).
    pub fn messages_loaded(&mut self, channel: Id, before: Option<Id>, messages: Vec<Message>, page: usize) {
        let log = self.log(channel);
        log.loading = false;
        log.error = None;
        if before.is_none() {
            // The newest page replaces what the cache had, so deleted messages disappear.
            let newest = messages.first().map(|m| m.id);
            let oldest = messages.last().map(|m| m.id);
            if let (Some(_), Some(oldest)) = (newest, oldest) {
                log.messages.retain(|id, _| *id < oldest);
            } else {
                log.messages.clear();
            }
            log.fresh = true;
        }
        if messages.len() < page {
            log.reached_start = true;
        }
        for message in messages {
            log.messages.insert(message.id, message);
        }
        if before.is_none() {
            trim(log, KEEP_MESSAGES);
        }
    }

    pub fn mark_read(&mut self, channel: Id, message: Id) {
        let mark = self.reads.entry(channel).or_default();
        if mark.last_read.is_none_or(|last| last < message) {
            mark.last_read = Some(message);
        }
        mark.mentions = 0;
    }

    pub fn message_ack(&mut self, ack: MessageAck) {
        if let Some(message) = ack.message_id {
            self.mark_read(ack.channel_id, message);
        }
    }

    // ---- Unread state ---------------------------------------------------------------------

    pub fn is_unread(&self, channel: &Channel) -> bool {
        if !channel.is_text() || self.muted_channels.contains(&channel.id) {
            return false;
        }
        match (channel.last_message_id, self.reads.get(&channel.id)) {
            (Some(last), Some(mark)) => mark.last_read.is_none_or(|read| last > read),
            _ => false,
        }
    }

    pub fn mentions(&self, channel: Id) -> u32 {
        self.reads.get(&channel).map(|m| m.mentions).unwrap_or(0)
    }

    /// (unread, mention count) for a guild's visible channels.
    pub fn guild_badge(&self, guild: &Guild) -> (bool, u32) {
        let mut unread = false;
        let mut mentions = 0;
        for item in &guild.tree {
            if let TreeItem::Channel(id) = item
                && let Some(channel) = guild.channel(*id) {
                    unread |= !guild.muted && self.is_unread(channel);
                    mentions += self.mentions(*id);
                }
        }
        (unread, mentions)
    }

    pub fn dm_mentions(&self) -> u32 {
        self.dms.iter().filter(|c| self.is_unread(c)).map(|c| self.mentions(c.id).max(1)).sum()
    }
}

fn trim(log: &mut ChannelLog, keep: usize) {
    while log.messages.len() > keep {
        log.messages.pop_first();
        log.reached_start = false;
    }
}

fn normalize_guild(raw: RawGuild, me: Id, merged: &[Member]) -> Guild {
    let properties = raw.properties.unwrap_or_default();
    let my_roles = raw
        .members
        .iter()
        .chain(merged.iter())
        .find(|m| m.id() == Some(me) || (m.id().is_none() && !merged.is_empty()))
        .map(|m| m.roles.clone());
    let guild_id = raw.id;
    Guild {
        id: raw.id,
        name: raw.name.or(properties.name).unwrap_or_default(),
        icon: raw.icon.or(properties.icon),
        owner_id: raw.owner_id.or(properties.owner_id),
        roles: raw.roles,
        my_roles,
        channels: raw
            .channels
            .into_iter()
            .map(|mut c| {
                c.guild_id = Some(guild_id);
                c
            })
            .collect(),
        muted: false,
        tree: Vec::new(),
        emojis: raw.emojis,
        stickers: raw.stickers,
    }
}

/// What the account may do with a message: reply to it, edit it, delete it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub reply: bool,
    pub edit: bool,
    pub delete: bool,
}

impl Rights {
    /// As Discord allows: anyone replies to messages (not to group or call notices), authors edit
    /// their own plain messages, and delete them; Manage Messages deletes anyone's.
    pub fn of(message: &Message, me: Option<Id>, manage_messages: bool) -> Rights {
        let mine = me.is_some_and(|me| message.author.id == me);
        Rights {
            reply: message_kind::replyable(message.kind),
            edit: mine && message_kind::editable(message.kind),
            delete: (mine || manage_messages) && message_kind::deletable(message.kind),
        }
    }
}

/// The account's permissions in a channel, following Discord's documented order: base roles,
/// then the @everyone overwrite, then role overwrites together, then the member overwrite.
/// `None` when Discord did not say which roles the account has.
pub fn permissions(guild: &Guild, channel: &Channel, me: Id) -> Option<u64> {
    if guild.owner_id == Some(me) {
        return Some(u64::MAX);
    }
    let my_roles = guild.my_roles.as_ref()?;
    let everyone = guild.roles.iter().find(|r| r.id == guild.id).map(|r| r.permissions).unwrap_or(0);
    let mut perms = guild.roles.iter().filter(|r| my_roles.contains(&r.id)).fold(everyone, |p, r| p | r.permissions);
    if perms & ADMINISTRATOR != 0 {
        return Some(u64::MAX);
    }
    if let Some(o) = channel.permission_overwrites.iter().find(|o| o.id == guild.id) {
        perms = (perms & !o.deny) | o.allow;
    }
    let (allow, deny) = channel
        .permission_overwrites
        .iter()
        .filter(|o| o.kind == 0 && my_roles.contains(&o.id))
        .fold((0, 0), |(a, d), o| (a | o.allow, d | o.deny));
    perms = (perms & !deny) | allow;
    if let Some(o) = channel.permission_overwrites.iter().find(|o| o.kind == 1 && o.id == me) {
        perms = (perms & !o.deny) | o.allow;
    }
    Some(perms)
}

/// Whether the account sees a channel; every channel shows while its roles are unknown.
pub fn can_view(guild: &Guild, channel: &Channel, me: Id) -> bool {
    permissions(guild, channel, me).is_none_or(|p| p & VIEW_CHANNEL != 0)
}

/// Discord's sidebar order: loose channels first, then categories; text before voice inside each.
pub fn build_tree(guild: &Guild, me: Id) -> Vec<TreeItem> {
    let visible: Vec<&Channel> =
        guild.channels.iter().filter(|c| c.kind != channel_kind::CATEGORY && can_view(guild, c, me)).collect();
    let key = |c: &&Channel| (c.is_voice(), c.position, c.id);
    let categories: HashSet<Id> =
        guild.channels.iter().filter(|c| c.kind == channel_kind::CATEGORY).map(|c| c.id).collect();

    let mut loose: Vec<&Channel> =
        visible.iter().copied().filter(|c| c.parent_id.is_none_or(|p| !categories.contains(&p))).collect();
    loose.sort_by_key(key);

    let mut cats: Vec<&Channel> = guild.channels.iter().filter(|c| c.kind == channel_kind::CATEGORY).collect();
    cats.sort_by_key(|c| (c.position, c.id));

    let mut tree: Vec<TreeItem> = loose.iter().map(|c| TreeItem::Channel(c.id)).collect();
    for category in cats {
        let mut children: Vec<&Channel> = visible.iter().copied().filter(|c| c.parent_id == Some(category.id)).collect();
        if children.is_empty() {
            continue;
        }
        children.sort_by_key(key);
        tree.push(TreeItem::Category(category.id));
        tree.extend(children.iter().map(|c| TreeItem::Channel(c.id)));
    }
    tree
}

#[cfg(test)]
mod tests {
    use crate::discord::model::*;
    use crate::state::*;

    fn list_update(json: &str) -> MemberListUpdate {
        serde_json::from_str(json).unwrap()
    }

    fn row_name(store: &Store, index: usize) -> String {
        match &store.member_lists[&Id(1)].rows[index] {
            Some(ListItem::Group(group)) => format!("[{}]", group.id),
            Some(ListItem::Member(member)) => member.user.as_ref().map(|u| u.username.clone()).unwrap_or_default(),
            None => "?".into(),
        }
    }

    #[test]
    fn authors_get_the_color_of_their_highest_colored_role() {
        let mut store = Store::default();
        let role = |id: u64, position: i32, color: u32| Role { id: Id(id), position, color, ..Default::default() };
        let guild = Guild { id: Id(1), roles: vec![role(1, 0, 0), role(2, 1, 0xff0000), role(3, 5, 0x00ff00), role(4, 9, 0)], ..Default::default() };
        // Unknown people are asked for once.
        assert_eq!(store.members_to_ask(Id(1), [Id(7), Id(8), Id(7)]), vec![Id(7), Id(8)]);
        assert!(store.members_to_ask(Id(1), [Id(7)]).is_empty());
        let chunk: MembersChunk = serde_json::from_str(
            r#"{"guild_id":"1","members":[{"user":{"id":"7","username":"ana"},"roles":["2","3","4"],"nick":"Ana"}]}"#,
        )
        .unwrap();
        store.members_chunk(chunk);
        assert_eq!(store.role_color(&guild, Id(7)), Some(0x00ff00), "the highest role with a color wins");
        assert_eq!(store.member(Id(1), Id(7)).and_then(|m| m.nick.as_deref()), Some("Ana"));
        assert_eq!(store.role_color(&guild, Id(8)), None);
    }

    #[test]
    fn member_list_follows_sync_insert_and_delete() {
        let mut store = Store::default();
        store.member_list_update(list_update(
            r#"{"guild_id":"1","id":"everyone","member_count":3,"online_count":2,
                "groups":[{"id":"online","count":2},{"id":"offline","count":1}],
                "ops":[{"op":"SYNC","range":[0,99],"items":[
                    {"group":{"id":"online","count":2}},
                    {"member":{"user":{"id":"10","username":"ana"},"roles":[],"presence":{"status":"online","activities":[{"type":0,"name":"Factorio"}]}}},
                    {"member":{"user":{"id":"11","username":"leo"},"roles":[],"presence":{"status":"dnd","activities":[]}}},
                    {"group":{"id":"offline","count":1}},
                    {"member":{"user":{"id":"12","username":"mia"},"roles":[],"presence":{"status":"offline","activities":[]}}}
                ]}]}"#,
        ));
        assert_eq!((0..5).map(|i| row_name(&store, i)).collect::<Vec<_>>(), ["[online]", "ana", "leo", "[offline]", "mia"]);
        assert_eq!(store.status(Id(10)), Status::Online);
        assert_eq!(store.presences[&Id(10)].activity.as_deref(), Some("Playing Factorio"));
        assert_eq!(store.status(Id(11)), Status::DoNotDisturb);
        assert_eq!(store.status(Id(12)), Status::Offline);

        // Mia comes online: she leaves the offline group and joins the online one.
        store.member_list_update(list_update(
            r#"{"guild_id":"1","id":"everyone","member_count":3,"online_count":3,
                "groups":[{"id":"online","count":3}],
                "ops":[{"op":"DELETE","index":4},{"op":"DELETE","index":3},
                       {"op":"INSERT","index":3,"item":{"member":{"user":{"id":"12","username":"mia"},"presence":{"status":"idle"}}}}]}"#,
        ));
        assert_eq!((0..4).map(|i| row_name(&store, i)).collect::<Vec<_>>(), ["[online]", "ana", "leo", "mia"]);
        assert_eq!(store.member_lists[&Id(1)].rows.len(), 4);
        assert_eq!(store.status(Id(12)), Status::Idle);
    }

    #[test]
    fn a_window_far_down_leaves_unloaded_rows() {
        let mut store = Store::default();
        store.member_list_update(list_update(
            r#"{"guild_id":"1","id":"everyone","member_count":300,"online_count":300,
                "groups":[{"id":"online","count":300}],
                "ops":[{"op":"SYNC","range":[200,299],"items":[{"member":{"user":{"id":"10","username":"ana"}}}]},
                       {"op":"UPDATE","index":100000,"item":{"group":{"id":"x","count":1}}}]}"#,
        ));
        let rows = &store.member_lists[&Id(1)].rows;
        assert_eq!(rows.len(), 301);
        assert!(rows[0].is_none());
        assert_eq!(row_name(&store, 200), "ana");
    }

    #[test]
    fn an_odd_activity_does_not_lose_the_presence() {
        let mut store = Store::default();
        let event: Presence = serde_json::from_str(
            r#"{"user":{"id":"5"},"status":"online","activities":[
                {"type":0,"name":"Factorio","details":"Rockets","application_id":"7","timestamps":{"start":1000},"assets":{"large_image":"9"}},
                {"type":2,"name":"Spotify","timestamps":"soon","assets":[1]}]}"#,
        )
        .unwrap();
        store.presence_update(&event);
        let activities = &store.presences[&Id(5)].activities;
        assert_eq!(activities[0].timestamps.unwrap().start, Some(1000));
        assert_eq!(activities[0].picture("9").unwrap(), "https://cdn.discordapp.com/app-assets/7/9.png?size=160");
        assert!(activities[1].timestamps.is_none() && activities[1].assets.is_none());
    }

    #[test]
    fn the_accounts_own_status_comes_from_its_settings() {
        let mut store = Store { me: Some(User { id: Id(1), ..Default::default() }), ..Default::default() };
        assert_eq!(store.presence(Id(1)).status, Status::Online);
        let update = |json: &str| serde_json::from_str::<UserSettingsUpdate>(json).unwrap();
        store.user_settings(update(r#"{"status":"dnd","custom_status":{"text":"busy","emoji_name":"🔥","expires_at":null}}"#));
        let presence = store.presence(Id(1));
        assert_eq!((presence.status, presence.activity.as_deref()), (Status::DoNotDisturb, Some("🔥 busy")));
        // A change of something else leaves it; null takes it off.
        store.user_settings(update(r#"{"theme":"dark"}"#));
        assert!(store.presence(Id(1)).activity.is_some());
        store.user_settings(update(r#"{"custom_status":null}"#));
        assert_eq!(store.presence(Id(1)).activity, None);
        // One whose time passed no longer shows.
        store.user_settings(update(r#"{"custom_status":{"text":"lunch","expires_at":"2020-01-01T00:00:00.000Z"}}"#));
        assert_eq!(store.presence(Id(1)).activity, None);
    }

    #[test]
    fn what_the_account_is_doing_shows_once() {
        let session = |id: &str, client: &str, activity: &str| {
            let json = serde_json::json!({ "session_id": id, "client_info": { "client": client }, "activities": [{ "type": 0, "name": activity }] });
            serde_json::from_value::<ClientSession>(json).unwrap()
        };
        let mut store = Store { me: Some(User { id: Id(1), ..Default::default() }), session: "m".into(), ..Default::default() };
        store.doing = vec![Activity { name: "Factorio".into(), ..Default::default() }];
        // This session's own echo and the sum of all of them add nothing.
        store.sessions_replace(vec![session("m", "web", "Old game"), session("all", "unknown", "Old game"), session("p", "mobile", "Chess"), session("d", "desktop", "FACTORIO")]);
        let names: Vec<String> = store.presence(Id(1)).activities.into_iter().map(|a| a.name).collect();
        assert_eq!(names, ["Factorio", "Chess"]);
        // Discord's app on this PC already says it; a phone after this session in order does not count.
        assert!(store.told_elsewhere("Factorio"));
        assert!(!store.told_elsewhere("Chess"));
        store.sessions_replace(vec![session("a", "web", "Chess")]);
        assert!(store.told_elsewhere("Chess") && !store.told_elsewhere("Factorio"));
    }

    #[test]
    fn sharing_the_activity_follows_the_accounts_option() {
        let mut store = Store::default();
        let update = |json: &str| serde_json::from_str::<UserSettingsUpdate>(json).unwrap();
        store.user_settings(update(r#"{"show_current_game":true}"#));
        assert!(store.share_activity);
        store.user_settings(update(r#"{"theme":"dark"}"#));
        assert!(store.share_activity);
        store.user_settings(update(r#"{"show_current_game":false}"#));
        assert!(!store.share_activity);

        // Connecting again: with the settings missing nothing changes, and only a yes is a yes.
        let ready = |settings: &str| serde_json::from_str(&format!(r#"{{"user":{{"id":"1"}},"session_id":"s"{settings}}}"#)).unwrap();
        store.apply_ready(ready(""));
        assert!(!store.share_activity);
        store.apply_ready(ready(r#","user_settings":{"status":"online","show_current_game":true}"#));
        assert!(store.share_activity);
        store.apply_ready(ready(""));
        assert!(store.share_activity);
        for unclear in [r#"{"status":"online"}"#, r#"{"show_current_game":null}"#, r#"{"show_current_game":"yes"}"#] {
            store.share_activity = true;
            store.apply_ready(ready(&format!(r#","user_settings":{unclear}"#)));
            assert!(!store.share_activity, "{unclear}");
        }
        store.share_activity = true;
        store.user_settings(update(r#"{"show_current_game":1}"#));
        assert!(!store.share_activity);
    }

    #[test]
    fn members_found_by_name_can_be_mentioned() {
        let mut store = Store::default();
        let chunk = r#"{"guild_id":"1","members":[{"user":{"id":"5","username":"ana"},"roles":[],"nick":"Anita"}],"presences":[{"user":{"id":"5"},"status":"idle"}]}"#;
        store.members_chunk(serde_json::from_str(chunk).unwrap());
        assert_eq!(store.known_members(Id(1)), [Id(5)]);
        assert_eq!(store.person(Id(5)).unwrap().username, "ana");
        assert_eq!(store.status(Id(5)), Status::Idle);
    }

    #[test]
    fn presences_come_from_any_shape() {
        let mut store = Store::default();
        let event: Presence = serde_json::from_str(r#"{"user":{"id":"5"},"status":"idle","activities":[{"type":4,"name":"Custom Status","state":"brb"},{"type":2,"name":"Spotify"}]}"#).unwrap();
        store.presence_update(&event);
        assert_eq!(store.status(Id(5)), Status::Idle);
        assert_eq!(store.presences[&Id(5)].activity.as_deref(), Some("brb"));
        let gone: Presence = serde_json::from_str(r#"{"user_id":"5","status":"offline"}"#).unwrap();
        store.presence_update(&gone);
        assert_eq!(store.status(Id(5)), Status::Offline);
    }

    fn voice(guild: Option<u64>, channel: Option<u64>, user: u64) -> VoiceState {
        VoiceState { guild_id: guild.map(Id), channel_id: channel.map(Id), user_id: Id(user), ..Default::default() }
    }

    #[test]
    fn tracks_who_is_in_voice() {
        let mut store = Store::default();
        store.voice_state_update(voice(Some(1), Some(10), 7));
        store.voice_state_update(voice(Some(1), Some(10), 8));
        assert_eq!(store.voice_in(Id(10)).len(), 2);
        // Moving channels replaces the old place; leaving removes it.
        store.voice_state_update(voice(Some(1), Some(11), 7));
        assert_eq!(store.voice_in(Id(10)).len(), 1);
        assert_eq!(store.voice_in(Id(11)).len(), 1);
        store.voice_state_update(voice(Some(1), None, 8));
        assert!(store.voice_in(Id(10)).is_empty());
    }

    #[test]
    fn an_unanswered_call_rings_until_joined_or_ended() {
        let mut store = Store { me: Some(User { id: Id(5), ..Default::default() }), ..Default::default() };
        let call = Call { channel_id: Id(50), ringing: vec![Id(5)], voice_states: vec![voice(None, Some(50), 6)] };
        store.call_upsert(call.clone());
        assert_eq!(store.incoming_call(), Some(Id(50)));
        assert_eq!(store.voice_in(Id(50)).len(), 1, "the caller is in the call");
        store.voice_state_update(voice(None, Some(50), 5));
        assert_eq!(store.incoming_call(), None, "answered");
        store.voice_state_update(voice(None, None, 5));
        store.call_upsert(call);
        store.call_delete(CallDelete { channel_id: Id(50) });
        assert_eq!(store.incoming_call(), None);
        assert!(store.voice_in(Id(50)).is_empty());
    }

    fn channel(id: u64, kind: u8, parent: Option<u64>, position: i32) -> Channel {
        Channel { id: Id(id), kind, parent_id: parent.map(Id), position, name: Some(format!("c{id}")), ..Default::default() }
    }

    fn guild(channels: Vec<Channel>) -> Guild {
        Guild {
            id: Id(1),
            name: "g".into(),
            roles: vec![Role { id: Id(1), permissions: VIEW_CHANNEL, ..Default::default() }],
            my_roles: Some(vec![]),
            channels,
            ..Default::default()
        }
    }

    #[test]
    fn tree_puts_loose_channels_first_and_voice_last() {
        let g = guild(vec![
            channel(10, channel_kind::CATEGORY, None, 0),
            channel(11, channel_kind::VOICE, Some(10), 0),
            channel(12, channel_kind::TEXT, Some(10), 5),
            channel(13, channel_kind::TEXT, None, 9),
        ]);
        let ids: Vec<String> = build_tree(&g, Id(99))
            .iter()
            .map(|i| match i {
                TreeItem::Category(id) => format!("cat{id}"),
                TreeItem::Channel(id) => id.to_string(),
            })
            .collect();
        assert_eq!(ids, ["13", "cat10", "12", "11"]);
    }

    #[test]
    fn overwrites_hide_and_show_channels() {
        let mut hidden = channel(20, channel_kind::TEXT, None, 0);
        hidden.permission_overwrites = vec![Overwrite { id: Id(1), kind: 0, allow: 0, deny: VIEW_CHANNEL }];
        let mut mine = channel(21, channel_kind::TEXT, None, 0);
        mine.permission_overwrites = vec![
            Overwrite { id: Id(1), kind: 0, allow: 0, deny: VIEW_CHANNEL },
            Overwrite { id: Id(99), kind: 1, allow: VIEW_CHANNEL, deny: 0 },
        ];
        let g = guild(vec![hidden.clone(), mine.clone()]);
        assert!(!can_view(&g, &hidden, Id(99)));
        assert!(can_view(&g, &mine, Id(99)));
    }

    #[test]
    fn unread_follows_read_marks() {
        let mut store = Store::default();
        let mut c = channel(30, channel_kind::TEXT, None, 0);
        c.last_message_id = Some(Id(50));
        store.reads.insert(Id(30), ReadMark { last_read: Some(Id(40)), mentions: 0 });
        assert!(store.is_unread(&c));
        store.mark_read(Id(30), Id(50));
        assert!(!store.is_unread(&c));
    }

    fn log_of(store: &mut Store, channel: u64, count: u64) {
        let log = store.log(Id(channel));
        log.reached_start = true;
        for id in 1..=count {
            log.messages.insert(Id(id), Message { id: Id(id), ..Default::default() });
        }
    }

    #[test]
    fn a_channel_left_keeps_its_newest_messages() {
        let mut store = Store::default();
        log_of(&mut store, 1, 120);
        store.trim_log(Id(1), 50);
        let log = &store.logs[&Id(1)];
        assert_eq!(log.messages.len(), 50);
        assert_eq!(log.messages.keys().next(), Some(&Id(71)));
        assert!(!log.reached_start, "older pages can load again");

        log_of(&mut store, 2, 120);
        store.log(Id(2)).loading = true;
        store.trim_log(Id(2), 50);
        assert_eq!(store.logs[&Id(2)].messages.len(), 120, "an older page on its way would leave a gap");
    }

    #[test]
    fn old_channels_forget_their_messages_unless_busy() {
        let mut store = Store::default();
        log_of(&mut store, 1, 10);
        assert!(store.forget_log(Id(1)));
        assert!(!store.logs.contains_key(&Id(1)));

        log_of(&mut store, 2, 10);
        store.log(Id(2)).pending.push(Pending { nonce: "1".into(), content: "hi".into(), ..Default::default() });
        assert!(!store.forget_log(Id(2)), "a message being sent stays");
        assert!(!store.forget_log(Id(3)), "nothing to forget");
    }

    fn said(id: u64, author: u64, kind: u8) -> Message {
        Message { id: Id(id), channel_id: Id(30), kind, author: User { id: Id(author), ..Default::default() }, ..Default::default() }
    }

    #[test]
    fn authors_edit_and_delete_their_own_messages() {
        let me = Some(Id(5));
        let mine = Rights::of(&said(1, 5, message_kind::DEFAULT), me, false);
        assert_eq!(mine, Rights { reply: true, edit: true, delete: true });
        let theirs = Rights::of(&said(2, 6, message_kind::REPLY), me, false);
        assert_eq!(theirs, Rights { reply: true, edit: false, delete: false });
        // Manage Messages deletes anyone's, but never edits them.
        let moderated = Rights::of(&said(2, 6, message_kind::REPLY), me, true);
        assert_eq!(moderated, Rights { reply: true, edit: false, delete: true });
        // A slash command's answer is the bot's; the account's own call notice stays.
        assert!(!Rights::of(&said(3, 5, message_kind::CHAT_INPUT_COMMAND), me, false).edit);
        assert_eq!(Rights::of(&said(4, 5, message_kind::CALL), me, true), Rights::default());
        // Logged out (no account yet): nothing is the account's.
        assert!(!Rights::of(&said(1, 5, message_kind::DEFAULT), None, false).edit);
    }

    #[test]
    fn manage_messages_comes_from_roles_and_overwrites() {
        let mut store = Store { me: Some(User { id: Id(99), ..Default::default() }), ..Default::default() };
        let mut g = guild(vec![channel(20, channel_kind::TEXT, None, 0), channel(21, channel_kind::TEXT, None, 1)]);
        g.roles.push(Role { id: Id(7), permissions: MANAGE_MESSAGES, ..Default::default() });
        g.channels[1].permission_overwrites = vec![Overwrite { id: Id(7), kind: 0, allow: 0, deny: MANAGE_MESSAGES }];
        store.guilds = vec![g];
        store.reindex();
        assert!(!store.can_manage_messages(Id(20)), "no role with it");

        store.guilds[0].my_roles = Some(vec![Id(7)]);
        assert!(store.can_manage_messages(Id(20)));
        assert!(!store.can_manage_messages(Id(21)), "the channel takes it away from the role");

        store.guilds[0].my_roles = None;
        assert!(!store.can_manage_messages(Id(20)), "unknown roles never show others' Delete");
        store.guilds[0].owner_id = Some(Id(99));
        assert!(store.can_manage_messages(Id(21)), "owners can do everything");
        assert!(!store.can_manage_messages(Id(500)), "not a server channel");
    }

    #[test]
    fn up_edits_the_newest_own_plain_message() {
        let mut store = Store { me: Some(User { id: Id(5), ..Default::default() }), ..Default::default() };
        let log = store.log(Id(30));
        for message in [said(1, 5, message_kind::DEFAULT), said(2, 5, message_kind::REPLY), said(3, 6, message_kind::DEFAULT), said(4, 5, message_kind::CALL)] {
            log.messages.insert(message.id, message);
        }
        assert_eq!(store.last_editable(Id(30)).map(|m| m.id), Some(Id(2)));
        assert!(store.last_editable(Id(31)).is_none());
    }

    #[test]
    fn edits_and_deletions_reach_the_replies() {
        let mut store = Store::default();
        let original = Message { content: "before".into(), ..said(1, 5, message_kind::DEFAULT) };
        let reply = Message { referenced_message: Some(Box::new(original.clone())), ..said(2, 6, message_kind::REPLY) };
        let log = store.log(Id(30));
        log.messages.insert(original.id, original);
        log.messages.insert(reply.id, reply);

        let edit = MessageUpdate { id: Id(1), channel_id: Id(30), content: Some("after".into()), edited_timestamp: Some("2026-12-13T10:00:00+00:00".into()), ..Default::default() };
        store.message_update(edit);
        let message = store.message(Id(30), Id(1)).unwrap();
        assert_eq!((message.content.as_str(), message.edited_timestamp.is_some()), ("after", true));
        assert_eq!(store.message(Id(30), Id(2)).unwrap().referenced_message.as_ref().unwrap().content, "after");

        store.message_delete(MessageDelete { id: Some(Id(1)), ids: Vec::new(), channel_id: Id(30) });
        assert!(store.message(Id(30), Id(1)).is_none());
        let reply = store.message(Id(30), Id(2)).unwrap();
        assert!(reply.referenced_message.is_none());
        assert_eq!(reply.message_reference.as_ref().and_then(|r| r.message_id), Some(Id(1)), "shows as a reply to a deleted message");
    }

    #[test]
    fn a_refused_deletion_puts_the_message_back() {
        let mut store = Store::default();
        store.log(Id(30)).messages.insert(Id(1), said(1, 5, message_kind::DEFAULT));
        let taken = store.take_message(Id(30), Id(1)).unwrap();
        assert!(store.message(Id(30), Id(1)).is_none());
        store.put_back_message(taken);
        assert!(store.message(Id(30), Id(1)).is_some());
    }
}
