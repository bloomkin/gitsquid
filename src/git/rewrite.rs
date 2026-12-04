use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::{CommitRange, git_read, git_write, git_write_stdin_env};

pub fn message(
    repo: &str,
    sha: &str,
    branch: &str,
    head: &str,
    message: &str,
) -> Result<String, String> {
    let rewrite = Rewrite::new(repo, branch, head)?;
    let commit = read_commit(repo, sha)?;
    let new = rewrite.commit(&commit, commit.parents(), message)?;
    rewrite.finish(sha, sha, &new, &[], "gitsquid: edit commit message")?;
    Ok(new)
}

pub fn squash(repo: &str, range: &CommitRange, branch: &str, head: &str) -> Result<String, String> {
    let rewrite = Rewrite::new(repo, branch, head)?;
    if range.commits.len() < 2 {
        return Err("Select at least two commits to squash.".into());
    }
    let mut commits = Vec::with_capacity(range.commits.len());
    for (index, sha) in range.commits.iter().enumerate() {
        let parent = range.commits.get(index + 1).or(range.base.as_ref());
        let commit = read_commit(repo, sha)?;
        if !commit.parents().eq(parent.map(String::as_str)) {
            return Err("Squash requires consecutive commits without merges.".into());
        }
        commits.push(commit);
    }
    if range.base.is_none()
        && git_read(repo, &["rev-parse", "--is-shallow-repository"])?.trim() == "true"
    {
        return Err("Fetch the full history before squashing at the shallow boundary.".into());
    }
    let mut combined_message = commits.iter().rev()
        .map(|commit| commit.message.trim_end_matches('\n'))
        .filter(|message| !message.is_empty())
        .collect::<Vec<_>>().join("\n\n");
    combined_message.push('\n');

    let mut combined = commits.pop().unwrap();
    combined.tree = std::mem::take(&mut commits[0].tree);
    let new = rewrite.commit(&combined, combined.parents(), &combined_message)?;
    rewrite.finish(range.oldest(), range.newest(), &new, &range.commits[1..], "gitsquid: squash commits")?;
    Ok(new)
}

struct Commit {
    tree: String,
    parents: String,
    author: String,
    email: String,
    date: String,
    message: String,
}

impl Commit {
    fn parents(&self) -> impl Iterator<Item = &str> {
        self.parents.split_whitespace()
    }
}

fn read_commit(repo: &str, oid: &str) -> Result<Commit, String> {
    let raw = git_read(repo, &[
        "--no-replace-objects", "show", "-s", "--no-notes", "--no-show-signature",
        "--encoding=UTF-8", "--format=format:%T%x00%P%x00%an%x00%ae%x00%aI%x00%B", oid, "--",
    ])?;
    let [tree, parents, author, email, date, message] = super::take_fields(&mut raw.splitn(6, '\0'))
        .ok_or_else(|| format!("Could not read commit {oid}."))?;
    Ok(Commit {
        tree: tree.into(), parents: parents.into(), author: author.into(),
        email: email.into(), date: date.into(), message: message.into(),
    })
}

struct Rewrite<'a> {
    repo: &'a str,
    reference: String,
    head: &'a str,
    sign: bool,
}

impl<'a> Rewrite<'a> {
    fn new(repo: &'a str, branch: &str, head: &'a str) -> Result<Self, String> {
        let rewrite = Self {
            repo,
            reference: format!("refs/heads/{branch}"),
            head,
            sign: git_read(repo, &["config", "--type=bool", "--get", "commit.gpgsign"])
                .is_ok_and(|out| out.trim() == "true"),
        };
        rewrite.verify_checkout()?;
        let operations = git_read(repo, &[
            "rev-parse", "--path-format=absolute",
            "--git-path", "MERGE_HEAD", "--git-path", "CHERRY_PICK_HEAD",
            "--git-path", "REVERT_HEAD", "--git-path", "rebase-merge",
            "--git-path", "rebase-apply", "--git-path", "sequencer",
        ])?;
        if operations.lines().any(|path| Path::new(path).exists()) {
            return Err("Finish the Git operation in progress before rewriting history.".into());
        }
        Ok(rewrite)
    }

    fn commit<'b>(
        &self,
        commit: &Commit,
        parents: impl Iterator<Item = &'b str>,
        message: &str,
    ) -> Result<String, String> {
        let mut args = vec!["-c", "i18n.commitEncoding=UTF-8", "commit-tree", &commit.tree];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        if self.sign {
            args.push("-S");
        }
        git_write_stdin_env(self.repo, &args, message.as_bytes(), &[
            ("GIT_AUTHOR_NAME", &commit.author),
            ("GIT_AUTHOR_EMAIL", &commit.email),
            ("GIT_AUTHOR_DATE", &commit.date),
        ]).map(|oid| oid.trim().to_owned())
    }

    fn finish(
        &self,
        oldest: &str,
        replaced: &str,
        replacement: &str,
        removed: &[String],
        reflog: &str,
    ) -> Result<(), String> {
        git_read(self.repo, &["--no-replace-objects", "merge-base", "--is-ancestor", replaced, self.head])
            .map_err(|_| "Check out a branch containing these commits before rewriting history.".to_owned())?;
        let range = format!("{oldest}..{}", self.head);
        let descendants = git_read(self.repo, &[
            "--no-replace-objects", "rev-list", "--ancestry-path", "--reverse", "--topo-order", &range,
        ])?;
        let removed: HashSet<_> = removed.iter().map(String::as_str).collect();
        let mut rewritten = HashMap::from([(replaced, replacement.to_owned())]);
        // Keep the original trees and remap affected parents. The index and worktree need no update.
        for oid in descendants.lines().filter(|oid| *oid != replaced && !removed.contains(oid)) {
            let commit = read_commit(self.repo, oid)?;
            if commit.parents().any(|parent| removed.contains(parent)) {
                return Err("A merge above the selection uses a commit inside it. Select a smaller range.".into());
            }
            let parents = commit.parents().map(|parent| rewritten.get(parent).map_or(parent, String::as_str));
            let new = self.commit(&commit, parents, &commit.message)?;
            rewritten.insert(oid, new);
        }
        let new_head = rewritten.get(self.head).ok_or("Could not reconstruct the branch tip.")?;
        self.verify_checkout()?;
        git_write(self.repo, &["update-ref", "--no-deref", "-m", reflog, &self.reference, new_head, self.head])?;
        Ok(())
    }

    fn verify_checkout(&self) -> Result<(), String> {
        let current = git_read(self.repo, &["symbolic-ref", "-q", "HEAD"]);
        if !current.is_ok_and(|out| out.trim() == self.reference)
            || git_read(self.repo, &["rev-parse", "--verify", "HEAD"])?.trim() != self.head
        {
            return Err("The checked-out branch changed. Retry from the current graph.".into());
        }
        Ok(())
    }
}
