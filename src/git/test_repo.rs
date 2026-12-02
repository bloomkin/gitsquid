use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct TestRepo(PathBuf);

impl TestRepo {
    pub(crate) fn new() -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "gitsquid-test-{}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed),
        ));
        std::fs::create_dir(&dir).unwrap();
        let repo = Self(dir.canonicalize().unwrap());
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    pub(crate) fn with_author() -> Self {
        let repo = Self::new();
        repo.git(&["config", "user.name", "Test Author"]);
        repo.git(&["config", "user.email", "test@example.com"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "core.hooksPath", "/dev/null"]);
        repo
    }

    pub(crate) fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }

    pub(crate) fn git(&self, args: &[&str]) -> String {
        git_at(&self.0, args)
    }

    pub(crate) fn git_raw(&self, args: &[&str]) -> String {
        run_git(&self.0, args)
    }

    pub(crate) fn oid(&self, revision: &str) -> String {
        self.git(&["rev-parse", revision])
    }
}

impl Drop for TestRepo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn git_at(path: &Path, args: &[&str]) -> String {
    run_git(path, args).trim_end().to_owned()
}

fn run_git(path: &Path, args: &[&str]) -> String {
    let mut command = super::git_read_command(path.to_str().unwrap(), args);
    let out = command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
