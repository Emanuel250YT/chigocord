//! The few REST routes the client needs, with the headers the web client sends.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{Method, RequestBuilder, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::discord::model::{Channel, Collectible, Emoji, Id, Invite, Message, User, UserProfile};
use crate::discord::props::{ClientProps, user_agent};
use crate::uploads::{OutgoingFile, Progress, Source};

pub const API: &str = "https://discord.com/api/v9";

#[derive(Clone)]
pub struct Rest {
    http: reqwest::Client,
    props: Arc<ClientProps>,
    super_properties: Arc<String>,
    token: Arc<RwLock<Option<String>>>,
    /// The browser fingerprint discord.com hands out before login; sent as `X-Fingerprint`.
    fingerprint: Arc<RwLock<Option<String>>>,
    timezone: Arc<String>,
}

/// Why a request failed, in words a person can act on.
#[derive(Debug, thiserror::Error)]
pub enum RestError {
    #[error("Your session ended. Log in again.")]
    Unauthorized,
    #[error("You don't have access to this channel.")]
    Forbidden,
    #[error("Discord asked to solve a captcha first.")]
    Captcha(Box<CaptchaChallenge>),
    #[error("{0}")]
    Api(String),
    #[error("Network error: {0}")]
    Network(String),
}

/// What Discord answers when it wants a captcha solved before it accepts a request.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CaptchaChallenge {
    #[serde(default)]
    pub captcha_service: String,
    #[serde(default)]
    pub captcha_sitekey: String,
    pub captcha_rqdata: Option<String>,
    pub captcha_rqtoken: Option<String>,
    pub captcha_session_id: Option<String>,
}

/// A solved captcha, sent back as headers when the same request is retried.
pub struct CaptchaAnswer {
    pub key: String,
    pub rqtoken: Option<String>,
    pub session_id: Option<String>,
}

impl Rest {
    pub fn new(http: reqwest::Client, props: Arc<ClientProps>) -> Self {
        let super_properties = Arc::new(props.super_properties());
        let timezone = Arc::new(iana_time_zone::get_timezone().unwrap_or_else(|_| "UTC".to_owned()));
        Self {
            http,
            props,
            super_properties,
            token: Arc::new(RwLock::new(None)),
            fingerprint: Arc::new(RwLock::new(None)),
            timezone,
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn has_fingerprint(&self) -> bool {
        self.fingerprint.read().expect("fingerprint lock").is_some()
    }

    pub fn set_token(&self, token: Option<String>) {
        *self.token.write().expect("token lock") = token;
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let token = self.token.read().expect("token lock").clone();
        self.build(method, path, token)
    }

    /// A request as the login page sends it, without the account logged in: logging in another
    /// account must not carry the current one's token.
    fn anonymous(&self, method: Method, path: &str) -> RequestBuilder {
        self.build(method, path, None)
    }

    fn build(&self, method: Method, path: &str, token: Option<String>) -> RequestBuilder {
        let referer = if token.is_some() { "https://discord.com/channels/@me" } else { "https://discord.com/login" };
        let mut builder = self
            .http
            .request(method, format!("{API}{path}"))
            .header(header::USER_AGENT, user_agent())
            .header(header::ORIGIN, "https://discord.com")
            .header(header::REFERER, referer)
            .header("X-Discord-Timezone", self.timezone.as_str())
            .header("X-Super-Properties", self.super_properties.as_str())
            .header("X-Discord-Locale", self.props.locale.as_str())
            .header("X-Debug-Options", "bugReporterEnabled")
            .timeout(Duration::from_secs(20));
        match token {
            Some(token) => builder = builder.header(header::AUTHORIZATION, token),
            None => {
                if let Some(fingerprint) = self.fingerprint.read().expect("fingerprint lock").as_deref() {
                    builder = builder.header("X-Fingerprint", fingerprint);
                }
            }
        }
        builder
    }

    /// What the login page does first: ask for a fingerprint (and get discord.com's cookies).
    /// Logging in without one is what makes Discord ask for a captcha.
    pub async fn ensure_fingerprint(&self) -> Result<(), RestError> {
        if self.fingerprint.read().expect("fingerprint lock").is_some() {
            return Ok(());
        }
        #[derive(Deserialize)]
        struct Experiments {
            fingerprint: Option<String>,
        }
        let _ = self.http.get("https://discord.com/login").header(header::USER_AGENT, user_agent()).send().await;
        let response = self.send(|| self.anonymous(Method::GET, "/experiments?with_guild_experiments=true")).await?;
        let answer: Experiments = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        *self.fingerprint.write().expect("fingerprint lock") = answer.fingerprint;
        Ok(())
    }

    /// Sends a request, waiting out one rate limit, and maps errors to `RestError`.
    async fn send(&self, make: impl Fn() -> RequestBuilder) -> Result<reqwest::Response, RestError> {
        for attempt in 0..2 {
            let response = make().send().await.map_err(|e| RestError::Network(e.without_url().to_string()))?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            match status {
                StatusCode::TOO_MANY_REQUESTS if attempt == 0 => {
                    let wait = body.get("retry_after").and_then(|v| v.as_f64()).unwrap_or(1.0).min(10.0);
                    tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                }
                StatusCode::UNAUTHORIZED => return Err(RestError::Unauthorized),
                StatusCode::FORBIDDEN => return Err(RestError::Forbidden),
                _ if body.get("captcha_key").is_some() => {
                    let challenge: CaptchaChallenge = serde_json::from_value(body.clone()).unwrap_or_default();
                    crate::cache::debug_log(&format!(
                        "captcha: status={status} service={} sitekey={} rqdata={} rqtoken={} session={}",
                        challenge.captcha_service,
                        !challenge.captcha_sitekey.is_empty(),
                        challenge.captcha_rqdata.is_some(),
                        challenge.captcha_rqtoken.is_some(),
                        challenge.captcha_session_id.is_some(),
                    ));
                    return Err(RestError::Captcha(Box::new(challenge)));
                }
                _ => {
                    // A form's own message ("Login or password is invalid.") says more than the
                    // top one ("Invalid Form Body").
                    let message = form_error(&body)
                        .or_else(|| body.get("message").and_then(|m| m.as_str()).map(str::to_owned))
                        .unwrap_or_else(|| t!("Discord answered {status}", status = status));
                    return Err(RestError::Api(message));
                }
            }
        }
        Err(RestError::Api(t!("Discord is rate limiting this client. Wait a moment.").into()))
    }

    pub async fn messages(&self, channel: Id, before: Option<Id>, limit: u8) -> Result<Vec<Message>, RestError> {
        let mut path = format!("/channels/{channel}/messages?limit={limit}");
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    pub async fn send_message(&self, channel: Id, content: &str, nonce: &str, stickers: &[Id], reply: Option<&ReplyTo>) -> Result<Message, RestError> {
        let body = message_body(content, nonce, stickers, reply);
        let path = format!("/channels/{channel}/messages");
        let response = self.send(|| self.request(Method::POST, &path).json(&body)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// Changes the text of one of the account's messages; answers the message as it is now.
    pub async fn edit_message(&self, channel: Id, message: Id, content: &str) -> Result<Message, RestError> {
        let body = edit_body(content);
        let path = format!("/channels/{channel}/messages/{message}");
        let response = self.send(|| self.request(Method::PATCH, &path).json(&body)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// Deletes a message: the account's own, or anyone's with Manage Messages.
    pub async fn delete_message(&self, channel: Id, message: Id) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/messages/{message}");
        self.send(|| self.request(Method::DELETE, &path)).await.map(|_| ())
    }

    /// Sends a message with files the way the official clients do: ask Discord for upload slots,
    /// put each file straight into its storage, then post the message naming the uploads.
    pub async fn send_with_files(
        &self,
        channel: Id,
        content: &str,
        nonce: &str,
        files: &[OutgoingFile],
        progress: &Arc<Progress>,
        reply: Option<&ReplyTo>,
    ) -> Result<Message, RestError> {
        #[derive(Deserialize)]
        struct Slots {
            attachments: Vec<Slot>,
        }
        #[derive(Deserialize)]
        struct Slot {
            upload_url: String,
            upload_filename: String,
        }
        let wanted: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, f)| json!({ "filename": f.name, "file_size": f.size, "id": i.to_string(), "is_clip": false }))
            .collect();
        let body = json!({ "files": wanted });
        let path = format!("/channels/{channel}/attachments");
        let response = self.send(|| self.request(Method::POST, &path).json(&body)).await?;
        let slots: Slots = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        if slots.attachments.len() != files.len() {
            return Err(RestError::Api(t!("Discord did not accept every file.").into()));
        }

        for (file, slot) in files.iter().zip(&slots.attachments) {
            self.upload(file, &slot.upload_url, progress).await?;
        }

        let attachments: Vec<_> = files
            .iter()
            .zip(&slots.attachments)
            .enumerate()
            .map(|(i, (f, s))| json!({ "id": i.to_string(), "filename": f.name, "uploaded_filename": s.upload_filename }))
            .collect();
        let mut body = json!({
            "content": content,
            "nonce": nonce,
            "channel_id": channel.to_string(),
            "type": 0,
            "sticker_ids": [],
            "attachments": attachments,
            "tts": false,
            "flags": 0,
            "mobile_network_type": "unknown",
        });
        add_reply(&mut body, reply);
        let path = format!("/channels/{channel}/messages");
        let response = self.send(|| self.request(Method::POST, &path).json(&body)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// One file into its upload slot, streamed from disk so big files never sit in memory.
    async fn upload(&self, file: &OutgoingFile, url: &str, progress: &Arc<Progress>) -> Result<(), RestError> {
        let body = match &file.source {
            Source::Path(path) => {
                let handle = tokio::fs::File::open(path).await.map_err(|e| RestError::Api(t!("Could not read {file}: {error}", file = file.name, error = e)))?;
                let progress = progress.clone();
                let stream = tokio_util::io::ReaderStream::with_capacity(handle, 256 * 1024).inspect(move |chunk| {
                    if let Ok(chunk) = chunk {
                        progress.add(chunk.len() as u64);
                    }
                });
                reqwest::Body::wrap_stream(stream)
            }
            Source::Bytes(bytes) => {
                progress.add(bytes.len() as u64);
                reqwest::Body::from(bytes.to_vec())
            }
        };
        let response = self
            .http
            .put(url)
            .header(header::USER_AGENT, user_agent())
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_LENGTH, file.size)
            .body(body)
            .send()
            .await
            .map_err(|e| RestError::Network(e.without_url().to_string()))?;
        if !response.status().is_success() {
            return Err(RestError::Api(t!("Uploading {file} failed ({status})", file = file.name, status = response.status())));
        }
        Ok(())
    }

    /// Opens the direct message with someone (Discord returns the existing one if there is one).
    pub async fn open_dm(&self, user: Id) -> Result<Channel, RestError> {
        let body = json!({ "recipients": [user.to_string()] });
        let response = self
            .send(|| self.request(Method::POST, "/users/@me/channels").header("X-Context-Properties", "e30=").json(&body))
            .await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    pub async fn typing(&self, channel: Id) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/typing");
        self.send(|| self.request(Method::POST, &path)).await.map(|_| ())
    }

    pub async fn ack(&self, channel: Id, message: Id) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/messages/{message}/ack");
        let body = json!({ "token": null });
        self.send(|| self.request(Method::POST, &path).json(&body)).await.map(|_| ())
    }

    /// Rings a direct message's call; `None` rings everyone in it.
    pub async fn ring(&self, channel: Id, recipients: Option<Vec<Id>>) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/call/ring");
        let body = json!({ "recipients": recipients.map(|ids| ids.iter().map(Id::to_string).collect::<Vec<_>>()) });
        self.send(|| self.request(Method::POST, &path).json(&body)).await.map(|_| ())
    }

    /// Stops ringing; declining an incoming call is stopping it for oneself.
    pub async fn stop_ringing(&self, channel: Id, recipients: Vec<Id>) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/call/stop-ringing");
        let body = json!({ "recipients": recipients.iter().map(Id::to_string).collect::<Vec<_>>() });
        self.send(|| self.request(Method::POST, &path).json(&body)).await.map(|_| ())
    }

    /// Sends a friend request to the person with this username.
    pub async fn send_friend_request(&self, username: &str, captcha: Option<CaptchaAnswer>) -> Result<(), RestError> {
        let body = json!({ "username": username, "discriminator": null });
        let context = context_properties("Add Friend");
        self.send(|| with_captcha(self.request(Method::POST, "/users/@me/relationships").header("X-Context-Properties", context.as_str()).json(&body), captcha.as_ref()))
            .await
            .map(|_| ())
    }

    /// Accepts someone's friend request, or sends one to them.
    pub async fn befriend(&self, user: Id, captcha: Option<CaptchaAnswer>) -> Result<(), RestError> {
        let path = format!("/users/@me/relationships/{user}");
        let context = context_properties("ContextMenu");
        self.send(|| with_captcha(self.request(Method::PUT, &path).header("X-Context-Properties", context.as_str()).json(&json!({})), captcha.as_ref()))
            .await
            .map(|_| ())
    }

    /// Removes a friend, declines or cancels a friend request, or unblocks.
    pub async fn remove_relationship(&self, user: Id) -> Result<(), RestError> {
        let path = format!("/users/@me/relationships/{user}");
        let context = context_properties("ContextMenu");
        self.send(|| self.request(Method::DELETE, &path).header("X-Context-Properties", context.as_str())).await.map(|_| ())
    }

    /// Adds a friend to a group.
    pub async fn add_recipient(&self, channel: Id, user: Id) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/recipients/{user}");
        self.send(|| self.request(Method::PUT, &path).json(&json!({}))).await.map(|_| ())
    }

    /// Removes someone from a group (only its owner can).
    pub async fn remove_recipient(&self, channel: Id, user: Id) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/recipients/{user}");
        self.send(|| self.request(Method::DELETE, &path)).await.map(|_| ())
    }

    /// Blocks someone.
    pub async fn block(&self, user: Id) -> Result<(), RestError> {
        let path = format!("/users/@me/relationships/{user}");
        let context = context_properties("ContextMenu");
        self.send(|| self.request(Method::PUT, &path).header("X-Context-Properties", context.as_str()).json(&json!({ "type": 2 })))
            .await
            .map(|_| ())
    }

    /// Adds or takes back the account's reaction on a message.
    pub async fn react(&self, channel: Id, message: Id, emoji: &Emoji, add: bool) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/messages/{message}/reactions/{}/@me", emoji_path(emoji));
        let method = if add { Method::PUT } else { Method::DELETE };
        self.send(|| self.request(method.clone(), &path)).await.map(|_| ())
    }

    /// Discord's own soundboard sounds, which everyone can play.
    pub async fn default_sounds(&self) -> Result<Vec<crate::soundboard::Sound>, RestError> {
        let response = self.send(|| self.request(Method::GET, "/soundboard-default-sounds")).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// A server's own soundboard sounds.
    pub async fn guild_sounds(&self, guild: Id) -> Result<Vec<crate::soundboard::Sound>, RestError> {
        #[derive(serde::Deserialize)]
        struct Items {
            #[serde(default)]
            items: Vec<crate::soundboard::Sound>,
        }
        let path = format!("/guilds/{guild}/soundboard-sounds");
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        let items: Items = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(items.items)
    }

    /// Plays a soundboard sound for everyone in the voice channel or call the account is in.
    pub async fn send_sound(&self, channel: Id, sound: Id, source_guild: Option<Id>) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/send-soundboard-sound");
        let body = json!({ "sound_id": sound.to_string(), "source_guild_id": source_guild.map(|g| g.to_string()) });
        self.send(|| self.request(Method::POST, &path).json(&body)).await.map(|_| ())
    }

    /// An emoji floating over the account's tile for everyone in the voice channel or call
    /// (the basic animation, which needs no Nitro).
    pub async fn voice_reaction(&self, channel: Id, emoji: &Emoji) -> Result<(), RestError> {
        let path = format!("/channels/{channel}/voice-channel-effects");
        let body = json!({
            "emoji_id": emoji.id.map(|id| id.to_string()),
            "emoji_name": emoji.name,
            "animation_type": 1,
            "animation_id": 0,
        });
        self.send(|| self.request(Method::POST, &path).json(&body)).await.map(|_| ())
    }

    /// A soundboard sound's file (no account needed: it is on Discord's CDN).
    pub async fn sound_file(&self, sound: Id) -> Result<Vec<u8>, RestError> {
        let response = self.http.get(crate::soundboard::url(sound)).send().await.map_err(|e| RestError::Api(e.to_string()))?;
        if !response.status().is_success() {
            return Err(RestError::Api(format!("sound {sound}: HTTP {}", response.status())));
        }
        // Read in pieces, so a file bigger than any sound is dropped without being held.
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| RestError::Api(e.to_string()))? {
            if bytes.len() + chunk.len() > crate::soundboard::LARGEST_FILE {
                return Err(RestError::Api(format!("sound {sound}: the file is too big")));
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    /// Someone's profile: banner, about me, mutual servers and friends.
    pub async fn profile(&self, user: Id, guild: Option<Id>) -> Result<UserProfile, RestError> {
        let mut path = format!("/users/{user}/profile?with_mutual_guilds=true&with_mutual_friends=true");
        if let Some(guild) = guild {
            path.push_str(&format!("&guild_id={guild}"));
        }
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// Mutes or unmutes notifications of a server (`channel: None`) or a channel; `guild: None`
    /// is a direct message or group.
    pub async fn set_muted(&self, guild: Option<Id>, channel: Option<Id>, muted: bool) -> Result<(), RestError> {
        let guild = guild.map(|g| g.to_string()).unwrap_or_else(|| "@me".into());
        let path = format!("/users/@me/guilds/{guild}/settings");
        // Muted until turned back on.
        let config = if muted { json!({ "selected_time_window": -1, "end_time": null }) } else { serde_json::Value::Null };
        let mute = json!({ "muted": muted, "mute_config": config });
        let body = match channel {
            Some(channel) => json!({ "channel_overrides": { channel.to_string(): mute } }),
            None => mute,
        };
        self.send(|| self.request(Method::PATCH, &path).json(&body)).await.map(|_| ())
    }

    /// What an invite leads to.
    pub async fn invite(&self, code: &str) -> Result<Invite, RestError> {
        let path = format!("/invites/{}?with_counts=true&with_expiration=true", percent(code));
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// Joins the server an invite leads to; `session_id` is the gateway session's.
    pub async fn join(&self, invite: &Invite, session_id: &str, captcha: Option<CaptchaAnswer>) -> Result<(), RestError> {
        use base64::Engine;
        let path = format!("/invites/{}", percent(&invite.code));
        let context = json!({
            "location": "Join Guild",
            "location_guild_id": invite.guild.as_ref().map(|g| g.id.to_string()),
            "location_channel_id": invite.channel.as_ref().map(|c| c.id.to_string()),
            "location_channel_type": invite.channel.as_ref().map(|c| c.kind),
        });
        let context = base64::engine::general_purpose::STANDARD.encode(context.to_string());
        let body = json!({ "session_id": session_id });
        self.send(|| with_captcha(self.request(Method::POST, &path).header("X-Context-Properties", context.as_str()).json(&body), captcha.as_ref()))
            .await
            .map(|_| ())
    }

    /// Leaves a server.
    pub async fn leave_guild(&self, guild: Id) -> Result<(), RestError> {
        let path = format!("/users/@me/guilds/{guild}");
        self.send(|| self.request(Method::DELETE, &path).json(&json!({ "lurking": false }))).await.map(|_| ())
    }

    /// Trades a remote-auth ticket for the encrypted token (the QR login's last step).
    pub async fn remote_auth_login(&self, ticket: &str, captcha: Option<&CaptchaAnswer>) -> Result<String, RestError> {
        #[derive(Deserialize)]
        struct Answer {
            encrypted_token: String,
        }
        let body = json!({ "ticket": ticket });
        let response = self
            .send(|| with_captcha(self.anonymous(Method::POST, "/users/@me/remote-auth/login").json(&body), captcha))
            .await?;
        let answer: Answer = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(answer.encrypted_token)
    }

    /// Changes the account's display name or avatar (`global_name`, `avatar` as a data URI or
    /// null); answers the account as it is now.
    pub async fn update_me(&self, changes: &serde_json::Value) -> Result<User, RestError> {
        let response = self.send(|| self.request(Method::PATCH, "/users/@me").json(changes)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// Changes the account's profile: `pronouns`, `bio`, `banner` (a data URI or null).
    pub async fn update_profile(&self, changes: &serde_json::Value) -> Result<(), RestError> {
        self.send(|| self.request(Method::PATCH, "/users/@me/profile").json(changes)).await.map(|_| ())
    }

    /// Changes the account's synced settings: `status`, `custom_status`.
    pub async fn update_settings(&self, changes: &serde_json::Value) -> Result<(), RestError> {
        self.send(|| self.request(Method::PATCH, "/users/@me/settings").json(changes)).await.map(|_| ())
    }

    /// The name and icon of an application, for what a program says it is doing.
    pub async fn application(&self, id: Id) -> Result<(String, Option<String>), RestError> {
        #[derive(Deserialize)]
        struct Application {
            name: String,
            icon: Option<String>,
        }
        let path = format!("/oauth2/applications/{id}/rpc");
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        let app: Application = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok((app.name, app.icon))
    }

    /// The pictures an application uploaded for its activities: their ids by name.
    pub async fn application_pictures(&self, id: Id) -> Result<std::collections::HashMap<String, String>, RestError> {
        #[derive(Deserialize)]
        struct Picture {
            id: Id,
            name: String,
        }
        let path = format!("/oauth2/applications/{id}/assets");
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        let pictures: Vec<Picture> = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(pictures.into_iter().map(|picture| (picture.name.to_lowercase(), picture.id.to_string())).collect())
    }

    /// Where Discord's proxy keeps a picture of the web an application's activity shows.
    pub async fn external_picture(&self, application: Id, url: &str) -> Result<String, RestError> {
        #[derive(Deserialize)]
        struct Picture {
            external_asset_path: String,
        }
        let path = format!("/applications/{application}/external-assets");
        let body = json!({ "urls": [url] });
        let response = self.send(|| self.request(Method::POST, &path).json(&body)).await?;
        let pictures: Vec<Picture> = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        pictures.into_iter().next().map(|picture| picture.external_asset_path).ok_or_else(|| RestError::Api("no picture".into()))
    }

    /// How the account looks in a server: `nick`, `avatar`, the decoration, the name's style.
    pub async fn update_member(&self, guild: Id, changes: &serde_json::Value) -> Result<(), RestError> {
        let path = format!("/guilds/{guild}/members/@me");
        self.send(|| self.request(Method::PATCH, &path).json(changes)).await.map(|_| ())
    }

    /// The account's profile in a server: `pronouns`, `bio`, `banner`, the colors, the effect.
    pub async fn update_member_profile(&self, guild: Id, changes: &serde_json::Value) -> Result<(), RestError> {
        let path = format!("/guilds/{guild}/profile/@me");
        self.send(|| self.request(Method::PATCH, &path).json(changes)).await.map(|_| ())
    }

    /// The decorations, nameplates and profile effects the account owns.
    pub async fn collectibles(&self) -> Result<Vec<Collectible>, RestError> {
        let response = self.send(|| self.request(Method::GET, "/users/@me/collectibles-purchases")).await?;
        let products: serde_json::Value = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(crate::discord::model::collectibles(&products))
    }

    /// Logs in with an email or phone number and a password, as discord.com's login form does.
    pub async fn login(&self, login: &str, password: &str, captcha: Option<&CaptchaAnswer>) -> Result<LoginAnswer, RestError> {
        let body = json!({ "login": login, "password": password, "undelete": false, "login_source": null, "gift_code_sku_id": null });
        let response = self.send(|| with_captcha(self.anonymous(Method::POST, "/auth/login").json(&body), captcha)).await?;
        let answer: LoginAnswer = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(answer)
    }

    /// The second step of a login with two-factor authentication: a code from the app, a text
    /// message or a backup code.
    pub async fn login_mfa(&self, method: MfaMethod, ticket: &str, code: &str) -> Result<String, RestError> {
        #[derive(Deserialize)]
        struct Answer {
            token: String,
        }
        let body = json!({ "code": code, "ticket": ticket, "login_source": null, "gift_code_sku_id": null });
        let path = format!("/auth/mfa/{}", method.path());
        let response = self.send(|| self.anonymous(Method::POST, &path).json(&body)).await?;
        let answer: Answer = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(answer.token)
    }

    /// Asks Discord to text the login code; answers the phone number as Discord masks it.
    pub async fn login_send_sms(&self, ticket: &str) -> Result<String, RestError> {
        #[derive(Deserialize)]
        struct Answer {
            #[serde(default)]
            phone: String,
        }
        let body = json!({ "ticket": ticket });
        let response = self.send(|| self.anonymous(Method::POST, "/auth/mfa/sms/send").json(&body)).await?;
        let answer: Answer = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(answer.phone)
    }
}

/// The message a new one answers, and whether its author is mentioned (Discord's "@ ON").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyTo {
    /// `None` in direct messages and groups.
    pub guild: Option<Id>,
    pub channel: Id,
    pub message: Id,
    pub mention: bool,
}

/// A new message's body, as discord.com posts it.
fn message_body(content: &str, nonce: &str, stickers: &[Id], reply: Option<&ReplyTo>) -> serde_json::Value {
    let mut body = json!({ "content": content, "nonce": nonce, "tts": false, "flags": 0, "mobile_network_type": "unknown" });
    if !stickers.is_empty() {
        body["sticker_ids"] = json!(stickers.iter().map(|id| id.to_string()).collect::<Vec<_>>());
    }
    add_reply(&mut body, reply);
    body
}

/// Makes a message a reply: `message_reference` points at the message answered (type 0 is a
/// reply, not a forward), and `allowed_mentions` keeps every mention in the text while
/// `replied_user` says whether the author is pinged.
fn add_reply(body: &mut serde_json::Value, reply: Option<&ReplyTo>) {
    let Some(reply) = reply else { return };
    let mut reference = json!({ "channel_id": reply.channel.to_string(), "message_id": reply.message.to_string(), "type": 0 });
    if let Some(guild) = reply.guild {
        reference["guild_id"] = json!(guild.to_string());
    }
    body["message_reference"] = reference;
    body["allowed_mentions"] = json!({ "parse": ["users", "roles", "everyone"], "replied_user": reply.mention });
}

/// An edit's body: only the text changes.
fn edit_body(content: &str) -> serde_json::Value {
    json!({ "content": content })
}

/// What `/auth/login` answers: the token, or a ticket for the second factor.
#[derive(Debug, Deserialize)]
pub struct LoginAnswer {
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub mfa: bool,
    #[serde(default)]
    pub totp: bool,
    #[serde(default)]
    pub sms: bool,
    #[serde(default)]
    pub backup: bool,
}

/// How the second factor is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MfaMethod {
    /// A code from an authenticator app.
    App,
    Sms,
    /// One of the backup codes.
    Backup,
}

impl MfaMethod {
    fn path(self) -> &'static str {
        match self {
            MfaMethod::App => "totp",
            MfaMethod::Sms => "sms",
            MfaMethod::Backup => "backup",
        }
    }
}

/// The first message in a form error: Discord answers `{"errors": {"login": {"_errors":
/// [{"message": "Login or password is invalid."}]}}}`.
fn form_error(body: &serde_json::Value) -> Option<String> {
    fn first(value: &serde_json::Value) -> Option<String> {
        let object = value.as_object()?;
        if let Some(message) = object.get("_errors").and_then(|errors| errors.get(0)).and_then(|error| error.get("message")).and_then(|m| m.as_str()) {
            return Some(message.to_owned());
        }
        object.values().find_map(first)
    }
    first(body.get("errors")?)
}

/// Where in the client an action started, as discord.com tells Discord with friend requests.
/// An emoji in a reaction's path: `name:id` for a custom one, the characters for the others.
fn emoji_path(emoji: &Emoji) -> String {
    let name = emoji.name.as_deref().unwrap_or("_");
    match emoji.id {
        Some(id) => format!("{}:{id}", percent(name)),
        None => percent(name),
    }
}

/// Percent-encodes everything but unreserved URL characters.
fn percent(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn context_properties(location: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(json!({ "location": location }).to_string())
}

/// Adds a solved captcha to a request being sent again.
fn with_captcha(mut request: RequestBuilder, captcha: Option<&CaptchaAnswer>) -> RequestBuilder {
    if let Some(answer) = captcha {
        request = request.header("X-Captcha-Key", answer.key.as_str());
        if let Some(rqtoken) = &answer.rqtoken {
            request = request.header("X-Captcha-Rqtoken", rqtoken.as_str());
        }
        if let Some(session_id) = &answer.session_id {
            request = request.header("X-Captcha-Session-Id", session_id.as_str());
        }
    }
    request
}

#[cfg(test)]
mod tests {
    use crate::discord::model::{Emoji, Id};
    use crate::discord::rest::{ReplyTo, edit_body, emoji_path, message_body, percent};

    #[test]
    fn form_errors_say_what_is_wrong() {
        let body = serde_json::json!({
            "code": 50035,
            "message": "Invalid Form Body",
            "errors": { "login": { "_errors": [{ "code": "INVALID_LOGIN", "message": "Login or password is invalid." }] } }
        });
        assert_eq!(crate::discord::rest::form_error(&body).as_deref(), Some("Login or password is invalid."));
        assert_eq!(crate::discord::rest::form_error(&serde_json::json!({ "message": "x" })), None);
    }

    #[test]
    fn login_answers_a_token_or_a_second_step() {
        let token: crate::discord::rest::LoginAnswer = serde_json::from_str(r#"{"user_id":"1","token":"t","user_settings":{}}"#).unwrap();
        assert_eq!(token.token.as_deref(), Some("t"));
        let mfa: crate::discord::rest::LoginAnswer =
            serde_json::from_str(r#"{"token":null,"mfa":true,"sms":false,"ticket":"k","backup":true,"totp":true,"webauthn":null}"#).unwrap();
        assert!(mfa.token.is_none() && mfa.mfa && mfa.totp && mfa.backup && !mfa.sms);
        assert_eq!(mfa.ticket.as_deref(), Some("k"));
    }

    #[test]
    fn reaction_paths_are_encoded() {
        assert_eq!(emoji_path(&Emoji { id: None, name: Some("👍".into()), animated: false }), "%F0%9F%91%8D");
        assert_eq!(emoji_path(&Emoji { id: Some(Id(42)), name: Some("ferris".into()), animated: false }), "ferris:42");
        assert_eq!(percent("rust-lang_2.0~"), "rust-lang_2.0~");
        assert_eq!(percent("a/b?c"), "a%2Fb%3Fc");
    }

    #[test]
    fn a_plain_message_is_no_reply() {
        let body = message_body("hi", "42", &[], None);
        assert_eq!(body, serde_json::json!({ "content": "hi", "nonce": "42", "tts": false, "flags": 0, "mobile_network_type": "unknown" }));
        let sticker = message_body("", "43", &[Id(9)], None);
        assert_eq!(sticker["sticker_ids"], serde_json::json!(["9"]));
        assert!(sticker.get("message_reference").is_none() && sticker.get("allowed_mentions").is_none());
    }

    #[test]
    fn a_reply_points_at_its_message_and_pings_as_asked() {
        let reply = ReplyTo { guild: Some(Id(1)), channel: Id(2), message: Id(3), mention: true };
        let body = message_body("yes", "44", &[], Some(&reply));
        assert_eq!(body["message_reference"], serde_json::json!({ "guild_id": "1", "channel_id": "2", "message_id": "3", "type": 0 }));
        assert_eq!(body["allowed_mentions"], serde_json::json!({ "parse": ["users", "roles", "everyone"], "replied_user": true }));
        assert_eq!(body["content"], "yes");

        // In a direct message there is no server, and "@ OFF" keeps the author from being pinged.
        let quiet = ReplyTo { guild: None, mention: false, ..reply };
        let body = message_body("ok", "45", &[], Some(&quiet));
        assert_eq!(body["message_reference"], serde_json::json!({ "channel_id": "2", "message_id": "3", "type": 0 }));
        assert_eq!(body["allowed_mentions"]["replied_user"], false);
    }

    #[test]
    fn an_edit_sends_only_the_text() {
        assert_eq!(edit_body("fixed typo"), serde_json::json!({ "content": "fixed typo" }));
    }
}
