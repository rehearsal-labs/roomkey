use crate::repo::{Repo, git_at, path_str, plain, trees, worktree_status};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::params;
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug)]
pub struct Room {
    pub name: String,
    pub path: PathBuf,
    pub owner: String,
    pub state: String,
    pub base: String,
    start: String,
    inode: Option<u64>,
    admin: Option<PathBuf>,
    pub age: i64,
}

impl Room {
    pub fn interrupted(&self) -> bool {
        let Some(pid) = self
            .owner
            .strip_prefix("launcher:")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            return false;
        };
        let Ok(result) = Command::new("/bin/ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .output()
        else {
            return false;
        };
        result.status.code() == Some(1) && result.stdout.is_empty() && result.stderr.is_empty()
    }
    pub fn branch(&self) -> String {
        format!("roomkey/{}", self.name)
    }
}

pub fn valid(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

impl Repo {
    pub fn rooms(&self) -> Result<Vec<Room>> {
        let mut stmt=self.db.prepare("SELECT name,path,owner,state,base,start,inode,admin,unixepoch()-created FROM rooms ORDER BY name")?;
        let rows = stmt.query_map([], |r| {
            Ok(Room {
                name: r.get(0)?,
                path: PathBuf::from(r.get::<_, String>(1)?),
                owner: r.get(2)?,
                state: r.get(3)?,
                base: r.get(4)?,
                start: r.get(5)?,
                inode: r.get(6)?,
                admin: r.get::<_, Option<String>>(7)?.map(PathBuf::from),
                age: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
    pub fn room(&self, name: &str) -> Result<Room> {
        self.rooms()?
            .into_iter()
            .find(|r| r.name == name)
            .context("Unknown workspace. Run roomkey list")
    }
    pub fn create(&self, name: &str, owner: &str, base: Option<&str>) -> Result<PathBuf> {
        ensure!(
            valid(name),
            "Use 1 to 80 lowercase letters, digits, hyphens or underscores. Start with a letter or digit"
        );
        ensure!(
            self.here == self.main,
            "Create workspaces from the permanent checkout"
        );
        let starting = match base {
            Some(b) => format!("refs/heads/{b}"),
            None => self
                .git(&["symbolic-ref", "HEAD"])
                .context("Choose a local branch with --base")?,
        };
        self.git(&["check-ref-format", &starting])?;
        let start = self.git(&["rev-parse", "--verify", &format!("{starting}^{{commit}}")])?;
        let path = self.root()?.join(name);
        let branch = format!("roomkey/{name}");
        let reference = format!("refs/heads/{branch}");
        ensure!(
            !path.is_symlink() && !path.try_exists()? && !trees(&self.main)?.contains(&path),
            "Workspace name in use. Run roomkey audit"
        );
        ensure!(
            self.git(&["for-each-ref", &reference])?.is_empty(),
            "The task branch already exists"
        );
        let target = path_str(&path)?;
        // Persist the reservation before calling Git so a crash cannot transfer ownership.
        self.db.execute("INSERT INTO rooms(name,path,owner,base,start,state) VALUES(?1,?2,?3,?4,?5,'creating')",
            params![name,target,owner,starting,start]).context("Workspace already reserved or registry unavailable")?;
        if let Err(e) = self.git(&["worktree", "add", "-b", &branch, target, &start]) {
            if !path.try_exists()?
                && self.git(&["for-each-ref", &reference])?.is_empty()
                && !trees(&self.main)?.contains(&path)
            {
                self.db.execute("DELETE FROM rooms WHERE name=?1", [name])?;
            }
            return Err(e);
        }
        plain(&path)?;
        let admin = git_at(&path, &["rev-parse", "--absolute-git-dir"])?;
        ensure!(
            git_at(&path, &["rev-parse", "HEAD"])? == start,
            "Starting commit changed. Inspect the workspace"
        );
        self.db.execute(
            "UPDATE rooms SET state='active',inode=?1,admin=?2 WHERE name=?3",
            params![path.metadata()?.ino(), admin, name],
        )?;
        Ok(path)
    }

    pub fn keep(&self, name: &str) -> Result<()> {
        ensure!(
            self.here == self.main,
            "Run roomkey keep from the permanent checkout"
        );
        let room = self.room(name)?;
        ensure!(
            matches!(room.state.as_str(), "active" | "released" | "kept"),
            "Check the reservation with roomkey audit"
        );
        self.verify_workspace(&room)?;
        // Keep the owner until its exit hook hands the workspace back.
        let owner = if room.state == "released" || room.interrupted() {
            "manual"
        } else {
            &room.owner
        };
        self.db.execute(
            "UPDATE rooms SET state='kept',owner=?1 WHERE name=?2",
            params![owner, name],
        )?;
        println!("Keeping {name}. Run roomkey finish {name} when done.");
        Ok(())
    }

    pub fn release(&self, room: &Room, owner: &str) -> Result<()> {
        ensure!(
            matches!(room.state.as_str(), "active" | "released" | "kept"),
            "Incomplete reservation. Inspect manually"
        );
        ensure!(
            room.owner == owner
                || (owner == "manual" && (room.state == "released" || room.interrupted())),
            "Another session owns this workspace"
        );
        if room.state == "kept" && owner != "manual" {
            self.db.execute(
                "UPDATE rooms SET owner='manual' WHERE name=?1",
                [&room.name],
            )?;
            return Ok(());
        }
        self.db.execute(
            "UPDATE rooms SET state='released' WHERE name=?1",
            [&room.name],
        )?;
        Ok(())
    }

    pub fn finish(&self, room: &Room, owner: &str) -> Result<()> {
        self.release(room, owner)?;
        self.remove(&self.room(&room.name)?)
    }

    pub fn list(&self) -> Result<()> {
        let rooms = self.rooms()?;
        let paths = trees(&self.main)?;
        let mut entries = Vec::new();
        for room in &rooms {
            let owner = room.owner.split(':').next().unwrap_or("unknown");
            let state = if room.state == "active" && room.interrupted() {
                "interrupted launcher"
            } else if room.state == "active" && room.age > 86400 {
                "active, check owner"
            } else {
                &room.state
            };
            entries.push((&room.path, format!("{} | {owner} | {state}", room.name)));
        }
        for path in paths.iter().skip(1) {
            if !rooms.iter().any(|room| room.path == *path) {
                entries.push((path, "External".into()));
            }
        }
        let routes = crate::ports::routes(self).unwrap_or_else(|e| {
            eprintln!("Could not read local URLs. {e}");
            Vec::new()
        });
        if entries.is_empty() && routes.is_empty() {
            println!("No linked worktrees.");
        }
        if !routes.is_empty() {
            entries.push((&self.main, "Original checkout".into()));
        }
        for (path, label) in entries {
            let urls: Vec<_> = routes
                .iter()
                .filter(|(cwd, _)| {
                    paths
                        .iter()
                        .filter(|p| cwd.starts_with(p))
                        .max_by_key(|p| p.components().count())
                        == Some(path)
                })
                .collect();
            if *path == self.main && urls.is_empty() {
                continue;
            }
            println!("{label} | {}", path.display());
            for (_, url) in urls {
                println!("  {url}")
            }
        }
        Ok(())
    }

    pub fn cleanup_check(&self, room: &Room) -> Result<()> {
        self.check(room).map(|_| ())
    }

    pub fn clean(&self, dry: bool) -> Result<()> {
        for room in self.rooms()? {
            let result = if dry {
                self.cleanup_check(&room)
            } else {
                self.remove(&room)
            };
            match result {
                Ok(()) => println!(
                    "{} {}",
                    if dry { "Would remove" } else { "Removed" },
                    room.name
                ),
                Err(e) => println!("Kept {}. {e}", room.name),
            }
        }
        Ok(())
    }
}

// Only this module constructs the evidence used for removal. The lock covers all
// cooperating clients. Git performs its own last check against external edits.
struct Permit {
    tip: String,
}

#[derive(Debug)]
pub struct Busy;
impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Open files or unable to confirm idle")
    }
}
impl std::error::Error for Busy {}

impl Repo {
    pub fn verify_workspace(&self, room: &Room) -> Result<()> {
        let path = &room.path;
        ensure!(
            valid(&room.name) && *path == self.root()?.join(&room.name) && *path != self.main,
            "Path is outside this project's workspace directory"
        );
        plain(path)?;
        ensure!(
            path.is_dir() && Some(path.metadata()?.ino()) == room.inode,
            "Missing or replaced workspace"
        );
        ensure!(
            self.here != *path,
            "Return to the permanent checkout before cleanup"
        );
        let visiting: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM visitors WHERE name=?1)",
            [&room.name],
            |r| r.get(0),
        )?;
        ensure!(!visiting, "Another session is registered");
        let admin = self.linked_admin(path)?;
        ensure!(
            room.admin.as_ref() == Some(&admin) && trees(&self.main)?.contains(path),
            "Git registration changed"
        );
        ensure!(
            git_at(path, &["symbolic-ref", "HEAD"])? == format!("refs/heads/{}", room.branch()),
            "The checked-out branch changed"
        );
        Ok(())
    }

    pub fn linked_admin(&self, path: &Path) -> Result<PathBuf> {
        plain(path)?;
        path_str(path)?;
        ensure!(
            path != self.main
                && path.is_dir()
                && path.join(".git").is_file()
                && !path.join(".git").is_symlink(),
            "Missing or replaced workspace"
        );
        let local = |args: &[&str]| git_at(path, args);
        let admin = PathBuf::from(local(&["rev-parse", "--absolute-git-dir"])?);
        plain(&admin)?;
        ensure!(
            admin.parent() == Some(&self.common.join("worktrees"))
                && local(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?
                    == path_str(&self.common)?
                && local(&["rev-parse", "--show-toplevel"])? == path_str(path)?,
            "Git registration changed"
        );
        let backlink = std::fs::read_to_string(admin.join("gitdir"))?;
        ensure!(
            admin
                .join(backlink.trim_end_matches(['\r', '\n']))
                .canonicalize()?
                == path.join(".git"),
            "Git registration changed"
        );
        for file in [
            "locked",
            "index.lock",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "BISECT_LOG",
        ] {
            ensure!(
                !admin.join(file).try_exists()?,
                "Locked or Git operation in progress"
            );
        }
        Ok(admin)
    }

    fn check(&self, room: &Room) -> Result<Permit> {
        ensure!(room.state != "kept", "Protected by roomkey keep");
        ensure!(
            room.state == "released",
            "{} workspace, awaiting release",
            room.state
        );
        self.verify_workspace(room)?;
        let path = &room.path;
        let local = |args: &[&str]| git_at(path, args);
        let tip = local(&["rev-parse", "HEAD"])?;
        ensure!(
            self.git(&["merge-base", &tip, &room.base])? == tip
                && self.git(&["merge-base", &room.start, &tip])? == room.start,
            "Unmerged commits or rewritten history"
        );
        ensure!(
            worktree_status(path, "--ignored")?.is_empty(),
            "Modified, untracked or ignored files remain"
        );
        ensure!(
            local(&["ls-files", "-v", "-z"])?
                .split('\0')
                .all(|s| s.is_empty() || s.starts_with("H ")),
            "Special index flags"
        );
        let busy = Command::new(lsof()?)
            .args(["-nP", "-t", "+D"])
            .arg(path)
            .output()?;
        ensure!(
            busy.status.code() == Some(1) && busy.stdout.is_empty() && busy.stderr.is_empty(),
            Busy
        );
        Ok(Permit { tip })
    }

    fn remove(&self, room: &Room) -> Result<()> {
        let Permit { tip } = self.check(room)?;
        let branch = room.branch();
        let reference = format!("refs/heads/{branch}");
        ensure!(
            self.git(&["rev-parse", &reference])? == tip,
            "The branch changed during cleanup"
        );
        self.git(&["worktree", "remove", path_str(&room.path)?])?;
        if room.path.try_exists()? || trees(&self.main)?.contains(&room.path) {
            bail!("Workspace still present. Run roomkey audit");
        }
        self.db
            .execute("DELETE FROM rooms WHERE name=?1", [&room.name])?;
        // Respect Git's merged-branch and active-checkout protections.
        if self.git(&["rev-parse", &reference])? != tip
            || !self
                .git(&["for-each-ref", "--format=%(upstream)", &reference])?
                .is_empty()
            || self.git(&["branch", "-d", &branch]).is_err()
        {
            eprintln!("Git kept the branch {branch}.");
        }
        Ok(())
    }
}

pub fn lsof() -> Result<&'static str> {
    ["/usr/sbin/lsof", "/usr/bin/lsof"]
        .into_iter()
        .find(|s| Path::new(s).is_file())
        .context("Install lsof to inspect workspace processes")
}
