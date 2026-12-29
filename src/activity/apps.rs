//! What Discord knows of the applications that speak over its RPC: their name and icon, and where
//! the pictures they name are.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use crate::activity::games::is_hash;
use crate::discord::model::Id;
use crate::discord::rest::{Rest, RestError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    pub id: Id,
    pub name: String,
    pub icon: Option<String>,
}

/// Why an application is not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// Discord has none with that id.
    Unknown,
    /// Discord did not answer.
    Unreachable,
}

#[async_trait]
pub trait Lookup: Send + Sync {
    async fn application(&self, id: Id) -> Result<Arc<Application>, Missing>;
    /// A picture as activities name it: the id of one of the application's, or one of the web
    /// through Discord's proxy. `None` when there is no such picture.
    async fn picture(&self, app: Id, name: &str) -> Option<String>;
}

/// Pictures of the web kept per run; the oldest go all at once.
const MOST_PICTURES: usize = 512;

/// Asks Discord, once for each thing.
pub struct Apps {
    rest: Rest,
    applications: Mutex<HashMap<Id, Arc<Application>>>,
    /// The pictures each application uploaded, by name.
    uploads: Mutex<HashMap<Id, Arc<HashMap<String, String>>>>,
    web: Mutex<HashMap<(Id, String), String>>,
}

impl Apps {
    pub fn new(rest: Rest) -> Self {
        Self { rest, applications: Mutex::default(), uploads: Mutex::default(), web: Mutex::default() }
    }

    async fn uploads(&self, app: Id) -> Option<Arc<HashMap<String, String>>> {
        if let Some(uploads) = self.uploads.lock().ok()?.get(&app).cloned() {
            return Some(uploads);
        }
        match self.rest.application_pictures(app).await {
            Ok(uploads) => {
                let uploads = Arc::new(uploads);
                self.uploads.lock().ok()?.insert(app, uploads.clone());
                Some(uploads)
            }
            Err(error) => {
                crate::cache::debug_log(&format!("rpc: pictures of {app}: {error}"));
                None
            }
        }
    }

    async fn web(&self, app: Id, url: &str) -> Option<String> {
        let key = (app, url.to_owned());
        if let Some(path) = self.web.lock().ok()?.get(&key).cloned() {
            return Some(path);
        }
        match self.rest.external_picture(app, url).await {
            Ok(path) => {
                let path = format!("mp:{path}");
                let mut web = self.web.lock().ok()?;
                if web.len() >= MOST_PICTURES {
                    web.clear();
                }
                web.insert(key, path.clone());
                Some(path)
            }
            Err(error) => {
                crate::cache::debug_log(&format!("rpc: a picture of {app}: {error}"));
                None
            }
        }
    }
}

#[async_trait]
impl Lookup for Apps {
    async fn application(&self, id: Id) -> Result<Arc<Application>, Missing> {
        if let Some(app) = self.applications.lock().ok().and_then(|apps| apps.get(&id).cloned()) {
            return Ok(app);
        }
        match self.rest.application(id).await {
            Ok((name, icon)) => {
                let app = Arc::new(Application { id, name, icon: icon.filter(|icon| is_hash(icon)) });
                if let Ok(mut apps) = self.applications.lock() {
                    apps.insert(id, app.clone());
                }
                Ok(app)
            }
            Err(RestError::Api(message)) if message.contains("Unknown Application") => Err(Missing::Unknown),
            Err(error) => {
                crate::cache::debug_log(&format!("rpc: application {id}: {error}"));
                Err(Missing::Unreachable)
            }
        }
    }

    async fn picture(&self, app: Id, name: &str) -> Option<String> {
        if name.starts_with("mp:external/") || name.starts_with("mp:attachments/") {
            return Some(name.to_owned());
        }
        if name.starts_with("https://") || name.starts_with("http://") {
            return self.web(app, name).await;
        }
        let uploads = self.uploads(app).await?;
        // Discord keeps the names in lowercase; some programs give the picture's id itself.
        uploads.get(&name.to_lowercase()).cloned().or_else(|| uploads.values().find(|id| *id == name).cloned())
    }
}
