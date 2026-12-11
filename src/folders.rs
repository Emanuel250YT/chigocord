//! Server folders and order in the rail. Kept by Chigocord in `folders.json`; the first time,
//! the folders Discord sends in READY (if any) are taken as the starting point.

use serde::{Deserialize, Serialize};

use crate::discord::model::{DiscordFolder, Id};

/// Colors offered for folders (Discord's palette).
pub const COLORS: [u32; 8] = [0x7385d8, 0x5865f2, 0x3ba55c, 0xfaa61a, 0xed4245, 0xeb459e, 0x9b59b6, 0x95a5a6];

/// The names of `COLORS`, in the interface's language.
pub fn color_names() -> [&'static str; 8] {
    [t!("Blurple"), t!("Indigo"), t!("Green"), t!("Yellow"), t!("Red"), t!("Pink"), t!("Purple"), t!("Gray")]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Folder {
    pub id: u64,
    pub name: String,
    pub color: u32,
    pub guilds: Vec<Id>,
    #[serde(default)]
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Entry {
    Guild(Id),
    Folder(Folder),
}

/// What is being dragged in the rail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    Guild(Id),
    Folder(u64),
}

/// What it is dropped on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    Guild(Id),
    Folder(u64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    Before,
    After,
    /// On top of a server (makes a folder of both) or of a folder (adds to it).
    Into,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub entries: Vec<Entry>,
}

/// Where a guild sits: at the top level, or inside a folder.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Top(usize),
    InFolder(usize, usize),
}

impl Layout {
    /// Discord's folders: entries without an id are plain servers.
    pub fn from_discord(folders: &[DiscordFolder]) -> Self {
        let mut layout = Layout::default();
        for folder in folders {
            match (folder.id.map(|id| id.0), folder.guild_ids.as_slice()) {
                (None, [guild]) => layout.entries.push(Entry::Guild(*guild)),
                (_, []) => {}
                (id, guilds) => layout.entries.push(Entry::Folder(Folder {
                    id: id.unwrap_or_else(|| layout.next_id()),
                    name: folder.name.clone().unwrap_or_default(),
                    color: folder.color.unwrap_or(COLORS[0]),
                    guilds: guilds.to_vec(),
                    open: false,
                })),
            }
        }
        layout
    }

    /// Adds servers the layout does not know yet. Servers that were left stay in the file (they
    /// are just not drawn), so a half-loaded server list can never wipe the folders.
    /// Returns whether anything changed.
    pub fn sync(&mut self, guilds: &[Id]) -> bool {
        let first_time = self.entries.is_empty();
        let mut changed = false;
        for (i, guild) in guilds.iter().enumerate() {
            if self.slot(*guild).is_none() {
                // New servers go on top, as in Discord; the first fill keeps Discord's order.
                let at = if first_time { i } else { 0 };
                self.entries.insert(at.min(self.entries.len()), Entry::Guild(*guild));
                changed = true;
            }
        }
        changed
    }

    pub fn folder(&self, id: u64) -> Option<&Folder> {
        self.entries.iter().find_map(|e| match e {
            Entry::Folder(f) if f.id == id => Some(f),
            _ => None,
        })
    }

    fn folder_mut(&mut self, id: u64) -> Option<&mut Folder> {
        self.entries.iter_mut().find_map(|e| match e {
            Entry::Folder(f) if f.id == id => Some(f),
            _ => None,
        })
    }

    pub fn folders(&self) -> impl Iterator<Item = &Folder> {
        self.entries.iter().filter_map(|e| match e {
            Entry::Folder(f) => Some(f),
            Entry::Guild(_) => None,
        })
    }

    pub fn folder_of(&self, guild: Id) -> Option<u64> {
        match self.slot(guild)? {
            Slot::InFolder(f, _) => match &self.entries[f] {
                Entry::Folder(folder) => Some(folder.id),
                Entry::Guild(_) => None,
            },
            Slot::Top(_) => None,
        }
    }

    fn slot(&self, guild: Id) -> Option<Slot> {
        self.entries.iter().enumerate().find_map(|(i, entry)| match entry {
            Entry::Guild(g) if *g == guild => Some(Slot::Top(i)),
            Entry::Folder(f) => f.guilds.iter().position(|g| *g == guild).map(|j| Slot::InFolder(i, j)),
            _ => None,
        })
    }

    fn folder_index(&self, id: u64) -> Option<usize> {
        self.entries.iter().position(|e| matches!(e, Entry::Folder(f) if f.id == id))
    }

    fn next_id(&self) -> u64 {
        self.folders().map(|f| f.id).max().unwrap_or(0).max(crate::cache::now_secs()) + 1
    }

    pub fn toggle(&mut self, folder: u64) {
        if let Some(f) = self.folder_mut(folder) {
            f.open = !f.open;
        }
    }

    pub fn rename(&mut self, folder: u64, name: &str) {
        if let Some(f) = self.folder_mut(folder) {
            f.name = name.trim().to_owned();
        }
    }

    pub fn set_color(&mut self, folder: u64, color: u32) {
        if let Some(f) = self.folder_mut(folder) {
            f.color = color;
        }
    }

    /// A new folder holding just this server, where the server was. Returns its id.
    pub fn new_folder(&mut self, guild: Id) -> Option<u64> {
        let id = self.next_id();
        let at = match self.take_guild(guild)? {
            Slot::Top(i) => i,
            Slot::InFolder(f, _) => f + 1,
        };
        let folder = Folder { id, name: String::new(), color: COLORS[0], guilds: vec![guild], open: true };
        self.entries.insert(at.min(self.entries.len()), Entry::Folder(folder));
        self.drop_empty_folders();
        Some(id)
    }

    /// Takes a server out of its folder and puts it right after the folder.
    pub fn remove_from_folder(&mut self, guild: Id) {
        if let Some(Slot::InFolder(f, _)) = self.slot(guild) {
            self.take_guild(guild);
            self.entries.insert(f + 1, Entry::Guild(guild));
            self.drop_empty_folders();
        }
    }

    /// Deletes a folder; its servers stay in its place, in order.
    pub fn ungroup(&mut self, folder: u64) {
        if let Some(i) = self.folder_index(folder)
            && let Entry::Folder(f) = self.entries.remove(i)
        {
            for (k, guild) in f.guilds.into_iter().enumerate() {
                self.entries.insert(i + k, Entry::Guild(guild));
            }
        }
    }

    pub fn move_to_folder(&mut self, guild: Id, folder: u64) {
        self.drop(Drag::Guild(guild), Spot::Folder(folder), Place::Into);
    }

    /// Applies a drag and drop. Dropping something on itself does nothing.
    pub fn drop(&mut self, dragged: Drag, spot: Spot, place: Place) {
        match dragged {
            Drag::Guild(guild) => {
                if spot == Spot::Guild(guild) || self.slot(guild).is_none() {
                    return;
                }
                self.take_guild(guild);
                match spot {
                    Spot::Guild(target) => match (self.slot(target), place) {
                        (Some(Slot::Top(i)), Place::Before) => self.entries.insert(i, Entry::Guild(guild)),
                        (Some(Slot::Top(i)), Place::After) => self.entries.insert(i + 1, Entry::Guild(guild)),
                        (Some(Slot::Top(i)), Place::Into) => {
                            let folder =
                                Folder { id: self.next_id(), name: String::new(), color: COLORS[0], guilds: vec![target, guild], open: true };
                            self.entries[i] = Entry::Folder(folder);
                        }
                        (Some(Slot::InFolder(f, j)), place) => {
                            if let Entry::Folder(folder) = &mut self.entries[f] {
                                let at = if place == Place::Before { j } else { j + 1 };
                                folder.guilds.insert(at, guild);
                            }
                        }
                        (None, _) => self.entries.push(Entry::Guild(guild)),
                    },
                    Spot::Folder(id) => match (self.folder_index(id), place) {
                        (Some(i), Place::Before) => self.entries.insert(i, Entry::Guild(guild)),
                        (Some(i), Place::After) => self.entries.insert(i + 1, Entry::Guild(guild)),
                        (Some(i), Place::Into) => {
                            if let Entry::Folder(folder) = &mut self.entries[i] {
                                folder.guilds.push(guild);
                            }
                        }
                        (None, _) => self.entries.push(Entry::Guild(guild)),
                    },
                }
            }
            Drag::Folder(id) => {
                let inside = matches!(spot, Spot::Guild(g) if self.folder_of(g) == Some(id));
                if spot == Spot::Folder(id) || inside {
                    return;
                }
                let Some(from) = self.folder_index(id) else { return };
                let entry = self.entries.remove(from);
                let target = match spot {
                    Spot::Guild(g) => match self.slot(g) {
                        Some(Slot::Top(i)) => Some(i),
                        Some(Slot::InFolder(f, _)) => Some(f),
                        None => None,
                    },
                    Spot::Folder(f) => self.folder_index(f),
                };
                let at = match (target, place) {
                    (Some(i), Place::Before) => i,
                    (Some(i), _) => i + 1,
                    (None, _) => from.min(self.entries.len()),
                };
                self.entries.insert(at, entry);
            }
        }
        self.drop_empty_folders();
    }

    /// Removes a server from wherever it is; returns where it was.
    fn take_guild(&mut self, guild: Id) -> Option<Slot> {
        let slot = self.slot(guild)?;
        match slot {
            Slot::Top(i) => {
                self.entries.remove(i);
            }
            Slot::InFolder(f, j) => {
                if let Entry::Folder(folder) = &mut self.entries[f] {
                    folder.guilds.remove(j);
                }
            }
        }
        Some(slot)
    }

    fn drop_empty_folders(&mut self) {
        self.entries.retain(|e| !matches!(e, Entry::Folder(f) if f.guilds.is_empty()));
    }
}

#[cfg(test)]
mod tests {
    use crate::folders::*;

    fn guilds(layout: &Layout) -> Vec<String> {
        layout
            .entries
            .iter()
            .map(|e| match e {
                Entry::Guild(id) => id.0.to_string(),
                Entry::Folder(f) => format!("[{}]", f.guilds.iter().map(|g| g.0.to_string()).collect::<Vec<_>>().join(",")),
            })
            .collect()
    }

    fn base() -> Layout {
        let mut layout = Layout::default();
        layout.sync(&[Id(1), Id(2), Id(3), Id(4)]);
        layout
    }

    #[test]
    fn first_sync_keeps_order_and_new_servers_go_on_top() {
        let mut layout = base();
        assert_eq!(guilds(&layout), ["1", "2", "3", "4"]);
        assert!(layout.sync(&[Id(1), Id(2), Id(3), Id(4), Id(5)]));
        assert_eq!(guilds(&layout), ["5", "1", "2", "3", "4"]);
        assert!(!layout.sync(&[]), "an empty server list never removes anything");
    }

    #[test]
    fn dropping_a_server_on_another_makes_a_folder() {
        let mut layout = base();
        layout.drop(Drag::Guild(Id(3)), Spot::Guild(Id(1)), Place::Into);
        assert_eq!(guilds(&layout), ["[1,3]", "2", "4"]);
        layout.drop(Drag::Guild(Id(4)), Spot::Guild(Id(3)), Place::Before);
        assert_eq!(guilds(&layout), ["[1,4,3]", "2"]);
    }

    #[test]
    fn moving_out_and_ungrouping() {
        let mut layout = base();
        layout.drop(Drag::Guild(Id(2)), Spot::Guild(Id(1)), Place::Into);
        let folder = layout.folder_of(Id(1)).unwrap();
        layout.move_to_folder(Id(4), folder);
        assert_eq!(guilds(&layout), ["[1,2,4]", "3"]);
        layout.remove_from_folder(Id(2));
        assert_eq!(guilds(&layout), ["[1,4]", "2", "3"]);
        layout.ungroup(folder);
        assert_eq!(guilds(&layout), ["1", "4", "2", "3"]);
    }

    #[test]
    fn last_server_out_removes_the_folder() {
        let mut layout = base();
        let folder = layout.new_folder(Id(2)).unwrap();
        assert_eq!(guilds(&layout), ["1", "[2]", "3", "4"]);
        layout.drop(Drag::Guild(Id(2)), Spot::Guild(Id(4)), Place::After);
        assert_eq!(guilds(&layout), ["1", "3", "4", "2"]);
        assert!(layout.folder(folder).is_none());
    }

    #[test]
    fn folders_move_as_a_whole_and_not_into_themselves() {
        let mut layout = base();
        layout.drop(Drag::Guild(Id(2)), Spot::Guild(Id(1)), Place::Into);
        let folder = layout.folder_of(Id(1)).unwrap();
        layout.drop(Drag::Folder(folder), Spot::Guild(Id(4)), Place::After);
        assert_eq!(guilds(&layout), ["3", "4", "[1,2]"]);
        layout.drop(Drag::Folder(folder), Spot::Guild(Id(2)), Place::Before);
        assert_eq!(guilds(&layout), ["3", "4", "[1,2]"]);
    }

    #[test]
    fn imports_discord_folders() {
        let folders = vec![
            DiscordFolder { id: None, name: None, color: None, guild_ids: vec![Id(9)] },
            DiscordFolder { id: Some(Id(77)), name: Some("Games".into()), color: Some(0xed4245), guild_ids: vec![Id(1), Id(2)] },
        ];
        let layout = Layout::from_discord(&folders);
        assert_eq!(guilds(&layout), ["9", "[1,2]"]);
        assert_eq!(layout.folder(77).unwrap().name, "Games");
    }
}
