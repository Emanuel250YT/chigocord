//! What the account is doing on this PC, for others to see ("Playing …"), as Discord's own app
//! finds it: games are recognized by their program (`games`, `processes`), and programs that
//! speak Discord's local RPC say it themselves (`rpc`). It runs only while the account shares its
//! activity, Discord's own "Display current activity as a status message"; turned off, no
//! program is looked at and no pipe is open.

pub mod apps;
pub mod games;
mod processes;
mod rpc;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::mpsc::unbounded_channel;
use tokio::task::{JoinHandle, JoinSet};

use crate::activity::games::{Game, Program};
use crate::activity::rpc::Said;
use crate::app::{App, Connection};
use crate::discord::model::{Activity, Id, User};
use crate::discord::rest::Rest;
use crate::session::Command;

/// How often the programs running are looked at.
const LOOK: Duration = Duration::from_secs(5);
/// Discord takes five statuses every 20 seconds and drops the rest.
const PACE: Duration = Duration::from_secs(5);

/// Something the account is doing.
#[derive(Clone, Debug, PartialEq)]
pub struct Doing {
    /// The game's or program's application.
    pub id: Id,
    pub name: String,
    /// The same game's other applications: one that speaks for itself often does it as another
    /// than the one its program is found by.
    pub also: Vec<Id>,
    pub icon: Option<String>,
    /// The activity as the gateway takes it.
    pub json: Value,
}

/// What the person keeps to themselves: applications, with the name each was hidden under.
type Hidden = BTreeMap<u64, String>;

impl Doing {
    /// As it shows on a profile.
    pub fn activity(&self) -> Activity {
        let mut activity: Activity = serde_json::from_value(self.json.clone()).unwrap_or_default();
        activity.icon = self.icon.clone();
        activity
    }

    fn ids(&self) -> impl Iterator<Item = u64> {
        std::iter::once(self.id.0).chain(self.also.iter().map(|id| id.0))
    }

    /// The entries of `hidden` about this, by application or by name, with what was hidden along
    /// with them. Any at all hides it: a game must not come back under its other application.
    pub fn entries(&self, hidden: &Hidden) -> Vec<u64> {
        let names: Vec<&String> =
            hidden.iter().filter(|(id, name)| self.ids().any(|own| own == **id) || same_name(name, &self.name)).map(|(_, name)| name).collect();
        hidden.iter().filter(|(_, name)| names.iter().any(|other| same_name(other, name))).map(|(id, _)| *id).collect()
    }

    /// Hides every application of it, under one name.
    pub fn hide(&self, hidden: &mut Hidden) {
        let name = self.entries(hidden).first().and_then(|id| hidden.get(id)).unwrap_or(&self.name).clone();
        hidden.extend(self.ids().map(|id| (id, name.clone())));
    }

    pub fn unhide(&self, hidden: &mut Hidden) {
        let entries = self.entries(hidden);
        hidden.retain(|id, _| !entries.contains(id));
    }
}

// ---- Finding out (on the network side) -------------------------------------------------------

/// Looks for what the account is doing until dropped.
pub struct Tracker(JoinHandle<()>);

impl Drop for Tracker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Tracker {
    /// `report` gets everything being done, each time it changes, the most relevant first.
    pub fn start(rest: Rest, user: &User, report: impl Fn(Vec<Doing>) + Send + 'static) -> Tracker {
        let user = rpc_user(user);
        Tracker(tokio::spawn(track(rest, user, report)))
    }
}

/// Who is logged in, as Discord tells the programs that connect: what anyone sees on a profile.
fn rpc_user(user: &User) -> Value {
    json!({
        "id": user.id.to_string(),
        "username": user.username,
        "discriminator": "0",
        "global_name": user.global_name,
        "avatar": user.avatar,
        "avatar_decoration_data": null,
        "bot": false,
        "flags": 0,
        "premium_type": 0,
    })
}

async fn track(rest: Rest, user: Value, report: impl Fn(Vec<Doing>) + Send) {
    // Everything started here ends with this task.
    let mut parts = JoinSet::new();
    let (said_tx, mut said) = unbounded_channel();
    parts.spawn(rpc::listen(user, Arc::new(apps::Apps::new(rest.clone())), said_tx));
    parts.spawn(async move {
        loop {
            let stale = tokio::task::spawn_blocking(games::stale).await.unwrap_or(false);
            let wait = match stale {
                true => match games::download(rest.http()).await {
                    Ok(()) => 24 * 3600,
                    Err(error) => {
                        crate::cache::debug_log(&format!("games: {error:#}"));
                        15 * 60
                    }
                },
                false => 24 * 3600,
            };
            tokio::time::sleep(Duration::from_secs(wait)).await;
        }
    });

    let mut programs: BTreeMap<u64, Said> = BTreeMap::new();
    let mut scanner = Scanner::default();
    let mut playing: Vec<Playing> = Vec::new();
    let mut told: Vec<Doing> = Vec::new();
    let mut look = tokio::time::interval(LOOK);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let looking = tokio::select! {
            Some(change) = said.recv() => match change.doing {
                // Which game a program is has to be known before anything of it is told: it may
                // be hidden under the application it is found by.
                Some(_) => programs.insert(change.connection, change).is_none(),
                None => {
                    programs.remove(&change.connection);
                    false
                }
            },
            _ = look.tick() => true,
        };
        if looking {
            // The scanner goes to the blocking thread and comes back.
            let mut looking = std::mem::take(&mut scanner);
            let looked = tokio::task::spawn_blocking(move || {
                let playing = looking.look();
                (looking, playing)
            });
            if let Ok((back, found)) = looked.await {
                (scanner, playing) = (back, found);
            }
        }
        let now = merge(&programs, &playing);
        if now != told {
            told = now.clone();
            report(now);
        }
    }
}

/// A game running.
#[derive(Clone, Debug)]
struct Playing {
    process: u32,
    game: Game,
    started: Option<i64>,
}

/// Everything being done: what programs say, then the games no program speaks for. A game often
/// has two applications (the one it speaks as and the one Discord finds it by), so names count.
fn merge(programs: &BTreeMap<u64, Said>, playing: &[Playing]) -> Vec<Doing> {
    let mut all: Vec<Doing> = Vec::new();
    // The last to connect first; one activity per application.
    for doing in programs.values().rev().filter_map(|said| said.doing.as_ref()) {
        if !all.iter().any(|other| other.id == doing.id) {
            all.push(doing.clone());
        }
    }
    for Playing { process, game, started } in playing {
        let mut spoken_for = false;
        for other in &mut all {
            let speaks = programs.values().any(|said| said.process == Some(*process) && said.doing.as_ref().is_some_and(|doing| doing.id == other.id));
            if speaks || other.id == game.id || same_name(&other.name, &game.name) {
                spoken_for = true;
                if other.id != game.id && !other.also.contains(&game.id) {
                    other.also.push(game.id);
                }
            }
        }
        if spoken_for {
            continue;
        }
        let mut json = json!({ "name": game.name, "type": 0, "application_id": game.id.to_string() });
        if let Some(started) = started {
            json["timestamps"] = json!({ "start": started });
        }
        all.push(Doing { id: game.id, name: game.name.clone(), also: Vec::new(), icon: game.icon.clone(), json });
    }
    all
}

fn same_name(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Remembers the programs already looked at, so each look costs only what is new.
#[derive(Default)]
struct Scanner {
    /// By process id and file name (Windows gives ids again).
    known: HashMap<(u32, String), Option<Playing>>,
    /// When each game was last in front.
    front: HashMap<Id, Instant>,
    /// The list of games was there in the last look.
    had_list: bool,
}

impl Scanner {
    /// The games running with a window, the last one in front first.
    fn look(&mut self) -> Vec<Playing> {
        let running = processes::running();
        let new: Vec<(u32, String)> = running.iter().filter(|program| !self.known.contains_key(*program)).cloned().collect();
        if !new.is_empty() || !self.had_list {
            let list = games::load();
            self.had_list = list.is_some();
            // Without the list nothing can be told yet: the next look asks again.
            if let Some(list) = list {
                self.learn(&list, new);
            }
        }
        let running: std::collections::HashSet<(u32, String)> = running.into_iter().collect();
        self.known.retain(|program, _| running.contains(program));
        let mut games: Vec<Playing> = self.known.values().flatten().cloned().collect();
        if games.is_empty() {
            self.front.clear();
            return games;
        }
        let windows = processes::with_window();
        games.retain(|playing| windows.contains(&playing.process));
        let front = processes::in_front();
        if let Some(playing) = games.iter().find(|playing| playing.process == front) {
            self.front.insert(playing.game.id, Instant::now());
        }
        order(games, &self.front)
    }

    fn learn(&mut self, list: &str, new: Vec<(u32, String)>) {
        // Its file name stands in for a path Windows won't give.
        let paths: Vec<String> = new.iter().map(|(process, file)| processes::path(*process).unwrap_or_else(|| file.clone())).collect();
        let arguments: Vec<Box<dyn Fn() -> Option<String>>> =
            new.iter().map(|&(process, _)| Box::new(move || processes::command_line(process)) as Box<dyn Fn() -> Option<String>>).collect();
        let programs: Vec<Program> = paths.iter().zip(&arguments).map(|(path, arguments)| Program { path, arguments }).collect();
        let found = games::find(list, &programs);
        for (program, game) in new.into_iter().zip(found) {
            let process = program.0;
            let playing = game.map(|game| Playing { process, game, started: processes::started(process) });
            self.known.insert(program, playing);
        }
    }
}

/// One entry per game (a game may run several programs: it began with the first), the last one
/// in front first, then the last one opened.
fn order(mut games: Vec<Playing>, front: &HashMap<Id, Instant>) -> Vec<Playing> {
    games.sort_by_key(|playing| playing.started.unwrap_or(i64::MAX));
    let mut each: Vec<Playing> = Vec::new();
    for playing in games {
        if !each.iter().any(|other| other.game.id == playing.game.id) {
            each.push(playing);
        }
    }
    each.sort_by_key(|playing| std::cmp::Reverse((front.get(&playing.game.id).copied(), playing.started)));
    each
}

// ---- Telling Discord (on the app's side) -----------------------------------------------------

/// What the app knows of the account's activity and what Discord was last told.
#[derive(Default)]
pub struct Sharing {
    /// Everything found, also what is hidden in the settings.
    pub doing: Vec<Doing>,
    /// The account being looked after, while it shares its activity.
    tracking: Option<Id>,
    told: Option<Told>,
    told_at: Option<Instant>,
    /// Discord has to be told in the next frame, whatever it was told before.
    hurry: bool,
}

/// A status as Discord was told.
#[derive(Clone, Debug, PartialEq)]
struct Told {
    status: String,
    custom: Option<crate::discord::model::CustomStatus>,
    activities: Vec<Value>,
}

impl Sharing {
    /// A new gateway session knows nothing of what the last one was told.
    pub fn new_session(&mut self) {
        self.told = None;
        self.told_at = None;
    }

    /// Tells Discord right away: the person just changed their status.
    pub fn hurry(&mut self) {
        self.hurry = true;
    }
}

/// Every frame, also while Chigocord is hidden: starts or stops looking, and tells Discord what
/// changed.
pub fn logic(app: &mut App, ctx: &egui::Context) {
    // Its settings say whether the account shares it: nothing is looked at before they come.
    let known = !app.store.own.status.is_empty();
    if !app.demo {
        let track = app.store.me.as_ref().filter(|_| known && app.store.share_activity).map(|me| me.id);
        if track != app.sharing.tracking {
            app.sharing.tracking = track;
            app.sharing.doing.clear();
            let user = track.and(app.store.me.clone()).map(Box::new);
            app.send(Command::TrackActivity(user));
        }
    }
    // An application just found to be of something hidden is hidden for good: later it may show
    // on its own, with nothing to tell what it is of.
    let hidden = &app.settings.hidden_activities;
    if app.sharing.doing.iter().any(|doing| !doing.entries(hidden).is_empty() && !doing.ids().all(|id| hidden.contains_key(&id))) {
        let mut settings = app.settings.clone();
        for doing in app.sharing.doing.iter().filter(|doing| !doing.entries(hidden).is_empty()) {
            doing.hide(&mut settings.hidden_activities);
        }
        app.set_settings(settings);
    }
    let shown: Vec<Doing> = if app.store.share_activity {
        app.sharing.doing.iter().filter(|doing| doing.entries(&app.settings.hidden_activities).is_empty()).cloned().collect()
    } else {
        Vec::new()
    };
    let shown = first_game_only(shown);
    let activities: Vec<Activity> = shown.iter().map(Doing::activity).collect();
    if activities != app.store.doing {
        app.store.doing = activities;
    }
    if app.demo || !known || app.connection != Connection::Online {
        return;
    }
    let own = &app.store.own;
    let invisible = own.status == "invisible";
    let activities = shown.into_iter().filter(|doing| !invisible && !app.store.told_elsewhere(&doing.name)).map(|doing| doing.json).collect();
    let now = Told { status: own.status.clone(), custom: own.custom().cloned(), activities };
    let changed = match &app.sharing.told {
        Some(told) => *told != now,
        // Discord already has the status and the custom one from the account's settings.
        None => !now.activities.is_empty(),
    };
    if !std::mem::take(&mut app.sharing.hurry) {
        if !changed {
            return;
        }
        if let Some(wait) = app.sharing.told_at.and_then(|at| PACE.checked_sub(at.elapsed())).filter(|wait| !wait.is_zero()) {
            ctx.request_repaint_after(wait);
            return;
        }
    }
    app.send(Command::Presence { status: now.status.clone(), custom: now.custom.clone(), activities: now.activities.clone() });
    app.sharing.told = Some(now);
    app.sharing.told_at = Some(Instant::now());
}

/// Of the games found by their program only the first shows, as in Discord; what programs say
/// themselves shows all.
fn first_game_only(doing: Vec<Doing>) -> Vec<Doing> {
    let mut found = false;
    doing.into_iter().filter(|doing| !doing.found() || !std::mem::replace(&mut found, true)).collect()
}

impl Doing {
    /// A game found by its program: nothing but its name and since when.
    fn found(&self) -> bool {
        self.json.as_object().is_some_and(|json| json.keys().all(|key| matches!(key.as_str(), "name" | "type" | "application_id" | "timestamps")))
    }
}

#[cfg(test)]
mod tests {
    use crate::activity::*;

    fn game(id: u64, name: &str) -> Game {
        Game { id: Id(id), name: name.into(), icon: None }
    }

    fn playing(process: u32, id: u64, name: &str, started: i64) -> Playing {
        Playing { process, game: game(id, name), started: Some(started) }
    }

    fn said(connection: u64, process: u32, id: u64, name: &str) -> (u64, Said) {
        let json = json!({ "name": name, "type": 0, "application_id": id.to_string(), "state": "In Lobby" });
        (connection, Said { connection, process: Some(process), doing: Some(Doing { id: Id(id), name: name.into(), also: Vec::new(), icon: None, json }) })
    }

    #[test]
    fn what_a_game_says_wins_over_finding_it() {
        let found = [playing(10, 1, "League of Legends", 5), playing(11, 2, "Factorio", 6), playing(12, 3, "Editor", 7)];
        // The same game by name (under another application) and the same program by process.
        let programs = BTreeMap::from([said(0, 99, 50, "league of legends"), said(1, 12, 51, "Some Editor")]);
        let names: Vec<String> = merge(&programs, &found).into_iter().map(|doing| doing.name).collect();
        assert_eq!(names, ["Some Editor", "league of legends", "Factorio"]);
        let alone = merge(&BTreeMap::new(), &found[..1]);
        assert_eq!(alone[0].json, json!({ "name": "League of Legends", "type": 0, "application_id": "1", "timestamps": { "start": 5 } }));
        assert_eq!(alone[0].activity().line().as_deref(), Some("Playing League of Legends"));
    }

    #[test]
    fn what_is_hidden_stays_hidden_under_its_other_application() {
        let found = [playing(10, 1, "League of Legends", 5), playing(12, 3, "Editor", 7)];
        // One speaks under the same name, the other from the same program under another name.
        let programs = BTreeMap::from([said(0, 99, 50, "league of legends"), said(1, 12, 51, "Some Editor")]);
        let silent = merge(&BTreeMap::new(), &found);
        let speaking = merge(&programs, &found);
        assert_eq!(speaking.iter().map(|doing| (doing.id.0, doing.also.clone())).collect::<Vec<_>>(), [(51, vec![Id(3)]), (50, vec![Id(1)])]);
        let hides = |hidden: &Hidden, all: &[Doing]| all.iter().map(|doing| !doing.entries(hidden).is_empty()).collect::<Vec<_>>();

        // Hidden before it speaks, and hidden while it does.
        let mut hidden = Hidden::new();
        silent.iter().for_each(|doing| doing.hide(&mut hidden));
        assert_eq!(hides(&hidden, &speaking), [true, true]);
        let mut hidden = Hidden::new();
        speaking.iter().for_each(|doing| doing.hide(&mut hidden));
        assert_eq!(hides(&hidden, &silent), [true, true]);
        assert_eq!(hides(&hidden, &merge(&BTreeMap::new(), &[playing(5, 7, "Factorio", 1)])), [false]);

        // Showing it again leaves nothing of it behind, whichever application it has now.
        silent[1].unhide(&mut hidden);
        assert_eq!(hides(&hidden, &speaking), [false, true]);
        assert_eq!(hidden.into_keys().collect::<Vec<_>>(), [1, 50]);
    }

    #[test]
    fn the_game_last_in_front_comes_first() {
        let games = vec![playing(1, 1, "A", 100), playing(2, 2, "B", 200), playing(3, 1, "A", 50), playing(4, 3, "C", 300)];
        let ids = |front: &HashMap<Id, Instant>| order(games.clone(), front).iter().map(|p| (p.game.id.0, p.started)).collect::<Vec<_>>();
        // None was in front yet: the last one opened. "A" runs two programs and began with the first.
        assert_eq!(ids(&HashMap::new()), [(3, Some(300)), (2, Some(200)), (1, Some(50))]);
        assert_eq!(ids(&HashMap::from([(Id(1), Instant::now())]))[0].0, 1);
    }

    #[test]
    fn one_found_game_shows_next_to_what_programs_say() {
        let programs = BTreeMap::from([said(0, 99, 50, "Music")]);
        let all = merge(&programs, &[playing(1, 1, "A", 1), playing(2, 2, "B", 2)]);
        assert_eq!(all.len(), 3);
        let names: Vec<String> = first_game_only(all).into_iter().map(|doing| doing.name).collect();
        assert_eq!(names, ["Music", "A"]);
    }

    /// `cargo test looking_at_this_pc -- --ignored --nocapture`: the games running now, by the
    /// list on disk (there once Chigocord ran with the activity shared), and what a look costs.
    #[test]
    #[ignore]
    fn looking_at_this_pc() {
        let mut scanner = Scanner::default();
        for _ in 0..3 {
            let at = Instant::now();
            let playing = scanner.look();
            println!("{:?}: {} programs, {playing:#?}", at.elapsed(), scanner.known.len());
        }
    }
}
