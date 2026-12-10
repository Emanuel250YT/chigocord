//! The Discord token lives in the Windows Credential Manager, never in a file next to the app.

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
