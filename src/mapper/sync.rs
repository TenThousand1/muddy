//! Map sync between machines through a git repository (e.g. a private
//! GitHub repo cloned on every machine).
//!
//! Each machine writes only its own file per server,
//! `<host>_<port>.<machine>.json`, so git never has two edits to one file to
//! merge: pulls and pushes cannot conflict. Muddy reads every machine's file
//! for a server and merges them ([`WorldMap::merge`]).
//!
//! Git runs as the installed `git` program (using the machine's existing
//! GitHub sign-in), never prompting on a terminal. All git work goes through
//! one lock, so two tabs cannot run git in the repository at once.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Mutex;

use super::WorldMap;
use crate::logging::file_safe;

/// One git command at a time in the sync repository.
static GIT_LOCK: Mutex<()> = Mutex::new(());

/// This machine's name in sync file names: `preferred` if set, else the
/// computer's name, lower case and safe for file names.
pub fn machine_name(preferred: &str) -> String {
    let name = if preferred.trim().is_empty() {
        std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .ok()
            .or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "this-machine".into())
    } else {
        preferred.trim().to_string()
    };
    // Dots would be read as part of the server name.
    file_safe(&name.to_lowercase()).replace('.', "-")
}

/// `<host>_<port>` as used in map file names.
fn server_stem(host: &str, port: u16) -> String {
    file_safe(&format!("{}_{port}", host.trim().to_lowercase()))
}

/// This machine's map file for a server in the sync folder.
pub fn own_file(dir: &Path, host: &str, port: u16, machine: &str) -> PathBuf {
    dir.join(format!("{}.{machine}.json", server_stem(host, port)))
}

/// Every machine's map file for a server in the sync folder, this
/// machine's first.
pub fn server_files(dir: &Path, host: &str, port: u16, machine: &str) -> Vec<PathBuf> {
    let own = own_file(dir, host, port, machine);
    let prefix = format!("{}.", server_stem(host, port));
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| {
                    name.starts_with(&prefix)
                        && name.ends_with(".json")
                        // `<host>_<port>.json` has no machine part.
                        && name.len() > prefix.len() + ".json".len()
                })
        })
        .filter(|path| *path != own)
        .collect();
    files.sort();
    files.insert(0, own);
    files
}

/// Merges every machine's map for the server into `map`. Returns rooms
/// added and problems with files that could not be read (they are skipped,
/// never overwritten: only this machine's file is ever written).
pub fn merge_files(map: &mut WorldMap, files: &[PathBuf]) -> (usize, Vec<String>) {
    let mut added = 0;
    let mut problems = Vec::new();
    for file in files {
        if !file.exists() {
            continue;
        }
        match WorldMap::load(file) {
            Ok(other) => added += map.merge(&other),
            Err(error) => problems.push(format!("{}: {error}", file.display())),
        }
    }
    (added, problems)
}

/// Runs git in `dir`: no terminal prompts (a missing sign-in fails instead
/// of hanging), and no console window flashing up on Windows.
fn git(dir: &Path, args: &[&str]) -> std::io::Result<Output> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.output()
}

/// Runs git and turns a failure into a short message.
fn git_ok(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = git(dir, args).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "git is not installed (or not on PATH)".to_string(),
        _ => format!("could not run git: {error}"),
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("unknown error");
        Err(format!("git {}: {reason}", args.first().unwrap_or(&"")))
    }
}

/// Checks that `dir` is a git repository with a remote to sync with.
pub fn check_repo(dir: &Path) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    git_ok(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| format!("{} is not a git repository", dir.display()))?;
    let remotes = git_ok(dir, &["remote"])?;
    if remotes.is_empty() {
        return Err(format!("{} has no remote to sync with", dir.display()));
    }
    Ok(())
}

/// Fetches, and says whether the branch exists on the remote yet (a brand
/// new, empty repository has nothing to pull until the first push).
fn fetch_has_upstream(dir: &Path) -> Result<bool, String> {
    git_ok(dir, &["fetch", "--quiet"])?;
    Ok(git(dir, &["rev-parse", "--verify", "--quiet", "@{u}"])
        .map_err(|e| format!("could not run git: {e}"))?
        .status
        .success())
}

/// Brings in other machines' maps. Never conflicts, since each machine
/// only ever changes its own files.
pub fn pull(dir: &Path) -> Result<(), String> {
    let _lock = GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    check_repo(dir)?;
    if fetch_has_upstream(dir)? {
        git_ok(dir, &["merge", "--no-edit", "--quiet", "@{u}"])?;
    }
    Ok(())
}

/// Commits this machine's map file (if it changed) and pushes, pulling
/// first so the push is not refused. Returns whether anything new was
/// committed.
pub fn push(dir: &Path, file: &Path, message: &str) -> Result<bool, String> {
    let _lock = GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    check_repo(dir)?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("bad map file name")?;
    git_ok(dir, &["add", "--", name])?;
    let unchanged = git(dir, &["diff", "--cached", "--quiet", "--", name])
        .map_err(|e| format!("could not run git: {e}"))?
        .status
        .success();
    if !unchanged {
        git_ok(dir, &["commit", "--quiet", "-m", message, "--", name])?;
    }
    if fetch_has_upstream(dir)? {
        git_ok(dir, &["merge", "--no-edit", "--quiet", "@{u}"])?;
        git_ok(dir, &["push", "--quiet"])?;
    } else {
        // First push to an empty repository: create the branch there.
        let remote = git_ok(dir, &["remote"])?;
        let remote = remote.lines().next().unwrap_or("origin").to_string();
        git_ok(dir, &["push", "--quiet", "--set-upstream", &remote, "HEAD"])?;
    }
    Ok(!unchanged)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use crate::mapper::Cursor;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("muddy-sync-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn room(num: i64, exits: serde_json::Value) -> serde_json::Value {
        json!({"num": num, "name": format!("Room {num}"), "area": "A", "exits": exits})
    }

    #[test]
    fn machine_names_are_file_safe() {
        assert_eq!(machine_name("My Laptop.local"), "my_laptop-local");
        assert_eq!(machine_name("  desktop "), "desktop");
        assert!(!machine_name("").is_empty());
    }

    #[test]
    fn finds_every_machines_file_for_a_server() {
        let dir = temp_dir("files");
        for name in [
            "havenmud.net_2000.desktop.json",
            "havenmud.net_2000.laptop.json",
            "havenmud.net_2000.json",
            "other.org_4000.desktop.json",
            "README.md",
        ] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        let files = server_files(&dir, "HavenMud.net", 2000, "laptop");
        let names: Vec<String> = files
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "havenmud.net_2000.laptop.json",
                "havenmud.net_2000.desktop.json"
            ]
        );
        // A machine that has not saved yet still gets its own file first.
        let files = server_files(&dir, "havenmud.net", 2000, "newbox");
        assert!(files[0].ends_with("havenmud.net_2000.newbox.json"));
        assert_eq!(files.len(), 3);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unreadable_files_are_skipped_not_fatal() {
        let dir = temp_dir("merge-files");
        let mut other = WorldMap::new();
        other.apply_room_info(&mut Cursor::default(), &room(7, json!({})));
        other.save(&dir.join("s_1.laptop.json")).unwrap();
        std::fs::write(dir.join("s_1.broken.json"), "{ nope").unwrap();
        let mut map = WorldMap::new();
        let files = server_files(&dir, "s", 1, "desktop");
        let (added, problems) = merge_files(&mut map, &files);
        assert_eq!(added, 1);
        assert_eq!(problems.len(), 1);
        assert!(map.room(7).is_some());
        std::fs::remove_dir_all(dir).ok();
    }

    fn git_available() -> bool {
        Command::new("git").arg("--version").output().is_ok()
    }

    fn run(dir: &Path, args: &[&str]) {
        let output = git(dir, args).unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Two machines, one remote: each saves and pushes its own file, and
    /// each sees the other's rooms after pulling, with no conflicts.
    #[test]
    fn two_machines_sync_through_a_remote() {
        if !git_available() {
            eprintln!("git not installed; skipping");
            return;
        }
        let root = temp_dir("git");
        let remote = root.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        run(&remote, &["init", "--quiet", "--bare"]);
        for machine in ["desktop", "laptop"] {
            run(
                &root,
                &["clone", "--quiet", remote.to_str().unwrap(), machine],
            );
            let dir = root.join(machine);
            run(&dir, &["config", "user.name", "Test"]);
            run(&dir, &["config", "user.email", "test@example.com"]);
            run(&dir, &["config", "commit.gpgsign", "false"]);
        }
        let (desktop, laptop) = (root.join("desktop"), root.join("laptop"));

        // Desktop maps rooms 1-2 and pushes first (creating the branch).
        let mut map = WorldMap::new();
        let mut at = Cursor::default();
        map.apply_room_info(&mut at, &room(1, json!({"north": 2})));
        map.apply_room_info(&mut at, &room(2, json!({"south": 1})));
        let file = own_file(&desktop, "s", 1, "desktop");
        map.save(&file).unwrap();
        assert!(push(&desktop, &file, "Map: s from desktop").unwrap());
        // Nothing new: nothing committed.
        assert!(!push(&desktop, &file, "Map: s from desktop").unwrap());

        // Laptop maps room 3 east of 1, saves its own file, pushes.
        run(&laptop, &["pull", "--quiet"]);
        let mut laptop_map = WorldMap::new();
        let mut at = Cursor::default();
        laptop_map.apply_room_info(&mut at, &room(1, json!({"north": 2, "east": 3})));
        laptop_map.apply_room_info(&mut at, &room(3, json!({"west": 1})));
        let laptop_file = own_file(&laptop, "s", 1, "laptop");
        laptop_map.save(&laptop_file).unwrap();
        assert!(push(&laptop, &laptop_file, "Map: s from laptop").unwrap());

        // Desktop changes its file too, then pulls and pushes: no conflict.
        map.apply_room_info(&mut Cursor::default(), &room(9, json!({})));
        map.save(&file).unwrap();
        assert!(push(&desktop, &file, "Map: s from desktop").unwrap());

        // Desktop now sees the laptop's room 3 merged in.
        pull(&desktop).unwrap();
        let files = server_files(&desktop, "s", 1, "desktop");
        assert_eq!(files.len(), 2);
        let (added, problems) = merge_files(&mut map, &files[1..]);
        assert!(problems.is_empty());
        assert_eq!(added, 1);
        assert!(map.room(3).is_some());

        // And the laptop sees the desktop's rooms 2 and 9.
        pull(&laptop).unwrap();
        let mut laptop_view = WorldMap::new();
        merge_files(&mut laptop_view, &server_files(&laptop, "s", 1, "laptop"));
        for id in [1, 2, 3, 9] {
            assert!(laptop_view.room(id).is_some(), "room {id}");
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_folder_that_is_not_a_repository_is_reported() {
        if !git_available() {
            return;
        }
        let dir = temp_dir("not-repo");
        assert!(
            check_repo(&dir)
                .unwrap_err()
                .contains("not a git repository")
        );
        assert!(
            check_repo(&dir.join("missing"))
                .unwrap_err()
                .contains("not a folder")
        );
        std::fs::remove_dir_all(dir).ok();
    }
}
