//! Discord's local RPC, as far as showing activities goes: games, editors and music players look
//! for the named pipe Discord's app opens (`\\.\pipe\discord-ipc-0` to `-9`) and tell it what to
//! show ("In Lobby", a map, a song). Every message is an 8-byte header (what it is and its
//! length, little-endian) and JSON.
//!
//! Only activities are taken: anything else a program asks for (logging in, joining, reading
//! channels) gets an error. Discord's app also listens on a local web socket, which any web page
//! open in a browser can reach; that one is left out.

use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinSet;
use tokio::time::Instant;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;

use crate::activity::Doing;
use crate::activity::apps::{Application, Lookup, Missing};

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;

/// The longest message taken, as Discord's.
const LONGEST: usize = 64 * 1024;
/// Programs connected at once.
const MOST_PROGRAMS: usize = 32;
/// Programs may say something new many times a second; Discord is told this often at most.
const PACE: Duration = Duration::from_secs(4);
/// How long looking up an activity's name and pictures may take before it shows without them.
const PATIENCE: Duration = Duration::from_secs(8);
/// How long to wait before looking an application up again after no answer.
const AGAIN: Duration = Duration::from_secs(15);

/// What a connected program says it is doing.
#[derive(Debug, PartialEq)]
pub struct Said {
    /// Which connection says it.
    pub connection: u64,
    /// The program at the other end of the pipe, as Windows says.
    pub connected: Option<u32>,
    /// The program it says it speaks for.
    pub process: Option<u32>,
    /// `None`: nothing, or it left.
    pub doing: Option<Doing>,
}

/// Opens the first pipe free and answers the programs that connect, until dropped.
pub async fn listen(user: Value, apps: Arc<dyn Lookup>, said: UnboundedSender<Said>) {
    let user = Arc::new(user);
    let mut programs = JoinSet::new();
    let count = AtomicU64::new(0);
    loop {
        let Some((name, mut waiting)) = open() else {
            // Ten other apps hold them all: one may close.
            tokio::time::sleep(Duration::from_secs(60)).await;
            continue;
        };
        crate::cache::debug_log(&format!("rpc: listening on {name}"));
        loop {
            if let Err(error) = waiting.connect().await {
                crate::cache::debug_log(&format!("rpc: {error}"));
                break;
            }
            // The next program finds the pipe open while this one is served.
            let next = match ServerOptions::new().create(&name) {
                Ok(next) => next,
                Err(error) => {
                    crate::cache::debug_log(&format!("rpc: {error}"));
                    break;
                }
            };
            let program = std::mem::replace(&mut waiting, next);
            while programs.try_join_next().is_some() {}
            if programs.len() < MOST_PROGRAMS {
                let connection = count.fetch_add(1, Ordering::Relaxed);
                let connected = client(&program);
                programs.spawn(serve(program, (connection, connected), user.clone(), apps.clone(), said.clone()));
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

fn open() -> Option<(String, NamedPipeServer)> {
    (0..10).find_map(|number| {
        let name = format!(r"\\.\pipe\discord-ipc-{number}");
        // Refused when another app (Discord's own, say) has it.
        let pipe = ServerOptions::new().first_pipe_instance(true).create(&name).ok()?;
        Some((name, pipe))
    })
}

/// The program connected to `pipe`.
fn client(pipe: &NamedPipeServer) -> Option<u32> {
    let mut process = 0;
    // SAFETY: the pipe is open for the whole call and the id is a local.
    unsafe { GetNamedPipeClientProcessId(HANDLE(pipe.as_raw_handle()), &mut process) }.ok()?;
    Some(process)
}

/// Reads whole messages; giving up half way loses nothing, so it can wait next to other things.
struct Messages<S> {
    stream: S,
    read: Vec<u8>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Messages<S> {
    /// The next message, or `None` once the program left or stopped making sense.
    async fn next(&mut self) -> Option<(u32, Value)> {
        loop {
            if let Some(header) = self.read.first_chunk::<8>() {
                let [a, b, c, d, e, f, g, h] = *header;
                let (op, length) = (u32::from_le_bytes([a, b, c, d]), u32::from_le_bytes([e, f, g, h]) as usize);
                if op > PONG || length > LONGEST {
                    return None;
                }
                if self.read.len() >= 8 + length {
                    let body = serde_json::from_slice(&self.read[8..8 + length]).ok();
                    self.read.drain(..8 + length);
                    return body.map(|body| (op, body));
                }
            }
            if self.stream.read_buf(&mut self.read).await.ok()? == 0 {
                return None;
            }
        }
    }

    async fn send(&mut self, op: u32, body: &Value) -> Option<()> {
        let body = body.to_string();
        let mut message = Vec::with_capacity(8 + body.len());
        message.extend_from_slice(&op.to_le_bytes());
        message.extend_from_slice(&(body.len() as u32).to_le_bytes());
        message.extend_from_slice(body.as_bytes());
        self.stream.write_all(&message).await.ok()?;
        self.stream.flush().await.ok()
    }
}

/// Tells that a program stopped doing what it said when its connection ends, however it ends.
struct Leaving {
    connection: u64,
    connected: Option<u32>,
    said: UnboundedSender<Said>,
}

impl Drop for Leaving {
    fn drop(&mut self) {
        let _ = self.said.send(Said { connection: self.connection, connected: self.connected, process: None, doing: None });
    }
}

/// `connection` and `connected` as in `Said`.
async fn serve(
    stream: impl AsyncRead + AsyncWrite + Unpin,
    (connection, connected): (u64, Option<u32>),
    user: Arc<Value>,
    apps: Arc<dyn Lookup>,
    said: UnboundedSender<Said>,
) {
    let mut messages = Messages { stream, read: Vec::new() };
    let Ok(Some((HANDSHAKE, hello))) = tokio::time::timeout(Duration::from_secs(10), messages.next()).await else { return };
    let client = hello["client_id"].as_str().map(str::to_owned).or_else(|| hello["client_id"].as_u64().map(|id| id.to_string()));
    let version = hello["v"].as_u64().or_else(|| hello["v"].as_str().and_then(|v| v.parse().ok()));
    if version != Some(1) {
        messages.send(CLOSE, &json!({ "code": 4004, "message": "Invalid Version" })).await;
        return;
    }
    let client = client.and_then(|id| id.parse::<u64>().ok()).filter(|id| *id != 0).map(crate::discord::model::Id);
    let known = match client {
        Some(id) => tokio::time::timeout(PATIENCE, apps.application(id)).await.unwrap_or(Err(Missing::Unreachable)),
        None => Err(Missing::Unknown),
    };
    let (Some(client), false) = (client, matches!(known, Err(Missing::Unknown))) else {
        messages.send(CLOSE, &json!({ "code": 4000, "message": "Invalid Client ID" })).await;
        return;
    };
    let ready = json!({
        "cmd": "DISPATCH",
        "data": {
            "v": 1,
            "config": { "cdn_host": "cdn.discordapp.com", "api_endpoint": "//discord.com/api", "environment": "production" },
            "user": *user,
        },
        "evt": "READY",
        "nonce": null,
    });
    if messages.send(FRAME, &ready).await.is_none() {
        return;
    }

    let leaving = Leaving { connection, connected, said };
    // The last activity asked for, until its turn comes.
    let mut wanted: Option<(Option<u32>, Value)> = None;
    let mut turn = Instant::now();
    loop {
        tokio::select! {
            message = messages.next() => match message {
                Some((FRAME, message)) => {
                    let (answer, change) = answer(&message, client.0);
                    if messages.send(FRAME, &answer).await.is_none() {
                        return;
                    }
                    match change {
                        Some((process, Some(activity))) => wanted = Some((process, activity)),
                        Some((process, None)) => {
                            wanted = None;
                            let _ = leaving.said.send(Said { connection, connected, process, doing: None });
                        }
                        None => {}
                    }
                }
                Some((PING, body)) => {
                    if messages.send(PONG, &body).await.is_none() {
                        return;
                    }
                }
                Some((PONG, _)) => {}
                _ => return,
            },
            _ = tokio::time::sleep_until(turn), if wanted.is_some() => {
                let Some((process, activity)) = wanted.take() else { continue };
                turn = Instant::now() + PACE;
                let app = match tokio::time::timeout(PATIENCE, apps.application(client)).await {
                    Ok(Ok(app)) => app,
                    Ok(Err(Missing::Unknown)) => continue,
                    // Programs often say something once: it waits here for the next try. Nothing
                    // newer came meanwhile, as messages are read by this same loop.
                    Ok(Err(Missing::Unreachable)) | Err(_) => {
                        wanted = Some((process, activity));
                        turn = Instant::now() + AGAIN;
                        continue;
                    }
                };
                let doing = resolve(&activity, &app, &*apps).await;
                let _ = leaving.said.send(Said { connection, connected, process, doing: Some(doing) });
            }
        }
    }
}

/// An activity asked for: the program it is of, and what to show (`None` clears it).
type Change = (Option<u32>, Option<Value>);

/// The answer to a program's message, and the activity it asks for, if it does.
fn answer(message: &Value, client: u64) -> (Value, Option<Change>) {
    let command = message["cmd"].as_str().unwrap_or_default();
    let nonce = &message["nonce"];
    let answer = |data: Value| json!({ "cmd": command, "data": data, "evt": null, "nonce": nonce });
    match command {
        "SET_ACTIVITY" => {
            let process = message["args"]["pid"].as_u64().and_then(|process| u32::try_from(process).ok());
            let activity = message["args"].get("activity").filter(|activity| activity.is_object()).cloned();
            let mut shown = activity.clone().unwrap_or(Value::Null);
            if let Some(shown) = shown.as_object_mut() {
                shown.insert("application_id".into(), client.to_string().into());
                shown.entry("name").or_insert_with(|| "".into());
                shown.entry("type").or_insert_with(|| 0.into());
            }
            (answer(shown), Some((process, activity)))
        }
        // Nothing is ever told to them (no one can ask to join), but games stop working with
        // Discord altogether when subscribing fails.
        "SUBSCRIBE" | "UNSUBSCRIBE" => (answer(json!({ "evt": message["evt"] })), None),
        _ => (json!({ "cmd": command, "data": { "code": 4002, "message": "Invalid Command" }, "evt": "ERROR", "nonce": nonce }), None),
    }
}

/// The activity as Discord takes it, with its pictures found.
async fn resolve(activity: &Value, app: &Application, apps: &dyn Lookup) -> Doing {
    let mut activity = shape(activity, app);
    let mut pictures = Map::new();
    if let Some(Value::Object(assets)) = activity.get("assets") {
        for (key, value) in assets {
            let Some(text) = value.as_str() else { continue };
            if key.ends_with("_image") {
                let found = tokio::time::timeout(PATIENCE, apps.picture(app.id, text)).await.ok().flatten();
                pictures.extend(found.map(|found| (key.clone(), found.into())));
            } else {
                pictures.insert(key.clone(), text.into());
            }
        }
    }
    // A picture's text without its picture says nothing.
    for side in ["large", "small"] {
        if !pictures.contains_key(&format!("{side}_image")) {
            pictures.remove(&format!("{side}_text"));
        }
    }
    activity.remove("assets");
    if !pictures.is_empty() {
        activity.insert("assets".into(), pictures.into());
    }
    let name = activity["name"].as_str().unwrap_or(&app.name).to_owned();
    Doing { id: app.id, name, also: Vec::new(), unsure: false, icon: app.icon.clone(), json: activity.into() }
}

/// Only what Discord shows of an activity, within its limits: one field out of place and Discord
/// drops the whole status.
fn shape(given: &Value, app: &Application) -> Map<String, Value> {
    let kind = given["type"].as_u64().filter(|kind| matches!(kind, 0 | 2 | 3 | 5)).unwrap_or(0);
    let mut activity = Map::new();
    activity.insert("name".into(), text(&given["name"], 128).unwrap_or_else(|| app.name.clone()).into());
    activity.insert("type".into(), kind.into());
    activity.insert("application_id".into(), app.id.to_string().into());
    for field in ["state", "details"] {
        activity.extend(text(&given[field], 128).map(|text| (field.to_owned(), text.into())));
    }
    activity.extend(given["status_display_type"].as_u64().filter(|line| *line <= 2).map(|line| ("status_display_type".to_owned(), line.into())));
    if given["instance"].as_bool() == Some(true) {
        activity.insert("flags".into(), 1.into());
    }
    let times: Map<String, Value> =
        ["start", "end"].into_iter().filter_map(|side| Some((side.to_owned(), milliseconds(&given["timestamps"][side])?.into()))).collect();
    if !times.is_empty() {
        activity.insert("timestamps".into(), times.into());
    }
    let assets: Map<String, Value> = [("large_image", 512), ("large_text", 128), ("small_image", 512), ("small_text", 128)]
        .into_iter()
        .filter_map(|(field, most)| Some((field.to_owned(), text(&given["assets"][field], most)?.into())))
        .collect();
    if !assets.is_empty() {
        activity.insert("assets".into(), assets.into());
    }
    // How full a party is; its secrets, which let others join, are never passed on.
    if let Some([now, most]) = given["party"]["size"].as_array().map(Vec::as_slice)
        && let (Some(now), Some(most)) = (now.as_u64(), most.as_u64())
        && now > 0
        && most >= now
    {
        let mut party = Map::new();
        party.insert("size".into(), json!([now, most]));
        party.extend(text(&given["party"]["id"], 128).map(|id| ("id".to_owned(), id.into())));
        activity.insert("party".into(), party.into());
    }
    let buttons: Vec<(String, &str)> = given["buttons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|button| {
            let url = button["url"].as_str().filter(|url| url.len() <= 512 && (url.starts_with("https://") || url.starts_with("http://")))?;
            Some((text(&button["label"], 32)?, url))
        })
        .take(2)
        .collect();
    if !buttons.is_empty() {
        let (labels, urls): (Vec<_>, Vec<_>) = buttons.into_iter().unzip();
        activity.insert("buttons".into(), labels.into());
        activity.insert("metadata".into(), json!({ "button_urls": urls }));
    }
    activity
}

/// Text cut to `most` characters, or `None` when there is none.
fn text(value: &Value, most: usize) -> Option<String> {
    let text: String = value.as_str()?.trim().chars().take(most).collect();
    (!text.is_empty()).then_some(text)
}

/// A time in milliseconds; many programs send seconds.
fn milliseconds(time: &Value) -> Option<i64> {
    let time = time.as_i64().or_else(|| time.as_f64().map(|time| time as i64)).filter(|time| *time > 0)?;
    Some(if time < 100_000_000_000 { time * 1000 } else { time })
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use tokio::sync::mpsc::unbounded_channel;

    use crate::activity::rpc::*;
    use crate::discord::model::Id;

    struct Apps;

    #[async_trait]
    impl Lookup for Apps {
        async fn application(&self, id: Id) -> Result<Arc<Application>, Missing> {
            match id.0 {
                7 => Ok(Arc::new(Application { id, name: "Test Game".into(), icon: Some("abc".into()) })),
                _ => Err(Missing::Unknown),
            }
        }

        async fn picture(&self, _: Id, name: &str) -> Option<String> {
            (name == "map").then(|| "99".to_owned())
        }
    }

    /// Discord out of reach for the first tries, then as `Apps`.
    struct Late(std::sync::atomic::AtomicU32);

    #[async_trait]
    impl Lookup for Late {
        async fn application(&self, id: Id) -> Result<Arc<Application>, Missing> {
            match self.0.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(1)) {
                Ok(_) => Err(Missing::Unreachable),
                Err(_) => Apps.application(id).await,
            }
        }

        async fn picture(&self, id: Id, name: &str) -> Option<String> {
            Apps.picture(id, name).await
        }
    }

    /// A program connected to a server of its own.
    fn connect() -> (Messages<tokio::io::DuplexStream>, tokio::sync::mpsc::UnboundedReceiver<Said>) {
        connect_with(Arc::new(Apps))
    }

    fn connect_with(apps: Arc<dyn Lookup>) -> (Messages<tokio::io::DuplexStream>, tokio::sync::mpsc::UnboundedReceiver<Said>) {
        let (ours, theirs) = tokio::io::duplex(256 * 1024);
        let (said, heard) = unbounded_channel();
        tokio::spawn(serve(theirs, (1, Some(30)), Arc::new(json!({ "id": "5", "username": "ana" })), apps, said));
        (Messages { stream: ours, read: Vec::new() }, heard)
    }

    fn set(activity: Value) -> Value {
        json!({ "cmd": "SET_ACTIVITY", "args": { "pid": 40, "activity": activity }, "nonce": "n" })
    }

    #[tokio::test(start_paused = true)]
    async fn a_game_shows_what_it_says_until_it_leaves() {
        let (mut program, mut heard) = connect();
        program.send(HANDSHAKE, &json!({ "v": 1, "client_id": "7" })).await.unwrap();
        let (op, ready) = program.next().await.unwrap();
        assert_eq!((op, &ready["evt"], &ready["data"]["user"]["username"]), (FRAME, &json!("READY"), &json!("ana")));

        program.send(FRAME, &set(json!({ "state": "In Lobby", "assets": { "large_image": "map", "large_text": "Rift", "small_image": "nope", "small_text": "x" } }))).await;
        let (_, answer) = program.next().await.unwrap();
        assert_eq!((&answer["cmd"], &answer["nonce"], &answer["evt"]), (&json!("SET_ACTIVITY"), &json!("n"), &Value::Null));
        let first = heard.recv().await.unwrap();
        assert_eq!((first.connection, first.connected, first.process), (1, Some(30), Some(40)));
        let doing = first.doing.unwrap();
        assert_eq!((doing.name.as_str(), doing.id), ("Test Game", Id(7)));
        assert_eq!(doing.json["state"], "In Lobby");
        assert_eq!(doing.json["assets"], json!({ "large_image": "99", "large_text": "Rift" }));

        // Many changes at once: only the last one is told, after a while.
        let before = Instant::now();
        for round in 1..=5 {
            program.send(FRAME, &set(json!({ "state": format!("Round {round}") }))).await;
            program.next().await.unwrap();
        }
        assert_eq!(heard.recv().await.unwrap().doing.unwrap().json["state"], "Round 5");
        assert!(before.elapsed() >= PACE - Duration::from_millis(100));

        // Clearing is told at once, and so is leaving.
        program.send(FRAME, &set(Value::Null)).await;
        assert_eq!(heard.recv().await.unwrap().doing, None);
        drop(program);
        assert_eq!(heard.recv().await.unwrap(), Said { connection: 1, connected: Some(30), process: None, doing: None });
        assert!(heard.recv().await.is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_unknown_application_is_turned_away() {
        for client in [json!("8"), json!("x"), json!(null)] {
            let (mut program, mut heard) = connect();
            program.send(HANDSHAKE, &json!({ "v": 1, "client_id": client })).await.unwrap();
            assert_eq!(program.next().await.unwrap(), (CLOSE, json!({ "code": 4000, "message": "Invalid Client ID" })));
            assert!(program.next().await.is_none() && heard.recv().await.is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn nonsense_ends_the_connection() {
        let (mut program, mut heard) = connect();
        program.stream.write_all(&[1, 0, 0, 0, 0xff, 0xff, 0xff, 0x7f]).await.unwrap();
        assert!(program.next().await.is_none() && heard.recv().await.is_none());
    }

    #[test]
    fn only_activities_are_taken() {
        let (refused, change) = answer(&json!({ "cmd": "AUTHORIZE", "nonce": "1", "args": {} }), 7);
        assert_eq!((&refused["evt"], &refused["nonce"]), (&json!("ERROR"), &json!("1")));
        assert!(change.is_none());
        let (taken, change) = answer(&json!({ "cmd": "SUBSCRIBE", "evt": "ACTIVITY_JOIN", "nonce": "2" }), 7);
        assert_eq!((&taken["evt"], &taken["data"]["evt"]), (&Value::Null, &json!("ACTIVITY_JOIN")));
        assert!(change.is_none());
    }

    #[test]
    fn activities_keep_to_discords_limits() {
        let app = Application { id: Id(7), name: "Test Game".into(), icon: None };
        let shaped = shape(
            &json!({
                "type": 1, "state": "  ", "details": "x".repeat(300), "instance": true,
                "timestamps": { "start": 1_700_000_000, "end": 1_700_000_100_000i64 },
                "party": { "id": "p", "size": [2, 5] },
                "secrets": { "join": "secret" },
                "buttons": [{ "label": "Site", "url": "https://a.b" }, { "label": "Bad", "url": "file:///c:/x" }],
                "anything": { "else": 1 },
            }),
            &app,
        );
        assert_eq!(shaped["type"], 0, "programs can't claim to be streaming");
        assert_eq!(shaped["details"].as_str().unwrap().len(), 128);
        assert_eq!(shaped["timestamps"], json!({ "start": 1_700_000_000_000i64, "end": 1_700_000_100_000i64 }));
        assert_eq!((&shaped["buttons"], &shaped["metadata"]), (&json!(["Site"]), &json!({ "button_urls": ["https://a.b"] })));
        assert_eq!(shaped["party"], json!({ "size": [2, 5], "id": "p" }));
        assert!(!shaped.contains_key("state") && !shaped.contains_key("secrets") && !shaped.contains_key("anything"));
    }

    #[tokio::test(start_paused = true)]
    async fn what_a_program_said_once_waits_for_discord() {
        // The greeting and two tries find no one.
        let (mut program, mut heard) = connect_with(Arc::new(Late(3.into())));
        program.send(HANDSHAKE, &json!({ "v": 1, "client_id": "7" })).await.unwrap();
        assert_eq!(program.next().await.unwrap().1["evt"], "READY");
        let before = Instant::now();
        program.send(FRAME, &set(json!({ "state": "In Lobby" }))).await;
        assert_eq!(heard.recv().await.unwrap().doing.unwrap().json["state"], "In Lobby");
        assert!(before.elapsed() >= AGAIN * 2);
    }

    #[tokio::test]
    async fn a_program_finds_the_pipe() {
        let (name, server) = open().expect("a pipe free");
        let (said, mut heard) = unbounded_channel();
        tokio::spawn(async move {
            server.connect().await.unwrap();
            let connected = client(&server);
            serve(server, (1, connected), Arc::new(json!({ "id": "5" })), Arc::new(Apps), said).await;
        });
        let stream = tokio::net::windows::named_pipe::ClientOptions::new().open(&name).unwrap();
        let mut program = Messages { stream, read: Vec::new() };
        program.send(HANDSHAKE, &json!({ "v": 1, "client_id": "7" })).await.unwrap();
        assert_eq!(program.next().await.unwrap().1["evt"], "READY");
        // Windows says who it was: this same program.
        drop(program);
        assert_eq!(heard.recv().await.unwrap().connected, Some(std::process::id()));
    }
}
