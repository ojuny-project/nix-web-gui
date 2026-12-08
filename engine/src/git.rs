use std::process::Command;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    pub branch: String,
    pub upstream: Option<String>,
    pub dirty: bool,
    pub ahead: u64,
    pub behind: u64,
    pub state: String,
}

#[derive(Debug, PartialEq, Eq)]
enum RemoteState {
    Current,
    Behind,
    Diverged,
}

pub fn status(dir: &str) -> Result<GitStatus, String> {
    run_git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| "the flake directory is not a git repository".to_string())?;
    let branch = run_git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string();
    let dirty = !run_git(dir, &["status", "--porcelain"])?.trim().is_empty();
    let upstream = run_git(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .ok()
    .map(|value| value.trim().to_string())
    .filter(|value| !value.is_empty());

    let (ahead, behind) = match &upstream {
        Some(_) => run_git(dir, &["rev-list", "--left-right", "--count", "HEAD...@{u}"])
            .ok()
            .and_then(|value| parse_counts(&value).ok())
            .unwrap_or((0, 0)),
        None => (0, 0),
    };

    let state = match &upstream {
        None => "no-upstream",
        Some(_) if behind == 0 && ahead == 0 => "current",
        Some(_) if behind == 0 => "ahead",
        Some(_) if ahead == 0 => "behind",
        Some(_) => "diverged",
    };

    Ok(GitStatus {
        branch,
        upstream,
        dirty,
        ahead,
        behind,
        state: state.to_string(),
    })
}

pub fn pull_ff_only(dir: &str) -> Result<(), String> {
    run_git(dir, &["pull", "--ff-only"]).map(|_| ())
}

/// Fetch the upstream refs so a later status compares against the real remote.
pub fn fetch(dir: &str) -> Result<(), String> {
    run_git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| "the flake directory is not a git repository".to_string())?;
    run_git(dir, &["fetch", "--prune"]).map(|_| ())
}

/// Unstaged working-tree diff together with the short status list. Untracked
/// files appear in the status block because `git diff` cannot show them.
pub fn diff(dir: &str) -> Result<String, String> {
    run_git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| "the flake directory is not a git repository".to_string())?;
    let status = run_git(dir, &["status", "--porcelain", "--", "."])?;
    let patch = run_git(dir, &["diff", "--no-color", "--", "."])?;
    let mut out = String::new();
    if !status.trim().is_empty() {
        out.push_str("Status:\n");
        out.push_str(status.trim_end());
        out.push_str("\n\n");
    }
    out.push_str(&patch);
    Ok(out)
}

/// Stage every change under the root and commit it without pushing.
pub fn commit(dir: &str, message: &str) -> Result<String, String> {
    if message.trim().is_empty() {
        return Err("commit message is required".to_string());
    }
    run_git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| "the flake directory is not a git repository".to_string())?;
    run_git(dir, &["add", "-A", "."])?;
    run_git(dir, &["commit", "-m", message.trim()])?;
    Ok(run_git(dir, &["rev-parse", "--short", "HEAD"])?
        .trim()
        .to_string())
}

/// Push the current branch to its configured upstream.
pub fn push(dir: &str) -> Result<String, String> {
    run_git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| "the flake directory is not a git repository".to_string())?;
    let upstream = run_git(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .map_err(|_| "no upstream branch is configured".to_string())?;
    run_git(dir, &["push"])?;
    Ok(upstream.trim().to_string())
}

/// Stage the working tree, commit it, and push when the branch is current.
pub fn sync(dir: &str, message: &str) -> Result<(), String> {
    if message.trim().is_empty() {
        return Err("commit message is required".to_string());
    }
    run_git(dir, &["rev-parse", "--is-inside-work-tree"])
        .map_err(|_| "the flake directory is not a git repository".to_string())?;
    run_git(
        dir,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .map_err(|_| "no upstream branch is configured".to_string())?;
    run_git(dir, &["fetch"])?;
    let counts = run_git(dir, &["rev-list", "--left-right", "--count", "HEAD...@{u}"])?;
    match classify(&counts)? {
        RemoteState::Current => {}
        RemoteState::Behind => {
            return Err(
                "the upstream branch has newer commits; nothing was committed or pushed"
                    .to_string(),
            )
        }
        RemoteState::Diverged => {
            return Err(
                "the branch and its upstream have diverged; nothing was committed or pushed"
                    .to_string(),
            )
        }
    }

    commit(dir, message)?;
    push(dir)?;
    Ok(())
}

fn parse_counts(output: &str) -> Result<(u64, u64), String> {
    let mut fields = output.split_whitespace();
    let mut next = || -> Result<u64, String> {
        fields
            .next()
            .ok_or_else(|| "cannot read git ahead/behind count".to_string())?
            .parse()
            .map_err(|_| "cannot read git ahead/behind count".to_string())
    };
    Ok((next()?, next()?))
}

fn classify(output: &str) -> Result<RemoteState, String> {
    let (ahead, behind) = parse_counts(output)?;
    Ok(if behind == 0 {
        RemoteState::Current
    } else if ahead == 0 {
        RemoteState::Behind
    } else {
        RemoteState::Diverged
    })
}

fn run_git(dir: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|error| format!("cannot run git {}: {error}", args.join(" ")))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if stderr.is_empty() { stdout } else { stderr };
    Err(if detail.is_empty() {
        format!("git {} failed", args.join(" "))
    } else {
        format!("git {}: {detail}", args.join(" "))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // INVENTORY: git.1.2
    // INVENTORY: git.1.3
    // INVENTORY: git.1.4
    #[test]
    fn classifies_remote_state() {
        assert_eq!(classify("0\t0").unwrap(), RemoteState::Current);
        assert_eq!(classify("2\t0").unwrap(), RemoteState::Current);
        assert_eq!(classify("0\t2").unwrap(), RemoteState::Behind);
        assert_eq!(classify("1\t2").unwrap(), RemoteState::Diverged);
    }

    #[test]
    fn rejects_an_empty_commit_message() {
        assert!(commit("/tmp", "").is_err());
        assert!(sync("/tmp", "  ").is_err());
    }

    use std::path::{Path, PathBuf};

    fn run(dir: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn base(label: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "nix-web-gui-git-{label}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    fn commit_file(dir: &Path, name: &str, body: &str, message: &str) -> String {
        std::fs::write(dir.join(name), body).unwrap();
        run(dir, &["add", "-A", "."]);
        run(dir, &["commit", "-m", message]);
        run(dir, &["rev-parse", "HEAD"]).trim().to_string()
    }

    fn repository(label: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = base(label);
        let origin = base.join("origin.git");
        std::fs::create_dir_all(&origin).unwrap();
        run(&origin, &["init", "--bare", "-b", "main"]);
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        run(&work, &["init", "-b", "main"]);
        run(
            &work,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        commit_file(&work, "file.txt", "one\n", "initial");
        run(&work, &["push", "-u", "origin", "main"]);
        (base, origin, work)
    }

    fn clone_of(origin: &Path, base: &Path, name: &str) -> PathBuf {
        let clone = base.join(name);
        run(
            base,
            &["clone", origin.to_str().unwrap(), clone.to_str().unwrap()],
        );
        clone
    }

    fn push_from(clone: &Path, name: &str, body: &str, message: &str) {
        commit_file(clone, name, body, message);
        run(clone, &["push"]);
    }

    // INVENTORY: git.1.1
    #[test]
    fn status_returns_every_field() {
        let (_base, _origin, work) = repository("status");
        let status = status(work.to_str().unwrap()).unwrap();
        assert_eq!(status.branch, "main");
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert!(!status.dirty);
        assert_eq!((status.ahead, status.behind), (0, 0));
        assert_eq!(status.state, "current");
        let _ = std::fs::remove_dir_all(_base);
    }

    #[test]
    fn status_reports_ahead_of_upstream() {
        let (base, _origin, work) = repository("status-ahead");
        commit_file(&work, "local.txt", "local\n", "local");
        let status = status(work.to_str().unwrap()).unwrap();
        assert_eq!((status.ahead, status.behind), (1, 0));
        assert_eq!(status.state, "ahead");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn fetch_updates_the_remote_tracking_ref() {
        let (base, origin, work) = repository("fetch");
        let other = clone_of(&origin, &base, "other");
        push_from(&other, "other.txt", "two\n", "second");
        let before = status(work.to_str().unwrap()).unwrap();
        assert_eq!(before.state, "current");
        fetch(work.to_str().unwrap()).unwrap();
        let after = status(work.to_str().unwrap()).unwrap();
        assert_eq!(after.state, "behind");
        assert_eq!(after.behind, 1);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.1.5
    #[test]
    fn status_reports_no_upstream() {
        let base = base("no-upstream");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        run(&work, &["init", "-b", "main"]);
        commit_file(&work, "file.txt", "one\n", "initial");
        let status = status(work.to_str().unwrap()).unwrap();
        assert_eq!(status.state, "no-upstream");
        assert!(status.upstream.is_none());
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.1.6
    #[test]
    fn status_rejects_a_non_repository() {
        let base = base("not-repo");
        let error = status(base.to_str().unwrap()).unwrap_err();
        assert_eq!(error, "the flake directory is not a git repository");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.2.1
    #[test]
    fn diff_starts_with_the_status_block() {
        let (base, _origin, work) = repository("diff-status");
        std::fs::write(work.join("file.txt"), "one\ntwo\n").unwrap();
        let output = diff(work.to_str().unwrap()).unwrap();
        assert!(output.starts_with("Status:"), "{output}");
        assert!(
            output.contains("M file.txt") || output.contains(" M file.txt"),
            "{output}"
        );
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.2.2
    #[test]
    fn diff_contains_the_added_line() {
        let (base, _origin, work) = repository("diff-body");
        std::fs::write(work.join("file.txt"), "one\ntwo\n").unwrap();
        let output = diff(work.to_str().unwrap()).unwrap();
        assert!(output.contains("+two"), "{output}");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.2.3
    #[test]
    fn diff_lists_untracked_files_without_a_hunk() {
        let (base, _origin, work) = repository("diff-untracked");
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        let output = diff(work.to_str().unwrap()).unwrap();
        assert!(output.contains("?? new.txt"), "{output}");
        assert!(!output.contains("+new"), "{output}");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.2.4
    #[test]
    fn diff_is_empty_for_a_clean_tree() {
        let (base, _origin, work) = repository("diff-clean");
        assert_eq!(diff(work.to_str().unwrap()).unwrap(), "");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.2.5
    #[test]
    fn diff_rejects_a_non_repository() {
        let base = base("diff-not-repo");
        let error = diff(base.to_str().unwrap()).unwrap_err();
        assert_eq!(error, "the flake directory is not a git repository");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.3.1
    #[test]
    fn pull_fast_forwards_a_behind_clone() {
        let (base, origin, work) = repository("pull");
        let other = clone_of(&origin, &base, "other");
        let expected = commit_file(&other, "other.txt", "two\n", "second");
        run(&other, &["push"]);
        pull_ff_only(work.to_str().unwrap()).unwrap();
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), expected);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.3.2
    #[test]
    fn pull_rejects_diverged_history() {
        let (base, origin, work) = repository("pull-diverged");
        let other = clone_of(&origin, &base, "other");
        push_from(&other, "other.txt", "two\n", "second");
        commit_file(&work, "local.txt", "local\n", "local");
        let head = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        assert!(pull_ff_only(work.to_str().unwrap()).is_err());
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.3.3
    #[test]
    fn pull_rejects_a_non_repository() {
        let base = base("pull-not-repo");
        let error = pull_ff_only(base.to_str().unwrap()).unwrap_err();
        assert!(error.contains("not a git repository"), "{error}");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.3.4
    #[test]
    fn pull_reaches_a_behind_clone() {
        let (base, origin, work) = repository("pull-result");
        let other = clone_of(&origin, &base, "other");
        push_from(&other, "other.txt", "two\n", "second");
        pull_ff_only(work.to_str().unwrap()).unwrap();
        assert_eq!(status(work.to_str().unwrap()).unwrap().behind, 0);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.4.1
    #[test]
    fn commit_rejects_an_empty_message() {
        let (base, _origin, work) = repository("commit-empty");
        let head = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        for message in ["", "   "] {
            let error = commit(work.to_str().unwrap(), message).unwrap_err();
            assert_eq!(error, "commit message is required");
        }
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.4.2
    #[test]
    fn commit_includes_tracked_and_untracked_files() {
        let (base, _origin, work) = repository("commit-all");
        std::fs::write(work.join("file.txt"), "changed\n").unwrap();
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        commit(work.to_str().unwrap(), "save").unwrap();
        let files = run(&work, &["show", "--name-only", "--format=", "HEAD"]);
        assert!(files.contains("file.txt"), "{files}");
        assert!(files.contains("new.txt"), "{files}");
        assert!(!status(work.to_str().unwrap()).unwrap().dirty);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.4.3
    #[test]
    fn commit_returns_the_short_head() {
        let (base, _origin, work) = repository("commit-sha");
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        run(&work, &["add", "-A", "."]);
        let sha = commit(work.to_str().unwrap(), "save").unwrap();
        assert_eq!(sha, run(&work, &["rev-parse", "--short", "HEAD"]).trim());
        assert!((7..=12).contains(&sha.len()));
        assert!(sha.chars().all(|character| character.is_ascii_hexdigit()));
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.4.4
    #[test]
    fn commit_does_not_move_the_origin() {
        let (base, _origin, work) = repository("commit-no-push");
        let before = run(&work, &["rev-parse", "origin/main"]).trim().to_string();
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        commit(work.to_str().unwrap(), "save").unwrap();
        let after = run(&work, &["rev-parse", "origin/main"]).trim().to_string();
        assert_eq!(before, after);
        assert_ne!(run(&work, &["rev-parse", "HEAD"]).trim(), before);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.4.5
    #[test]
    fn commit_rejects_a_non_repository() {
        let base = base("commit-not-repo");
        let error = commit(base.to_str().unwrap(), "save").unwrap_err();
        assert_eq!(error, "the flake directory is not a git repository");
        assert!(!base.join(".git").exists());
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.5.1
    #[test]
    fn push_moves_the_origin() {
        let (base, _origin, work) = repository("push");
        let head = commit_file(&work, "new.txt", "new\n", "save");
        push(work.to_str().unwrap()).unwrap();
        assert_eq!(run(&work, &["rev-parse", "origin/main"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.5.2
    #[test]
    fn push_reports_the_upstream() {
        let (base, _origin, work) = repository("push-name");
        commit_file(&work, "new.txt", "new\n", "save");
        assert_eq!(push(work.to_str().unwrap()).unwrap(), "origin/main");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.5.3
    #[test]
    fn push_requires_an_upstream() {
        let base = base("push-no-upstream");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        run(&work, &["init", "-b", "main"]);
        commit_file(&work, "file.txt", "one\n", "initial");
        let error = push(work.to_str().unwrap()).unwrap_err();
        assert_eq!(error, "no upstream branch is configured");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.5.4
    #[test]
    fn push_rejects_a_non_repository() {
        let base = base("push-not-repo");
        let error = push(base.to_str().unwrap()).unwrap_err();
        assert_eq!(error, "the flake directory is not a git repository");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.6.1
    #[test]
    fn sync_fetches_before_classifying() {
        let (base, origin, work) = repository("sync-fetch");
        let other = clone_of(&origin, &base, "other");
        push_from(&other, "other.txt", "two\n", "second");
        let error = sync(work.to_str().unwrap(), "save").unwrap_err();
        assert!(error.contains("newer commits"), "{error}");
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.6.2
    #[test]
    fn sync_refuses_a_behind_branch() {
        let (base, origin, work) = repository("sync-behind");
        let other = clone_of(&origin, &base, "other");
        push_from(&other, "other.txt", "two\n", "second");
        std::fs::write(work.join("staged.txt"), "staged\n").unwrap();
        run(&work, &["add", "-A", "."]);
        let head = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        let error = sync(work.to_str().unwrap(), "save").unwrap_err();
        assert!(error.contains("newer commits"), "{error}");
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.6.3
    #[test]
    fn sync_refuses_diverged_history() {
        let (base, origin, work) = repository("sync-diverged");
        let other = clone_of(&origin, &base, "other");
        push_from(&other, "other.txt", "two\n", "second");
        commit_file(&work, "local.txt", "local\n", "local");
        let head = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        let error = sync(work.to_str().unwrap(), "save").unwrap_err();
        assert!(error.contains("diverged"), "{error}");
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.6.4
    #[test]
    fn sync_commits_and_pushes_a_current_branch() {
        let (base, _origin, work) = repository("sync-current");
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        sync(work.to_str().unwrap(), "save").unwrap();
        assert_eq!(
            run(&work, &["rev-parse", "HEAD"]).trim(),
            run(&work, &["rev-parse", "origin/main"]).trim()
        );
        assert!(!status(work.to_str().unwrap()).unwrap().dirty);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.6.5
    #[test]
    fn sync_rejects_an_empty_message() {
        let (base, _origin, work) = repository("sync-empty");
        let head = run(&work, &["rev-parse", "HEAD"]).trim().to_string();
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        run(&work, &["add", "-A", "."]);
        let error = sync(work.to_str().unwrap(), "").unwrap_err();
        assert_eq!(error, "commit message is required");
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }

    // INVENTORY: git.6.6
    #[test]
    fn sync_requires_an_upstream() {
        let base = base("sync-no-upstream");
        let work = base.join("work");
        std::fs::create_dir_all(&work).unwrap();
        run(&work, &["init", "-b", "main"]);
        let head = commit_file(&work, "file.txt", "one\n", "initial");
        std::fs::write(work.join("new.txt"), "new\n").unwrap();
        run(&work, &["add", "-A", "."]);
        let error = sync(work.to_str().unwrap(), "save").unwrap_err();
        assert_eq!(error, "no upstream branch is configured");
        assert_eq!(run(&work, &["rev-parse", "HEAD"]).trim(), head);
        let _ = std::fs::remove_dir_all(base);
    }
}
