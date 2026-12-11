//! The Discord token and the GIF sites' API keys live in the Windows Credential Manager, never in
//! a file next to the app.

const SERVICE: &str = "Chigocord";
const ACCOUNT: &str = "discord-token";

fn entry() -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, ACCOUNT).ok()
}

pub fn load_token() -> Option<String> {
    entry()?.get_password().ok().filter(|t| !t.is_empty())
}

pub fn save_token(token: &str) -> bool {
    entry().map(|e| e.set_password(token).is_ok()).unwrap_or(false)
}

pub fn delete_token() {
    if let Some(entry) = entry() {
        let _ = entry.delete_credential();
    }
}

/// Each account's token, to switch to it (`accounts`); the account in use also has its token in
/// the entry above.
fn account_entry(id: crate::discord::model::Id) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("account-token:{id}")).ok()
}

pub fn load_account_token(id: crate::discord::model::Id) -> Option<String> {
    account_entry(id)?.get_password().ok().filter(|t| !t.is_empty())
}

pub fn save_account_token(id: crate::discord::model::Id, token: &str) -> bool {
    account_entry(id).map(|e| e.set_password(token).is_ok()).unwrap_or(false)
}

pub fn delete_account_token(id: crate::discord::model::Id) {
    if let Some(entry) = account_entry(id) {
        let _ = entry.delete_credential();
    }
}

/// A GIF site's API key, kept next to the token rather than in `settings.json`.
fn provider_entry(provider: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, &format!("gif-key:{provider}")).ok()
}

pub fn load_provider_key(provider: &str) -> Option<crate::gifs::ProviderKey> {
    let stored = provider_entry(provider)?.get_password().ok()?;
    serde_json::from_str::<crate::gifs::ProviderKey>(&stored).ok().filter(|key| !key.is_empty())
}

/// Saves a site's key, or forgets it when the key is empty.
pub fn save_provider_key(provider: &str, key: &crate::gifs::ProviderKey) -> bool {
    let Some(entry) = provider_entry(provider) else { return false };
    if key.is_empty() {
        return match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => true,
            Err(_) => false,
        };
    }
    serde_json::to_string(key).is_ok_and(|stored| entry.set_password(&stored).is_ok())
}
