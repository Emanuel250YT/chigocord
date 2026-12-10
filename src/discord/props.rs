//! How the client introduces itself: the same properties a Chrome tab on discord.com sends, so
//! the gateway and the API answer in the shapes the web client gets.

use std::sync::OnceLock;

use base64::Engine;
use serde_json::{Value, json};

/// Discord's web build when this was written; refreshed in the background and cached on disk.
pub const FALLBACK_BUILD_NUMBER: u64 = 690_964;

pub const BROWSER_VERSION: &str = "158.0.0.0";

pub fn user_agent() -> &'static str {
    static UA: OnceLock<String> = OnceLock::new();
    UA.get_or_init(|| {
        format!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{BROWSER_VERSION} Safari/537.36"
        )
    })
}

#[derive(Clone, Debug)]
pub struct ClientProps {
    pub build_number: u64,
    pub locale: String,
    pub launch_id: String,
}

impl ClientProps {
    pub fn new(build_number: u64) -> Self {
        Self { build_number, locale: system_locale(), launch_id: random_uuid() }
    }

    pub fn properties(&self) -> Value {
        json!({
            "os": "Windows",
            "browser": "Chrome",
            "device": "",
            "system_locale": self.locale,
            "has_client_mods": false,
            "browser_user_agent": user_agent(),
            "browser_version": BROWSER_VERSION,
            "os_version": "10",
            "referrer": "",
            "referring_domain": "",
            "referrer_current": "",
            "referring_domain_current": "",
            "release_channel": "stable",
            "client_build_number": self.build_number,
            "client_event_source": null,
            "client_launch_id": self.launch_id,
        })
    }

    /// The `X-Super-Properties` header: the properties as base64 JSON.
    pub fn super_properties(&self) -> String {
        base64::engine::general_purpose::STANDARD.encode(self.properties().to_string())
    }
}

/// The Windows display language (`es-ES`, `en-US`, ...), the way Chrome reports it.
fn system_locale() -> String {
    std::env::var("LANG")
        .ok()
        .and_then(|lang| lang.split('.').next().map(|l| l.replace('_', "-")))
        .filter(|l| l.len() >= 2 && l != "C")
        .unwrap_or_else(|| "en-US".to_owned())
}

pub fn random_uuid() -> String {
    let b: [u8; 16] = rand::random();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-4{:01x}{:02x}-{:01x}{:01x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6] & 0x0f, b[7], 8 | (b[8] & 0x3), b[8] >> 4, b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Reads the current web build number from discord.com's own scripts.
pub async fn fetch_build_number(http: &reqwest::Client) -> anyhow::Result<u64> {
    let html = http.get("https://discord.com/app").send().await?.error_for_status()?.text().await?;
    let scripts: Vec<&str> = html
        .split("src=\"")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .filter(|src| src.starts_with("/assets/") && src.ends_with(".js"))
        .collect();
    for src in scripts.iter().take(20) {
        let js = http.get(format!("https://discord.com{src}")).send().await?.text().await?;
        if let Some(number) = find_build_number(&js) {
            return Ok(number);
        }
    }
    anyhow::bail!("no build number in {} scripts", scripts.len())
}

fn find_build_number(js: &str) -> Option<u64> {
    for marker in ["buildNumber:\"", "build_number:\""] {
        if let Some(at) = js.find(marker) {
            let digits: String = js[at + marker.len()..].chars().take_while(char::is_ascii_digit).collect();
            if let Ok(number) = digits.parse() {
                return Some(number);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use crate::discord::props::*;

    #[test]
    fn finds_the_build_number() {
        assert_eq!(find_build_number(r#"x={buildNumber:"690964",y:1}"#), Some(690_964));
        assert_eq!(find_build_number("nothing here"), None);
    }

    #[test]
    fn uuid_has_the_v4_shape() {
        let id = random_uuid();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
    }
}
