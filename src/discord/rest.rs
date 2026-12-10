//! The few REST routes the client needs, with the headers the web client sends.

use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{Method, RequestBuilder, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::discord::model::{Channel, Id, Message};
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
        let response = self.send(|| self.request(Method::GET, "/experiments?with_guild_experiments=true")).await?;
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
                    let message = body
                        .get("message")
                        .and_then(|m| m.as_str())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("Discord answered {status}"));
                    return Err(RestError::Api(message));
                }
            }
        }
        Err(RestError::Api("Discord is rate limiting this client. Wait a moment.".into()))
    }

    pub async fn messages(&self, channel: Id, before: Option<Id>, limit: u8) -> Result<Vec<Message>, RestError> {
        let mut path = format!("/channels/{channel}/messages?limit={limit}");
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        let response = self.send(|| self.request(Method::GET, &path)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    pub async fn send_message(&self, channel: Id, content: &str, nonce: &str) -> Result<Message, RestError> {
        let body = json!({ "content": content, "nonce": nonce, "tts": false, "flags": 0, "mobile_network_type": "unknown" });
        let path = format!("/channels/{channel}/messages");
        let response = self.send(|| self.request(Method::POST, &path).json(&body)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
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
            return Err(RestError::Api("Discord did not accept every file.".into()));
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
        let body = json!({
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
        let path = format!("/channels/{channel}/messages");
        let response = self.send(|| self.request(Method::POST, &path).json(&body)).await?;
        response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))
    }

    /// One file into its upload slot, streamed from disk so big files never sit in memory.
    async fn upload(&self, file: &OutgoingFile, url: &str, progress: &Arc<Progress>) -> Result<(), RestError> {
        let body = match &file.source {
            Source::Path(path) => {
                let handle = tokio::fs::File::open(path).await.map_err(|e| RestError::Api(format!("Could not read {}: {e}", file.name)))?;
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
            return Err(RestError::Api(format!("Uploading {} failed ({})", file.name, response.status())));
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

    /// Trades a remote-auth ticket for the encrypted token (the QR login's last step).
    pub async fn remote_auth_login(&self, ticket: &str, captcha: Option<&CaptchaAnswer>) -> Result<String, RestError> {
        #[derive(Deserialize)]
        struct Answer {
            encrypted_token: String,
        }
        let body = json!({ "ticket": ticket });
        let response = self
            .send(|| with_captcha(self.request(Method::POST, "/users/@me/remote-auth/login").json(&body), captcha))
            .await?;
        let answer: Answer = response.json().await.map_err(|e| RestError::Api(format!("Unexpected answer: {e}")))?;
        Ok(answer.encrypted_token)
    }
}

/// Where in the client an action started, as discord.com tells Discord with friend requests.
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
