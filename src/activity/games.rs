//! Which programs are games: Discord's public list of the games it detects, kept on disk as one
//! short line per program (about 1 MB; the list itself is 13 MB of JSON), and matching the paths
//! of running programs against it the way Discord does.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use reqwest::header;
use serde::Deserialize;
use serde::de::{Deserializer, SeqAccess, Visitor};

use crate::discord::model::Id;

const LIST: &str = "https://discord.com/api/v9/applications/detectable";
/// First line of the file; another one means another layout, and the list is fetched again.
const HEADER: &str = "chigocord-games 1";
/// New games come out every week.
const STALE: Duration = Duration::from_secs(7 * 24 * 3600);

/// A game as Discord knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Game {
    pub id: Id,
    pub name: String,
    pub icon: Option<String>,
}

fn file() -> PathBuf {
    crate::cache::data_dir().join("games.txt")
}

/// The list on disk, or `None` before the first download.
pub fn load() -> Option<String> {
    std::fs::read_to_string(file()).ok().filter(|list| list.lines().next() == Some(HEADER))
}

/// Whether the list is missing or old.
pub fn stale() -> bool {
    let age = std::fs::metadata(file()).and_then(|m| m.modified()).ok().and_then(|at| at.elapsed().ok());
    age.is_none_or(|age| age > STALE) || load().is_none()
}

/// Downloads the list and replaces the one on disk.
pub async fn download(http: &reqwest::Client) -> anyhow::Result<()> {
    let list = fetch(http).await?;
    tokio::task::spawn_blocking(move || crate::cache::write_atomic(file(), list.as_bytes())).await?;
    Ok(())
}

/// The list as it is kept. It is public: nothing of the account goes with the request.
async fn fetch(http: &reqwest::Client) -> anyhow::Result<String> {
    let response = http
        .get(LIST)
        .header(header::USER_AGENT, crate::discord::props::user_agent())
        .header(header::ACCEPT_ENCODING, "gzip")
        .timeout(Duration::from_secs(120))
        .send()
        .await?
        .error_for_status()?;
    let packed = response.headers().get(header::CONTENT_ENCODING).is_some_and(|encoding| encoding == "gzip");
    let body = response.bytes().await?;
    tokio::task::spawn_blocking(move || {
        let list = if packed { compact(flate2::read::GzDecoder::new(&body[..])) } else { compact(&body[..]) }.context("the list of games")?;
        anyhow::ensure!(list.lines().count() > 1, "the list of games came empty");
        Ok(list)
    })
    .await?
}

#[derive(Deserialize)]
struct Listed {
    id: Id,
    name: String,
    #[serde(default)]
    icon_hash: Option<String>,
    #[serde(default)]
    executables: Option<Vec<Executable>>,
}

#[derive(Deserialize)]
struct Executable {
    name: String,
    #[serde(default)]
    os: String,
    #[serde(default)]
    is_launcher: bool,
    #[serde(default)]
    arguments: Option<String>,
}

/// Discord's list as the lines kept on disk: program, arguments, id, icon and name between tabs.
/// Read a game at a time, so the whole list is never in memory.
fn compact(json: impl Read) -> serde_json::Result<String> {
    struct Lines;
    impl<'de> Visitor<'de> for Lines {
        type Value = String;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a list of games")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut games: A) -> Result<String, A::Error> {
            let mut lines = format!("{HEADER}\n");
            while let Some(game) = games.next_element::<Listed>()? {
                let icon = game.icon_hash.filter(|icon| is_hash(icon)).unwrap_or_default();
                for program in game.executables.into_iter().flatten() {
                    // A launcher open is not a game being played.
                    if program.os == "win32" && !program.is_launcher && !program.name.is_empty() {
                        let arguments = clean(program.arguments.as_deref().unwrap_or_default());
                        let name = clean(&program.name.to_lowercase().replace('\\', "/"));
                        lines.push_str(&format!("{name}\t{arguments}\t{}\t{icon}\t{}\n", game.id, clean(&game.name)));
                    }
                }
            }
            Ok(lines)
        }
    }
    let mut json = serde_json::Deserializer::from_reader(std::io::BufReader::new(json));
    json.deserialize_seq(Lines)
}

/// Text that fits in a column.
fn clean(text: &str) -> String {
    text.replace(char::is_control, " ")
}

/// A picture's hash as Discord writes them, safe to put in a URL.
pub fn is_hash(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A program a game may be: its full path, and the arguments it runs with, read only when the
/// list asks for some.
pub struct Program<'a> {
    pub path: &'a str,
    pub arguments: &'a dyn Fn() -> Option<String>,
}

/// The game each program is, going through the list once.
pub fn find(list: &str, programs: &[Program]) -> Vec<Option<Game>> {
    let mut wanted: HashMap<String, Vec<usize>> = HashMap::new();
    for (at, program) in programs.iter().enumerate() {
        for name in names(program.path) {
            let at_this = wanted.entry(name).or_default();
            if !at_this.contains(&at) {
                at_this.push(at);
            }
        }
    }
    // The best line so far for each: one that names its arguments, then the longest path.
    let mut found: Vec<Option<((bool, usize), Game)>> = programs.iter().map(|_| None).collect();
    if wanted.is_empty() {
        return found.into_iter().map(|_| None).collect();
    }
    for line in list.lines().skip(1) {
        let mut columns = line.splitn(5, '\t');
        let Some(at) = columns.next().and_then(|name| wanted.get(name).map(|at| (name, at))) else { continue };
        let (name, at) = at;
        let (Some(arguments), Some(id), Some(icon), Some(title)) = (columns.next(), columns.next(), columns.next(), columns.next()) else { continue };
        let Ok(id) = id.parse() else { continue };
        for &at in at {
            let rank = (!arguments.is_empty(), name.len());
            if found[at].as_ref().is_some_and(|(best, _)| *best >= rank) {
                continue;
            }
            if !arguments.is_empty() && !(programs[at].arguments)().is_some_and(|given| given.contains(arguments)) {
                continue;
            }
            let icon = (!icon.is_empty()).then(|| icon.to_owned());
            found[at] = Some((rank, Game { id: Id(id), name: title.to_owned(), icon }));
        }
    }
    found.into_iter().map(|game| game.map(|(_, game)| game)).collect()
}

/// What the list may call the program at `path`: its file name with more and more of the folders
/// it is in, also without the mark of a 64-bit build; `>` and the file name alone is an exact
/// name. Nothing of Windows' own is a game.
fn names(path: &str) -> Vec<String> {
    let path = path.to_lowercase().replace('\\', "/");
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty() && !part.ends_with(':')).collect();
    let Some(file) = parts.last() else { return Vec::new() };
    if parts.len() > 1 && parts[0] == "windows" {
        return Vec::new();
    }
    let mut names = vec![format!(">{file}")];
    for from in 0..parts.len() {
        let name = parts[from..].join("/");
        for mark in ["_64", ".x64", "x64", "64"] {
            if name.contains(mark) {
                names.push(name.replacen(mark, "", 1));
            }
        }
        names.push(name);
    }
    names
}

#[cfg(test)]
mod tests {
    use crate::activity::games::*;

    const JSON: &str = r#"[
        {"id":"10","name":"Counter\tStrike","icon_hash":"abc","executables":[{"name":"Win64/cs2.exe","os":"win32","is_launcher":false}]},
        {"id":"11","name":"Launcher Game","icon_hash":null,"executables":[{"name":"start.exe","os":"win32","is_launcher":true},{"name":"game.app","os":"darwin","is_launcher":false}]},
        {"id":"12","name":"Minecraft","icon_hash":"../x","executables":[{"name":">javaw.exe","os":"win32","is_launcher":false,"arguments":"net.minecraft.client.main.Main"}]},
        {"id":"13","name":"Factory","executables":[{"name":"factory.exe","os":"win32"}]},
        {"id":"14","name":"Factory Two","executables":[{"name":"factory two/factory.exe","os":"win32"}]},
        {"id":"15","name":"No Programs","executables":null}
    ]"#;

    fn one(list: &str, path: &str, arguments: Option<&str>) -> Option<Game> {
        let arguments = arguments.map(str::to_owned);
        find(list, &[Program { path, arguments: &|| arguments.clone() }]).remove(0)
    }

    #[test]
    fn the_list_keeps_only_windows_games() {
        let list = compact(JSON.as_bytes()).unwrap();
        assert_eq!(list.lines().next(), Some(HEADER));
        assert_eq!(list.lines().count(), 5, "{list}");
        assert!(list.contains("win64/cs2.exe\t\t10\tabc\tCounter Strike\n"));
        assert!(!list.contains("start.exe") && !list.contains("../x"));
    }

    #[test]
    fn programs_are_found_by_their_folders() {
        let list = compact(JSON.as_bytes()).unwrap();
        let name = |path, arguments| one(&list, path, arguments).map(|game| game.name);
        assert_eq!(name(r"C:\Games\CS\game\bin\win64\cs2.exe", None).as_deref(), Some("Counter Strike"));
        // The folder must match whole.
        assert_eq!(name(r"C:\Games\notwin64\cs2.exe", None), None);
        assert_eq!(name(r"C:\cs2.exe", None), None);
        // The longer path knows better.
        assert_eq!(name(r"D:\Factory Two\factory.exe", None).as_deref(), Some("Factory Two"));
        assert_eq!(name(r"D:\Other\factory.exe", None).as_deref(), Some("Factory"));
        assert_eq!(name(r"D:\Other\factory_64.exe", None).as_deref(), Some("Factory"));
        // Windows' own programs are never games.
        assert_eq!(name(r"C:\Windows\System32\factory.exe", None), None);
        // Only the file's name is known (its path could not be read).
        assert_eq!(name("factory.exe", None).as_deref(), Some("Factory"));
    }

    #[test]
    fn arguments_tell_games_of_one_program_apart() {
        let list = compact(JSON.as_bytes()).unwrap();
        let java = r"C:\Program Files\Java\bin\javaw.exe";
        assert_eq!(one(&list, java, Some("-Xmx2G net.minecraft.client.main.Main --demo")).map(|g| g.id), Some(Id(12)));
        assert_eq!(one(&list, java, Some("-jar editor.jar")), None);
        assert_eq!(one(&list, java, None), None);
    }

    /// `cargo test the_real_list -- --ignored --nocapture`: downloads Discord's list (public, no
    /// account) and reads it as the app does, without touching the one on disk.
    #[tokio::test]
    #[ignore]
    async fn the_real_list_is_understood() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let list = fetch(&reqwest::Client::new()).await.unwrap();
        println!("{} programs, {} bytes", list.lines().count() - 1, list.len());
        let game = |path, arguments| one(&list, path, arguments).map(|game| game.name);
        assert_eq!(game(r"C:\Riot Games\League of Legends\Game\League of Legends.exe", None).as_deref(), Some("League of Legends"));
        assert_eq!(game(r"C:\Riot Games\League of Legends\LeagueClientUx.exe", None), None, "a launcher");
        assert_eq!(game(r"C:\Steam\steamapps\common\Counter-Strike Global Offensive\game\bin\win64\cs2.exe", None).as_deref(), Some("Counter-Strike 2"));
        assert_eq!(game(r"C:\jre\bin\javaw.exe", Some("javaw -cp x net.minecraft.client.main.Main")).as_deref(), Some("Minecraft"));
        assert_eq!(game(r"C:\Program Files\Google\Chrome\Application\chrome.exe", None), None);
        let at = std::time::Instant::now();
        let paths: Vec<String> = (0..200).map(|n| format!(r"C:\Program Files\Vendor {n}\Some App\bin\app{n}.exe")).collect();
        let none = || None;
        let programs: Vec<Program> = paths.iter().map(|path| Program { path, arguments: &none }).collect();
        assert!(find(&list, &programs).iter().all(Option::is_none));
        println!("200 programs looked up in {:?}", at.elapsed());
    }

    #[test]
    fn programs_are_told_apart_in_one_pass() {
        let list = compact(JSON.as_bytes()).unwrap();
        let none = || None;
        let programs = [r"C:\a\factory.exe", r"C:\b\editor.exe", r"C:\win64\cs2.exe"].map(|path| Program { path, arguments: &none });
        let ids: Vec<_> = find(&list, &programs).into_iter().map(|game| game.map(|g| g.id.0)).collect();
        assert_eq!(ids, [Some(13), None, Some(10)]);
    }
}
