//! Automatic mapper: builds a map of the world from GMCP `Room.Info`.
//!
//! Every time the server says which room we are in, the room is stored by its
//! number together with its name, area, terrain and exits. A room seen for
//! the first time gets a grid position next to the room we came from, in the
//! direction of the exit we took, so the map lays itself out as we walk.
//!
//! No drawing here: the map is plain data, saved as JSON per server
//! (`<config>/maps/<host>_<port>.json`), and tested without the GUI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod speedwalk;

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
    pub fn offset(self, (dx, dy, dz): (i32, i32, i32)) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            z: self.z + dz,
        }
    }

    fn back(self, (dx, dy, dz): (i32, i32, i32)) -> Self {
        self.offset((-dx, -dy, -dz))
    }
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
    /// Changed since the last save.
    #[serde(skip)]
    dirty: bool,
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

    /// The saved route with this name (ignoring case).
    pub fn location(&self, name: &str) -> Option<&Location> {
        let name = name.trim();
        self.locations
            .iter()
            .find(|location| location.name.eq_ignore_ascii_case(name))
    }

    /// Saves a route, replacing one with the same name. Routes without a
    /// name or without commands are refused (returns false).
    pub fn save_location(&mut self, location: Location) -> bool {
        if location.name.trim().is_empty() || location.commands.is_empty() {
            return false;
        }
        match self
            .locations
            .iter_mut()
            .find(|old| old.name.eq_ignore_ascii_case(location.name.trim()))
        {
            Some(old) => *old = location,
            None => self.locations.push(location),
        }
        self.dirty = true;
        true
    }

    /// Deletes a saved route. Returns false if there was none by that name.
    pub fn remove_location(&mut self, name: &str) -> bool {
        let before = self.locations.len();
        self.locations
            .retain(|location| !location.name.eq_ignore_ascii_case(name.trim()));
        let removed = self.locations.len() != before;
        self.dirty |= removed;
        removed
    }

    /// Replaces the route called `original` with an edited one, which may
    /// have a new name; it keeps its place in the list. Refused (false) if
    /// the edit has no name or no commands, if `original` is gone, or if the
    /// new name belongs to a different route (that one would be lost).
    pub fn update_location(&mut self, original: &str, location: Location) -> bool {
        let name = location.name.trim();
        if name.is_empty() || location.commands.is_empty() {
            return false;
        }
        let Some(index) = self
            .locations
            .iter()
            .position(|old| old.name.eq_ignore_ascii_case(original.trim()))
        else {
            return false;
        };
        let clash = self
            .locations
            .iter()
            .enumerate()
            .any(|(i, other)| i != index && other.name.eq_ignore_ascii_case(name));
        if clash {
            return false;
        }
        if self.locations[index] != location {
            self.locations[index] = location;
            self.dirty = true;
        }
        true
    }

    /// True if a route other than `except` already uses `name`.
    pub fn location_name_taken(&self, name: &str, except: &str) -> bool {
        self.locations.iter().any(|location| {
            location.name.eq_ignore_ascii_case(name.trim())
                && !location.name.eq_ignore_ascii_case(except.trim())
        })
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
        if let Some(from) = previous.and_then(|p| self.rooms.get(&p)) {
            if let Some(step) = from
                .exits
                .iter()
                .filter(|(_, target)| **target == id)
                .find_map(|(direction, _)| direction_offset(direction))
            {
                return from.position.offset(step);
            }
            // The exit back to where we came from tells the same thing.
            if let Some(step) = exits
                .iter()
                .filter(|(_, target)| **target == from.id)
                .find_map(|(direction, _)| direction_offset(direction))
            {
                return from.position.back(step);
            }
        }
        // Arrived some other way (recall, portal): next to any known
        // neighbour, so separately explored pieces still join up.
        for (direction, target) in exits {
            if let (Some(step), Some(neighbour)) =
                (direction_offset(direction), self.rooms.get(target))
            {
                return neighbour.position.back(step);
            }
        }
        // Nothing known nearby: start a new island east of everything.
        match self.rooms.values().map(|room| room.position.x).max() {
            Some(max_x) => Position {
                x: max_x + 5,
                y: 0,
                z: 0,
            },
            None => Position::default(),
        }
    }

    /// Reads a map file. A missing file is an empty map.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::new());
            }
            Err(error) => return Err(error),
        };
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
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, text)?;
        std::fs::rename(&temporary, path)?;
        self.dirty = false;
        Ok(())
    }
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

    /// A `Room.Info` the way Haven of the Embraced sends it.
    fn haven(num: i64, name: &str, exits: Value) -> Value {
        json!({
            "num": num,
            "name": name,
            "area": "Haven",
            "environment": "city",
            "exits": exits,
        })
    }

    #[test]
    fn first_room_starts_at_the_origin() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        let update = map.apply_room_info(&mut at, &haven(701, "Temple", json!({"south": 702})));
        assert_eq!(update, Some(RoomUpdate::New(701)));
        let room = map.current(&at).unwrap();
        assert_eq!(room.name, "Temple");
        assert_eq!(room.area, "Haven");
        assert_eq!(room.environment, "city");
        assert_eq!(room.exits.get("south"), Some(&702));
        assert_eq!(room.position, Position::default());
        assert!(map.is_dirty());
    }

    #[test]
    fn walking_places_rooms_in_the_direction_taken() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2, "up": 3})));
        map.apply_room_info(&mut at, &haven(2, "B", json!({"south": 1, "east": 4})));
        map.apply_room_info(&mut at, &haven(4, "C", json!({"west": 2})));
        assert_eq!(map.room(2).unwrap().position, Position { x: 0, y: 1, z: 0 });
        assert_eq!(map.room(4).unwrap().position, Position { x: 1, y: 1, z: 0 });
        // Back to 1 and up: a new level.
        map.apply_room_info(&mut at, &haven(2, "B", json!({"south": 1, "east": 4})));
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2, "up": 3})));
        map.apply_room_info(&mut at, &haven(3, "Loft", json!({"down": 1})));
        assert_eq!(map.room(3).unwrap().position, Position { x: 0, y: 0, z: 1 });
    }

    #[test]
    fn the_exit_back_places_a_room_when_the_way_in_is_unknown() {
        // The previous room did not list the exit (a closed door, say), but
        // the new room's exit back to it does.
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(10, "Hall", json!({})));
        map.apply_room_info(&mut at, &haven(11, "Closet", json!({"west": 10})));
        assert_eq!(
            map.room(11).unwrap().position,
            Position { x: 1, y: 0, z: 0 }
        );
    }

    #[test]
    fn a_known_room_keeps_its_place() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        map.apply_room_info(&mut at, &haven(2, "B", json!({"south": 1})));
        // Arriving at 2 from somewhere unrelated does not move it.
        map.apply_room_info(&mut at, &haven(99, "Elsewhere", json!({})));
        let update = map.apply_room_info(&mut at, &haven(2, "B", json!({"south": 1})));
        assert_eq!(update, Some(RoomUpdate::Known(2)));
        assert_eq!(map.room(2).unwrap().position, Position { x: 0, y: 1, z: 0 });
    }

    #[test]
    fn exits_are_merged_never_dropped() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2, "east": 3})));
        // The east door is now closed, so the server leaves it out.
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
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
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        map.save(&path).unwrap();
        assert!(!map.is_dirty());
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        assert!(!map.is_dirty());
        map.apply_room_info(&mut at, &haven(1, "A renamed", json!({"north": 2})));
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
        map.apply_room_info(&mut at, &haven(1, "A", json!({"east": 2})));
        map.apply_room_info(&mut at, &haven(2, "B", json!({"west": 1})));
        // Recall to an unrelated room: a new island away from the rest.
        map.apply_room_info(&mut at, &haven(50, "Far", json!({"north": 51})));
        assert_eq!(
            map.room(50).unwrap().position,
            Position { x: 6, y: 0, z: 0 }
        );
        // Portal into a room whose north exit leads to known room 2.
        map.apply_room_info(&mut at, &haven(60, "Below B", json!({"north": 2})));
        assert_eq!(
            map.room(60).unwrap().position,
            Position { x: 1, y: -1, z: 0 }
        );
    }

    #[test]
    fn clear_current_stops_false_links() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        at.clear();
        // After a reconnect we land in 2. We did not walk there from 1, so
        // 1's north exit must not place it; with no exits of its own to a
        // known room, it starts an island.
        map.apply_room_info(&mut at, &haven(2, "B", json!({})));
        assert_eq!(map.room(2).unwrap().position, Position { x: 5, y: 0, z: 0 });
    }

    #[test]
    fn notes() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({})));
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
            map.apply_room_info(&mut at, &haven(num, "Room", exits));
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
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        // 2 was never visited, so 3 (reached by recall) is unreachable.
        map.apply_room_info(&mut at, &haven(3, "C", json!({"south": 2})));
        assert!(map.path(1, 3).is_none());
    }

    #[test]
    fn door_commands_are_learned_and_replayed() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        // The gate north is closed, so the server leaves it out.
        map.apply_room_info(&mut at, &haven(1, "Yard", json!({"east": 9})));
        at.note_command("say hello");
        at.note_command("unl gate");
        at.note_command("open north");
        at.note_command("north");
        // Only the new room's exit back tells us the way.
        map.apply_room_info(&mut at, &haven(2, "Garden", json!({"south": 1})));
        let yard = map.room(1).unwrap();
        assert_eq!(yard.exits.get("north"), Some(&2), "exit learned");
        assert_eq!(yard.doors["north"], ["unl gate", "open north"]);
        assert_eq!(
            map.walk_commands(1, 2).unwrap(),
            ["unl gate", "open north", "north"]
        );
        // Walking back without door commands leaves no door on that exit.
        map.apply_room_info(&mut at, &haven(1, "Yard", json!({"east": 9, "north": 2})));
        assert!(map.room(2).unwrap().doors.is_empty());
    }

    #[test]
    fn door_commands_for_a_later_step_wait_for_it() {
        // Sent in one burst: open north, north, open east, east.
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        for command in ["open north", "north", "open east", "east"] {
            at.note_command(command);
        }
        map.apply_room_info(&mut at, &haven(2, "B", json!({"south": 1, "east": 3})));
        map.apply_room_info(&mut at, &haven(3, "C", json!({"west": 2})));
        assert_eq!(map.room(1).unwrap().doors["north"], ["open north"]);
        assert_eq!(map.room(2).unwrap().doors["east"], ["open east"]);
    }

    #[test]
    fn teleporting_drops_pending_door_commands() {
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        at.note_command("open north");
        map.apply_room_info(&mut at, &haven(50, "Temple", json!({})));
        assert!(map.room(1).unwrap().doors.is_empty());
        // Nothing left over for the next real step either.
        map.apply_room_info(&mut at, &haven(51, "Steps", json!({"south": 50})));
        assert!(map.room(50).unwrap().doors.is_empty());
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
    fn two_players_share_one_map() {
        // Alts in two tabs: one map, two cursors.
        let mut map = WorldMap::new();
        let (mut main, mut alt) = (Cursor::default(), Cursor::default());
        map.apply_room_info(&mut main, &haven(1, "Square", json!({"north": 2})));
        map.apply_room_info(&mut alt, &haven(50, "Temple", json!({"east": 51})));
        // The alt has a door command pending; the main walks north.
        alt.note_command("open east");
        map.apply_room_info(&mut main, &haven(2, "Road", json!({"south": 1})));
        assert_eq!(map.current(&main).unwrap().id, 2);
        assert_eq!(map.current(&alt).unwrap().id, 50);
        // The main's step placed Road north of Square and took no door.
        assert_eq!(map.room(2).unwrap().position, Position { x: 0, y: 1, z: 0 });
        assert!(map.room(1).unwrap().doors.is_empty());
        // The alt's step uses the alt's own door command and position.
        map.apply_room_info(&mut alt, &haven(51, "Gate", json!({"west": 50})));
        assert_eq!(map.room(50).unwrap().doors["east"], ["open east"]);
        assert_eq!(
            map.room(51).unwrap().position,
            map.room(50).unwrap().position.offset((1, 0, 0))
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
        };
        let mut map = WorldMap::new();
        map.save_location(route("Lake", &["recall", "south"]));
        map.save_location(route("Crypt", &["recall", "down"]));

        // Edit commands and rename; it keeps its place in the list.
        assert!(map.update_location("lake", route("Haven Lake", &["recall", "s", "w"])));
        assert_eq!(map.locations()[0].name, "Haven Lake");
        assert_eq!(map.locations()[0].commands, ["recall", "s", "w"]);
        assert!(map.location("Lake").is_none());

        // Renaming onto another route is refused; changing case is not.
        assert!(map.location_name_taken("crypt", "Haven Lake"));
        assert!(!map.location_name_taken("HAVEN LAKE", "Haven Lake"));
        assert!(!map.update_location("Haven Lake", route("Crypt", &["north"])));
        assert!(map.update_location("Haven Lake", route("HAVEN LAKE", &["north"])));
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
        map.apply_room_info(&mut at, &haven(701, "Temple", json!({"south": 702})));
        let mut recorder = RouteRecorder::start(map.current(&at).map(|room| room.id));
        for command in ["south", "  ", "unlock gate", "open south", "south "] {
            recorder.push(command);
        }
        assert_eq!(recorder.commands().len(), 4);
        map.apply_room_info(&mut at, &haven(900, "Crypt entrance", json!({})));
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
        let path = map_path(&dir, "Haven.Example.com", 6666);
        assert_eq!(path.file_name().unwrap(), "haven.example.com_6666.json");

        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &haven(1, "A", json!({"north": 2})));
        map.apply_room_info(&mut at, &haven(2, "B", json!({"south": 1})));
        map.set_note(2, "quest master");
        map.save_location(Location {
            name: "Up north".into(),
            from: Some(1),
            to: Some(2),
            commands: vec!["north".into()],
            note: "Levels 1-10".into(),
        });
        map.save(&path).unwrap();
        assert!(!map.is_dirty());
        assert!(!path.with_extension("json.tmp").exists());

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
}
