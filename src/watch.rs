//! Word of files changing under a directory, so that it need not be read
//! again and again to find out.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use ignore::WalkBuilder;
use notify::{
    Config, ErrorKind, Event, EventKind, EventKindMask, RecursiveMode, Watcher, event::ModifyKind,
};

/// More directories than this are not watched: the system's limit on
/// watches is shared with every other program.
const LIMIT: usize = 2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Files,
    /// A directory appeared, which is not yet watched.
    Directories,
}

pub struct Watch {
    _watcher: notify::RecommendedWatcher,
}

impl Watch {
    /// Watch `root` and the directories under it that git does not ignore,
    /// with what git itself keeps there. `None` when there are too many, or
    /// the system will not watch them.
    /// `news` is told of each change, on a thread of the watcher's own.
    pub fn new(root: &Path, news: impl Fn(Change) + Send + 'static) -> Option<Watch> {
        // macOS watches a directory with all that is under it, and only a
        // few of them at a time; the others watch any number, one by one.
        Watch::start(root, news, cfg!(target_os = "macos"))
    }

    /// As `new`. With `whole`, the system is asked for everything under
    /// `root`, and what is not in a directory of ours is left out here.
    fn start(root: &Path, news: impl Fn(Change) + Send + 'static, whole: bool) -> Option<Watch> {
        let mut directories = directories(root)?;
        // A commit or a change of branch shows in the repository's own files.
        directories.extend(Some(root.join(".git")).filter(|git| git.is_dir()));
        let ours: HashSet<PathBuf> = directories.iter().cloned().collect();
        let report = move |event: notify::Result<Event>| {
            if let Some(change) = event.ok().and_then(|event| change(&event, &ours)) {
                news(change);
            }
        };
        // Reading a file changes nothing, so the system need not tell of it.
        let config = Config::default().with_event_kinds(EventKindMask::CORE);
        let mut watcher = notify::RecommendedWatcher::new(report, config).ok()?;
        let mode = match whole {
            true => RecursiveMode::Recursive,
            false => RecursiveMode::NonRecursive,
        };
        if whole {
            directories.truncate(1);
        }
        for dir in &directories {
            match watcher.watch(dir, mode) {
                Err(err) if matches!(err.kind, ErrorKind::MaxFilesWatch) => return None,
                // The top directory must be watched; one under it may have
                // gone since it was listed.
                Err(_) if dir == root => return None,
                _ => {}
            }
        }
        Some(Watch { _watcher: watcher })
    }
}

/// What `event` changes, if it is in a directory of `ours`.
fn change(event: &Event, ours: &HashSet<PathBuf>) -> Option<Change> {
    // Events were lost; a new directory may be among them.
    if event.need_rescan() {
        return Some(Change::Directories);
    }
    let is_ours =
        |path: &PathBuf| ours.contains(path) || path.parent().is_some_and(|dir| ours.contains(dir));
    if !event.paths.is_empty() && !event.paths.iter().any(is_ours) {
        return None;
    }
    let named = matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
    );
    match event.kind {
        // Reading a file changes nothing.
        EventKind::Access(_) => None,
        _ if named && event.paths.iter().any(|path| path.is_dir()) => Some(Change::Directories),
        _ => Some(Change::Files),
    }
}

/// `root` and every directory under it, but for `.git` and what git
/// ignores. `None` when there are more than the limit.
fn directories(root: &Path) -> Option<Vec<PathBuf>> {
    let is_dir = |entry: &ignore::DirEntry| entry.file_type().is_some_and(|kind| kind.is_dir());
    let walk = WalkBuilder::new(root)
        .hidden(false)
        // `.ignore` files are for search tools, not git.
        .ignore(false)
        // The global ignore file is matched from here, not from where the
        // server runs.
        .current_dir(root)
        .filter_entry(move |entry| is_dir(entry) && entry.file_name() != ".git")
        .build();
    let mut found = Vec::new();
    for entry in walk.filter_map(Result::ok) {
        if found.len() == LIMIT {
            return None;
        }
        found.push(entry.into_path());
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::tests::fixture;
    use std::{fs, time::Duration};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    /// The changes reported within a moment.
    fn reported(news: &mut UnboundedReceiver<Change>) -> Vec<Change> {
        let mut changes = Vec::new();
        for _ in 0..100 {
            std::thread::sleep(Duration::from_millis(20));
            while let Ok(change) = news.try_recv() {
                changes.push(change);
            }
            if !changes.is_empty() {
                break;
            }
        }
        changes
    }

    /// Wait until nothing more is told of. macOS tells a watch of what
    /// happened a moment before it began, as the making of these files.
    fn settle(news: &mut UnboundedReceiver<Change>) {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            if news.try_recv().is_err() {
                return;
            }
            while news.try_recv().is_ok() {}
        }
    }

    #[test]
    fn ignored_directories_are_not_listed() {
        let root = fixture("watch-list");
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        // Only search tools read `.ignore`; git still tracks what it names.
        fs::write(root.join(".ignore"), "b/\n").unwrap();
        let mut found = directories(&root).unwrap();
        found.sort();
        assert_eq!(found, [root.clone(), root.join("b"), root.join("b/d")]);
        fs::remove_dir_all(&root).unwrap();
    }

    /// Else every answer from git would be a reason to ask it again.
    #[test]
    fn asking_git_is_not_reported_as_a_change() {
        let root = fixture("watch-git");
        fs::remove_dir_all(root.join(".git")).unwrap();
        let git = |args: &[&str]| {
            let mut command = std::process::Command::new("git");
            command.arg("-C").arg(&root).args(args);
            assert!(command.output().unwrap().status.success());
        };
        git(&["init", "--quiet", "--initial-branch=main"]);
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "--quiet",
            "-m",
            "x",
        ]);
        fs::write(root.join("a.txt"), "changed\n").unwrap();

        let (changes, mut news) = unbounded_channel();
        let _watch = Watch::new(&root, move |change| {
            let _ = changes.send(change);
        })
        .unwrap();
        settle(&mut news);
        let status = crate::git::probe(&root, None).unwrap();
        assert_eq!(status.files.len(), 1);
        crate::git::diff(&root, &status.files[0], status.against.as_deref());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(news.try_recv().ok(), None);
        fs::remove_dir_all(&root).unwrap();
    }

    /// As on macOS, where the system tells of everything under the root.
    #[test]
    fn watching_the_whole_root_leaves_out_what_git_ignores() {
        let root = fixture("watch-whole");
        fs::write(root.join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(root.join("target/debug")).unwrap();
        fs::create_dir(root.join(".git/objects")).unwrap();
        let (changes, mut news) = unbounded_channel();
        let _watch = Watch::start(
            &root,
            move |change| {
                let _ = changes.send(change);
            },
            true,
        )
        .unwrap();
        settle(&mut news);

        // Of `.git`, only what is at its top tells of a commit.
        fs::write(root.join("target/debug/built"), "x").unwrap();
        fs::write(root.join(".git/objects/one"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(news.try_recv().ok(), None);
        fs::write(root.join("b/d/new.txt"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::write(root.join(".git/HEAD"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::remove_dir_all(&root).unwrap();
    }

    /// macOS watches some twenty places for a program, by default.
    #[test]
    fn a_root_of_many_directories_is_watched() {
        let root = fixture("watch-many");
        for n in 0..40 {
            fs::create_dir(root.join(format!("dir{n}"))).unwrap();
        }
        let (changes, mut news) = unbounded_channel();
        let _watch = Watch::new(&root, move |change| {
            let _ = changes.send(change);
        })
        .unwrap();
        settle(&mut news);
        fs::write(root.join("dir39/new.txt"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::remove_dir_all(&root).unwrap();
    }

    /// As when the system's queue of events overflowed.
    #[test]
    fn lost_events_rebuild_the_watch() {
        let ours = HashSet::from([PathBuf::from("/r")]);
        let lost = Event::new(EventKind::Other).set_flag(notify::event::Flag::Rescan);
        assert_eq!(change(&lost, &ours), Some(Change::Directories));
        let elsewhere = lost.add_path(PathBuf::from("/elsewhere/x"));
        assert_eq!(change(&elsewhere, &ours), Some(Change::Directories));
        let read = Event::new(EventKind::Access(notify::event::AccessKind::Any))
            .add_path(PathBuf::from("/r/a.txt"));
        assert_eq!(change(&read, &ours), None);
    }

    #[test]
    fn changes_under_the_root_and_in_git_are_reported() {
        let root = fixture("watch-report");
        let (changes, mut news) = unbounded_channel();
        let _watch = Watch::new(&root, move |change| {
            let _ = changes.send(change);
        })
        .unwrap();

        fs::write(root.join("b/d/new.txt"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::write(root.join(".git/HEAD"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::create_dir(root.join("b/more")).unwrap();
        assert!(reported(&mut news).contains(&Change::Directories));
        fs::remove_dir_all(&root).unwrap();
    }
}
