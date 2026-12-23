use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use std::{
    env,
    fs::{self, File},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};

fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut git = Command::new("git");
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("GIT_") {
            git.env_remove(key);
        }
    }
    let out = git
        .current_dir(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .context("Could not run Git")?;
    if !out.status.success() {
        bail!(
            "Git {} failed. {}",
            args[0],
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out)
}

pub fn worktree_status(dir: &Path, ignored: &str) -> Result<String> {
    let out = git_output(
        dir,
        &[
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            ignored,
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    // Git can exit successfully after skipping an unreadable directory.
    ensure!(
        out.stderr.is_empty(),
        "Git could not inspect every file. Check workspace permissions"
    );
    String::from_utf8(out.stdout).context("Git returned a non-UTF-8 path")
}

pub fn git_at(dir: &Path, args: &[&str]) -> Result<String> {
    let out = git_output(dir, args)?;
    let text = String::from_utf8(out.stdout).context("Git returned a non-UTF-8 path")?;
    Ok(text.strip_suffix('\n').unwrap_or(&text).to_owned())
}

pub fn path_str(p: &Path) -> Result<&str> {
    let s = p.to_str().context("Use a UTF-8 path")?;
    ensure!(!s.contains(['\n', '\r']), "Unsupported path");
    Ok(s)
}

pub fn plain(path: &Path) -> Result<()> {
    ensure!(
        !path.is_symlink() && (!path.try_exists()? || path.canonicalize()? == path),
        "Refusing a redirected path at {}",
        path.display()
    );
    Ok(())
}

pub fn trees(dir: &Path) -> Result<Vec<PathBuf>> {
    let listing = git_at(dir, &["worktree", "list", "--porcelain", "-z"])?;
    Ok(listing
        .split('\0')
        .filter_map(|line| line.strip_prefix("worktree ").map(PathBuf::from))
        .collect())
}

pub struct Repo {
    pub main: PathBuf,
    pub here: PathBuf,
    pub common: PathBuf,
    pub home: PathBuf,
    pub db: Connection,
    _lock: File,
}

impl Repo {
    pub fn open(dir: &Path, init: bool) -> Result<Self> {
        let here = PathBuf::from(
            git_at(dir, &["rev-parse", "--show-toplevel"])
                .context("Open a local Git repository first")?,
        )
        .canonicalize()?;
        let main = trees(&here)?
            .into_iter()
            .next()
            .context("No main checkout")?
            .canonicalize()?;
        let common = PathBuf::from(git_at(
            &here,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?);
        ensure!(
            common == main.join(".git") && common.is_dir(),
            "Use a standard Git repository with a main checkout"
        );
        plain(&common)?;
        let home = common.join("roomkey");
        plain(&home)?;
        if init {
            ensure!(here == main, "Run init in the permanent checkout");
            git_at(&main, &["rev-parse", "--verify", "HEAD"])
                .context("Create the first commit before setup")?;
            if !home.exists() {
                fs::create_dir(&home)?;
                fs::set_permissions(&home, fs::Permissions::from_mode(0o700))?;
            }
        }
        let database = home.join("registry.sqlite");
        plain(&database)?;
        ensure!(
            init || database.is_file(),
            "Run roomkey init in the permanent checkout first"
        );
        let lock_path = home.join("lock");
        plain(&lock_path)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)?;
        // Two agents often start at the same time. Never hold this lock while an agent runs.
        let started = std::time::Instant::now();
        loop {
            match lock.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if started.elapsed().as_secs() < 2 => {
                    std::thread::sleep(std::time::Duration::from_millis(25))
                }
                Err(e) => {
                    return Err(e)
                        .context("Another Roomkey operation is running. Try again shortly");
                }
            }
        }
        let db = Connection::open(database)?;
        if init {
            db.execute_batch("CREATE TABLE IF NOT EXISTS config(key TEXT PRIMARY KEY, value TEXT NOT NULL);
              CREATE TABLE IF NOT EXISTS rooms(
                name TEXT PRIMARY KEY, path TEXT UNIQUE NOT NULL, owner TEXT NOT NULL, base TEXT NOT NULL,
                start TEXT NOT NULL, inode INTEGER, admin TEXT, state TEXT NOT NULL, created INTEGER DEFAULT (unixepoch()));
              CREATE TABLE IF NOT EXISTS visitors(name TEXT REFERENCES rooms(name) ON DELETE CASCADE,
                session TEXT, PRIMARY KEY(name, session));")?;
        }
        db.execute_batch("PRAGMA foreign_keys=ON;")?;
        Ok(Self {
            main,
            here,
            common,
            home,
            db,
            _lock: lock,
        })
    }
    pub fn git(&self, args: &[&str]) -> Result<String> {
        git_at(&self.main, args)
    }
    pub fn get(&self, key: &str) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .db
            .query_row("SELECT value FROM config WHERE key=?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    }
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.db
            .execute("INSERT OR REPLACE INTO config VALUES(?1,?2)", [key, value])?;
        Ok(())
    }
    pub fn root(&self) -> Result<PathBuf> {
        let root = PathBuf::from(self.get("root")?.context("Run roomkey init first")?);
        plain(&root)?;
        ensure!(root.is_dir(), "The workspace directory is missing");
        Ok(root)
    }
    pub fn configure_root(&self, requested: Option<&Path>) -> Result<()> {
        let old = self.get("root")?;
        let root = if let Some(path) = requested {
            std::path::absolute(path)?
        } else if let Some(existing) = &old {
            PathBuf::from(existing)
        } else {
            self.main
                .parent()
                .context("No parent directory")?
                .join(".roomkey")
                .join(self.main.file_name().context("Missing repository name")?)
        };
        ensure!(
            !root.starts_with(&self.main) && root.parent().is_some(),
            "Choose a directory outside this repository"
        );
        for parent in root.ancestors() {
            plain(parent)?;
            ensure!(
                !parent.join(".git").exists(),
                "Workspaces must live outside existing checkouts"
            );
        }
        if let Some(existing) = old {
            ensure!(
                root == Path::new(&existing),
                "The workspace location is already configured. Keep its existing path"
            );
        }
        fs::create_dir_all(&root)?;
        plain(&root)?;
        self.set("root", path_str(&root)?)
    }
}
