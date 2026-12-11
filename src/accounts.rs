//! The accounts logged in on this PC, to switch between them as in Discord (up to five). Their
//! names and pictures are kept in `accounts.json`; each one's token is in the Windows Credential
//! Manager (`secrets::save_account_token`), never in a file. Only the account in use is
//! connected.

use serde::{Deserialize, Serialize};

use crate::cache::data_dir;
use crate::discord::model::{Id, User};

/// Discord's own limit.
pub const MOST: usize = 5;
const FILE: &str = "accounts.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: Id,
    pub username: String,
    #[serde(default)]
    pub global_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
}

impl Account {
    pub fn from_user(user: &User) -> Account {
        Account { id: user.id, username: user.username.clone(), global_name: user.global_name.clone(), avatar: user.avatar.clone() }
    }

    /// As a `User`, for the helpers that draw names and pictures.
    pub fn user(&self) -> User {
        User { id: self.id, username: self.username.clone(), global_name: self.global_name.clone(), avatar: self.avatar.clone(), bot: false, premium_type: None }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    accounts: Vec<Account>,
}

pub fn load() -> Vec<Account> {
    std::fs::read(data_dir().join(FILE)).ok().and_then(|bytes| serde_json::from_slice::<File>(&bytes).ok()).map(|file| file.accounts).unwrap_or_default()
}

pub fn save(accounts: &[Account]) {
    if let Ok(bytes) = serde_json::to_vec(&File { accounts: accounts.to_vec() }) {
        std::thread::spawn(move || crate::cache::write_atomic(data_dir().join(FILE), &bytes));
    }
}

/// Adds the account, or brings its name and picture up to date. Returns whether the list changed.
pub fn remember(accounts: &mut Vec<Account>, account: Account) -> bool {
    match accounts.iter_mut().find(|known| known.id == account.id) {
        Some(known) if *known == account => false,
        Some(known) => {
            *known = account;
            true
        }
        None => {
            accounts.push(account);
            true
        }
    }
}

pub fn forget(accounts: &mut Vec<Account>, id: Id) -> bool {
    let before = accounts.len();
    accounts.retain(|account| account.id != id);
    accounts.len() != before
}

/// The rail layout file of an account other than the one in use (`folders.json` is that one's).
pub fn folders_file(id: Id) -> String {
    format!("folders-{id}.json")
}

#[cfg(test)]
mod tests {
    use crate::accounts::*;

    fn account(id: u64, name: &str) -> Account {
        Account { id: Id(id), username: name.into(), global_name: None, avatar: None }
    }

    #[test]
    fn remembers_each_account_once() {
        let mut list = Vec::new();
        assert!(remember(&mut list, account(1, "ana")));
        assert!(!remember(&mut list, account(1, "ana")));
        // A new name updates it in place, keeping the order.
        assert!(remember(&mut list, account(2, "leo")));
        assert!(remember(&mut list, account(1, "ana2")));
        assert_eq!(list.iter().map(|a| a.username.as_str()).collect::<Vec<_>>(), ["ana2", "leo"]);
        assert!(forget(&mut list, Id(1)));
        assert!(!forget(&mut list, Id(1)));
        assert_eq!(list.len(), 1);
    }
}
