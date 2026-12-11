//! GIF search for the picker: KLIPY through Discord's own GIF routes (what the official client's
//! picker searches since Google shut down Tenor's API on 2026-06-30), Giphy with the person's own
//! key, and image boards for their animated posts: Danbooru, Gelbooru-style boards (rule34.xxx,
//! Safebooru, Xbooru), e621 and Moebooru boards, plus any other board of those kinds added in the
//! settings.
//!
//! Adult sites are only searched in age-restricted channels and direct messages; elsewhere every
//! board is asked for general-rated posts only, and posts tagged with anything that sexualizes
//! minors are always dropped, whatever the site or channel.

use std::fmt;
use std::sync::mpsc::{Receiver, Sender, channel};

use reqwest::RequestBuilder;

use crate::discord::model::StickerPack;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Posts asked for per page of an image board.
const LIMIT: usize = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Engine {
    /// KLIPY through Discord's `/gifs` routes.
    Discord,
    Giphy,
    /// Gelbooru's `index.php?page=dapi` API, used by rule34.xxx, Safebooru, Xbooru and others.
    Gelbooru,
    Danbooru,
    /// e621 and e926.
    E621,
    /// Konachan, yande.re and other Moebooru boards.
    Moebooru,
}

impl Engine {
    /// The kinds of image board someone can add in the settings.
    pub const BOARDS: [Engine; 4] = [Engine::Gelbooru, Engine::Danbooru, Engine::E621, Engine::Moebooru];

    pub fn label(self) -> &'static str {
        match self {
            Engine::Discord => "KLIPY",
            Engine::Giphy => "Giphy",
            Engine::Gelbooru => t!("Gelbooru-style (rule34.xxx, Safebooru)"),
            Engine::Danbooru => "Danbooru",
            Engine::E621 => "e621",
            Engine::Moebooru => t!("Moebooru (Konachan, yande.re)"),
        }
    }

    /// Image boards are searched by tags, not by words.
    pub fn by_tags(self) -> bool {
        !matches!(self, Engine::Discord | Engine::Giphy)
    }

    /// Boards whose keys come with the account's user id (or login name).
    pub fn key_has_user(self) -> bool {
        matches!(self, Engine::Gelbooru | Engine::Danbooru | Engine::E621)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Provider {
    pub name: String,
    pub engine: Engine,
    /// The site's address, such as `https://safebooru.org`.
    pub base: String,
    /// Mostly adult content: searched only in age-restricted channels and direct messages.
    #[serde(default)]
    pub adult: bool,
    /// Answers only with the person's own API key.
    #[serde(default)]
    pub needs_key: bool,
}

impl Provider {
    fn new(name: &str, engine: Engine, base: &str, adult: bool, needs_key: bool) -> Self {
        Self { name: name.to_owned(), engine, base: base.to_owned(), adult, needs_key }
    }
}

/// The sites Chigocord knows, in the order the picker lists them. KLIPY comes first: it is what
/// Discord's own picker searches.
pub fn builtin() -> Vec<Provider> {
    vec![
        Provider::new("KLIPY", Engine::Discord, crate::discord::rest::API, false, false),
        Provider::new("Giphy", Engine::Giphy, "https://api.giphy.com", false, true),
        Provider::new("Danbooru", Engine::Danbooru, "https://danbooru.donmai.us", false, false),
        Provider::new("Safebooru", Engine::Gelbooru, "https://safebooru.org", false, false),
        Provider::new("e926", Engine::E621, "https://e926.net", false, false),
        Provider::new("Konachan", Engine::Moebooru, "https://konachan.net", false, false),
        Provider::new("Rule34.xxx", Engine::Gelbooru, "https://api.rule34.xxx", true, true),
        Provider::new("Gelbooru", Engine::Gelbooru, "https://gelbooru.com", true, true),
        Provider::new("e621", Engine::E621, "https://e621.net", true, false),
        Provider::new("Xbooru", Engine::Gelbooru, "https://xbooru.com", true, false),
    ]
}

/// The built-in sites followed by the ones added in the settings (a custom one never replaces a
/// built-in one of the same name).
pub fn all(custom: &[Provider]) -> Vec<Provider> {
    let mut list = builtin();
    for provider in custom {
        if !list.iter().any(|p| p.name.eq_ignore_ascii_case(&provider.name)) {
            list.push(provider.clone());
        }
    }
    list
}

/// A site's API key and, for boards, the account's user id or login name. Kept in the Windows
/// Credential Manager; never printed.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderKey {
    pub key: String,
    #[serde(default)]
    pub user: String,
}

impl fmt::Debug for ProviderKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ProviderKey(..)")
    }
}

impl ProviderKey {
    pub fn is_empty(&self) -> bool {
        self.key.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub provider: Provider,
    pub text: String,
    /// KLIPY's trending GIFs, instead of its categories, when there is no text.
    pub trending: bool,
    /// Outside age-restricted channels: only general-rated posts.
    pub safe: bool,
    pub page: u32,
}

impl Query {
    /// The same search, whatever page.
    pub fn same_search(&self, other: &Query) -> bool {
        self.provider == other.provider && self.text == other.text && self.trending == other.trending && self.safe == other.safe
    }
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub gifs: Vec<Gif>,
    /// KLIPY's categories, when it was searched with no text.
    pub categories: Vec<Category>,
    /// Another page may follow.
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gif {
    /// What the picker draws.
    pub preview: String,
    /// The preview moves (an animated WebP or GIF); board previews are stills.
    pub animated: bool,
    /// What is posted: a page Discord turns into a moving embed, or the file itself.
    pub link: String,
    pub width: f32,
    pub height: f32,
    /// The post is a video (MP4 or WebM) rather than a GIF.
    pub video: bool,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Category {
    pub name: String,
    pub preview: String,
}

/// Tags that sexualize minors, or often mark posts that do. A post with any of them (or with one
/// of them as a word of a longer tag) never reaches the picker.
const BLOCKED: &[&str] = &[
    "loli", "lolicon", "shota", "shotacon", "toddlercon", "toddler", "child", "children", "kid", "kids", "young", "younger", "cub",
    "underage", "preteen", "infant", "baby", "minor", "teen", "teenager", "schoolgirl", "schoolboy", "petite_child",
];

/// The ones also left out by the boards themselves (a few, since boards limit how many tags a
/// search may have).
const BLOCKED_SERVER: &[&str] = &["loli", "shota", "child", "young", "cub"];

fn blocked(tag: &str) -> bool {
    let tag = tag.to_ascii_lowercase();
    BLOCKED.iter().any(|word| tag == *word || tag.split(['_', '-', '(', ')']).any(|part| part == *word) || tag.starts_with(&format!("{word}con")))
}

/// What a page of posts is asked with on a board: the person's tags, `animated`, and what keeps
/// the results within the channel's rules.
fn board_tags(query: &Query) -> String {
    let mut tags: Vec<String> = query.text.split_whitespace().map(str::to_owned).collect();
    let engine = query.provider.engine;
    let wants_animated = !tags.iter().any(|t| t.trim_start_matches('-').starts_with("animated"));
    match engine {
        // Two tags at most without an account: ratings and blocked tags are filtered here.
        Engine::Danbooru => {
            if wants_animated && tags.len() < 2 {
                tags.push("animated".into());
            }
        }
        Engine::Gelbooru => {
            if wants_animated {
                tags.push("animated".into());
            }
            if query.safe {
                tags.extend(["-rating:questionable".into(), "-rating:explicit".into()]);
            }
            tags.extend(BLOCKED_SERVER.iter().map(|t| format!("-{t}")));
        }
        Engine::E621 => {
            if wants_animated {
                tags.push("animated".into());
            }
            if query.safe {
                tags.push("rating:s".into());
            }
            tags.extend(BLOCKED_SERVER.iter().map(|t| format!("-{t}")));
        }
        // Moebooru allows few tags; filtered here.
        Engine::Moebooru => {
            if wants_animated && tags.len() < 4 {
                tags.push("animated".into());
            }
        }
        Engine::Discord | Engine::Giphy => {}
    }
    tags.join(" ")
}

fn user_agent() -> String {
    format!("Chigocord/{} (+https://github.com/Emanuel250YT/chigocord)", env!("CARGO_PKG_VERSION"))
}

fn request(http: &reqwest::Client, query: &Query, key: Option<&ProviderKey>) -> Result<RequestBuilder, String> {
    let provider = &query.provider;
    let base = provider.base.trim_end_matches('/');
    let page = query.page;
    let key = key.filter(|k| !k.is_empty());
    let mut params: Vec<(&str, String)> = Vec::new();
    let path = match provider.engine {
        Engine::Discord => {
            params.extend([("provider", "klipy".to_owned()), ("locale", "en-US".to_owned()), ("media_format", "mp4".to_owned())]);
            if !query.text.is_empty() {
                params.push(("q", query.text.clone()));
            }
            match (query.text.is_empty(), query.trending) {
                (false, _) => "/gifs/search",
                (true, true) => "/gifs/trending-gifs",
                (true, false) => "/gifs/trending",
            }
        }
        Engine::Giphy => {
            params.extend([
                ("api_key", key.map(|k| k.key.trim().to_owned()).unwrap_or_default()),
                ("q", query.text.clone()),
                ("limit", "30".to_owned()),
                ("offset", (page * 30).to_string()),
                ("rating", if query.safe { "pg-13" } else { "r" }.to_owned()),
                ("bundle", "messaging_non_clips".to_owned()),
            ]);
            if query.text.is_empty() { "/v1/gifs/trending" } else { "/v1/gifs/search" }
        }
        engine => {
            let tags = board_tags(query);
            if engine == Engine::Gelbooru {
                params.extend([("page", "dapi".to_owned()), ("s", "post".to_owned()), ("q", "index".to_owned()), ("json", "1".to_owned()), ("pid", page.to_string())]);
            } else {
                params.push(("page", (page + 1).to_string()));
            }
            params.extend([("limit", LIMIT.to_string()), ("tags", tags)]);
            if let Some(key) = key {
                params.push(("api_key", key.key.trim().to_owned()));
                if !key.user.trim().is_empty() {
                    params.push((if engine == Engine::Gelbooru { "user_id" } else { "login" }, key.user.trim().to_owned()));
                }
            }
            match engine {
                Engine::Gelbooru => "/index.php",
                Engine::Moebooru => "/post.json",
                _ => "/posts.json",
            }
        }
    };
    let url = reqwest::Url::parse_with_params(&format!("{base}{path}"), &params).map_err(|_| t!("{name}'s address is not valid.", name = provider.name))?;
    if url.scheme() != "https" {
        return Err(format!("{}'s address has to start with https://.", provider.name));
    }
    let request = http.get(url);
    Ok(if provider.engine.by_tags() { request.header(reqwest::header::USER_AGENT, user_agent()) } else { request })
}

/// One search, or the next page of one.
pub async fn search(http: &reqwest::Client, query: &Query, key: Option<&ProviderKey>) -> Result<Page, String> {
    let provider = &query.provider;
    let name = &provider.name;
    if provider.needs_key && key.is_none_or(ProviderKey::is_empty) {
        return Err(needs_key(provider));
    }
    // Errors never carry the address: it may hold the API key.
    let mut attempt = 0;
    let (status, body) = loop {
        let response = request(http, query, key)?.send().await.map_err(|e| t!("Could not reach {name}: {error}", name = name, error = e.without_url()))?;
        let status = response.status();
        let body = response.text().await.map_err(|e| t!("Could not read {name}'s answer: {error}", name = name, error = e.without_url()))?;
        // Too many searches in a row: wait as long as the site asks (when that is short) and retry.
        match retry_after(status, &body) {
            Some(wait) if attempt < 2 => {
                attempt += 1;
                tokio::time::sleep(wait).await;
            }
            _ => break (status, body),
        }
    };
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Err(if provider.needs_key || key.is_some() { t!("{name} did not accept the API key. Check it in Settings, under GIF search.", name = name) } else { needs_key(provider) });
    }
    if !status.is_success() {
        return Err(match message(&body) {
            Some(message) => format!("{name}: {message}"),
            None => t!("{name} answered {status}.", name = name, status = status),
        });
    }
    let page = parse(provider, &body, query.safe)?;
    for gif in &page.gifs {
        crate::media::allow_searched(&gif.preview);
    }
    Ok(page)
}

/// How long a rate-limited site asks to wait, when it is at most a few seconds (Discord says it
/// in the body as `retry_after`, in seconds).
fn retry_after(status: reqwest::StatusCode, body: &str) -> Option<std::time::Duration> {
    if status != reqwest::StatusCode::TOO_MANY_REQUESTS {
        return None;
    }
    let seconds = serde_json::from_str::<Value>(body).ok().and_then(|v| v.get("retry_after").and_then(Value::as_f64)).unwrap_or(1.0);
    (0.0..=5.0).contains(&seconds).then(|| std::time::Duration::from_secs_f64(seconds + 0.1))
}

fn needs_key(provider: &Provider) -> String {
    if provider.engine.key_has_user() {
        t!("{name} needs your API key and user id. Add them in Settings, under GIF search.", name = provider.name)
    } else {
        t!("{name} needs your API key. Add it in Settings, under GIF search.", name = provider.name)
    }
}

/// The reason in an error answer, as boards and Giphy word them.
fn message(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let text = match &value {
        Value::String(text) => text.clone(),
        _ => ["message", "reason", "error"].iter().find_map(|key| value.get(*key).and_then(Value::as_str)).map(str::to_owned)?,
    };
    let text: String = text.chars().take(200).collect();
    (!text.trim().is_empty()).then_some(text)
}

fn parse(provider: &Provider, body: &str, safe: bool) -> Result<Page, String> {
    let body = body.trim();
    // Gelbooru-style boards answer nothing at all when nothing matches.
    if body.is_empty() {
        return Ok(Page::default());
    }
    let value: Value = serde_json::from_str(body).map_err(|_| t!("{name} answered something that is not a list of posts.", name = provider.name))?;
    if let Value::String(text) = &value {
        return Err(if text.to_ascii_lowercase().contains("authentication") { needs_key(provider) } else { format!("{}: {text}", provider.name) });
    }
    Ok(match provider.engine {
        Engine::Discord => klipy(&value),
        Engine::Giphy => giphy(&value),
        engine => {
            let posts = match &value {
                Value::Array(posts) => posts.as_slice(),
                // gelbooru.com wraps them as {"@attributes": …, "post": [...]}, old e621 as {"posts": [...]}.
                Value::Object(map) => map.get("post").or_else(|| map.get("posts")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default(),
                _ => &[],
            };
            let gifs = posts.iter().filter_map(|post| board_post(engine, post)).filter(|post| post.allowed(safe)).map(|post| post.gif).collect();
            Page { gifs, categories: Vec::new(), more: posts.len() >= LIMIT }
        }
    })
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn number(value: &Value, key: &str) -> f32 {
    match value.get(key) {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0) as f32,
        Some(Value::String(s)) => s.parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// Discord's answers: a list for searches, `{categories, gifs}` for the trending page.
fn klipy(value: &Value) -> Page {
    let (gifs, categories) = match value {
        Value::Array(gifs) => (gifs.as_slice(), &[][..]),
        _ => (
            value.get("gifs").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default(),
            value.get("categories").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default(),
        ),
    };
    let gifs = gifs
        .iter()
        .filter_map(|gif| {
            let preview = text(gif, "gif_src")?;
            Some(Gif {
                animated: true,
                link: text(gif, "url")?,
                width: number(gif, "width"),
                height: number(gif, "height"),
                video: false,
                title: text(gif, "title").unwrap_or_default(),
                preview,
            })
        })
        .collect();
    let categories = categories.iter().filter_map(|c| Some(Category { name: text(c, "name")?, preview: text(c, "src")? })).collect();
    Page { gifs, categories, more: false }
}

fn giphy(value: &Value) -> Page {
    let data = value.get("data").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let gifs = data
        .iter()
        .filter_map(|gif| {
            let image = gif.get("images")?.get("fixed_width")?;
            let preview = text(image, "webp").or_else(|| text(image, "url"))?;
            Some(Gif {
                animated: true,
                link: text(gif, "url")?,
                width: number(image, "width"),
                height: number(image, "height"),
                video: false,
                title: text(gif, "title").unwrap_or_default(),
                preview,
            })
        })
        .collect();
    let total = value.get("pagination").and_then(|p| p.get("total_count")).and_then(Value::as_u64).unwrap_or(0);
    let offset = value.get("pagination").and_then(|p| p.get("offset")).and_then(Value::as_u64).unwrap_or(0);
    Page { more: offset + (data.len() as u64) < total && !data.is_empty(), gifs, categories: Vec::new() }
}

/// A board's post, before the channel's rules are applied.
struct Post {
    gif: Gif,
    rating: String,
    tags: Vec<String>,
    engine: Engine,
}

impl Post {
    fn allowed(&self, safe: bool) -> bool {
        if self.tags.iter().any(|tag| blocked(tag)) {
            return false;
        }
        !safe || general(self.engine, &self.rating)
    }
}

/// Whether a board's rating means general audiences. Danbooru's `s` is "sensitive"; elsewhere it
/// is "safe".
fn general(engine: Engine, rating: &str) -> bool {
    match (engine, rating.to_ascii_lowercase().as_str()) {
        (Engine::Danbooru, "g" | "general") => true,
        (Engine::Danbooru, _) => false,
        (_, "s" | "safe" | "g" | "general") => true,
        _ => false,
    }
}

fn is_video(link: &str) -> bool {
    let path = link.split(['?', '#']).next().unwrap_or(link).to_ascii_lowercase();
    path.ends_with(".mp4") || path.ends_with(".webm")
}

fn https(url: Option<String>) -> Option<String> {
    let url = url?;
    let url = if url.starts_with("//") { format!("https:{url}") } else { url };
    url.starts_with("https://").then_some(url)
}

fn board_post(engine: Engine, post: &Value) -> Option<Post> {
    let (link, preview, width, height, rating, tags) = match engine {
        Engine::Danbooru => {
            // The 360-pixel still is sharper in the picker than the 180-pixel one.
            let variant = post
                .get("media_asset")
                .and_then(|m| m.get("variants"))
                .and_then(Value::as_array)
                .and_then(|variants| variants.iter().find(|v| v.get("type").and_then(Value::as_str) == Some("360x360")))
                .and_then(|v| text(v, "url"));
            (
                text(post, "file_url"),
                variant.or_else(|| text(post, "preview_file_url")),
                number(post, "image_width"),
                number(post, "image_height"),
                text(post, "rating").unwrap_or_default(),
                text(post, "tag_string").unwrap_or_default().split_whitespace().map(str::to_owned).collect::<Vec<_>>(),
            )
        }
        Engine::E621 => {
            // The current API: `files.original` and `files.preview`, tags as one list; the older
            // one: `file`, `preview` and tags by category.
            let (link, preview, width, height) = match post.get("files") {
                Some(files) => {
                    let original = files.get("original");
                    (
                        original.and_then(|o| text(o, "url")),
                        files.get("preview").and_then(|p| text(p, "webp").or_else(|| text(p, "jpg"))),
                        original.map(|o| number(o, "width")).unwrap_or(0.0),
                        original.map(|o| number(o, "height")).unwrap_or(0.0),
                    )
                }
                None => {
                    let file = post.get("file");
                    (
                        file.and_then(|f| text(f, "url")),
                        post.get("preview").and_then(|p| text(p, "url")),
                        file.map(|f| number(f, "width")).unwrap_or(0.0),
                        file.map(|f| number(f, "height")).unwrap_or(0.0),
                    )
                }
            };
            let tags = match post.get("tags") {
                Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Some(Value::Object(groups)) => groups.values().filter_map(Value::as_array).flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
                _ => Vec::new(),
            };
            (link, preview, width, height, text(post, "rating").unwrap_or_default(), tags)
        }
        // Gelbooru-style and Moebooru boards share these names.
        _ => (
            text(post, "file_url"),
            text(post, "preview_url"),
            number(post, "width"),
            number(post, "height"),
            text(post, "rating").unwrap_or_default(),
            text(post, "tags").unwrap_or_default().split_whitespace().map(str::to_owned).collect(),
        ),
    };
    let link = https(link)?;
    let preview = https(preview)?;
    let video = is_video(&link);
    Some(Post {
        gif: Gif { preview, animated: false, title: String::new(), video, width, height, link },
        rating,
        tags,
        engine,
    })
}

/// Discord's own sticker packs, without the Lottie ones (vector animations Chigocord can't draw).
pub async fn sticker_packs(http: &reqwest::Client) -> Result<Vec<StickerPack>, String> {
    #[derive(Deserialize)]
    struct Packs {
        #[serde(default)]
        sticker_packs: Vec<StickerPack>,
    }
    let url = format!("{}/sticker-packs", crate::discord::rest::API);
    let response = http.get(url).send().await.map_err(|e| t!("Could not load Discord's stickers: {error}", error = e.without_url()))?;
    if !response.status().is_success() {
        return Err(t!("Discord answered {status} for its stickers.", status = response.status()));
    }
    let packs: Packs = response.json().await.map_err(|e| t!("Could not read Discord's stickers: {error}", error = e.without_url()))?;
    Ok(packs
        .sticker_packs
        .into_iter()
        .map(|mut pack| {
            pack.stickers.retain(|s| s.format_type != LOTTIE);
            pack
        })
        .filter(|pack| !pack.stickers.is_empty())
        .collect())
}

const LOTTIE: u8 = 3;

/// Runs searches on the app's async runtime and hands the pages back to the UI thread.
pub struct Searcher {
    runtime: tokio::runtime::Handle,
    http: reqwest::Client,
    ctx: egui::Context,
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    packs_tx: Sender<Result<Vec<StickerPack>, String>>,
    packs_rx: Receiver<Result<Vec<StickerPack>, String>>,
}

/// A search's page, for the request number it was asked with.
pub struct Answer {
    pub request: u64,
    pub page: u32,
    pub result: Result<Page, String>,
}

impl Searcher {
    pub fn new(runtime: tokio::runtime::Handle, http: reqwest::Client, ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        let (packs_tx, packs_rx) = channel();
        Self { runtime, http, ctx, tx, rx, packs_tx, packs_rx }
    }

    pub fn fetch_packs(&self) {
        let (http, tx, ctx) = (self.http.clone(), self.packs_tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            let _ = tx.send(sticker_packs(&http).await);
            ctx.request_repaint();
        });
    }

    pub fn packs(&self) -> Option<Result<Vec<StickerPack>, String>> {
        self.packs_rx.try_iter().last()
    }

    pub fn start(&self, request: u64, query: Query, key: Option<ProviderKey>) {
        let (http, tx, ctx) = (self.http.clone(), self.tx.clone(), self.ctx.clone());
        self.runtime.spawn(async move {
            let result = search(&http, &query, key.as_ref()).await;
            let _ = tx.send(Answer { request, page: query.page, result });
            ctx.request_repaint();
        });
    }

    pub fn answers(&self) -> Vec<Answer> {
        self.rx.try_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::gifs::*;

    fn provider(name: &str) -> Provider {
        builtin().into_iter().find(|p| p.name == name).unwrap()
    }

    #[test]
    fn klipy_search_and_trending_pages() {
        let search = r#"[{"id":"a","title":"Cat","url":"https://klipy.com/gifs/a","src":"https://static.klipy.com/a.mp4","gif_src":"https://static.klipy.com/a.webp","width":220,"height":230,"preview":"x"}]"#;
        let page = parse(&provider("KLIPY"), search, true).unwrap();
        assert_eq!(page.gifs.len(), 1);
        assert_eq!(page.gifs[0].link, "https://klipy.com/gifs/a");
        assert_eq!(page.gifs[0].preview, "https://static.klipy.com/a.webp");
        assert!(page.gifs[0].animated);
        let trending = r#"{"categories":[{"name":"hello","src":"https://images-ext-1.discordapp.net/x.gif"}],"gifs":[]}"#;
        let page = parse(&provider("KLIPY"), trending, true).unwrap();
        assert_eq!(page.categories, vec![Category { name: "hello".into(), preview: "https://images-ext-1.discordapp.net/x.gif".into() }]);
    }

    #[test]
    fn boards_drop_blocked_tags_and_adult_ratings_in_safe_channels() {
        let posts = r#"[
            {"file_url":"https://img.example/1.gif","preview_url":"https://img.example/t1.jpg","width":"400","height":"300","rating":"safe","tags":"cat animated"},
            {"file_url":"https://img.example/2.webm","preview_url":"https://img.example/t2.jpg","width":400,"height":300,"rating":"explicit","tags":"cat animated"},
            {"file_url":"https://img.example/3.gif","preview_url":"https://img.example/t3.jpg","width":400,"height":300,"rating":"safe","tags":"loli animated"},
            {"file_url":"https://img.example/4.gif","preview_url":"https://img.example/t4.jpg","width":400,"height":300,"rating":"safe","tags":"young_link animated"},
            {"file_url":"http://img.example/5.gif","preview_url":"https://img.example/t5.jpg","rating":"safe","tags":"cat"}
        ]"#;
        let safe = parse(&provider("Safebooru"), posts, true).unwrap();
        assert_eq!(safe.gifs.iter().map(|g| g.link.as_str()).collect::<Vec<_>>(), ["https://img.example/1.gif"]);
        assert_eq!(safe.gifs[0].width, 400.0);
        let adult = parse(&provider("Rule34.xxx"), posts, false).unwrap();
        assert_eq!(adult.gifs.len(), 2);
        assert!(adult.gifs[1].video);
        assert!(!adult.more);
    }

    #[test]
    fn danbooru_sensitive_is_not_general() {
        let posts = r#"[{"file_url":"https://cdn.donmai.us/original/a.mp4","preview_file_url":"https://cdn.donmai.us/180x180/a.jpg","image_width":10,"image_height":10,"rating":"s","tag_string":"cat"},
                       {"file_url":"https://cdn.donmai.us/original/b.gif","preview_file_url":"https://cdn.donmai.us/180x180/b.jpg","image_width":10,"image_height":10,"rating":"g","tag_string":"cat",
                        "media_asset":{"variants":[{"type":"360x360","url":"https://cdn.donmai.us/360x360/b.jpg"}]}}]"#;
        let page = parse(&provider("Danbooru"), posts, true).unwrap();
        assert_eq!(page.gifs.len(), 1);
        assert_eq!(page.gifs[0].preview, "https://cdn.donmai.us/360x360/b.jpg");
    }

    #[test]
    fn e621_current_and_old_layouts() {
        let current = r#"[{"files":{"original":{"url":"https://static1.e926.net/a.gif","width":100,"height":50},"preview":{"webp":"https://static1.e926.net/p.webp"}},"rating":"s","tags":["cat","animated"]}]"#;
        let page = parse(&provider("e926"), current, true).unwrap();
        assert_eq!(page.gifs[0].preview, "https://static1.e926.net/p.webp");
        let old = r#"{"posts":[{"file":{"url":"https://static1.e926.net/b.webm","width":100,"height":50},"preview":{"url":"https://static1.e926.net/q.jpg"},"rating":"s","tags":{"general":["cub"]}}]}"#;
        assert!(parse(&provider("e926"), old, false).unwrap().gifs.is_empty());
    }

    #[test]
    fn errors_and_empty_answers() {
        let rule34 = provider("Rule34.xxx");
        assert!(parse(&rule34, "\"Missing authentication. Go to api.rule34.xxx for more information\"", false).unwrap_err().contains("API key"));
        assert!(parse(&rule34, "", false).unwrap().gifs.is_empty());
        assert_eq!(message(r#"{"success":false,"message":"You cannot search for more than 2 tags at a time."}"#).as_deref(), Some("You cannot search for more than 2 tags at a time."));
    }

    #[test]
    fn board_queries_keep_within_tag_limits() {
        let query = |name: &str, text: &str, safe: bool| Query { provider: provider(name), text: text.into(), trending: false, safe, page: 0 };
        assert_eq!(board_tags(&query("Danbooru", "cat", true)), "cat animated");
        assert_eq!(board_tags(&query("Danbooru", "cat dog", true)), "cat dog");
        let gelbooru = board_tags(&query("Safebooru", "cat", true));
        assert!(gelbooru.starts_with("cat animated -rating:questionable -rating:explicit -loli"));
        assert_eq!(board_tags(&query("e926", "animated_png", false)).split(' ').next(), Some("animated_png"));
        assert!(!board_tags(&query("e926", "animated_png", false)).contains(" animated "));
    }

    #[test]
    fn blocked_tags_match_whole_words() {
        assert!(blocked("loli"));
        assert!(blocked("young_link"));
        assert!(blocked("Shotacon"));
        assert!(!blocked("cubism"));
        assert!(!blocked("kidney"));
        assert!(!blocked("catboy"));
    }

    #[test]
    fn keys_never_print() {
        let key = ProviderKey { key: "secret".into(), user: "1".into() };
        assert_eq!(format!("{key:?}"), "ProviderKey(..)");
    }
}
