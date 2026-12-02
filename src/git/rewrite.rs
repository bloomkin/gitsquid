use std::collections::HashMap;
use std::path::Path;

use super::{git_read, git_write, git_write_stdin_env};

pub fn message(
    repo: &str,
    sha: &str,
    branch: &str,
    head: &str,
    message: &str,
) -> Result<String, String> {
    let reference = format!("refs/heads/{branch}");
    verify_checkout(repo, &reference, head)?;
    let operations = git_read(
        repo,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "MERGE_HEAD",
            "--git-path",
            "CHERRY_PICK_HEAD",
            "--git-path",
            "REVERT_HEAD",
            "--git-path",
            "rebase-merge",
            "--git-path",
            "rebase-apply",
            "--git-path",
            "sequencer",
        ],
    )?;
    if operations
        .stdout
        .lines()
        .any(|path| Path::new(path).exists())
    {
        return Err("Finish the Git operation in progress before editing a commit message.".into());
    }
    git_read(
        repo,
        &[
            "--no-replace-objects",
            "merge-base",
            "--is-ancestor",
            sha,
            head,
        ],
    )
    .map_err(|_| {
        "Check out a branch containing this commit before editing its message.".to_string()
    })?;

    let range = format!("{sha}..{head}");
    let descendants = git_read(
        repo,
        &[
            "--no-replace-objects",
            "rev-list",
            "--ancestry-path",
            "--reverse",
            "--topo-order",
            &range,
        ],
    )?;
    let sign = git_read(repo, &["config", "--type=bool", "--get", "commit.gpgsign"])
        .is_ok_and(|out| out.stdout.trim() == "true");

    // Rebuild only commits reachable from the edited commit. Reusing the original trees
    // and remapping affected parents preserves merges without touching the index or worktree.
    let mut rewritten = HashMap::<&str, String>::new();
    for oid in std::iter::once(sha).chain(descendants.stdout.lines()) {
        let commit = git_read(
            repo,
            &[
                "--no-replace-objects",
                "show",
                "-s",
                "--no-notes",
                "--no-show-signature",
                "--encoding=UTF-8",
                "--format=format:%T%x00%P%x00%an%x00%ae%x00%aI%x00%B",
                oid,
                "--",
            ],
        )?;
        let fields: Vec<_> = commit.stdout.splitn(6, '\0').collect();
        let [tree, parents, author, email, date, old_message] = fields.as_slice() else {
            return Err(format!("Could not read commit {oid}."));
        };
        let mut args = vec!["-c", "i18n.commitEncoding=UTF-8", "commit-tree", tree];
        for parent in parents.split_whitespace() {
            args.extend(["-p", rewritten.get(parent).map_or(parent, String::as_str)]);
        }
        if sign {
            args.push("-S");
        }
        let updated_message = if oid == sha { message } else { old_message };
        let result = git_write_stdin_env(
            repo,
            &args,
            updated_message.as_bytes(),
            &[
                ("GIT_AUTHOR_NAME", author),
                ("GIT_AUTHOR_EMAIL", email),
                ("GIT_AUTHOR_DATE", date),
            ],
        )?;
        rewritten.insert(oid, result.stdout.trim().to_owned());
    }

    let new_head = rewritten
        .get(head)
        .ok_or("Could not reconstruct the branch tip.")?;
    verify_checkout(repo, &reference, head)?;
    git_write(
        repo,
        &[
            "update-ref",
            "--no-deref",
            "-m",
            "gitsquid: edit commit message",
            &reference,
            new_head,
            head,
        ],
    )?;
    Ok(rewritten.remove(sha).expect("edited commit was rewritten"))
}

fn verify_checkout(repo: &str, branch_ref: &str, head: &str) -> Result<(), String> {
    let current = git_read(repo, &["symbolic-ref", "-q", "HEAD"]);
    if !current.is_ok_and(|out| out.stdout.trim() == branch_ref)
        || git_read(repo, &["rev-parse", "--verify", "HEAD"])?
            .stdout
            .trim()
            != head
    {
        return Err(
            "The checked-out branch changed. Reopen the message editor and try again.".into(),
        );
    }
    Ok(())
}
