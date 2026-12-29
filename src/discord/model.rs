//! Discord API objects, parsed leniently: every field the client does not need is ignored and a
//! `null` where a value is expected becomes the default, so a shape change on Discord's side
//! degrades one field instead of failing a whole payload.

use std::fmt;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

/// Discord's epoch (2015-01-01) in Unix milliseconds.
const DISCORD_EPOCH_MS: u64 = 1_420_070_400_000;

/// A snowflake id. Discord sends them as strings; the client keeps them as numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Id(pub u64);

impl Id {
    pub fn timestamp_ms(self) -> u64 {
        (self.0 >> 22) + DISCORD_EPOCH_MS
    }

    /// A snowflake for "now", used as a message nonce the way the official clients do.
    pub fn now() -> Id {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(DISCORD_EPOCH_MS);
        Id(ms.saturating_sub(DISCORD_EPOCH_MS) << 22)
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl Visitor<'_> for IdVisitor {
            type Value = Id;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a snowflake")
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Id, E> {
                Ok(Id(v))
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Id, E> {
                Ok(Id(v.max(0) as u64))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Id, E> {
                v.parse().map(Id).map_err(E::custom)
            }
        }
        d.deserialize_any(IdVisitor)
    }
}

/// `null` (or a missing field, with `#[serde(default)]`) becomes the type's default.
pub fn nd<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Extras whose shape may change: what can't be read is left out, instead of losing the person or
/// presence that carries them.
pub fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(Option::<serde_json::Value>::deserialize(d)?.and_then(|value| serde_json::from_value(value).ok()))
}

/// Tells a field set to null (`Some(None)`) from one that is not there (`None`).
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// An option that shows something to others: anything there but `true` is a no.
fn clear_yes<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    serde_json::Value::deserialize(d).map(|value| Some(value == serde_json::Value::Bool(true)))
}

/// Permission bit sets arrive as decimal strings (they no longer fit in a JSON number).
fn permissions<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    struct PermVisitor;
    impl Visitor<'_> for PermVisitor {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a permission bit set")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u64, E> {
            Ok(v as u64)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<u64, E> {
            Ok(v.parse().unwrap_or(0))
        }
        fn visit_unit<E: de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_none<E: de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }
    }
    d.deserialize_any(PermVisitor)
}

/// Overwrite targets are `0`/`1` in current payloads and `"role"`/`"member"` in old ones.
fn overwrite_kind<'de, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    struct KindVisitor;
    impl Visitor<'_> for KindVisitor {
        type Value = u8;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an overwrite type")
        }
        fn visit_u64<E: de::Error>(self, v: u64) -> Result<u8, E> {
            Ok(v as u8)
        }
        fn visit_i64<E: de::Error>(self, v: i64) -> Result<u8, E> {
            Ok(v as u8)
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<u8, E> {
            Ok(if v == "member" { 1 } else { 0 })
        }
    }
    d.deserialize_any(KindVisitor)
}

/// Nonces are strings from the official clients and numbers from some others.
fn nonce<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Option::<serde_json::Value>::deserialize(d)? {
        Some(serde_json::Value::String(s)) => Some(s),
        Some(serde_json::Value::Number(n)) => Some(n.to_string()),
        _ => None,
    })
}

pub const CDN: &str = "https://cdn.discordapp.com";

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct User {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub username: String,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub bot: bool,
    /// Nitro: 1 Classic, 2 Nitro, 3 Basic; only READY says it, for the account itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub premium_type: Option<u8>,
    /// The picture drawn over the avatar.
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub avatar_decoration_data: Option<Box<Decoration>>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub display_name_styles: Option<Box<NameStyle>>,
    #[serde(default, deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub collectibles: Option<Box<Worn>>,
}

/// How a name is drawn: Discord's number for the font and the effect, and its colors.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct NameStyle {
    pub font_id: u32,
    pub effect_id: u32,
    #[serde(default)]
    pub colors: Vec<u32>,
}

/// What a person wears besides the decoration and the profile effect.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Worn {
    #[serde(default)]
    pub nameplate: Option<Nameplate>,
}

/// The picture behind a name in member lists.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Nameplate {
    #[serde(default)]
    pub sku_id: Option<Id>,
}

/// The kinds of things bought in Discord's Shop.
pub mod collectible_kind {
    pub const DECORATION: u32 = 0;
    pub const EFFECT: u32 = 1;
    pub const NAMEPLATE: u32 = 2;
}

/// Something the account owns and can wear.
#[derive(Clone, Debug, PartialEq)]
pub struct Collectible {
    pub kind: u32,
    /// What the profile is told to wear.
    pub id: Id,
    pub name: String,
    /// A still picture of it.
    pub picture: Option<String>,
}

/// The things in `GET /users/@me/collectibles-purchases`: products that hold items, alone, in
/// bundles or as variants (colors) of one another.
pub fn collectibles(products: &serde_json::Value) -> Vec<Collectible> {
    fn walk(product: &serde_json::Value, found: &mut Vec<Collectible>) {
        let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
        for item in product["items"].as_array().into_iter().flatten() {
            let Some(kind) = item["type"].as_u64().map(|k| k as u32).filter(|k| *k <= collectible_kind::NAMEPLATE) else { continue };
            // An effect goes by its own id where Discord still gives one.
            let id = if kind == collectible_kind::EFFECT { text(&item["id"]) } else { None };
            let Some(id) = id.or_else(|| text(&item["sku_id"])).and_then(|id| id.parse().ok()).map(Id) else { continue };
            let picture = match (kind, item["asset"].as_str()) {
                (collectible_kind::DECORATION, Some(asset)) => Some(Decoration { asset: asset.to_owned(), sku_id: None }.url()),
                (collectible_kind::NAMEPLATE, Some(asset)) => Some(format!("{CDN}/assets/collectibles/{asset}static.png")),
                _ => text(&item["staticFrameSrc"]).or_else(|| text(&item["reducedMotionSrc"])).or_else(|| text(&item["thumbnailPreviewSrc"])),
            };
            let name = text(&product["name"]).or_else(|| text(&item["title"])).unwrap_or_default();
            if !found.iter().any(|c| c.kind == kind && c.id == id) {
                found.push(Collectible { kind, id, name, picture: picture.filter(|url| crate::media::allowed(url)) });
            }
        }
        for inner in ["bundled_products", "variants"] {
            product[inner].as_array().into_iter().flatten().for_each(|product| walk(product, found));
        }
    }
    let mut found = Vec::new();
    products.as_array().into_iter().flatten().for_each(|product| walk(product, &mut found));
    found
}

/// An avatar decoration being worn.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Decoration {
    pub asset: String,
    #[serde(default)]
    pub sku_id: Option<Id>,
}

impl Decoration {
    pub fn url(&self) -> String {
        format!("{CDN}/avatar-decoration-presets/{}.png?size=160&passthrough=false", self.asset)
    }
}

impl User {
    pub fn display_name(&self) -> &str {
        self.global_name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.username)
    }

    pub fn avatar_url(&self, size: u32) -> String {
        match &self.avatar {
            Some(hash) => format!("{CDN}/avatars/{}/{hash}.png?size={size}", self.id),
            None => format!("{CDN}/embed/avatars/{}.png", (self.id.0 >> 22) % 6),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Role {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default, deserialize_with = "permissions")]
    pub permissions: u64,
    #[serde(default, deserialize_with = "nd")]
    pub position: i32,
    #[serde(default, deserialize_with = "nd")]
    pub color: u32,
    /// Anyone can mention it.
    #[serde(default, deserialize_with = "nd")]
    pub mentionable: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Overwrite {
    pub id: Id,
    #[serde(rename = "type", default, deserialize_with = "overwrite_kind")]
    pub kind: u8,
    #[serde(default, deserialize_with = "permissions")]
    pub allow: u64,
    #[serde(default, deserialize_with = "permissions")]
    pub deny: u64,
}

pub mod channel_kind {
    pub const TEXT: u8 = 0;
    pub const DM: u8 = 1;
    pub const VOICE: u8 = 2;
    pub const GROUP_DM: u8 = 3;
    pub const CATEGORY: u8 = 4;
    pub const ANNOUNCEMENT: u8 = 5;
    pub const STAGE: u8 = 13;
    pub const FORUM: u8 = 15;
    pub const MEDIA: u8 = 16;
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Channel {
    pub id: Id,
    #[serde(rename = "type", default, deserialize_with = "nd")]
    pub kind: u8,
    #[serde(default)]
    pub guild_id: Option<Id>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub position: i32,
    #[serde(default)]
    pub parent_id: Option<Id>,
    #[serde(default)]
    pub topic: Option<String>,
    #[serde(default)]
    pub last_message_id: Option<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub permission_overwrites: Vec<Overwrite>,
    #[serde(default, deserialize_with = "nd")]
    pub recipients: Vec<User>,
    #[serde(default, deserialize_with = "nd")]
    pub recipient_ids: Vec<Id>,
    #[serde(default)]
    pub icon: Option<String>,
    /// Who made a group (only they can remove people from it).
    #[serde(default)]
    pub owner_id: Option<Id>,
    /// Age-restricted: adult GIF sites are searched only here and in direct messages.
    #[serde(default, deserialize_with = "nd")]
    pub nsfw: bool,
}

impl Channel {
    pub fn is_text(&self) -> bool {
        use channel_kind::*;
        matches!(self.kind, TEXT | ANNOUNCEMENT | DM | GROUP_DM)
    }

    pub fn is_voice(&self) -> bool {
        matches!(self.kind, channel_kind::VOICE | channel_kind::STAGE)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Member {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default)]
    pub user_id: Option<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub roles: Vec<Id>,
    #[serde(default)]
    pub nick: Option<String>,
}

impl Member {
    pub fn id(&self) -> Option<Id> {
        self.user_id.or(self.user.as_ref().map(|u| u.id))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct GuildProperties {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub owner_id: Option<Id>,
}

/// A guild as READY and GUILD_CREATE send it, in either the flat or the `properties` layout.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RawGuild {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub unavailable: bool,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub owner_id: Option<Id>,
    #[serde(default)]
    pub properties: Option<GuildProperties>,
    #[serde(default, deserialize_with = "nd")]
    pub channels: Vec<Channel>,
    #[serde(default, deserialize_with = "nd")]
    pub roles: Vec<Role>,
    #[serde(default, deserialize_with = "nd")]
    pub members: Vec<Member>,
    #[serde(default, deserialize_with = "nd")]
    pub voice_states: Vec<VoiceState>,
    #[serde(default, deserialize_with = "nd")]
    pub presences: Vec<Presence>,
    #[serde(default, deserialize_with = "nd")]
    pub emojis: Vec<Emoji>,
    #[serde(default, deserialize_with = "nd")]
    pub stickers: Vec<Sticker>,
}

/// A server's sticker, as READY, GUILD_CREATE and GUILD_STICKERS_UPDATE describe it.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Sticker {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    /// Words people search it by (Discord keeps an emoji's name or a few words here).
    #[serde(default, deserialize_with = "nd")]
    pub tags: String,
    #[serde(default, deserialize_with = "nd")]
    pub format_type: u8,
    /// False when the server lost the boost level that let it have this many stickers.
    #[serde(default = "yes", deserialize_with = "nd_true")]
    pub available: bool,
}

impl Sticker {
    pub fn item(&self) -> StickerItem {
        StickerItem { id: self.id, name: self.name.clone(), format_type: self.format_type }
    }
}

fn yes() -> bool {
    true
}

/// Like `nd`, for a flag that is true when missing or null.
fn nd_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(true))
}

/// One of Discord's own sticker packs, which everyone can send everywhere.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct StickerPack {
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default, deserialize_with = "nd")]
    pub stickers: Vec<Sticker>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GuildEmojisUpdate {
    pub guild_id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub emojis: Vec<Emoji>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GuildStickersUpdate {
    pub guild_id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub stickers: Vec<Sticker>,
}

/// Who is in which voice channel or call, and how.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct VoiceState {
    #[serde(default)]
    pub guild_id: Option<Id>,
    #[serde(default)]
    pub channel_id: Option<Id>,
    pub user_id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub session_id: String,
    #[serde(default, deserialize_with = "nd")]
    pub self_mute: bool,
    #[serde(default, deserialize_with = "nd")]
    pub self_deaf: bool,
    #[serde(default, deserialize_with = "nd")]
    pub mute: bool,
    #[serde(default, deserialize_with = "nd")]
    pub deaf: bool,
    #[serde(default, deserialize_with = "nd")]
    pub self_video: bool,
    #[serde(default, deserialize_with = "nd")]
    pub self_stream: bool,
    #[serde(default)]
    pub member: Option<Member>,
}

/// Where the voice connection for this account goes.
#[derive(Clone, Debug, Deserialize)]
pub struct VoiceServer {
    pub token: String,
    #[serde(default)]
    pub guild_id: Option<Id>,
    #[serde(default)]
    pub channel_id: Option<Id>,
    /// `None` while Discord is still picking a server.
    #[serde(default)]
    pub endpoint: Option<String>,
}

/// Someone's emoji reaction or soundboard sound in a voice channel or call.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct VoiceEffect {
    pub channel_id: Id,
    pub user_id: Id,
    #[serde(default)]
    pub emoji: Option<Emoji>,
    #[serde(default)]
    pub sound_id: Option<Id>,
    #[serde(default)]
    pub sound_volume: Option<f32>,
}

/// A call in a direct message or group.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Call {
    pub channel_id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub ringing: Vec<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub voice_states: Vec<VoiceState>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CallDelete {
    pub channel_id: Id,
}

/// STREAM_CREATE and STREAM_UPDATE: a Go Live stream this account sends or watches.
#[derive(Clone, Debug, Deserialize)]
pub struct StreamInfo {
    pub stream_key: String,
    /// The stream's own voice server; only in STREAM_CREATE.
    #[serde(default)]
    pub rtc_server_id: Option<String>,
    #[serde(default)]
    pub viewer_ids: Vec<Id>,
}

/// Where a stream's media goes.
#[derive(Clone, Debug, Deserialize)]
pub struct StreamServer {
    pub stream_key: String,
    #[serde(default)]
    pub endpoint: Option<String>,
    pub token: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct StreamDelete {
    pub stream_key: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ReadStateEntry {
    pub id: Id,
    #[serde(default)]
    pub last_message_id: Option<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub mention_count: u32,
    #[serde(default, deserialize_with = "nd")]
    pub read_state_type: u8,
}

/// `read_state` is a plain list in old payloads and `{ entries, version, partial }` in new ones.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ReadState {
    List(Vec<ReadStateEntry>),
    Versioned {
        #[serde(default, deserialize_with = "nd")]
        entries: Vec<ReadStateEntry>,
    },
}

impl ReadState {
    pub fn into_entries(self) -> Vec<ReadStateEntry> {
        match self {
            ReadState::List(entries) | ReadState::Versioned { entries } => entries,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ChannelOverride {
    pub channel_id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub muted: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct GuildSettings {
    #[serde(default)]
    pub guild_id: Option<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub muted: bool,
    #[serde(default, deserialize_with = "nd")]
    pub channel_overrides: Vec<ChannelOverride>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum GuildSettingsList {
    List(Vec<GuildSettings>),
    Versioned {
        #[serde(default, deserialize_with = "nd")]
        entries: Vec<GuildSettings>,
    },
}

impl GuildSettingsList {
    pub fn into_entries(self) -> Vec<GuildSettings> {
        match self {
            GuildSettingsList::List(entries) | GuildSettingsList::Versioned { entries } => entries,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Ready {
    pub user: User,
    pub session_id: String,
    #[serde(default)]
    pub resume_gateway_url: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub guilds: Vec<RawGuild>,
    #[serde(default, deserialize_with = "nd")]
    pub private_channels: Vec<Channel>,
    #[serde(default, deserialize_with = "nd")]
    pub users: Vec<User>,
    #[serde(default, deserialize_with = "nd")]
    pub merged_members: Vec<Vec<Member>>,
    /// Friends' presences (sent this way to clients without the merged-presence capability).
    #[serde(default, deserialize_with = "nd")]
    pub presences: Vec<Presence>,
    #[serde(default)]
    pub read_state: Option<ReadState>,
    #[serde(default)]
    pub user_guild_settings: Option<GuildSettingsList>,
    /// Sent to clients that do not ask for protobuf settings; only the folders are read.
    #[serde(default)]
    pub user_settings: Option<LegacyUserSettings>,
    #[serde(default, deserialize_with = "nd")]
    pub relationships: Vec<Relationship>,
    /// The account's clients open now, this one too.
    #[serde(default, deserialize_with = "nd")]
    pub sessions: Vec<ClientSession>,
}

/// One of the account's clients, in READY and SESSIONS_REPLACE.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClientSession {
    /// `all` stands for every client together.
    #[serde(default, deserialize_with = "nd")]
    pub session_id: String,
    #[serde(default, deserialize_with = "nd")]
    pub client_info: ClientInfo,
    #[serde(default, deserialize_with = "nd")]
    pub activities: Vec<Activity>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ClientInfo {
    /// `desktop`, `web`, `mobile`…
    #[serde(default, deserialize_with = "nd")]
    pub client: String,
}

/// What `GET /users/{id}/profile` says about someone beyond their user: banner, about me,
/// pronouns, mutual servers and friends, connections.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct UserProfile {
    #[serde(default, deserialize_with = "nd")]
    pub user: ProfileDetails,
    #[serde(default)]
    pub user_profile: Option<ProfileDetails>,
    /// The server profile (nickname-level overrides) in the server the card opened from.
    #[serde(default)]
    pub guild_member_profile: Option<ProfileDetails>,
    #[serde(default)]
    pub guild_member: Option<ProfileMember>,
    #[serde(default, deserialize_with = "nd")]
    pub mutual_guilds: Vec<MutualGuild>,
    #[serde(default, deserialize_with = "nd")]
    pub mutual_friends: Vec<User>,
    #[serde(default, deserialize_with = "nd")]
    pub connected_accounts: Vec<ConnectedAccount>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ProfileDetails {
    /// Set on a server profile: the server it belongs to (its banner lives under it).
    #[serde(default)]
    pub guild_id: Option<Id>,
    #[serde(default)]
    pub banner: Option<String>,
    #[serde(default)]
    pub accent_color: Option<u32>,
    #[serde(default)]
    pub bio: Option<String>,
    #[serde(default)]
    pub pronouns: Option<String>,
    /// The profile's two colors.
    #[serde(default, deserialize_with = "lenient")]
    pub theme_colors: Option<Vec<u32>>,
    #[serde(default, deserialize_with = "lenient")]
    pub profile_effect: Option<UserRef>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ProfileMember {
    #[serde(default)]
    pub joined_at: Option<String>,
    #[serde(default)]
    pub nick: Option<String>,
    /// The avatar of this server only.
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub avatar_decoration_data: Option<Decoration>,
    #[serde(default, deserialize_with = "lenient")]
    pub display_name_styles: Option<NameStyle>,
    #[serde(default, deserialize_with = "lenient")]
    pub collectibles: Option<Worn>,
}

impl ProfileMember {
    pub fn avatar_url(&self, guild: Id, user: Id, size: u32) -> Option<String> {
        self.avatar.as_ref().map(|hash| format!("{CDN}/guilds/{guild}/users/{user}/avatars/{hash}.png?size={size}"))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MutualGuild {
    pub id: Id,
    #[serde(default)]
    pub nick: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ConnectedAccount {
    #[serde(rename = "type", default, deserialize_with = "nd")]
    pub kind: String,
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default, deserialize_with = "nd")]
    pub verified: bool,
}

impl UserProfile {
    /// The banner picture, the server one first.
    pub fn banner_url(&self, user: Id, size: u32) -> Option<String> {
        let details = [self.guild_member_profile.as_ref(), self.user_profile.as_ref(), Some(&self.user)];
        let (hash, guild) = details.into_iter().flatten().find_map(|d| d.banner.clone().filter(|b| !b.is_empty()).map(|b| (b, d.guild_id)))?;
        // Animated banners ("a_" hashes) as their still frame, to keep memory low. A server
        // profile's banner lives under the server.
        Some(match guild {
            Some(guild) => format!("https://cdn.discordapp.com/guilds/{guild}/users/{user}/banners/{hash}.png?size={size}"),
            None => format!("https://cdn.discordapp.com/banners/{user}/{hash}.png?size={size}"),
        })
    }

    /// The banner of the user profile, or the one set in a server, without falling back.
    pub fn own_banner_url(&self, user: Id, guild: Option<Id>, size: u32) -> Option<String> {
        let details = if guild.is_some() { self.guild_member_profile.as_ref()? } else { self.user_profile.as_ref().unwrap_or(&self.user) };
        let hash = details.banner.as_ref().or(self.user.banner.as_ref().filter(|_| guild.is_none())).filter(|b| !b.is_empty())?;
        Some(match guild {
            Some(guild) => format!("{CDN}/guilds/{guild}/users/{user}/banners/{hash}.png?size={size}"),
            None => format!("{CDN}/banners/{user}/{hash}.png?size={size}"),
        })
    }

    pub fn theme_colors(&self) -> Option<[u32; 2]> {
        [self.guild_member_profile.as_ref(), self.user_profile.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|d| <[u32; 2]>::try_from(d.theme_colors.as_deref()?).ok())
    }

    pub fn accent_color(&self) -> Option<u32> {
        [self.guild_member_profile.as_ref(), self.user_profile.as_ref(), Some(&self.user)].into_iter().flatten().find_map(|d| d.accent_color)
    }

    pub fn bio(&self) -> Option<&str> {
        [self.guild_member_profile.as_ref(), self.user_profile.as_ref(), Some(&self.user)]
            .into_iter()
            .flatten()
            .find_map(|d| d.bio.as_deref().filter(|b| !b.trim().is_empty()))
    }

    pub fn pronouns(&self) -> Option<&str> {
        [self.guild_member_profile.as_ref(), self.user_profile.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|d| d.pronouns.as_deref().filter(|p| !p.trim().is_empty()))
    }
}

/// An invite's preview (`GET /invites/{code}`).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Invite {
    #[serde(default, deserialize_with = "nd")]
    pub code: String,
    #[serde(default)]
    pub guild: Option<InviteGuild>,
    #[serde(default)]
    pub channel: Option<InviteChannel>,
    #[serde(default)]
    pub inviter: Option<User>,
    #[serde(default)]
    pub approximate_member_count: Option<u64>,
    #[serde(default)]
    pub approximate_presence_count: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InviteGuild {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct InviteChannel {
    pub id: Id,
    #[serde(rename = "type", default, deserialize_with = "nd")]
    pub kind: u8,
}

/// A friend, a friend request either way, or a blocked person (READY and `RELATIONSHIP_*`).
/// `id` is the other person's user id.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Relationship {
    pub id: Id,
    #[serde(rename = "type", default, deserialize_with = "nd")]
    pub kind: u8,
    /// Missing in `RELATIONSHIP_REMOVE` and `RELATIONSHIP_UPDATE`.
    #[serde(default)]
    pub user: Option<User>,
    /// The name the account gave the friend.
    #[serde(default)]
    pub nickname: Option<String>,
}

pub mod relationship_kind {
    pub const FRIEND: u8 = 1;
    pub const BLOCKED: u8 = 2;
    /// A friend request the account received.
    pub const INCOMING: u8 = 3;
    /// A friend request the account sent.
    pub const OUTGOING: u8 = 4;
}

/// `CHANNEL_RECIPIENT_ADD` and `_REMOVE`: someone was added to or left a group.
#[derive(Clone, Debug, Deserialize)]
pub struct RecipientEvent {
    pub channel_id: Id,
    pub user: User,
}

#[derive(Debug, Default, Deserialize)]
pub struct LegacyUserSettings {
    #[serde(default, deserialize_with = "nd")]
    pub guild_folders: Vec<DiscordFolder>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub custom_status: Option<CustomStatus>,
    /// "Display current activity as a status message".
    #[serde(default, deserialize_with = "clear_yes")]
    pub show_current_game: Option<bool>,
}

/// USER_SETTINGS_UPDATE: only what changed, here or in another of the account's clients.
#[derive(Debug, Default, Deserialize)]
pub struct UserSettingsUpdate {
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub custom_status: Option<Option<CustomStatus>>,
    #[serde(default, deserialize_with = "clear_yes")]
    pub show_current_game: Option<bool>,
}

/// The line someone writes under their name, with an emoji and until when it shows.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct CustomStatus {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub emoji_id: Option<Id>,
    #[serde(default)]
    pub emoji_name: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

impl CustomStatus {
    pub fn expired(&self) -> bool {
        self.expires_at.as_deref().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).is_some_and(|t| t <= chrono::Utc::now())
    }

    pub fn activity(&self) -> Activity {
        let emoji = self.emoji_name.clone().map(|name| Emoji { id: self.emoji_id, name: Some(name), animated: false });
        Activity { kind: 4, name: "Custom Status".into(), state: self.text.clone(), emoji, ..Default::default() }
    }

    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "text": self.text,
            "emoji_id": self.emoji_id.map(|id| id.to_string()),
            "emoji_name": self.emoji_name,
            "expires_at": self.expires_at,
        })
    }
}

/// A folder as Discord keeps it; one without an id is a lone server.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DiscordFolder {
    #[serde(default)]
    pub id: Option<Id>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub color: Option<u32>,
    #[serde(default, deserialize_with = "nd")]
    pub guild_ids: Vec<Id>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Attachment {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub filename: String,
    #[serde(default, deserialize_with = "nd")]
    pub url: String,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default, deserialize_with = "nd")]
    pub size: u64,
    #[serde(default, deserialize_with = "nd")]
    pub flags: u64,
}

/// Set on attachments and embed media that move (animated WebP, GIF).
pub const MEDIA_IS_ANIMATED: u64 = 1 << 5;

impl Attachment {
    pub fn is_image(&self) -> bool {
        match &self.content_type {
            Some(kind) => kind.starts_with("image/"),
            None => {
                let name = self.filename.to_ascii_lowercase();
                [".png", ".jpg", ".jpeg", ".gif", ".webp"].iter().any(|ext| name.ends_with(ext))
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct EmbedMedia {
    #[serde(default, deserialize_with = "nd")]
    pub url: String,
    #[serde(default)]
    pub proxy_url: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub flags: u64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct EmbedText {
    #[serde(default, alias = "text", deserialize_with = "nd")]
    pub name: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct EmbedField {
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default, deserialize_with = "nd")]
    pub value: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Embed {
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub color: Option<u32>,
    #[serde(default)]
    pub author: Option<EmbedText>,
    #[serde(default)]
    pub footer: Option<EmbedText>,
    #[serde(default)]
    pub image: Option<EmbedMedia>,
    #[serde(default)]
    pub thumbnail: Option<EmbedMedia>,
    #[serde(default)]
    pub video: Option<EmbedMedia>,
    #[serde(default, deserialize_with = "nd")]
    pub fields: Vec<EmbedField>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Emoji {
    #[serde(default)]
    pub id: Option<Id>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub animated: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Reaction {
    #[serde(default)]
    pub emoji: Emoji,
    #[serde(default, deserialize_with = "nd")]
    pub count: u32,
    #[serde(default, deserialize_with = "nd")]
    pub me: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct StickerItem {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default, deserialize_with = "nd")]
    pub format_type: u8,
}

/// Message types that matter for replying, editing and deleting.
pub mod message_kind {
    pub const DEFAULT: u8 = 0;
    pub const RECIPIENT_ADD: u8 = 1;
    pub const RECIPIENT_REMOVE: u8 = 2;
    pub const CALL: u8 = 3;
    pub const CHANNEL_NAME_CHANGE: u8 = 4;
    pub const CHANNEL_ICON_CHANGE: u8 = 5;
    pub const USER_JOIN: u8 = 7;
    pub const REPLY: u8 = 19;
    pub const CHAT_INPUT_COMMAND: u8 = 20;
    pub const THREAD_STARTER_MESSAGE: u8 = 21;
    pub const CONTEXT_MENU_COMMAND: u8 = 23;

    /// Only plain messages and replies can be edited, as in Discord.
    pub fn editable(kind: u8) -> bool {
        matches!(kind, DEFAULT | REPLY)
    }

    /// Group and call notices and a thread's first message stay; Discord refuses to delete them.
    pub fn deletable(kind: u8) -> bool {
        !matches!(kind, RECIPIENT_ADD | RECIPIENT_REMOVE | CALL | CHANNEL_NAME_CHANGE | CHANNEL_ICON_CHANGE | THREAD_STARTER_MESSAGE)
    }

    /// Messages, command answers, welcome and boost notices take replies; other notices don't.
    pub fn replyable(kind: u8) -> bool {
        matches!(kind, DEFAULT | USER_JOIN | 8..=11 | REPLY | CHAT_INPUT_COMMAND | CONTEXT_MENU_COMMAND)
    }
}

/// What a reply points at. A reply whose message was deleted keeps this and loses
/// `referenced_message`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct MessageReference {
    #[serde(default)]
    pub message_id: Option<Id>,
    #[serde(default)]
    pub channel_id: Option<Id>,
    #[serde(default)]
    pub guild_id: Option<Id>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Message {
    pub id: Id,
    pub channel_id: Id,
    #[serde(default)]
    pub guild_id: Option<Id>,
    #[serde(default)]
    pub author: User,
    #[serde(default, deserialize_with = "nd")]
    pub content: String,
    #[serde(default, deserialize_with = "nd")]
    pub timestamp: String,
    #[serde(default)]
    pub edited_timestamp: Option<String>,
    #[serde(default, deserialize_with = "nd")]
    pub attachments: Vec<Attachment>,
    #[serde(default, deserialize_with = "nd")]
    pub embeds: Vec<Embed>,
    #[serde(default, deserialize_with = "nd")]
    pub mentions: Vec<User>,
    #[serde(default, deserialize_with = "nd")]
    pub mention_roles: Vec<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub mention_everyone: bool,
    #[serde(rename = "type", default, deserialize_with = "nd")]
    pub kind: u8,
    #[serde(default)]
    pub referenced_message: Option<Box<Message>>,
    #[serde(default)]
    pub message_reference: Option<MessageReference>,
    #[serde(default, deserialize_with = "nonce", skip_serializing)]
    pub nonce: Option<String>,
    #[serde(default)]
    pub member: Option<Member>,
    #[serde(default, deserialize_with = "nd")]
    pub reactions: Vec<Reaction>,
    #[serde(default, deserialize_with = "nd")]
    pub sticker_items: Vec<StickerItem>,
}

impl Message {
    pub fn author_name(&self) -> &str {
        self.member.as_ref().and_then(|m| m.nick.as_deref()).unwrap_or_else(|| self.author.display_name())
    }
}

/// MESSAGE_UPDATE carries only the fields that changed.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct MessageUpdate {
    pub id: Id,
    pub channel_id: Id,
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default)]
    pub edited_timestamp: Option<String>,
    #[serde(default)]
    pub embeds: Option<Vec<Embed>>,
    #[serde(default)]
    pub attachments: Option<Vec<Attachment>>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MessageDelete {
    #[serde(default)]
    pub id: Option<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub ids: Vec<Id>,
    pub channel_id: Id,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ReactionEvent {
    pub user_id: Id,
    pub channel_id: Id,
    pub message_id: Id,
    #[serde(default)]
    pub emoji: Emoji,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct TypingStart {
    pub channel_id: Id,
    pub user_id: Id,
    #[serde(default)]
    pub member: Option<Member>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MessageAck {
    pub channel_id: Id,
    #[serde(default)]
    pub message_id: Option<Id>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct GuildDelete {
    pub id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub unavailable: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct RoleEvent {
    pub guild_id: Id,
    #[serde(default)]
    pub role: Option<Role>,
    #[serde(default)]
    pub role_id: Option<Id>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct MemberUpdate {
    pub guild_id: Id,
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default, deserialize_with = "nd")]
    pub roles: Vec<Id>,
    #[serde(default)]
    pub nick: Option<String>,
}

/// GUILD_MEMBERS_CHUNK: members asked for with op 8.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct MembersChunk {
    pub guild_id: Id,
    #[serde(default, deserialize_with = "nd")]
    pub members: Vec<Member>,
    #[serde(default, deserialize_with = "nd")]
    pub presences: Vec<Presence>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct GuildUpdate {
    pub id: Id,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub owner_id: Option<Id>,
    #[serde(default)]
    pub roles: Option<Vec<Role>>,
}

// ---- Presence and the member list ------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Online,
    Idle,
    DoNotDisturb,
    #[default]
    Offline,
}

impl Status {
    pub fn parse(text: &str) -> Self {
        match text {
            "online" => Status::Online,
            "idle" => Status::Idle,
            "dnd" => Status::DoNotDisturb,
            _ => Status::Offline,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Activity {
    #[serde(rename = "type", default, deserialize_with = "nd")]
    pub kind: u8,
    #[serde(default, deserialize_with = "nd")]
    pub name: String,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub details: Option<String>,
    #[serde(default, deserialize_with = "lenient")]
    pub application_id: Option<Id>,
    #[serde(default, deserialize_with = "lenient")]
    pub timestamps: Option<Timestamps>,
    #[serde(default, deserialize_with = "lenient")]
    pub assets: Option<ActivityAssets>,
    /// Only on a custom status.
    #[serde(default, deserialize_with = "lenient")]
    pub emoji: Option<Emoji>,
    /// Its application's icon, for one without pictures of its own; only known for the
    /// account's (Discord sends no icon with an activity).
    #[serde(skip)]
    pub icon: Option<String>,
}

/// When an activity started and ends, in milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
pub struct Timestamps {
    #[serde(default)]
    pub start: Option<i64>,
    #[serde(default)]
    pub end: Option<i64>,
}

/// An activity's pictures.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ActivityAssets {
    #[serde(default)]
    pub large_image: Option<String>,
    #[serde(default)]
    pub small_image: Option<String>,
}

impl Activity {
    /// Where one of its pictures is: an upload of its application, or one Discord proxies.
    pub fn picture(&self, image: &str) -> Option<String> {
        if let Some(path) = image.strip_prefix("mp:") {
            return Some(format!("https://media.discordapp.net/{path}"));
        }
        if let Some(id) = image.strip_prefix("spotify:") {
            return id.chars().all(|c| c.is_ascii_alphanumeric()).then(|| format!("https://i.scdn.co/image/{id}"));
        }
        let id: u64 = image.parse().ok()?;
        Some(format!("{CDN}/app-assets/{}/{id}.png?size=160", self.application_id?))
    }

    /// Its application's icon.
    pub fn icon_url(&self) -> Option<String> {
        Some(format!("{CDN}/app-icons/{}/{}.png?size=160", self.application_id?, self.icon.as_deref()?))
    }

    /// The line under a name in the member list, as Discord words it.
    pub fn line(&self) -> Option<String> {
        let name = &self.name;
        match self.kind {
            0 => Some(t!("Playing {name}", name = name)),
            1 => Some(t!("Streaming {name}", name = self.details.as_deref().unwrap_or(name))),
            2 => Some(t!("Listening to {name}", name = name)),
            3 => Some(t!("Watching {name}", name = name)),
            4 => {
                let text = self.state.as_deref().filter(|s| !s.is_empty());
                // An emoji of a server is a picture: only the standard ones are text.
                let emoji = self.emoji.as_ref().filter(|e| e.id.is_none()).and_then(|e| e.name.as_deref());
                match (emoji, text) {
                    (Some(emoji), Some(text)) => Some(format!("{emoji} {text}")),
                    (emoji, text) => text.or(emoji).map(str::to_owned),
                }
            }
            5 => Some(t!("Competing in {name}", name = name)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct UserRef {
    pub id: Id,
}

/// Someone's status, from READY, READY_SUPPLEMENTAL, PRESENCE_UPDATE or a member list.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Presence {
    #[serde(default)]
    pub user: Option<UserRef>,
    #[serde(default)]
    pub user_id: Option<Id>,
    #[serde(default, deserialize_with = "nd")]
    pub status: String,
    #[serde(default, deserialize_with = "nd")]
    pub activities: Vec<Activity>,
}

impl Presence {
    pub fn user_id(&self) -> Option<Id> {
        self.user_id.or(self.user.as_ref().map(|u| u.id))
    }

    /// The custom status wins over games and music, as in Discord's member list.
    pub fn activity_line(&self) -> Option<String> {
        let custom = self.activities.iter().find(|a| a.kind == 4).and_then(Activity::line);
        custom.or_else(|| self.activities.iter().find_map(Activity::line))
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct MergedPresences {
    #[serde(default, deserialize_with = "nd")]
    pub friends: Vec<Presence>,
    #[serde(default, deserialize_with = "nd")]
    pub guilds: Vec<Vec<Presence>>,
}

/// The second half of the login, sent right after READY.
#[derive(Debug, Default, Deserialize)]
pub struct ReadySupplemental {
    #[serde(default)]
    pub merged_presences: Option<MergedPresences>,
}

/// A window of a channel's member list: the sidebar Discord's clients show.
#[derive(Debug, Deserialize)]
pub struct MemberListUpdate {
    pub guild_id: Id,
    /// Lists are shared by channels with the same view permissions; "everyone" for most.
    #[serde(default, deserialize_with = "nd")]
    pub id: String,
    #[serde(default, deserialize_with = "nd")]
    pub member_count: u32,
    #[serde(default, deserialize_with = "nd")]
    pub online_count: u32,
    #[serde(default, deserialize_with = "nd")]
    pub groups: Vec<ListGroup>,
    #[serde(default, deserialize_with = "nd")]
    pub ops: Vec<ListOp>,
}

/// A heading of the list: a hoisted role id, "online" or "offline".
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct ListGroup {
    #[serde(default, deserialize_with = "nd")]
    pub id: String,
    #[serde(default, deserialize_with = "nd")]
    pub count: u32,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "UPPERCASE")]
pub enum ListOp {
    Sync {
        range: [u32; 2],
        #[serde(default, deserialize_with = "nd")]
        items: Vec<ListItem>,
    },
    Insert {
        index: u32,
        item: ListItem,
    },
    Update {
        index: u32,
        item: ListItem,
    },
    Delete {
        index: u32,
    },
    Invalidate {
        range: [u32; 2],
    },
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListItem {
    Group(ListGroup),
    Member(Box<ListMember>),
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ListMember {
    #[serde(default)]
    pub user: Option<User>,
    #[serde(default, deserialize_with = "nd")]
    pub roles: Vec<Id>,
    #[serde(default)]
    pub nick: Option<String>,
    #[serde(default)]
    pub presence: Option<Presence>,
}

#[cfg(test)]
mod tests {
    use crate::discord::model::*;

    #[test]
    fn owned_things_are_found_in_products_bundles_and_variants() {
        let products = serde_json::json!([
            { "name": "Cat Ears", "items": [{ "type": 0, "sku_id": "1", "asset": "a_1" }] },
            { "name": "Pack", "items": [], "bundled_products": [{ "name": "Night", "items": [{ "type": 2, "sku_id": "2", "asset": "nameplates/x/night/" }] }] },
            { "name": "Colors", "items": [], "variants": [{ "name": "Red", "items": [{ "type": 1, "sku_id": "3", "thumbnailPreviewSrc": "https://evil.example/x.png" }] }] },
            { "name": "Odd", "items": [{ "type": 9, "sku_id": "4" }, { "type": 0 }] }
        ]);
        let found = collectibles(&products);
        let short: Vec<(u32, u64, &str)> = found.iter().map(|c| (c.kind, c.id.0, c.name.as_str())).collect();
        assert_eq!(short, [(0, 1, "Cat Ears"), (2, 2, "Night"), (1, 3, "Red")]);
        assert_eq!(found[1].picture.as_deref(), Some("https://cdn.discordapp.com/assets/collectibles/nameplates/x/night/static.png"));
        // Pictures only from the places the app loads from.
        assert_eq!(found[2].picture, None);
        assert!(collectibles(&serde_json::json!({ "message": "no" })).is_empty());
    }

    #[test]
    fn ids_parse_from_strings_and_numbers() {
        let a: Id = serde_json::from_str("\"175928847299117063\"").unwrap();
        let b: Id = serde_json::from_str("175928847299117063").unwrap();
        assert_eq!(a, b);
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"175928847299117063\"");
        assert_eq!(a.timestamp_ms(), 1_462_015_105_796);
    }

    #[test]
    fn nulls_become_defaults() {
        let channel: Channel = serde_json::from_str(
            r#"{"id":"1","type":0,"name":null,"position":null,"permission_overwrites":null,
                "recipients":null,"last_message_id":null}"#,
        )
        .unwrap();
        assert_eq!(channel.position, 0);
        assert!(channel.permission_overwrites.is_empty());
    }

    #[test]
    fn overwrites_accept_both_type_spellings() {
        let a: Overwrite = serde_json::from_str(r#"{"id":"1","type":1,"allow":"1024","deny":"0"}"#).unwrap();
        let b: Overwrite = serde_json::from_str(r#"{"id":"1","type":"member","allow":1024,"deny":0}"#).unwrap();
        assert_eq!((a.kind, a.allow), (1, 1024));
        assert_eq!((b.kind, b.allow), (1, 1024));
    }

    #[test]
    fn read_state_accepts_both_layouts() {
        let list: ReadState = serde_json::from_str(r#"[{"id":"5","last_message_id":"9","mention_count":2}]"#).unwrap();
        let versioned: ReadState =
            serde_json::from_str(r#"{"version":3,"partial":false,"entries":[{"id":"5","last_message_id":"9"}]}"#).unwrap();
        assert_eq!(list.into_entries()[0].mention_count, 2);
        assert_eq!(versioned.into_entries()[0].last_message_id, Some(Id(9)));
    }

    #[test]
    fn nonce_accepts_numbers() {
        let m: Message =
            serde_json::from_str(r#"{"id":"1","channel_id":"2","author":{"id":"3","username":"a"},"nonce":123}"#).unwrap();
        assert_eq!(m.nonce.as_deref(), Some("123"));
    }

    #[test]
    fn a_reply_to_a_deleted_message_keeps_its_reference() {
        let m: Message = serde_json::from_str(
            r#"{"id":"1","channel_id":"2","type":19,"referenced_message":null,
                "message_reference":{"type":0,"channel_id":"2","message_id":"7","guild_id":"5"}}"#,
        )
        .unwrap();
        assert!(m.referenced_message.is_none());
        assert_eq!(m.message_reference, Some(MessageReference { message_id: Some(Id(7)), channel_id: Some(Id(2)), guild_id: Some(Id(5)) }));
    }

    #[test]
    fn only_messages_and_replies_are_edited_and_notices_stay() {
        use crate::discord::model::message_kind::*;
        assert!(editable(DEFAULT) && editable(REPLY));
        assert!(!editable(CHAT_INPUT_COMMAND) && !editable(USER_JOIN) && !editable(CALL));
        assert!(deletable(DEFAULT) && deletable(REPLY) && deletable(USER_JOIN) && deletable(CHAT_INPUT_COMMAND));
        assert!(!deletable(RECIPIENT_ADD) && !deletable(CALL) && !deletable(CHANNEL_NAME_CHANGE) && !deletable(THREAD_STARTER_MESSAGE));
        assert!(replyable(DEFAULT) && replyable(REPLY) && replyable(USER_JOIN) && replyable(9));
        assert!(!replyable(RECIPIENT_REMOVE) && !replyable(CHANNEL_ICON_CHANGE) && !replyable(6));
    }
}
