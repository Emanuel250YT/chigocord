//! QR login: the same handshake discord.com's login page runs. The phone app scans a code, the
//! user approves, and the token reaches this client encrypted to a key that never leaves it.

use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use rsa::pkcs8::EncodePublicKey;
use rsa::sha2::{Digest, Sha256};
use rsa::PrivateKey;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Message as WsMessage, http::HeaderValue};

use crate::discord::props::user_agent;
use crate::discord::rest::{CaptchaAnswer, Rest, RestError};

const GATEWAY: &str = "wss://remote-auth-gateway.discord.gg/?v=2";

#[derive(Clone, Debug)]
pub enum QrEvent {
    /// Show this URL as a QR code.
    Code(String),
    /// Someone scanned it; waiting for them to approve on the phone.
    Scanned { username: String, avatar_url: Option<String> },
    /// The login finished: the token is handed to the session, never to the UI.
    LoggedIn(String),
    /// Discord wants a captcha first; it is open in its own window.
    Captcha,
    /// The code expired or the phone cancelled: a new one is needed.
    Expired,
    Failed(String),
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ServerOp {
    Hello { heartbeat_interval: u64 },
    NonceProof { encrypted_nonce: String },
    PendingRemoteInit { fingerprint: String },
    PendingTicket { encrypted_user_payload: String },
    PendingLogin { ticket: String },
    Cancel,
    HeartbeatAck,
    #[serde(other)]
    Other,
}

pub async fn run(rest: Rest, events: UnboundedSender<QrEvent>) {
    let outcome = session(&rest, &events).await;
    let _ = match outcome {
        Ok(Some(token)) => events.send(QrEvent::LoggedIn(token)),
        Ok(None) => events.send(QrEvent::Expired),
        Err(error) => events.send(QrEvent::Failed(format!("{error:#}"))),
    };
}

/// One QR session: `Ok(None)` when it ends without a login (timeout or cancel).
async fn session(rest: &Rest, events: &UnboundedSender<QrEvent>) -> anyhow::Result<Option<String>> {
    // 2048-bit keys, as the official client uses; generated off the async threads while the
    // login page's fingerprint is fetched, as discord.com does before showing its code.
    let (key, _) = tokio::join!(tokio::task::spawn_blocking(|| PrivateKey::new(&mut rand::rng(), 2048)), rest.ensure_fingerprint());
    let key = key?
        .map_err(|e| anyhow!("could not create a key: {e}"))?;
    let public_der = key.to_public_key()
        .to_public_key_der()
        .map_err(|e| anyhow!("could not encode the key: {e}"))?;

    let mut request = GATEWAY.into_client_request()?;
    request.headers_mut().insert("Origin", HeaderValue::from_static("https://discord.com"));
    request.headers_mut().insert("User-Agent", HeaderValue::from_str(user_agent())?);
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.context("could not reach Discord")?;

    let mut heartbeat = tokio::time::interval(Duration::from_secs(40));
    heartbeat.tick().await;

    loop {
        tokio::select! {
            frame = ws.next() => {
                let Some(frame) = frame else { return Ok(None) };
                let text = match frame? {
                    WsMessage::Text(text) => text,
                    WsMessage::Close(_) => return Ok(None),
                    _ => continue,
                };
                let op: ServerOp = match serde_json::from_str(&text) {
                    Ok(op) => op,
                    Err(_) => continue,
                };
                match op {
                    ServerOp::Hello { heartbeat_interval } => {
                        heartbeat = tokio::time::interval(Duration::from_millis(heartbeat_interval.max(1000)));
                        heartbeat.tick().await;
                        let init = json!({ "op": "init", "encoded_public_key": STANDARD.encode(public_der.as_bytes()) });
                        ws.send(WsMessage::text(init.to_string())).await?;
                    }
                    ServerOp::NonceProof { encrypted_nonce } => {
                        let nonce = decrypt(&key, &encrypted_nonce)?;
                        let proof = URL_SAFE_NO_PAD.encode(Sha256::digest(&nonce));
                        ws.send(WsMessage::text(json!({ "op": "nonce_proof", "proof": proof }).to_string())).await?;
                    }
                    ServerOp::PendingRemoteInit { fingerprint } => {
                        let _ = events.send(QrEvent::Code(format!("https://discord.com/ra/{fingerprint}")));
                    }
                    ServerOp::PendingTicket { encrypted_user_payload } => {
                        let payload = String::from_utf8(decrypt(&key, &encrypted_user_payload)?)?;
                        let _ = events.send(scanned(&payload));
                    }
                    ServerOp::PendingLogin { ticket } => {
                        let encrypted = login_with_ticket(rest, events, &ticket).await?;
                        let token = String::from_utf8(decrypt(&key, &encrypted)?)?;
                        let _ = ws.close(None).await;
                        return Ok(Some(token));
                    }
                    ServerOp::Cancel => return Ok(None),
                    ServerOp::HeartbeatAck | ServerOp::Other => {}
                }
            }
            _ = heartbeat.tick() => {
                ws.send(WsMessage::text(json!({ "op": "heartbeat" }).to_string())).await?;
            }
        }
    }
}

/// The last step. If Discord wants a captcha first, the person solves it in a small window and
/// the same ticket goes again with the answer, as discord.com does.
async fn login_with_ticket(rest: &Rest, events: &UnboundedSender<QrEvent>, ticket: &str) -> anyhow::Result<String> {
    let challenge = match rest.remote_auth_login(ticket, None).await {
        Ok(encrypted) => return Ok(encrypted),
        Err(RestError::Captcha(challenge)) => challenge,
        Err(other) => bail!("{other}"),
    };
    if challenge.captcha_sitekey.is_empty() {
        bail!("Discord asked for a captcha it didn't describe. Scan a new code, or log in with a token.");
    }
    let _ = events.send(QrEvent::Captcha);
    let Some(key) = crate::captcha::solve(&challenge).await else {
        bail!("The captcha window closed before it was solved. Scan a new code to try again.");
    };
    let answer = CaptchaAnswer {
        key,
        rqtoken: challenge.captcha_rqtoken.clone(),
        session_id: challenge.captcha_session_id.clone(),
    };
    rest.remote_auth_login(ticket, Some(&answer)).await.map_err(|error| match error {
        RestError::Captcha(_) => anyhow!("Discord didn't accept the captcha. Scan a new code to try again."),
        other => anyhow!("{other}"),
    })
}

fn decrypt(key: &PrivateKey, b64: &str) -> anyhow::Result<Vec<u8>> {
    let data = STANDARD.decode(b64).context("bad base64 from Discord")?;
    key.oaep_decrypt::<Sha256>(&data).map_err(|e| anyhow!("could not decrypt: {e}"))
}

/// The scanned account arrives as `id:discriminator:avatar_hash:username`.
fn scanned(payload: &str) -> QrEvent {
    let mut parts = payload.splitn(4, ':');
    let id = parts.next().unwrap_or_default();
    let _discriminator = parts.next();
    let avatar = parts.next().filter(|a| !a.is_empty() && *a != "0");
    let username = parts.next().unwrap_or_default().to_owned();
    QrEvent::Scanned {
        username,
        avatar_url: avatar.map(|hash| format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=128")),
    }
}

/// A connectivity check for development: opens a QR session and prints the code, no login.
pub async fn probe(rest: Rest) -> anyhow::Result<String> {
    rest.ensure_fingerprint().await.map_err(|e| anyhow!("fingerprint: {e}"))?;
    anyhow::ensure!(rest.has_fingerprint(), "discord.com returned no fingerprint");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(async move { session(&rest, &tx).await });
    let first = tokio::time::timeout(Duration::from_secs(30), rx.recv()).await;
    task.abort();
    match first {
        Ok(Some(QrEvent::Code(url))) => Ok(url),
        Ok(other) => bail!("unexpected first event: {other:?}"),
        Err(_) => bail!("no QR code within 30 s"),
    }
}

#[cfg(test)]
mod tests {
    use crate::discord::remote_auth::*;

    #[test]
    fn parses_the_scanned_user() {
        match scanned("123:0:abc:someone") {
            QrEvent::Scanned { username, avatar_url } => {
                assert_eq!(username, "someone");
                assert_eq!(avatar_url.as_deref(), Some("https://cdn.discordapp.com/avatars/123/abc.png?size=128"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn oaep_round_trip_matches_web_crypto_settings() {
        let key = PrivateKey::new(&mut rand::rng(), 2048).unwrap();
        let public = key.to_public_key();
        let sealed = public.oaep_encrypt::<Sha256>(b"nonce").unwrap();
        let opened = key.oaep_decrypt::<Sha256>(&sealed).unwrap();
        assert_eq!(opened, b"nonce");
    }
}
