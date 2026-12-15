//! What git says about the repository a directory is in.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Git {
    /// The name of the repository's top directory.
    pub project: String,
    pub branch: String,
    /// The repository's top directory.
    pub root: PathBuf,
    /// The main branch that `files` are compared with, when there is one, or
    /// the commit chosen in its place.
    pub base: Option<String>,
    /// The commit that `files` are compared with: where the branch left the
    /// main branch, or else the last commit. `None` before the first commit.
    pub against: Option<String>,
    /// The files that differ from where the branch left the main branch,
    /// committed or not, and the untracked ones.
    pub files: Vec<Change>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// `M` modified, `A` added, `D` deleted, `?` untracked.
    pub status: char,
    /// Relative to the repository's top directory.
    pub path: String,
}

/// Whether `name` is a commit in the repository at `root`, by any name git
/// has for one: `HEAD~1`, a branch, a tag, a hash.
pub fn is_commit(root: &Path, name: &str) -> bool {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    command.args(["rev-parse", "--verify", "--quiet"]);
    command.arg(format!("{name}^{{commit}}"));
    // What starts with a dash would be read as an option.
    !name.starts_with('-') && command.output().is_ok_and(|output| output.status.success())
}

/// A worktree on `branch` of the repository holding `dir`: a folder beside
/// the repository, named after both. It is made, and the branch with it if
/// that is new, unless the folder is already there.
pub fn worktree(dir: &Path, branch: &str) -> Result<PathBuf, String> {
    let git = |dir: &Path, args: &[&str]| {
        let run = Command::new("git").arg("-C").arg(dir).args(args).output();
        let output = run.map_err(|err| err.to_string())?;
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim().to_string();
        match output.status.success() {
            true => Ok(text(&output.stdout)),
            // The last line git says is the one that names what went wrong.
            false => Err(text(&output.stderr)
                .lines()
                .last()
                .unwrap_or("")
                .to_string()),
        }
    };
    // What starts with a dash would be read as an option.
    if branch.is_empty() || branch.starts_with('-') {
        return Err(format!("Not a branch name: {branch}"));
    }
    // The repository itself, also when `dir` is in one of its worktrees.
    let common = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    );
    let common = common.map_err(|_| "Not in a git repository")?;
    let root = Path::new(&common)
        .parent()
        .ok_or("Not in a git repository")?;
    let project = root.file_name().unwrap_or_default().to_string_lossy();
    let path = root.with_file_name(format!("{project}-{}", branch.replace('/', "-")));
    if !path.is_dir() {
        let to = path.to_string_lossy();
        git(root, &["worktree", "add", "-q", &to, "-b", branch])
            .or_else(|_| git(root, &["worktree", "add", "-q", &to, branch]))?;
    }
    Ok(path)
}

/// Ask git about the repository holding `dir`, comparing its files with the
/// commit `chosen` if that is one there. `None` outside a repository.
pub fn probe(dir: &Path, chosen: Option<&str>) -> Option<Git> {
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "core.quotePath=false"])
            .args(args)
            // Looking must not get in the way of a git command in the session.
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    };
    let top = git(&["rev-parse", "--show-toplevel"])?;
    let root = PathBuf::from(top.trim());
    let project = root.file_name()?.to_string_lossy().into_owned();
    let branch = branch(&git(&["status", "--porcelain=v2", "--branch"])?);

    // Compare with the commit where this branch left master (or main). With
    // no such branch the last commit stands in, and before the first commit,
    // nothing at all.
    let fork = ["master", "main"].into_iter().find_map(|base| {
        let fork = git(&["merge-base", "HEAD", &format!("refs/heads/{base}")])?;
        Some((base.to_string(), fork.trim().to_string()))
    });
    let chosen = chosen.filter(|name| is_commit(&root, name));
    let fork = match chosen {
        Some(name) => Some((name.to_string(), name.to_string())),
        None => fork,
    };
    let against = match &fork {
        Some((_, fork)) => Some(fork.clone()),
        None => git(&["rev-parse", "--verify", "--quiet", "HEAD"]).map(|_| "HEAD".to_string()),
    };
    let from = against.as_deref().unwrap_or("--cached");
    let tracked = git(&["diff", "--name-status", "--no-renames", from]);
    let untracked = git(&["ls-files", "--others", "--exclude-standard"]);
    let files = changed_files(&tracked.unwrap_or_default(), &untracked.unwrap_or_default());
    Some(Git {
        project,
        branch,
        root,
        base: fork.map(|(base, _)| base),
        against,
        files,
    })
}

/// One file's diff from the commit `against`, as lines of a unified diff
/// without its header, with the whole file as context. An untracked file is
/// all additions.
pub fn diff(root: &Path, file: &Change, against: Option<&str>) -> Vec<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    command.args(["-c", "core.quotePath=false", "diff", "--no-color"]);
    command.args(["--no-ext-diff", "--no-renames", "--unified=1000000"]);
    if file.status == '?' {
        command.args(["--no-index", "--", "/dev/null", &file.path]);
    } else {
        command.args([against.unwrap_or("--cached"), "--", &file.path]);
    }
    let output = command.env("GIT_OPTIONAL_LOCKS", "0").output();
    // With `--no-index`, git reports a difference as a failure; its output
    // is what counts.
    match output {
        Ok(output) => diff_body(&String::from_utf8_lossy(&output.stdout)),
        Err(err) => vec![format!("Cannot run git: {err}")],
    }
}

/// The lines of `git diff` output from the first hunk on. What comes before
/// names the file, which the reader knows, unless it says something else,
/// such as that the file is binary.
fn diff_body(output: &str) -> Vec<String> {
    let header = [
        "diff ",
        "index ",
        "--- ",
        "+++ ",
        "new file mode",
        "deleted file mode",
        "old mode",
        "new mode",
    ];
    let mut in_hunks = false;
    let mut lines = Vec::new();
    for line in output.lines() {
        in_hunks |= line.starts_with("@@");
        if in_hunks || !header.iter().any(|start| line.starts_with(start)) {
            lines.push(line.to_string());
        }
    }
    if lines.is_empty() {
        lines.push("No differences.".into());
    }
    lines
}

/// The files in `git diff --name-status` output and a list of untracked
/// files, in path order.
fn changed_files(tracked: &str, untracked: &str) -> Vec<Change> {
    let tracked = tracked.lines().filter_map(|line| {
        let (status, path) = line.split_once('\t')?;
        Some(Change {
            status: status.chars().next()?,
            path: path.to_string(),
        })
    });
    let untracked = untracked.lines().filter(|path| !path.is_empty());
    let untracked = untracked.map(|path| Change {
        status: '?',
        path: path.to_string(),
    });
    let mut files: Vec<Change> = tracked.chain(untracked).collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// The branch in `git status --porcelain=v2 --branch` output. Off a branch,
/// the commit's short hash stands in.
fn branch(status: &str) -> String {
    let header = |key: &str| {
        let mut lines = status.lines();
        lines.find_map(|line| {
            line.strip_prefix("# ")?
                .strip_prefix(key)?
                .strip_prefix(' ')
        })
    };
    match header("branch.head") {
        Some("(detached)") | None => header("branch.oid")
            .map(|oid| oid.chars().take(7).collect())
            .unwrap_or_default(),
        Some(name) => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_output_gives_the_branch() {
        let status = "# branch.oid 0123456789abcdef\n# branch.head main\n";
        assert_eq!(branch(status), "main");
        let detached = "# branch.oid 0123456789abcdef\n# branch.head (detached)\n";
        assert_eq!(branch(detached), "0123456");
    }

    #[test]
    fn changed_files_are_listed_in_path_order_with_their_status() {
        let files = changed_files("M\tsrc/app.rs\nD\told.txt\nA\tsrc/new.rs\n", "notes.txt\n");
        let listed: Vec<String> = files
            .iter()
            .map(|file| format!("{} {}", file.status, file.path))
            .collect();
        assert_eq!(
            listed,
            ["? notes.txt", "D old.txt", "M src/app.rs", "A src/new.rs"]
        );
    }

    #[test]
    fn a_diff_is_shown_without_its_header() {
        let output = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n--- not a header\n";
        assert_eq!(
            diff_body(output),
            ["@@ -1 +1 @@", "-old", "+new", "--- not a header"]
        );
        let binary =
            "diff --git a/x b/x\nnew file mode 100644\nBinary files /dev/null and b/x differ\n";
        assert_eq!(diff_body(binary), ["Binary files /dev/null and b/x differ"]);
        assert_eq!(diff_body(""), ["No differences."]);
    }

    #[test]
    fn a_directory_outside_any_repository_has_no_git_status() {
        assert_eq!(probe(Path::new("/"), None), None);
        assert!(!is_commit(Path::new("/"), "HEAD"));
    }
}
