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
//!
//! Two Muddy windows syncing the same folder are not supported: the lock
//! only covers one process. If they collide, git's own `index.lock` check
//! stops the second, and the next sync explains what to do.
//!
//! Muddy never resets, aborts or discards anything in the repository. If a
//! merge stops on a conflict (two computers writing the same file, e.g. by
//! sharing a machine name), every later sync refuses to run and says how to
//! finish or cancel the merge by hand.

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
            Ok(other) => {
                let outcome = map.merge_report(&other);
                added += outcome.added;
                if !outcome.skipped.is_empty() {
                    problems.push(skipped_rooms_problem(file, &outcome.skipped));
                }
            }
            Err(error) => problems.push(format!("{}: {error}", file.display())),
        }
    }
    (added, problems)
}

/// Describes rooms left out of a merge because their positions were off the
/// grid, naming the first few.
fn skipped_rooms_problem(file: &Path, skipped: &[super::RoomId]) -> String {
    let mut ids: Vec<String> = skipped.iter().take(10).map(|id| id.to_string()).collect();
    if skipped.len() > ids.len() {
        ids.push("...".into());
    }
    format!(
        "{}: skipped {} rooms whose map position is out of range ({})",
        file.display(),
        skipped.len(),
        ids.join(", ")
    )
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

/// True if `git args` succeeds (for yes/no questions).
fn git_succeeds(dir: &Path, args: &[&str]) -> Result<bool, String> {
    Ok(git(dir, args)
        .map_err(|e| format!("could not run git: {e}"))?
        .status
        .success())
}

/// Refuses to sync while the repository is in the middle of something only
/// a person can finish, explaining how.
fn check_idle(dir: &Path) -> Result<(), String> {
    for (head, what, finish) in [
        (
            "MERGE_HEAD",
            "merge",
            "resolve the conflicts and run `git commit`, or cancel it with `git merge --abort`",
        ),
        (
            "CHERRY_PICK_HEAD",
            "cherry-pick",
            "finish it, or cancel it with `git cherry-pick --abort`",
        ),
        (
            "REVERT_HEAD",
            "revert",
            "finish it, or cancel it with `git revert --abort`",
        ),
    ] {
        if git_succeeds(dir, &["rev-parse", "-q", "--verify", head])? {
            return Err(unfinished(dir, what, finish));
        }
    }
    for state in ["rebase-merge", "rebase-apply"] {
        if git_path(dir, state)?.exists() {
            return Err(unfinished(
                dir,
                "rebase",
                "finish it with `git rebase --continue`, or cancel it with `git rebase --abort`",
            ));
        }
    }
    let lock = git_path(dir, "index.lock")?;
    if lock.exists() {
        return Err(format!(
            "another git program is using {} ({} exists). If no other git program or \
             Muddy window is running, delete that file and sync again",
            dir.display(),
            lock.display()
        ));
    }
    Ok(())
}

/// A file inside the repository's `.git` folder.
fn git_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    Ok(dir.join(git_ok(dir, &["rev-parse", "--git-path", name])?))
}

fn unfinished(dir: &Path, what: &str, finish: &str) -> String {
    format!(
        "{} has an unfinished git {what}, so map sync is paused. In a terminal in that \
         folder, {finish}. Your own map file is kept either way",
        dir.display()
    )
}

/// Whether this branch has a remote branch to merge with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Upstream {
    /// Nothing on the remote yet (a brand new, empty repository).
    Missing,
    /// There is a remote branch to merge with. If this branch was not
    /// following it yet (e.g. the remote was made with a README), it is now.
    Found,
}

/// Fetches, and finds the remote branch to merge with, linking to it if
/// the remote has one that this branch was not set up to follow.
fn fetch_upstream(dir: &Path) -> Result<Upstream, String> {
    git_ok(dir, &["fetch", "--quiet"])?;
    if git_succeeds(dir, &["rev-parse", "--verify", "--quiet", "@{u}"])? {
        return Ok(Upstream::Found);
    }
    let Ok(branch) = git_ok(dir, &["symbolic-ref", "--quiet", "--short", "HEAD"]) else {
        return Ok(Upstream::Missing);
    };
    let remote = first_remote(dir)?;
    if remote != "origin" {
        // A plain `git fetch` only knows `origin` until the branch is linked.
        git_ok(dir, &["fetch", "--quiet", &remote])?;
    }
    let tracking = format!("refs/remotes/{remote}/{branch}");
    if !git_succeeds(dir, &["rev-parse", "--verify", "--quiet", &tracking])? {
        return Ok(Upstream::Missing);
    }
    // Set in config, which (unlike `git branch --set-upstream-to`) also
    // works before this branch has its first commit.
    git_ok(
        dir,
        &["config", &format!("branch.{branch}.remote"), &remote],
    )?;
    git_ok(
        dir,
        &[
            "config",
            &format!("branch.{branch}.merge"),
            &format!("refs/heads/{branch}"),
        ],
    )?;
    Ok(Upstream::Found)
}

fn first_remote(dir: &Path) -> Result<String, String> {
    let remotes = git_ok(dir, &["remote"])?;
    Ok(remotes.lines().next().unwrap_or("origin").to_string())
}

/// Merges the remote branch. A conflict leaves the merge for the user to
/// finish (see [`check_idle`]) and says so.
fn merge_upstream(dir: &Path) -> Result<(), String> {
    let mut args = vec!["merge", "--no-edit", "--quiet"];
    // No history in common: the first sync after two computers both saved
    // maps into a new, empty repository, or a local folder meeting a
    // remote made with a README. Git refuses such a merge unless told.
    if !git_succeeds(dir, &["merge-base", "HEAD", "@{u}"])? {
        args.push("--allow-unrelated-histories");
    }
    args.push("@{u}");
    match git_ok(dir, &args) {
        Ok(_) => Ok(()),
        Err(error) if git_succeeds(dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])? => {
            Err(format!(
                "merging the other computers' maps hit a conflict in {}: two computers \
                 changed the same file (do two of them use the same machine name in \
                 Settings?). In a terminal in that folder, resolve the conflicts and run \
                 `git commit`, or cancel with `git merge --abort`. Your own map file is \
                 kept either way ({error})",
                dir.display()
            ))
        }
        Err(error) => Err(error),
    }
}

/// Brings in other machines' maps. Never conflicts while each machine only
/// changes its own files.
pub fn pull(dir: &Path) -> Result<(), String> {
    let _lock = GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    check_repo(dir)?;
    check_idle(dir)?;
    if fetch_upstream(dir)? == Upstream::Found {
        merge_upstream(dir)?;
    }
    Ok(())
}

/// Commits this machine's map file (if it changed) and pushes, pulling
/// first so the push is not refused. Returns whether anything new was
/// committed.
pub fn push(dir: &Path, file: &Path, message: &str) -> Result<bool, String> {
    let _lock = GIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    check_repo(dir)?;
    check_idle(dir)?;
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
    match fetch_upstream(dir)? {
        Upstream::Missing => {
            // First push to an empty repository: create the branch there.
            let remote = first_remote(dir)?;
            git_ok(dir, &["push", "--quiet", "--set-upstream", &remote, "HEAD"])?;
        }
        Upstream::Found => {
            merge_upstream(dir)?;
            git_ok(dir, &["push", "--quiet"])?;
        }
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
            "mud.example.com_2000.desktop.json",
            "mud.example.com_2000.laptop.json",
            "mud.example.com_2000.json",
            "other.org_4000.desktop.json",
            "README.md",
        ] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        let files = server_files(&dir, "Mud.Example.com", 2000, "laptop");
        let names: Vec<String> = files
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            [
                "mud.example.com_2000.laptop.json",
                "mud.example.com_2000.desktop.json"
            ]
        );
        // A machine that has not saved yet still gets its own file first.
        let files = server_files(&dir, "mud.example.com", 2000, "newbox");
        assert!(files[0].ends_with("mud.example.com_2000.newbox.json"));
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

    #[test]
    fn oversized_and_off_grid_files_are_reported_not_merged() {
        let dir = temp_dir("merge-limits");
        // Another machine's file that is far too big.
        let huge = std::fs::File::create(dir.join("s_1.huge.json")).unwrap();
        huge.set_len(crate::mapper::MAX_MAP_FILE_BYTES + 1).unwrap();
        drop(huge);
        // And one spanning the whole grid: shifted clear of this map, the
        // room at the east edge would land off it.
        let mut edge = WorldMap::new();
        edge.apply_room_info(&mut Cursor::default(), &room(8, json!({})));
        edge.apply_room_info(&mut Cursor::default(), &room(9, json!({})));
        let mut text = serde_json::to_value(&edge).unwrap();
        text["rooms"][0]["position"]["x"] = json!(i32::MAX);
        text["rooms"][1]["position"]["x"] = json!(i32::MIN);
        std::fs::write(dir.join("s_1.edge.json"), text.to_string()).unwrap();

        let mut map = WorldMap::new();
        map.apply_room_info(&mut Cursor::default(), &room(7, json!({})));
        let files = server_files(&dir, "s", 1, "desktop");
        let (added, problems) = merge_files(&mut map, &files);
        assert_eq!(added, 1, "room 9 fits");
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().any(|p| p.contains("larger than")));
        assert!(
            problems
                .iter()
                .any(|p| p.contains("skipped 1 rooms") && p.contains("(8)"))
        );
        assert!(map.room(8).is_none());
        // Rooms already on the map stay where they were.
        assert_eq!(map.room(7).unwrap().position, Default::default());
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

    /// A bare remote and a configured clone of it per machine.
    fn remote_and_clones(name: &str, machines: &[&str]) -> (PathBuf, PathBuf, Vec<PathBuf>) {
        let root = temp_dir(name);
        let remote = root.join("remote.git");
        std::fs::create_dir_all(&remote).unwrap();
        run(&remote, &["init", "--quiet", "--bare"]);
        let clones = machines
            .iter()
            .map(|machine| {
                run(
                    &root,
                    &["clone", "--quiet", remote.to_str().unwrap(), machine],
                );
                let dir = root.join(machine);
                configure(&dir);
                dir
            })
            .collect();
        (root, remote, clones)
    }

    fn configure(dir: &Path) {
        run(dir, &["config", "user.name", "Test"]);
        run(dir, &["config", "user.email", "test@example.com"]);
        run(dir, &["config", "commit.gpgsign", "false"]);
    }

    /// Saves a one-room map as `machine`'s file for server `s:1`.
    fn save_room(dir: &Path, machine: &str, id: i64) -> PathBuf {
        let mut map = WorldMap::new();
        map.apply_room_info(&mut Cursor::default(), &room(id, json!({})));
        let file = own_file(dir, "s", 1, machine);
        map.save(&file).unwrap();
        file
    }

    fn last_commit_message(dir: &Path) -> String {
        git_ok(dir, &["log", "-1", "--format=%s"]).unwrap()
    }

    /// Two computers using one machine name edit the same file: the merge
    /// conflict is explained, nothing is thrown away, and later syncs stop
    /// straight away (instead of failing on "cannot do a partial commit
    /// during a merge") until the user sorts it out.
    #[test]
    fn same_file_conflict_is_explained_and_later_syncs_fail_fast() {
        if !git_available() {
            return;
        }
        let (root, _, clones) = remote_and_clones("conflict", &["one", "two"]);
        let (one, two) = (&clones[0], &clones[1]);
        let file_one = save_room(one, "same", 1);
        assert!(push(one, &file_one, "Map from one").unwrap());
        let file_two = save_room(two, "same", 2);

        let error = push(two, &file_two, "Map from two").unwrap_err();
        assert!(error.contains("conflict"), "{error}");
        assert!(error.contains("same machine name"), "{error}");
        assert!(error.contains("git merge --abort"), "{error}");
        // Their own commit is kept.
        assert_eq!(last_commit_message(two), "Map from two");

        for retry in [
            push(two, &file_two, "Map from two"),
            pull(two).map(|()| false),
        ] {
            let error = retry.unwrap_err();
            assert!(error.contains("unfinished git merge"), "{error}");
            assert!(error.contains("git merge --abort"), "{error}");
        }

        // Cancelling the merge by hand gets the user back to their own map.
        run(two, &["merge", "--abort"]);
        let kept = WorldMap::load(&file_two).unwrap();
        assert!(kept.room(2).is_some());
        std::fs::remove_dir_all(root).ok();
    }

    /// Two computers set up from a new, empty repository both save before
    /// either syncs: the second's first push used to fail forever with
    /// "refusing to merge unrelated histories".
    #[test]
    fn two_computers_saving_before_their_first_sync_both_get_through() {
        if !git_available() {
            return;
        }
        let (root, _, clones) = remote_and_clones("unrelated", &["one", "two"]);
        let (one, two) = (&clones[0], &clones[1]);
        let file_one = save_room(one, "one", 1);
        let file_two = save_room(two, "two", 2);
        assert!(push(one, &file_one, "Map from one").unwrap());
        assert!(push(two, &file_two, "Map from two").unwrap());
        pull(one).unwrap();
        let mut map = WorldMap::new();
        let (_, problems) = merge_files(&mut map, &server_files(one, "s", 1, "one"));
        assert!(problems.is_empty(), "{problems:?}");
        assert!(map.room(1).is_some() && map.room(2).is_some());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn an_unfinished_rebase_or_another_git_pauses_sync() {
        if !git_available() {
            return;
        }
        let (root, _, clones) = remote_and_clones("busy", &["one"]);
        let dir = &clones[0];
        let rebase = git_path(dir, "rebase-merge").unwrap();
        std::fs::create_dir_all(&rebase).unwrap();
        let error = pull(dir).unwrap_err();
        assert!(error.contains("unfinished git rebase"), "{error}");
        assert!(error.contains("git rebase --abort"), "{error}");
        std::fs::remove_dir_all(&rebase).unwrap();

        let lock = git_path(dir, "index.lock").unwrap();
        std::fs::write(&lock, "").unwrap();
        let file = save_room(dir, "one", 1);
        let error = push(dir, &file, "Map").unwrap_err();
        assert!(error.contains("index.lock"), "{error}");
        std::fs::remove_file(&lock).unwrap();
        assert!(push(dir, &file, "Map").unwrap());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_failed_fetch_keeps_the_local_commit_and_map() {
        if !git_available() {
            return;
        }
        let (root, _, clones) = remote_and_clones("fetch-fails", &["one"]);
        let dir = &clones[0];
        let missing = root.join("no-such-remote.git");
        run(
            dir,
            &["remote", "set-url", "origin", missing.to_str().unwrap()],
        );
        let file = save_room(dir, "one", 1);
        let error = push(dir, &file, "Map from one").unwrap_err();
        assert!(error.starts_with("git fetch"), "{error}");
        assert_eq!(last_commit_message(dir), "Map from one");
        assert!(WorldMap::load(&file).unwrap().room(1).is_some());
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_refused_push_keeps_the_commit_and_the_next_push_sends_it() {
        if !git_available() {
            return;
        }
        let (root, remote, clones) = remote_and_clones("push-refused", &["one"]);
        let dir = &clones[0];
        let first = save_room(dir, "one", 1);
        assert!(push(dir, &first, "First").unwrap());

        // The remote refuses everything for now.
        let hooks = remote.join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("pre-receive");
        std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let second = save_room(dir, "one", 2);
        let error = push(dir, &second, "Second").unwrap_err();
        assert!(error.starts_with("git push"), "{error}");
        assert_eq!(last_commit_message(dir), "Second");

        // Accepted again: nothing new to commit, but the waiting commit goes.
        std::fs::remove_file(&hook).unwrap();
        assert!(!push(dir, &second, "Second").unwrap());
        let on_remote = git_ok(&remote, &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(on_remote, "Second");
        std::fs::remove_dir_all(root).ok();
    }

    /// A folder made with `git init` + `git remote add`, pointing at a
    /// repository that already has a commit (e.g. a README made on GitHub).
    #[test]
    fn a_folder_not_yet_following_the_remote_branch_gets_linked() {
        if !git_available() {
            return;
        }
        let (root, remote, clones) = remote_and_clones("link", &["seed"]);
        let seed = &clones[0];
        std::fs::write(seed.join("README.md"), "maps\n").unwrap();
        run(seed, &["add", "README.md"]);
        run(seed, &["commit", "--quiet", "-m", "README"]);
        run(seed, &["push", "--quiet", "origin", "HEAD"]);
        let branch = git_ok(seed, &["symbolic-ref", "--short", "HEAD"]).unwrap();

        let fresh = root.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        run(&fresh, &["init", "--quiet"]);
        run(&fresh, &["checkout", "--quiet", "-b", &branch]);
        configure(&fresh);
        run(
            &fresh,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );

        // Pulling first: the README arrives, and the branch now follows.
        pull(&fresh).unwrap();
        assert!(fresh.join("README.md").exists());

        // And the other order on another fresh folder: save, then push.
        let fresh2 = root.join("fresh2");
        std::fs::create_dir_all(&fresh2).unwrap();
        run(&fresh2, &["init", "--quiet"]);
        run(&fresh2, &["checkout", "--quiet", "-b", &branch]);
        configure(&fresh2);
        run(
            &fresh2,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        let file = save_room(&fresh2, "fresh2", 4);
        assert!(push(&fresh2, &file, "Map from fresh2").unwrap());
        assert!(fresh2.join("README.md").exists());
        let files = git_ok(&remote, &["ls-tree", "--name-only", &branch]).unwrap();
        assert!(files.contains("README.md"), "{files}");
        assert!(files.contains("s_1.fresh2.json"), "{files}");
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn pull_and_push_at_once_in_one_process_take_turns() {
        if !git_available() {
            return;
        }
        let (root, _, clones) = remote_and_clones("together", &["one"]);
        let dir = clones[0].clone();
        let file = save_room(&dir, "one", 1);
        assert!(push(&dir, &file, "First").unwrap());
        let file = save_room(&dir, "one", 2);
        std::thread::scope(|scope| {
            let pulling = scope.spawn(|| (0..5).try_for_each(|_| pull(&dir)));
            let pushing = scope.spawn(|| push(&dir, &file, "Second"));
            pulling.join().unwrap().unwrap();
            assert!(pushing.join().unwrap().unwrap());
        });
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
