//! Automatic mapper: builds a map of the world from GMCP `Room.Info`.
//!
//! Every time the server says which room we are in, the room is stored by its
//! number together with its name, area, terrain and exits. A room seen for
//! the first time gets a grid position next to the room we came from, in the
//! direction of the exit we took, so the map lays itself out as we walk.
//!
//! No drawing here: the map is plain data, saved as JSON per server
//! (`<config>/maps/<host>_<port>.json`), and tested without the GUI.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod speedwalk;
pub mod sync;

/// Format version written into map files.
const MAP_VERSION: u32 = 1;

/// Room number as the server sends it (`num` in `Room.Info`).
pub type RoomId = i64;

/// A square on the map grid. `y` grows to the north, `z` upwards.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Position {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Position {
    /// The square `step` away, or `None` if that is off the grid (only
    /// possible near the `i32` limits, i.e. with a corrupt map file).
    pub fn offset(self, (dx, dy, dz): (i32, i32, i32)) -> Option<Self> {
        Some(Self {
            x: self.x.checked_add(dx)?,
            y: self.y.checked_add(dy)?,
            z: self.z.checked_add(dz)?,
        })
    }

    /// The square `step` back, or `None` if that is off the grid.
    fn back(self, (dx, dy, dz): (i32, i32, i32)) -> Option<Self> {
        Some(Self {
            x: self.x.checked_sub(dx)?,
            y: self.y.checked_sub(dy)?,
            z: self.z.checked_sub(dz)?,
        })
    }
}

/// Largest map file Muddy will read (about 190,000 rooms). Bigger files
/// are reported as unreadable and left as they are.
pub const MAX_MAP_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// What [`WorldMap::merge_report`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MergeOutcome {
    /// Rooms added to this map.
    pub added: usize,
    /// New rooms left out because their position would be off the grid
    /// (only possible with a corrupt map file).
    pub skipped: Vec<RoomId>,
}

/// One known room.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub id: RoomId,
    pub name: String,
    #[serde(default)]
    pub area: String,
    /// Terrain as the server names it (`forest`, `city`, ...).
    #[serde(default)]
    pub environment: String,
    /// Exits by direction (`north`, `up`, or whatever the server calls a
    /// special exit), leading to room numbers. Exits are only ever added:
    /// servers leave out closed doors, so a door seen open once stays known.
    #[serde(default)]
    pub exits: BTreeMap<String, RoomId>,
    pub position: Position,
    /// The player's own note for this room.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Commands needed before taking an exit (`unlock gate`, `open
    /// north`), learned from what the player sent before walking through.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub doors: BTreeMap<String, Vec<String>>,
}

/// The rooms known for one server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorldMap {
    #[serde(default = "map_version")]
    version: u32,
    /// Stored as a list: JSON object keys can only be strings.
    #[serde(with = "rooms_as_list")]
    rooms: BTreeMap<RoomId, Room>,
    /// Saved routes, in the order they were made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    locations: Vec<Location>,
    /// When each route was last saved or edited (Unix seconds), by lower-
    /// case name. Lets [`WorldMap::merge`] pick the newer of two copies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    location_times: BTreeMap<String, u64>,
    /// Routes deleted or renamed away, with when (Unix seconds), by lower-
    /// case name, so a merge does not bring them back from an older copy.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    deleted_locations: BTreeMap<String, u64>,
    /// Folders the player made for routes (kept even while empty), in the
    /// order they were made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    folders: Vec<String>,
    /// Changed since the last save.
    #[serde(skip)]
    dirty: bool,
}

/// Now, in Unix seconds.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// What identifies a route: its folder and name, ignoring case
/// (`geneva/black forest`; just the name when unfiled). The same name may
/// be in two folders. Routes are found, timed and deleted under this.
pub fn location_key(folder: &str, name: &str) -> String {
    let (folder, name) = (folder.trim().to_lowercase(), name.trim().to_lowercase());
    if folder.is_empty() {
        name
    } else {
        format!("{folder}/{name}")
    }
}

/// A key as a caller passed it, compared the way keys are stored.
fn normal_key(key: &str) -> String {
    key.trim().to_lowercase()
}

fn map_version() -> u32 {
    MAP_VERSION
}

/// Where one player is on a map, and what they did since their last step.
/// Kept apart from [`WorldMap`] so several characters on one server (alts
/// in different tabs) can share one map, each walking it on their own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cursor {
    /// The room the player is in (unknown until the server says).
    current: Option<RoomId>,
    /// Door commands (`open`, `unlock`, `pick`) sent since the last move,
    /// waiting to be tied to the exit the player takes next.
    door_commands: Vec<String>,
}

impl Cursor {
    /// The player's room number, if the server has said.
    pub fn room(&self) -> Option<RoomId> {
        self.current
    }

    /// Forgets where the player is, e.g. after a disconnect, so the next
    /// room is not placed as if they had walked there.
    pub fn clear(&mut self) {
        self.current = None;
        self.door_commands.clear();
    }

    /// Tells the mapper about a command the player sent, so door commands
    /// can be tied to the exit taken next.
    pub fn note_command(&mut self, command: &str) {
        if is_door_command(command) {
            self.door_commands.push(command.trim().to_string());
        }
    }
}

/// A saved route: the exact commands that once took the player from one
/// room to another, doors included (`unlock gate`, `open north`, `north`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub name: String,
    /// Room the route starts in, if it was known when recording began.
    #[serde(default)]
    pub from: Option<RoomId>,
    /// Room the route ended in.
    #[serde(default)]
    pub to: Option<RoomId>,
    pub commands: Vec<String>,
    /// Free text shown with the route, e.g. its level range or where it
    /// starts when that is not recall.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The folder it is filed in (e.g. a city); empty when unfiled.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

impl Location {
    /// Its identity: folder and name (see [`location_key`]).
    pub fn key(&self) -> String {
        location_key(&self.folder, &self.name)
    }
}

/// Collects the commands sent while recording a route.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RouteRecorder {
    from: Option<RoomId>,
    commands: Vec<String>,
}

impl RouteRecorder {
    /// Starts recording in room `from`.
    pub fn start(from: Option<RoomId>) -> Self {
        Self {
            from,
            commands: Vec::new(),
        }
    }

    /// Records one command as sent to the server (after aliases).
    pub fn push(&mut self, command: &str) {
        let command = command.trim();
        if !command.is_empty() {
            self.commands.push(command.to_string());
        }
    }

    pub fn commands(&self) -> &[String] {
        &self.commands
    }

    /// Ends recording in room `to`, giving the route a name.
    pub fn finish(self, name: &str, to: Option<RoomId>) -> Location {
        Location {
            name: name.trim().to_string(),
            from: self.from,
            to,
            commands: self.commands,
            note: String::new(),
            folder: String::new(),
        }
    }
}

/// What one `Room.Info` did to the map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomUpdate {
    /// A room we had not seen before.
    New(RoomId),
    /// A known room (its details may have been refreshed).
    Known(RoomId),
}

impl WorldMap {
    pub fn new() -> Self {
        Self {
            version: MAP_VERSION,
            ..Self::default()
        }
    }

    pub fn len(&self) -> usize {
        self.rooms.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rooms.is_empty()
    }

    pub fn room(&self, id: RoomId) -> Option<&Room> {
        self.rooms.get(&id)
    }

    pub fn rooms(&self) -> impl Iterator<Item = &Room> {
        self.rooms.values()
    }

    /// The room a player is in, if the server has said.
    pub fn current(&self, at: &Cursor) -> Option<&Room> {
        at.current.and_then(|id| self.rooms.get(&id))
    }

    /// Changed since it was loaded or last saved.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Sets the note on a room. Returns false if the room is unknown.
    pub fn set_note(&mut self, id: RoomId, note: &str) -> bool {
        let Some(room) = self.rooms.get_mut(&id) else {
            return false;
        };
        if room.note != note {
            room.note = note.to_string();
            self.dirty = true;
        }
        true
    }

    pub fn locations(&self) -> &[Location] {
        &self.locations
    }

    /// The saved route with this key (see [`location_key`]; for an
    /// unfiled route that is just its name), ignoring case.
    pub fn location(&self, key: &str) -> Option<&Location> {
        let key = normal_key(key);
        self.locations.iter().find(|location| location.key() == key)
    }

    /// Saves a route, replacing one with the same folder and name. Routes
    /// without a name or without commands are refused (returns false).
    pub fn save_location(&mut self, location: Location) -> bool {
        if location.name.trim().is_empty() || location.commands.is_empty() {
            return false;
        }
        let key = location.key();
        self.add_folder(&location.folder);
        match self.locations.iter_mut().find(|old| old.key() == key) {
            Some(old) => *old = location,
            None => self.locations.push(location),
        }
        self.deleted_locations.remove(&key);
        self.location_times.insert(key, now_secs());
        self.dirty = true;
        true
    }

    /// Deletes a saved route by key. Returns false if there was none.
    pub fn remove_location(&mut self, key: &str) -> bool {
        let key = normal_key(key);
        let before = self.locations.len();
        self.locations.retain(|location| location.key() != key);
        let removed = self.locations.len() != before;
        if removed {
            self.location_times.remove(&key);
            self.deleted_locations.insert(key, now_secs());
            self.dirty = true;
        }
        removed
    }

    /// Folders for routes: the ones made, then any a route is filed in
    /// that is not among them (e.g. merged from another computer).
    pub fn folders(&self) -> Vec<String> {
        let mut folders = self.folders.clone();
        for location in &self.locations {
            let folder = location.folder.trim();
            if !folder.is_empty() && !folders.iter().any(|f| f.eq_ignore_ascii_case(folder)) {
                folders.push(folder.to_string());
            }
        }
        folders
    }

    /// Makes a folder (kept even while empty). False if the name is blank
    /// or already a folder.
    pub fn add_folder(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || self.folders.iter().any(|f| f.eq_ignore_ascii_case(name)) {
            return false;
        }
        self.folders.push(name.to_string());
        self.dirty = true;
        true
    }

    /// Removes an empty folder. False if it has routes in it or is unknown.
    pub fn remove_folder(&mut self, name: &str) -> bool {
        let name = name.trim();
        if self
            .locations
            .iter()
            .any(|l| l.folder.trim().eq_ignore_ascii_case(name))
        {
            return false;
        }
        let before = self.folders.len();
        self.folders.retain(|f| !f.eq_ignore_ascii_case(name));
        let removed = self.folders.len() != before;
        self.dirty |= removed;
        removed
    }

    /// Files every unfiled route into `folder`, as moves (so other
    /// computers' unfiled copies do not come back after a sync). Routes
    /// whose name is already taken there stay unfiled. Returns how many
    /// moved.
    pub fn file_unfiled(&mut self, folder: &str) -> usize {
        let folder = folder.trim();
        if folder.is_empty() {
            return 0;
        }
        self.add_folder(folder);
        let unfiled: Vec<Location> = self
            .locations
            .iter()
            .filter(|l| l.folder.trim().is_empty())
            .cloned()
            .collect();
        let mut moved = 0;
        for location in unfiled {
            let original = location.key();
            let mut filed = location;
            filed.folder = folder.to_string();
            if self.update_location(&original, filed) {
                moved += 1;
            }
        }
        moved
    }

    /// Replaces the route with key `original` with an edited one, which may
    /// have a new name or folder; it keeps its place in the list. Refused
    /// (false) if the edit has no name or no commands, if `original` is
    /// gone, or if its new folder and name belong to a different route
    /// (that one would be lost).
    pub fn update_location(&mut self, original: &str, location: Location) -> bool {
        if location.name.trim().is_empty() || location.commands.is_empty() {
            return false;
        }
        let (old_key, new_key) = (normal_key(original), location.key());
        let Some(index) = self.locations.iter().position(|old| old.key() == old_key) else {
            return false;
        };
        let clash = self
            .locations
            .iter()
            .enumerate()
            .any(|(i, other)| i != index && other.key() == new_key);
        if clash {
            return false;
        }
        if self.locations[index] != location {
            self.add_folder(&location.folder);
            let now = now_secs();
            if old_key != new_key {
                // Renamed: the old name is gone everywhere, not just here.
                self.location_times.remove(&old_key);
                self.deleted_locations.insert(old_key, now);
            }
            self.deleted_locations.remove(&new_key);
            self.location_times.insert(new_key, now);
            self.locations[index] = location;
            self.dirty = true;
        }
        true
    }

    /// Adds what `other` (the same server's map from another machine) knows
    /// and this one does not. Rooms: new rooms are added, placed next to
    /// rooms both maps share so the layouts line up; exits and learned
    /// doors are combined; a note fills an empty one. Locations: of two
    /// copies the newer edit wins, and a delete or rename newer than every
    /// copy removes it. Returns how many rooms were added.
    pub fn merge(&mut self, other: &WorldMap) -> usize {
        self.merge_report(other).added
    }

    /// [`merge`](Self::merge), also listing rooms that could not be placed.
    pub fn merge_report(&mut self, other: &WorldMap) -> MergeOutcome {
        let mut changed = false;
        let mut missing: Vec<&Room> = Vec::new();
        for theirs in other.rooms.values() {
            let Some(ours) = self.rooms.get_mut(&theirs.id) else {
                missing.push(theirs);
                continue;
            };
            for (field, value) in [
                (&mut ours.name, &theirs.name),
                (&mut ours.area, &theirs.area),
                (&mut ours.environment, &theirs.environment),
                (&mut ours.note, &theirs.note),
            ] {
                if field.is_empty() && !value.is_empty() {
                    *field = value.clone();
                    changed = true;
                }
            }
            for (direction, target) in &theirs.exits {
                if !ours.exits.contains_key(direction) {
                    ours.exits.insert(direction.clone(), *target);
                    changed = true;
                }
            }
            for (direction, commands) in &theirs.doors {
                if !ours.doors.contains_key(direction) {
                    ours.doors.insert(direction.clone(), commands.clone());
                    changed = true;
                }
            }
        }

        // New rooms: place each next to a room already on this map, through
        // an exit either way, repeating so chains of new rooms follow.
        let new_rooms = missing.len();
        // Which of our rooms have an exit to each room, in id order (as
        // `rooms` iterates), so a new room finds a neighbour leading to it
        // without scanning every room. Kept up to date as rooms are added.
        let mut leading_to: HashMap<RoomId, BTreeSet<RoomId>> = HashMap::new();
        for ours in self.rooms.values() {
            for target in ours.exits.values() {
                leading_to.entry(*target).or_default().insert(ours.id);
            }
        }
        loop {
            let mut progress = false;
            missing.retain(|theirs| {
                let beside = theirs
                    .exits
                    .iter()
                    .find_map(|(direction, target)| {
                        let step = direction_offset(direction)?;
                        self.rooms.get(target)?.position.back(step)
                    })
                    .or_else(|| {
                        leading_to.get(&theirs.id)?.iter().find_map(|id| {
                            let ours = self.rooms.get(id)?;
                            ours.exits.iter().find_map(|(direction, target)| {
                                (*target == theirs.id)
                                    .then(|| direction_offset(direction))
                                    .flatten()
                                    .and_then(|step| ours.position.offset(step))
                            })
                        })
                    });
                match beside {
                    Some(position) => {
                        let mut room = (*theirs).clone();
                        room.position = position;
                        for target in room.exits.values() {
                            leading_to.entry(*target).or_default().insert(room.id);
                        }
                        self.rooms.insert(room.id, room);
                        progress = true;
                        false
                    }
                    None => true,
                }
            });
            if !progress || missing.is_empty() {
                break;
            }
        }
        // Not connected to anything here: keep their own layout, moved
        // clear of this map. Worked out in i64 so extreme coordinates in a
        // corrupt file cannot overflow; a room that would land off the grid
        // is skipped.
        let mut skipped = Vec::new();
        if !missing.is_empty() {
            let right = self.rooms.values().map(|r| r.position.x).max();
            let left = missing.iter().map(|r| r.position.x).min().unwrap_or(0);
            let shift = right.map_or(0, |right| i64::from(right) + 5 - i64::from(left));
            for theirs in missing {
                match i32::try_from(i64::from(theirs.position.x) + shift) {
                    Ok(x) => {
                        let mut room = theirs.clone();
                        room.position.x = x;
                        self.rooms.insert(room.id, room);
                    }
                    Err(_) => skipped.push(theirs.id),
                }
            }
        }
        let added = new_rooms - skipped.len();
        changed |= added > 0;

        // Folders: union, so a folder made on either computer shows.
        for folder in &other.folders {
            changed |= self.add_folder(folder);
        }

        // Locations, folder-and-name by folder-and-name.
        for (key, &when) in &other.deleted_locations {
            let ours = self.deleted_locations.entry(key.clone()).or_insert(0);
            if when > *ours {
                *ours = when;
                changed = true;
            }
        }
        for theirs in &other.locations {
            let key = theirs.key();
            let their_time = other.location_times.get(&key).copied().unwrap_or(0);
            if self
                .deleted_locations
                .get(&key)
                .is_some_and(|&gone| gone >= their_time)
            {
                // Deleted (or renamed away) after their copy was saved.
                continue;
            }
            let our_time = self.location_times.get(&key).copied();
            let index = self.locations.iter().position(|l| l.key() == key);
            let newer = match (index, our_time) {
                (None, _) => true,
                (Some(_), Some(ours)) => their_time > ours,
                (Some(_), None) => their_time > 0,
            };
            if !newer {
                continue;
            }
            match index {
                Some(i) if self.locations[i] != *theirs => self.locations[i] = theirs.clone(),
                Some(_) => {}
                None => self.locations.push(theirs.clone()),
            }
            self.location_times.insert(key, their_time);
            changed = true;
        }
        // Drop routes deleted more recently than they were last saved.
        let times = &self.location_times;
        let deleted = &self.deleted_locations;
        let before = self.locations.len();
        self.locations.retain(|location| {
            let key = location.key();
            let saved = times.get(&key).copied().unwrap_or(0);
            deleted.get(&key).is_none_or(|&gone| gone < saved)
        });
        if self.locations.len() != before {
            changed = true;
        }
        let kept: Vec<String> = self.locations.iter().map(Location::key).collect();
        self.location_times.retain(|key, _| kept.contains(key));

        self.dirty |= changed;
        MergeOutcome { added, skipped }
    }

    /// True if a route other than the one with key `except` already has
    /// key `key` (the same folder and name).
    pub fn location_key_taken(&self, key: &str, except: &str) -> bool {
        let (key, except) = (normal_key(key), normal_key(except));
        key != except && self.locations.iter().any(|location| location.key() == key)
    }

    /// Applies a GMCP `Room.Info` body sent to the player at `at`, and moves
    /// them there. Returns `None` if it has no usable room number.
    pub fn apply_room_info(&mut self, at: &mut Cursor, data: &Value) -> Option<RoomUpdate> {
        let id = room_number(data.get("num")?)?;
        let name = text_field(data, &["name"]);
        let area = text_field(data, &["area", "zone"]);
        let environment = text_field(data, &["environment", "terrain"]);
        let exits = parse_exits(data.get("exits"));
        let previous = at.current.replace(id);

        let update = if let Some(room) = self.rooms.get_mut(&id) {
            let mut changed = false;
            for (field, value) in [
                (&mut room.name, name),
                (&mut room.area, area),
                (&mut room.environment, environment),
            ] {
                if !value.is_empty() && *field != value {
                    *field = value;
                    changed = true;
                }
            }
            for (direction, target) in exits {
                if room.exits.get(&direction) != Some(&target) {
                    room.exits.insert(direction, target);
                    changed = true;
                }
            }
            self.dirty |= changed;
            RoomUpdate::Known(id)
        } else {
            let position = self.place(id, previous, &exits);
            self.rooms.insert(
                id,
                Room {
                    id,
                    name,
                    area,
                    environment,
                    exits,
                    position,
                    note: String::new(),
                    doors: BTreeMap::new(),
                },
            );
            self.dirty = true;
            RoomUpdate::New(id)
        };
        if previous != Some(id) {
            self.learn_way(at, previous, id);
        }
        Some(update)
    }

    /// After a move from `previous` to `id`: makes sure the previous room
    /// lists the exit taken (servers leave out closed doors, so it may only
    /// be known from the new room's exit back), and ties any door commands
    /// the player sent before the move to that exit.
    fn learn_way(&mut self, at: &mut Cursor, previous: Option<RoomId>, id: RoomId) {
        let pending = std::mem::take(&mut at.door_commands);
        let Some(previous) = previous.filter(|p| self.rooms.contains_key(p)) else {
            return;
        };
        let forward = self.rooms[&previous]
            .exits
            .iter()
            .find(|(_, target)| **target == id)
            .map(|(direction, _)| direction.clone());
        let back = || {
            self.rooms
                .get(&id)?
                .exits
                .iter()
                .find_map(|(direction, target)| {
                    (*target == previous).then(|| opposite(direction)).flatten()
                })
        };
        let Some(direction) = forward.or_else(back) else {
            // Recall, a portal, a teleport: not a walk through an exit.
            return;
        };
        // Door commands that name another direction were for a later step.
        let (attach, keep): (Vec<String>, Vec<String>) = pending
            .into_iter()
            .partition(|command| !names_other_direction(command, &direction));
        at.door_commands = keep;
        let room = self.rooms.get_mut(&previous).expect("checked above");
        if !room.exits.contains_key(&direction) {
            room.exits.insert(direction.clone(), id);
            self.dirty = true;
        }
        if !attach.is_empty() && room.doors.get(&direction) != Some(&attach) {
            room.doors.insert(direction, attach);
            self.dirty = true;
        }
    }

    /// The exits to take from `from` to `to` over known rooms, shortest
    /// first (fewest steps), as (room, direction) pairs. `Some(empty)` if
    /// already there, `None` if no known way.
    pub fn path(&self, from: RoomId, to: RoomId) -> Option<Vec<(RoomId, String)>> {
        if from == to {
            return Some(Vec::new());
        }
        if !self.rooms.contains_key(&from) || !self.rooms.contains_key(&to) {
            return None;
        }
        // Breadth-first: rooms one step away, then two, ... so the first
        // time `to` is reached is by a shortest way. Exits are visited in
        // name order, so the same map always gives the same path.
        let mut came_from: BTreeMap<RoomId, (RoomId, String)> = BTreeMap::new();
        let mut queue = std::collections::VecDeque::from([from]);
        while let Some(room) = queue.pop_front() {
            for (direction, target) in &self.rooms[&room].exits {
                if *target == from
                    || came_from.contains_key(target)
                    || !self.rooms.contains_key(target)
                {
                    continue;
                }
                came_from.insert(*target, (room, direction.clone()));
                if *target == to {
                    let mut steps = Vec::new();
                    let mut at = to;
                    while at != from {
                        let (before, direction) = came_from[&at].clone();
                        steps.push((before, direction));
                        at = before;
                    }
                    steps.reverse();
                    return Some(steps);
                }
                queue.push_back(*target);
            }
        }
        None
    }

    /// The commands that walk from `from` to `to`: each step's learned door
    /// commands, then its direction.
    pub fn walk_commands(&self, from: RoomId, to: RoomId) -> Option<Vec<String>> {
        let steps = self.path(from, to)?;
        let mut commands = Vec::new();
        for (room, direction) in steps {
            if let Some(door) = self.rooms[&room].doors.get(&direction) {
                commands.extend(door.iter().cloned());
            }
            commands.push(direction);
        }
        Some(commands)
    }

    /// Picks a grid position for a room seen for the first time.
    fn place(
        &self,
        id: RoomId,
        previous: Option<RoomId>,
        exits: &BTreeMap<String, RoomId>,
    ) -> Position {
        // Walked here: the previous room has an exit leading to this one.
        // A position off the grid (corrupt map file) skips to the next rule.
        if let Some(from) = previous.and_then(|p| self.rooms.get(&p)) {
            if let Some(position) = from
                .exits
                .iter()
                .filter(|(_, target)| **target == id)
                .find_map(|(direction, _)| from.position.offset(direction_offset(direction)?))
            {
                return position;
            }
            // The exit back to where we came from tells the same thing.
            if let Some(position) = exits
                .iter()
                .filter(|(_, target)| **target == from.id)
                .find_map(|(direction, _)| from.position.back(direction_offset(direction)?))
            {
                return position;
            }
        }
        // Arrived some other way (recall, portal): next to any known
        // neighbour, so separately explored pieces still join up.
        for (direction, target) in exits {
            if let (Some(step), Some(neighbour)) =
                (direction_offset(direction), self.rooms.get(target))
                && let Some(position) = neighbour.position.back(step)
            {
                return position;
            }
        }
        // Nothing known nearby: start a new island east of everything (or
        // west, if east is off the grid).
        let xs = || self.rooms.values().map(|room| room.position.x);
        match (xs().max(), xs().min()) {
            (Some(max_x), Some(min_x)) => Position {
                x: max_x
                    .checked_add(5)
                    .or_else(|| min_x.checked_sub(5))
                    .unwrap_or(0),
                y: 0,
                z: 0,
            },
            _ => Position::default(),
        }
    }

    /// Reads a map file. A missing file is an empty map; one over
    /// [`MAX_MAP_FILE_BYTES`] is an error.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        Self::load_limited(path, MAX_MAP_FILE_BYTES)
    }

    fn load_limited(path: &Path, limit: u64) -> std::io::Result<Self> {
        let file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new());
            }
            Err(error) => return Err(error),
        };
        if file.metadata()?.len() > limit {
            return Err(too_big(limit));
        }
        // Bounded again while reading, in case the file grows meanwhile.
        let text = read_capped(file, limit)?;
        let mut map: Self = serde_json::from_str(&text)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        if map.version > MAP_VERSION {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "map file version {} is newer than this Muddy understands ({MAP_VERSION})",
                    map.version
                ),
            ));
        }
        map.version = MAP_VERSION;
        map.dirty = false;
        Ok(map)
    }

    /// Writes the map, through a temporary file so a crash mid-write never
    /// leaves a half-written map behind.
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        self.write_to(path)?;
        self.dirty = false;
        Ok(())
    }

    /// Writes the map to `path` without marking it saved (for an extra
    /// copy, such as the one in a sync folder).
    pub fn write_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let temporary = temporary_path(path);
        let result =
            std::fs::write(&temporary, text).and_then(|()| std::fs::rename(&temporary, path));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }
}

/// A temporary file next to `path`, unique to this process and write, so
/// two writers (tabs, or two Muddy windows) never share one.
fn temporary_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("json.{}-{n}.tmp", std::process::id()))
}

/// Reads `reader` as UTF-8 text, failing if it is longer than `limit`.
fn read_capped(reader: impl Read, limit: u64) -> std::io::Result<String> {
    let mut text = String::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(too_big(limit));
    }
    Ok(text)
}

fn too_big(limit: u64) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!(
            "map file is larger than the {} MiB limit",
            limit / (1024 * 1024)
        ),
    )
}

/// The map file for a server: `<dir>/<host>_<port>.json`. Keyed by server,
/// not profile, because room numbers belong to the server.
pub fn map_path(dir: &Path, host: &str, port: u16) -> PathBuf {
    let name = crate::logging::file_safe(&format!("{}_{port}", host.trim().to_lowercase()));
    dir.join(format!("{name}.json"))
}

/// Grid step for a direction, or `None` for exits like `in` or `portal`.
pub fn direction_offset(direction: &str) -> Option<(i32, i32, i32)> {
    Some(match direction {
        "north" => (0, 1, 0),
        "south" => (0, -1, 0),
        "east" => (1, 0, 0),
        "west" => (-1, 0, 0),
        "northeast" => (1, 1, 0),
        "northwest" => (-1, 1, 0),
        "southeast" => (1, -1, 0),
        "southwest" => (-1, -1, 0),
        "up" => (0, 0, 1),
        "down" => (0, 0, -1),
        _ => return None,
    })
}

/// Whether a line from the server means a walk cannot go on: the way is
/// blocked, shut, or the player is fighting or worn out. These are the
/// ROM-family messages.
pub fn walk_blocked(line: &str) -> bool {
    const BLOCKERS: [&str; 10] = [
        "alas, you cannot go that way",
        "you can't go that way",
        "you cannot go that way",
        " is closed.",
        "too exhausted",
        "you are still fighting",
        "you need a boat",
        "you can't fly",
        "that room is private",
        "refuses to go that way",
    ];
    let line = line.to_lowercase();
    BLOCKERS.iter().any(|blocker| line.contains(blocker))
}

/// Most MUDs disconnect a player who sends the same line too many times in
/// a row (ROM-family servers force `quit` at 25). Routes with a run this
/// long that cannot be varied are not sent.
pub const REPEAT_LIMIT: usize = 20;

/// Makes repeated movement safe to send: a direction that repeats the line
/// before it is sent in its other spelling (`north`, `n`, `north`, ...),
/// which moves the same way but is a different line to the server, so its
/// repeat counter starts over. Returns the commands and the longest run of
/// identical lines left (compare with [`REPEAT_LIMIT`]).
pub fn vary_repeats(commands: &[String]) -> (Vec<String>, usize) {
    let mut out: Vec<String> = Vec::with_capacity(commands.len());
    for command in commands {
        let next = match (out.last(), other_spelling(command)) {
            (Some(last), Some(other)) if last == command => other,
            _ => command.clone(),
        };
        out.push(next);
    }
    let mut longest = 0;
    let mut run = 0;
    for (index, command) in out.iter().enumerate() {
        run = if index > 0 && out[index - 1] == *command {
            run + 1
        } else {
            1
        };
        longest = longest.max(run);
    }
    (out, longest)
}

/// `north` for `n` and `n` for `north` (any case); `None` for anything that
/// is not a compass direction.
fn other_spelling(command: &str) -> Option<String> {
    const PAIRS: [(&str, &str); 10] = [
        ("north", "n"),
        ("south", "s"),
        ("east", "e"),
        ("west", "w"),
        ("up", "u"),
        ("down", "d"),
        ("northeast", "ne"),
        ("northwest", "nw"),
        ("southeast", "se"),
        ("southwest", "sw"),
    ];
    let lower = command.trim().to_lowercase();
    PAIRS.iter().find_map(|(full, short)| {
        if lower == *full {
            Some(short.to_string())
        } else if lower == *short {
            Some(full.to_string())
        } else {
            None
        }
    })
}

/// The direction that leads back, for compass directions.
fn opposite(direction: &str) -> Option<String> {
    Some(
        match direction {
            "north" => "south",
            "south" => "north",
            "east" => "west",
            "west" => "east",
            "northeast" => "southwest",
            "southwest" => "northeast",
            "northwest" => "southeast",
            "southeast" => "northwest",
            "up" => "down",
            "down" => "up",
            _ => return None,
        }
        .to_string(),
    )
}

/// `open north`, `unlock gate`, `pick door`, including the abbreviations
/// MUDs accept (`op n`, `unl gate`).
fn is_door_command(command: &str) -> bool {
    let Some(verb) = command.split_whitespace().next() else {
        return false;
    };
    let verb = verb.to_lowercase();
    verb.len() >= 2
        && ["open", "unlock", "pick"]
            .iter()
            .any(|full| full.starts_with(&verb))
}

/// True if any word after the verb is a compass direction other than
/// `direction` (e.g. `open east` while walking north).
fn names_other_direction(command: &str, direction: &str) -> bool {
    command.split_whitespace().skip(1).any(|word| {
        let word = normalize_direction(word);
        direction_offset(&word).is_some() && word != direction
    })
}

/// Full lower-case direction name for the short forms servers use.
fn normalize_direction(direction: &str) -> String {
    let lower = direction.trim().to_lowercase();
    match lower.as_str() {
        "n" => "north",
        "s" => "south",
        "e" => "east",
        "w" => "west",
        "ne" => "northeast",
        "nw" => "northwest",
        "se" => "southeast",
        "sw" => "southwest",
        "u" => "up",
        "d" => "down",
        other => other,
    }
    .to_string()
}

/// A room number sent as a JSON number or as a numeric string.
fn room_number(value: &Value) -> Option<RoomId> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

/// The first of `keys` that holds a string, trimmed; empty if none.
fn text_field(data: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| data.get(*key).and_then(Value::as_str))
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// `{"north": 3702, "e": "3710"}` into normalized directions.
fn parse_exits(value: Option<&Value>) -> BTreeMap<String, RoomId> {
    let Some(Value::Object(exits)) = value else {
        return BTreeMap::new();
    };
    exits
        .iter()
        .filter_map(|(direction, target)| {
            Some((normalize_direction(direction), room_number(target)?))
        })
        .collect()
}

/// Serializes the room table as a JSON list (keys would have to be strings).
mod rooms_as_list {
    use std::collections::BTreeMap;

    use serde::{Deserialize, Deserializer, Serializer};

    use super::{Room, RoomId};

    pub fn serialize<S: Serializer>(
        rooms: &BTreeMap<RoomId, Room>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(rooms.values())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<RoomId, Room>, D::Error> {
        let list = Vec::<Room>::deserialize(deserializer)?;
        Ok(list.into_iter().map(|room| (room.id, room)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A `Room.Info` the way a ROM-family server sends it.
    fn room_info(num: i64, name: &str, exits: Value) -> Value {
        json!({
            "num": num,
            "name": name,
            "area": "Midgaard",
            "environment": "city",
            "exits": exits,
        })
    }

    #[test]
    fn first_room_starts_at_the_origin() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        let update = map.apply_room_info(&mut at, &room_info(701, "Temple", json!({"south": 702})));
        assert_eq!(update, Some(RoomUpdate::New(701)));
        let room = map.current(&at).unwrap();
        assert_eq!(room.name, "Temple");
        assert_eq!(room.area, "Midgaard");
        assert_eq!(room.environment, "city");
        assert_eq!(room.exits.get("south"), Some(&702));
        assert_eq!(room.position, Position::default());
        assert!(map.is_dirty());
    }

    #[test]
    fn walking_places_rooms_in_the_direction_taken() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2, "up": 3})));
        map.apply_room_info(&mut at, &room_info(2, "B", json!({"south": 1, "east": 4})));
        map.apply_room_info(&mut at, &room_info(4, "C", json!({"west": 2})));
        assert_eq!(map.room(2).unwrap().position, Position { x: 0, y: 1, z: 0 });
        assert_eq!(map.room(4).unwrap().position, Position { x: 1, y: 1, z: 0 });
        // Back to 1 and up: a new level.
        map.apply_room_info(&mut at, &room_info(2, "B", json!({"south": 1, "east": 4})));
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2, "up": 3})));
        map.apply_room_info(&mut at, &room_info(3, "Loft", json!({"down": 1})));
        assert_eq!(map.room(3).unwrap().position, Position { x: 0, y: 0, z: 1 });
    }

    #[test]
    fn the_exit_back_places_a_room_when_the_way_in_is_unknown() {
        // The previous room did not list the exit (a closed door, say), but
        // the new room's exit back to it does.
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(10, "Hall", json!({})));
        map.apply_room_info(&mut at, &room_info(11, "Closet", json!({"west": 10})));
        assert_eq!(
            map.room(11).unwrap().position,
            Position { x: 1, y: 0, z: 0 }
        );
    }

    #[test]
    fn a_known_room_keeps_its_place() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        map.apply_room_info(&mut at, &room_info(2, "B", json!({"south": 1})));
        // Arriving at 2 from somewhere unrelated does not move it.
        map.apply_room_info(&mut at, &room_info(99, "Elsewhere", json!({})));
        let update = map.apply_room_info(&mut at, &room_info(2, "B", json!({"south": 1})));
        assert_eq!(update, Some(RoomUpdate::Known(2)));
        assert_eq!(map.room(2).unwrap().position, Position { x: 0, y: 1, z: 0 });
    }

    #[test]
    fn exits_are_merged_never_dropped() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2, "east": 3})));
        // The east door is now closed, so the server leaves it out.
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        let exits = &map.room(1).unwrap().exits;
        assert_eq!(exits.get("east"), Some(&3));
        assert_eq!(exits.len(), 2);
    }

    #[test]
    fn revisiting_unchanged_room_does_not_dirty_the_map() {
        let dir = temp_dir("revisit");
        let path = dir.join("map.json");
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        map.save(&path).unwrap();
        assert!(!map.is_dirty());
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        assert!(!map.is_dirty());
        map.apply_room_info(&mut at, &room_info(1, "A renamed", json!({"north": 2})));
        assert!(map.is_dirty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn short_directions_and_string_numbers() {
        // IRE / Aardwolf style: short directions, sometimes string numbers,
        // `terrain` instead of `environment`.
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        let info = json!({
            "num": "12345",
            "name": "  A dusty road  ",
            "zone": "Wilds",
            "terrain": "road",
            "exits": {"n": 12346, "SE": "12350", "in": 20000, "bad": "x"},
        });
        assert_eq!(
            map.apply_room_info(&mut at, &info),
            Some(RoomUpdate::New(12345))
        );
        let room = map.room(12345).unwrap();
        assert_eq!(room.name, "A dusty road");
        assert_eq!(room.area, "Wilds");
        assert_eq!(room.environment, "road");
        assert_eq!(room.exits.get("north"), Some(&12346));
        assert_eq!(room.exits.get("southeast"), Some(&12350));
        assert_eq!(room.exits.get("in"), Some(&20000));
        assert!(!room.exits.contains_key("bad"));
    }

    #[test]
    fn unusable_room_info_is_ignored() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        assert_eq!(
            map.apply_room_info(&mut at, &json!({"name": "No number"})),
            None
        );
        assert_eq!(map.apply_room_info(&mut at, &json!({"num": "abc"})), None);
        assert_eq!(map.apply_room_info(&mut at, &json!("not an object")), None);
        assert!(map.is_empty());
        assert!(map.current(&at).is_none());
    }

    #[test]
    fn teleporting_joins_known_neighbours_or_starts_an_island() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"east": 2})));
        map.apply_room_info(&mut at, &room_info(2, "B", json!({"west": 1})));
        // Recall to an unrelated room: a new island away from the rest.
        map.apply_room_info(&mut at, &room_info(50, "Far", json!({"north": 51})));
        assert_eq!(
            map.room(50).unwrap().position,
            Position { x: 6, y: 0, z: 0 }
        );
        // Portal into a room whose north exit leads to known room 2.
        map.apply_room_info(&mut at, &room_info(60, "Below B", json!({"north": 2})));
        assert_eq!(
            map.room(60).unwrap().position,
            Position { x: 1, y: -1, z: 0 }
        );
    }

    #[test]
    fn clear_current_stops_false_links() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        at.clear();
        // After a reconnect we land in 2. We did not walk there from 1, so
        // 1's north exit must not place it; with no exits of its own to a
        // known room, it starts an island.
        map.apply_room_info(&mut at, &room_info(2, "B", json!({})));
        assert_eq!(map.room(2).unwrap().position, Position { x: 5, y: 0, z: 0 });
    }

    #[test]
    fn notes() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({})));
        assert!(map.set_note(1, "veins spawn here"));
        assert!(!map.set_note(2, "unknown room"));
        assert_eq!(map.room(1).unwrap().note, "veins spawn here");
    }

    /// Town Square (1) north to Road (2) north to Gate (3); Square east to
    /// Market (4), Market north to Alley (5), Alley north to Gate (3).
    fn town() -> WorldMap {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        for (num, exits) in [
            (1, json!({"north": 2, "east": 4})),
            (2, json!({"south": 1, "north": 3})),
            (3, json!({"south": 2})),
            (2, json!({"south": 1, "north": 3})),
            (1, json!({"north": 2, "east": 4})),
            (4, json!({"west": 1, "north": 5})),
            (5, json!({"south": 4, "north": 3})),
        ] {
            map.apply_room_info(&mut at, &room_info(num, "Room", exits));
        }
        map
    }

    #[test]
    fn shortest_known_path() {
        let map = town();
        let directions = |from, to| -> Option<Vec<String>> {
            map.path(from, to)
                .map(|steps| steps.into_iter().map(|(_, d)| d).collect())
        };
        assert_eq!(directions(1, 3).unwrap(), ["north", "north"]);
        assert_eq!(directions(5, 1).unwrap(), ["south", "west"]);
        assert_eq!(directions(3, 3).unwrap(), Vec::<String>::new());
        // Room 3 only knows its south exit, which is the only way out.
        assert_eq!(directions(3, 4).unwrap(), ["south", "south", "east"]);
        assert!(directions(1, 999).is_none(), "unknown room");
    }

    #[test]
    fn no_path_through_unvisited_rooms() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        // 2 was never visited, so 3 (reached by recall) is unreachable.
        map.apply_room_info(&mut at, &room_info(3, "C", json!({"south": 2})));
        assert!(map.path(1, 3).is_none());
    }

    #[test]
    fn door_commands_are_learned_and_replayed() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        // The gate north is closed, so the server leaves it out.
        map.apply_room_info(&mut at, &room_info(1, "Yard", json!({"east": 9})));
        at.note_command("say hello");
        at.note_command("unl gate");
        at.note_command("open north");
        at.note_command("north");
        // Only the new room's exit back tells us the way.
        map.apply_room_info(&mut at, &room_info(2, "Garden", json!({"south": 1})));
        let yard = map.room(1).unwrap();
        assert_eq!(yard.exits.get("north"), Some(&2), "exit learned");
        assert_eq!(yard.doors["north"], ["unl gate", "open north"]);
        assert_eq!(
            map.walk_commands(1, 2).unwrap(),
            ["unl gate", "open north", "north"]
        );
        // Walking back without door commands leaves no door on that exit.
        map.apply_room_info(
            &mut at,
            &room_info(1, "Yard", json!({"east": 9, "north": 2})),
        );
        assert!(map.room(2).unwrap().doors.is_empty());
    }

    #[test]
    fn door_commands_for_a_later_step_wait_for_it() {
        // Sent in one burst: open north, north, open east, east.
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        for command in ["open north", "north", "open east", "east"] {
            at.note_command(command);
        }
        map.apply_room_info(&mut at, &room_info(2, "B", json!({"south": 1, "east": 3})));
        map.apply_room_info(&mut at, &room_info(3, "C", json!({"west": 2})));
        assert_eq!(map.room(1).unwrap().doors["north"], ["open north"]);
        assert_eq!(map.room(2).unwrap().doors["east"], ["open east"]);
    }

    #[test]
    fn teleporting_drops_pending_door_commands() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        at.note_command("open north");
        map.apply_room_info(&mut at, &room_info(50, "Temple", json!({})));
        assert!(map.room(1).unwrap().doors.is_empty());
        // Nothing left over for the next real step either.
        map.apply_room_info(&mut at, &room_info(51, "Steps", json!({"south": 50})));
        assert!(map.room(50).unwrap().doors.is_empty());
    }

    #[test]
    fn lines_that_stop_a_walk() {
        for line in [
            "Alas, you cannot go that way.",
            "The gate is closed.",
            "You are too exhausted to move another step.",
            "No way!  You are still fighting!",
            "You need a boat to go there.",
            "Your mount subbornly refuses to go that way.",
        ] {
            assert!(walk_blocked(line), "{line}");
        }
        for line in [
            "Town Square",
            "Exits: north east",
            "The gate is open.",
            "A guard says 'Closed for the night.'",
        ] {
            assert!(!walk_blocked(line), "{line}");
        }
    }

    #[test]
    fn repeated_directions_alternate_spellings() {
        let strings = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let walk = strings(&["north"; 30]);
        let (varied, longest) = vary_repeats(&walk);
        assert_eq!(&varied[..4], ["north", "n", "north", "n"]);
        assert_eq!(longest, 1);
        assert_eq!(varied.len(), 30);

        // Short forms swap to full names; non-repeats are left alone.
        let (varied, _) = vary_repeats(&strings(&["e", "e", "open door", "e", "up", "up"]));
        assert_eq!(varied, ["e", "east", "open door", "e", "up", "u"]);

        // Lines with no other spelling stay as they are and are counted.
        let (varied, longest) = vary_repeats(&strings(&["kill rat"; 21]));
        assert_eq!(varied, strings(&["kill rat"; 21]));
        assert!(longest >= REPEAT_LIMIT);
        assert_eq!(vary_repeats(&[]).1, 0);
    }

    #[test]
    fn door_command_words() {
        for yes in ["open north", "OP n", "unlock gate", "unl door", "pick lock"] {
            assert!(is_door_command(yes), "{yes}");
        }
        for no in ["north", "o north", "say open", "", "opened"] {
            assert!(!is_door_command(no), "{no}");
        }
    }

    #[test]
    fn merging_another_machines_rooms_lines_them_up() {
        // Desktop: started at 50, recalled to 1 (an island at x = 5), then
        // walked north to 2.
        let mut desktop = WorldMap::new();
        let mut at = Cursor::default();
        desktop.apply_room_info(&mut at, &room_info(50, "Start", json!({})));
        desktop.apply_room_info(&mut at, &room_info(1, "Square", json!({"north": 2})));
        desktop.apply_room_info(&mut at, &room_info(2, "Road", json!({"south": 1})));
        assert_eq!(desktop.room(1).unwrap().position.x, 5);

        // Laptop: started at 1 (its origin), walked east through a door to
        // 3, then on to 4; and has an unconnected room 90.
        let mut laptop = WorldMap::new();
        let mut at = Cursor::default();
        laptop.apply_room_info(&mut at, &room_info(1, "Square", json!({"north": 2})));
        at.note_command("open east");
        laptop.apply_room_info(
            &mut at,
            &room_info(3, "Gate", json!({"west": 1, "east": 4})),
        );
        laptop.apply_room_info(&mut at, &room_info(4, "Field", json!({"west": 3})));
        laptop.apply_room_info(&mut at, &room_info(90, "Far", json!({})));
        laptop.set_note(1, "fountain");

        let added = desktop.merge(&laptop);
        assert_eq!(added, 3);
        let square = desktop.room(1).unwrap().position;
        // In the desktop's own layout, east of its Square, in a chain.
        assert_eq!(
            desktop.room(3).unwrap().position,
            square.offset((1, 0, 0)).unwrap()
        );
        assert_eq!(
            desktop.room(4).unwrap().position,
            square.offset((2, 0, 0)).unwrap()
        );
        // The learned door and the exit came along; the note filled in.
        assert_eq!(desktop.room(1).unwrap().exits.get("east"), Some(&3));
        assert_eq!(desktop.room(1).unwrap().doors["east"], ["open east"]);
        assert_eq!(desktop.room(1).unwrap().note, "fountain");
        // The unconnected room went clear of everything else.
        let far = desktop.room(90).unwrap().position.x;
        assert!(
            desktop
                .rooms()
                .filter(|r| r.id != 90)
                .all(|r| r.position.x < far)
        );
        assert!(desktop.is_dirty());

        // Merging again changes nothing.
        let mut saved = desktop.clone();
        saved.dirty = false;
        assert_eq!(saved.merge(&laptop), 0);
        assert!(!saved.is_dirty());
    }

    #[test]
    fn folders_hold_routes_and_the_same_name_twice() {
        let route = |folder: &str, name: &str| Location {
            name: name.into(),
            from: None,
            to: None,
            commands: vec!["north".into()],
            note: String::new(),
            folder: folder.into(),
        };
        let mut map = WorldMap::new();
        assert!(map.add_folder("Geneva"));
        assert!(!map.add_folder(" geneva "), "already there");
        map.save_location(route("", "Moonlit Lake"));
        map.save_location(route("Chester", "Black Forest"));
        map.save_location(route("Geneva", "Black Forest"));
        assert_eq!(map.locations().len(), 2 + 1);
        assert_eq!(map.folders(), ["Geneva", "Chester"]);
        assert!(map.location("geneva/black forest").is_some());
        assert!(map.location("Chester/Black Forest").is_some());
        assert!(map.location("moonlit lake").is_some());

        // An empty folder can go; one with routes cannot.
        assert!(map.add_folder("Venice"));
        assert!(map.remove_folder("venice"));
        assert!(!map.remove_folder("Geneva"));

        // Filing unfiled routes moves them, leaving a mark for the old key.
        assert_eq!(map.file_unfiled("Chester"), 1);
        assert!(map.location("moonlit lake").is_none());
        assert!(map.location("chester/moonlit lake").is_some());
        assert!(map.deleted_locations.contains_key("moonlit lake"));
        assert_eq!(map.file_unfiled("Chester"), 0);

        // Another computer still has the unfiled copy: it does not return,
        // and folders made there arrive here.
        let mut laptop = WorldMap::new();
        laptop.save_location(route("", "Moonlit Lake"));
        laptop.location_times.insert("moonlit lake".into(), 1);
        laptop.add_folder("Figueres");
        map.merge(&laptop);
        assert!(map.location("moonlit lake").is_none());
        assert!(map.folders().contains(&"Figueres".to_string()));
    }

    #[test]
    fn merging_locations_keeps_the_newest_and_honours_deletes() {
        let route = |name: &str, step: &str| Location {
            name: name.into(),
            from: None,
            to: None,
            commands: vec!["recall".into(), step.into()],
            note: String::new(),
            folder: String::new(),
        };
        let mut desktop = WorldMap::new();
        let mut laptop = WorldMap::new();
        for map in [&mut desktop, &mut laptop] {
            map.save_location(route("Lake", "south"));
            map.save_location(route("Crypt", "down"));
            map.save_location(route("Mill", "east"));
        }
        // Make the clocks explicit: everything saved at time 100.
        for map in [&mut desktop, &mut laptop] {
            for time in map.location_times.values_mut() {
                *time = 100;
            }
        }
        // Laptop edits Lake later; desktop deletes Crypt later; laptop
        // renames Mill to Old Mill; desktop adds Pit.
        laptop.save_location(route("Lake", "north"));
        laptop.location_times.insert("lake".into(), 200);
        desktop.remove_location("Crypt");
        desktop.deleted_locations.insert("crypt".into(), 300);
        let mut renamed = route("Old Mill", "east");
        renamed.note = "renamed".into();
        laptop.update_location("Mill", renamed);
        laptop.location_times.insert("old mill".into(), 400);
        laptop.deleted_locations.insert("mill".into(), 400);
        desktop.save_location(route("Pit", "west"));

        let mut merged = desktop.clone();
        merged.merge(&laptop);
        let names: Vec<&str> = merged.locations().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Lake", "Pit", "Old Mill"]);
        assert_eq!(merged.location("Lake").unwrap().commands[1], "north");

        // The other way round gives the same set (Crypt stays deleted).
        let mut other_way = laptop.clone();
        other_way.merge(&desktop);
        let mut names: Vec<&str> = other_way
            .locations()
            .iter()
            .map(|l| l.name.as_str())
            .collect();
        names.sort();
        assert_eq!(names, ["Lake", "Old Mill", "Pit"]);
        assert_eq!(other_way.location("Lake").unwrap().commands[1], "north");

        // A route saved again after being deleted comes back.
        let mut readded = merged.clone();
        readded.save_location(route("Crypt", "down"));
        let mut stale = desktop.clone();
        stale.merge(&readded);
        assert!(stale.location("Crypt").is_some());
    }

    #[test]
    fn two_players_share_one_map() {
        // Alts in two tabs: one map, two cursors.
        let mut map = WorldMap::new();
        let (mut main, mut alt) = (Cursor::default(), Cursor::default());
        map.apply_room_info(&mut main, &room_info(1, "Square", json!({"north": 2})));
        map.apply_room_info(&mut alt, &room_info(50, "Temple", json!({"east": 51})));
        // The alt has a door command pending; the main walks north.
        alt.note_command("open east");
        map.apply_room_info(&mut main, &room_info(2, "Road", json!({"south": 1})));
        assert_eq!(map.current(&main).unwrap().id, 2);
        assert_eq!(map.current(&alt).unwrap().id, 50);
        // The main's step placed Road north of Square and took no door.
        assert_eq!(map.room(2).unwrap().position, Position { x: 0, y: 1, z: 0 });
        assert!(map.room(1).unwrap().doors.is_empty());
        // The alt's step uses the alt's own door command and position.
        map.apply_room_info(&mut alt, &room_info(51, "Gate", json!({"west": 50})));
        assert_eq!(map.room(50).unwrap().doors["east"], ["open east"]);
        assert_eq!(
            map.room(51).unwrap().position,
            map.room(50).unwrap().position.offset((1, 0, 0)).unwrap()
        );
        // Both see everything either one mapped.
        assert_eq!(map.len(), 4);
    }

    #[test]
    fn editing_and_renaming_locations() {
        let route = |name: &str, commands: &[&str]| Location {
            name: name.into(),
            from: Some(701),
            to: Some(900),
            commands: commands.iter().map(|c| c.to_string()).collect(),
            note: String::new(),
            folder: String::new(),
        };
        let mut map = WorldMap::new();
        map.save_location(route("Lake", &["recall", "south"]));
        map.save_location(route("Crypt", &["recall", "down"]));

        // Edit commands and rename; it keeps its place in the list.
        assert!(map.update_location("lake", route("Moonlit Lake", &["recall", "s", "w"])));
        assert_eq!(map.locations()[0].name, "Moonlit Lake");
        assert_eq!(map.locations()[0].commands, ["recall", "s", "w"]);
        assert!(map.location("Lake").is_none());

        // Renaming onto another route is refused; changing case is not.
        assert!(map.location_key_taken("crypt", "Moonlit Lake"));
        assert!(!map.location_key_taken("MOONLIT LAKE", "Moonlit Lake"));
        assert!(!map.update_location("Moonlit Lake", route("Crypt", &["north"])));
        assert!(map.update_location("Moonlit Lake", route("MOONLIT LAKE", &["north"])));
        assert_eq!(map.locations().len(), 2);

        // Empty edits and missing originals are refused.
        assert!(!map.update_location("Crypt", route("Crypt", &[])));
        assert!(!map.update_location("Crypt", route(" ", &["north"])));
        assert!(!map.update_location("Gone", route("Gone", &["north"])));
    }

    #[test]
    fn recording_and_saving_locations() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(701, "Temple", json!({"south": 702})));
        let mut recorder = RouteRecorder::start(map.current(&at).map(|room| room.id));
        for command in ["south", "  ", "unlock gate", "open south", "south "] {
            recorder.push(command);
        }
        assert_eq!(recorder.commands().len(), 4);
        map.apply_room_info(&mut at, &room_info(900, "Crypt entrance", json!({})));
        let route = recorder.finish(" Crypt ", map.current(&at).map(|room| room.id));
        assert_eq!(route.name, "Crypt");
        assert_eq!(route.from, Some(701));
        assert_eq!(route.to, Some(900));
        assert_eq!(
            route.commands,
            ["south", "unlock gate", "open south", "south"]
        );
        assert!(map.save_location(route));

        // Same name, any case: replaced, not duplicated.
        let shorter = RouteRecorder {
            from: Some(701),
            commands: vec!["recall".into(), "south".into()],
        }
        .finish("crypt", Some(900));
        assert!(map.save_location(shorter));
        assert_eq!(map.locations().len(), 1);
        assert_eq!(map.location("CRYPT").unwrap().commands.len(), 2);

        // Nameless or empty routes are refused.
        assert!(!map.save_location(RouteRecorder::start(None).finish("x", None)));
        let nameless = RouteRecorder {
            from: None,
            commands: vec!["north".into()],
        }
        .finish("  ", None);
        assert!(!map.save_location(nameless));

        assert!(map.remove_location("Crypt"));
        assert!(!map.remove_location("Crypt"));
        assert!(map.locations().is_empty());
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = temp_dir("roundtrip");
        let path = map_path(&dir, "Mud.Example.com", 6666);
        assert_eq!(path.file_name().unwrap(), "mud.example.com_6666.json");

        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room_info(1, "A", json!({"north": 2})));
        map.apply_room_info(&mut at, &room_info(2, "B", json!({"south": 1})));
        map.set_note(2, "quest master");
        map.save_location(Location {
            name: "Up north".into(),
            from: Some(1),
            to: Some(2),
            commands: vec!["north".into()],
            note: "Levels 1-10".into(),
            folder: "Chester".into(),
        });
        map.save(&path).unwrap();
        assert!(!map.is_dirty());
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftovers, 0, "temporary file left behind");

        let loaded = WorldMap::load(&path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.room(2), map.room(2));
        assert_eq!(loaded.locations(), map.locations());
        assert!(!loaded.is_dirty());
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn loading_missing_corrupt_and_future_files() {
        let dir = temp_dir("load");
        assert!(WorldMap::load(&dir.join("none.json")).unwrap().is_empty());

        let corrupt = dir.join("corrupt.json");
        std::fs::write(&corrupt, "{ not json").unwrap();
        let error = WorldMap::load(&corrupt).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);

        let future = dir.join("future.json");
        std::fs::write(&future, r#"{"version": 99, "rooms": []}"#).unwrap();
        let error = WorldMap::load(&future).unwrap_err();
        assert!(error.to_string().contains("newer"));
        std::fs::remove_dir_all(dir).ok();
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muddy-mapper-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // --- Corrupt or hostile map files ------------------------------------

    /// A map with room `id` (no exits) at `x`, as a corrupt file could have.
    fn room_at(map: &mut WorldMap, id: RoomId, x: i32, exits: Value) {
        map.apply_room_info(&mut Cursor::default(), &room_info(id, "R", exits));
        map.rooms.get_mut(&id).unwrap().position.x = x;
    }

    #[test]
    fn positions_at_the_grid_edge_do_not_wrap() {
        let edge = Position {
            x: i32::MAX,
            y: i32::MIN,
            z: 0,
        };
        assert_eq!(edge.offset((1, 0, 0)), None);
        assert_eq!(edge.offset((0, -1, 0)), None);
        assert_eq!(edge.back((-1, 0, 0)), None);
        assert_eq!(edge.back((0, 1, 0)), None);
        assert_eq!(
            edge.offset((-1, 1, 1)),
            Some(Position {
                x: i32::MAX - 1,
                y: i32::MIN + 1,
                z: 1
            })
        );
    }

    #[test]
    fn live_mapping_next_to_a_room_at_the_edge_does_not_overflow() {
        let mut map = WorldMap::new();
        room_at(&mut map, 1, i32::MAX, json!({}));
        // Room 2 is east of room 1, which is already at the east edge: it
        // falls back to a new island, west because east is off the grid.
        map.apply_room_info(
            &mut Cursor::default(),
            &room_info(2, "Beyond", json!({"west": 1})),
        );
        assert_eq!(map.room(2).unwrap().position.x, i32::MAX - 5);
    }

    #[test]
    fn merge_skips_incoming_rooms_that_would_land_off_the_grid() {
        let mut ours = WorldMap::new();
        room_at(&mut ours, 1, 0, json!({}));
        let mut theirs = WorldMap::new();
        room_at(&mut theirs, 10, i32::MIN, json!({}));
        room_at(&mut theirs, 11, i32::MAX, json!({}));
        let outcome = ours.merge_report(&theirs);
        // Shifted clear of room 1: 10 lands at 5; 11 would be off the grid.
        assert_eq!(
            outcome,
            MergeOutcome {
                added: 1,
                skipped: vec![11]
            }
        );
        assert_eq!(ours.room(10).unwrap().position.x, 5);
        assert!(ours.room(11).is_none());
        assert!(ours.is_dirty());
    }

    #[test]
    fn merge_skips_rooms_when_our_map_is_at_the_edge() {
        let mut ours = WorldMap::new();
        room_at(&mut ours, 1, i32::MAX, json!({}));
        ours.dirty = false;
        let mut theirs = WorldMap::new();
        room_at(&mut theirs, 2, 0, json!({}));
        assert_eq!(
            ours.merge_report(&theirs),
            MergeOutcome {
                added: 0,
                skipped: vec![2]
            }
        );
        assert!(ours.room(2).is_none());
        assert!(!ours.is_dirty());
    }

    #[test]
    fn merge_next_to_a_room_at_the_edge_does_not_overflow() {
        let mut ours = WorldMap::new();
        room_at(&mut ours, 1, i32::MAX, json!({"east": 2}));
        let mut theirs = WorldMap::new();
        room_at(&mut theirs, 2, 0, json!({"west": 1}));
        // Both exits put room 2 off the grid, and the island shift too.
        let outcome = ours.merge_report(&theirs);
        assert_eq!(outcome.skipped, vec![2]);
        assert!(ours.room(2).is_none());
    }

    /// A long chain of new rooms in the worst order for the placement
    /// passes (each pass can place only one more room). Cubic in the room
    /// count before merge looked neighbours up instead of scanning every
    /// room on every pass.
    #[test]
    fn merging_a_long_chain_in_the_worst_order_places_every_room() {
        const N: i64 = 2_000;
        let mut ours = WorldMap::new();
        room_at(&mut ours, 5_000, 0, json!({}));
        let mut theirs = WorldMap::new();
        for id in 1..=N {
            let west = if id == N { 5_000 } else { id + 1 };
            room_at(&mut theirs, id, 0, json!({"west": west}));
        }
        assert_eq!(ours.merge(&theirs), N as usize);
        for id in [1, 2, N / 2, N] {
            assert_eq!(
                ours.room(id).unwrap().position.x as i64,
                N - id + 1,
                "room {id}"
            );
        }
    }

    #[test]
    fn map_file_at_the_size_limit_loads_and_over_it_is_refused() {
        let dir = temp_dir("size-limit");
        let path = dir.join("s_1.json");
        let mut map = WorldMap::new();
        map.apply_room_info(&mut Cursor::default(), &room_info(1, "A", json!({})));
        map.save(&path).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();

        assert_eq!(WorldMap::load_limited(&path, size).unwrap().len(), 1);
        let error = WorldMap::load_limited(&path, size - 1).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("larger than"), "{error}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn oversized_map_file_is_refused_without_reading_it() {
        let dir = temp_dir("oversized");
        let path = dir.join("s_1.json");
        // Sparse: takes no real disk space.
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_MAP_FILE_BYTES + 1).unwrap();
        drop(file);
        let error = WorldMap::load(&path).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("64 MiB"), "{error}");
        std::fs::remove_dir_all(dir).ok();
    }

    /// A file that keeps growing while it is read cannot make the read
    /// unbounded.
    #[test]
    fn reading_stops_at_the_limit_even_if_the_file_keeps_growing() {
        let endless = std::io::repeat(b' ');
        let error = read_capped(endless, 1024).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(read_capped(&b"{}"[..], 2).unwrap(), "{}");
    }

    #[test]
    fn temporary_files_are_unique_per_write() {
        let path = Path::new("maps/s_1.json");
        let (a, b) = (temporary_path(path), temporary_path(path));
        assert_ne!(a, b);
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("s_1.json."), "{name}");
        assert!(name.ends_with(".tmp"), "{name}");
        assert!(name.contains(&std::process::id().to_string()), "{name}");
    }

    #[test]
    fn a_failed_write_cleans_up_and_leaves_the_destination_alone() {
        let dir = temp_dir("failed-write");
        // A folder where the map file should be: the final rename fails.
        let path = dir.join("s_1.json");
        std::fs::create_dir_all(path.join("keep")).unwrap();
        assert!(WorldMap::new().write_to(&path).is_err());
        assert!(path.join("keep").is_dir(), "destination untouched");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn concurrent_writers_never_corrupt_the_map() {
        let dir = temp_dir("concurrent-write");
        let path = dir.join("s_1.json");
        let mut map = WorldMap::new();
        for id in 1..=200 {
            map.apply_room_info(&mut Cursor::default(), &room_info(id, "R", json!({})));
        }
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..20 {
                        // A rename may lose a race on some systems; the file
                        // must still never be half-written.
                        let _ = map.write_to(&path);
                    }
                });
            }
        });
        assert_eq!(WorldMap::load(&path).unwrap().len(), 200);
        std::fs::remove_dir_all(dir).ok();
    }
}
