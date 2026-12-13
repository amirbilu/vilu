//! Word of files changing under a directory, so that it need not be read
//! again and again to find out.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use ignore::WalkBuilder;
use notify::{ErrorKind, Event, EventKind, RecursiveMode, Watcher, event::ModifyKind};
use tokio::sync::mpsc::UnboundedSender;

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
    root: PathBuf,
    _watcher: notify::RecommendedWatcher,
}

impl Watch {
    /// Watch `root` and the directories under it that git does not ignore,
    /// with what git itself keeps there. `None` when there are too many, or
    /// the system will not watch them.
    pub fn new(root: &Path, news: UnboundedSender<Change>) -> Option<Watch> {
        // macOS watches a directory with all that is under it, and only a
        // few of them at a time; the others watch any number, one by one.
        Watch::start(root, news, cfg!(target_os = "macos"))
    }

    /// As `new`. With `whole`, the system is asked for everything under
    /// `root`, and what is not in a directory of ours is left out here.
    fn start(root: &Path, news: UnboundedSender<Change>, whole: bool) -> Option<Watch> {
        let mut directories = directories(root)?;
        // A commit or a change of branch shows in the repository's own files.
        directories.extend(Some(root.join(".git")).filter(|git| git.is_dir()));
        let ours: HashSet<PathBuf> = directories.iter().cloned().collect();
        let report = move |event: notify::Result<Event>| {
            let Ok(event) = event else {
                return;
            };
            let is_ours = |path: &PathBuf| {
                ours.contains(path) || path.parent().is_some_and(|dir| ours.contains(dir))
            };
            if !event.paths.is_empty() && !event.paths.iter().any(is_ours) {
                return;
            }
            let named = matches!(
                event.kind,
                EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_))
            );
            let change = match event.kind {
                // Reading a file changes nothing.
                EventKind::Access(_) => return,
                _ if named && event.paths.iter().any(|path| path.is_dir()) => Change::Directories,
                _ => Change::Files,
            };
            let _ = news.send(change);
        };
        let mut watcher = notify::recommended_watcher(report).ok()?;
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
        Some(Watch {
            root: root.to_path_buf(),
            _watcher: watcher,
        })
    }

    /// Whether changes in `dir` are among those reported.
    pub fn covers(&self, dir: &Path) -> bool {
        dir.starts_with(&self.root)
    }
}

/// `root` and every directory under it, but for `.git` and what git
/// ignores. `None` when there are more than the limit.
fn directories(root: &Path) -> Option<Vec<PathBuf>> {
    let is_dir = |entry: &ignore::DirEntry| entry.file_type().is_some_and(|kind| kind.is_dir());
    let walk = WalkBuilder::new(root)
        .hidden(false)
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
        let _watch = Watch::new(&root, changes).unwrap();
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
        let (changes, mut news) = unbounded_channel();
        let _watch = Watch::start(&root, changes, true).unwrap();

        fs::write(root.join("target/debug/built"), "x").unwrap();
        fs::create_dir(root.join(".git/objects")).unwrap();
        fs::write(root.join(".git/objects/one"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(300));
        // The directory git made is in `.git`; what is put in it is not.
        while let Ok(change) = news.try_recv() {
            assert_eq!(change, Change::Directories);
        }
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
        let _watch = Watch::new(&root, changes).unwrap();
        settle(&mut news);
        fs::write(root.join("dir39/new.txt"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn changes_under_the_root_and_in_git_are_reported() {
        let root = fixture("watch-report");
        let (changes, mut news) = unbounded_channel();
        let watch = Watch::new(&root, changes).unwrap();
        assert!(watch.covers(&root.join("b")));
        assert!(!watch.covers(root.parent().unwrap()));

        fs::write(root.join("b/d/new.txt"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::write(root.join(".git/HEAD"), "x").unwrap();
        assert!(reported(&mut news).contains(&Change::Files));
        fs::create_dir(root.join("b/more")).unwrap();
        assert!(reported(&mut news).contains(&Change::Directories));
        fs::remove_dir_all(&root).unwrap();
    }
}
