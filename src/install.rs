use crate::repo::{Repo, plain};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub const AGENTS: [&str; 2] = ["claude", "codex"];
const BEGIN: &str = "# BEGIN roomkey local adapters";
const END: &str = "# END roomkey local adapters";

fn relative(agent: &str) -> &'static str {
    if agent == "claude" {
        ".claude/settings.local.json"
    } else {
        ".codex/hooks.json"
    }
}
fn write(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let dir = path.parent().context("No parent directory")?;
    plain(dir)?;
    fs::create_dir_all(dir)?;
    plain(path)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(contents)?;
    temp.as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    plain(path.parent().context("Missing parent directory")?)?;
    plain(path)?;
    if path.try_exists()? {
        Ok(Some(fs::read(path)?))
    } else {
        Ok(None)
    }
}

fn group(agent: &str, event: &str) -> Value {
    let command = format!(
        "d=$(git rev-parse --path-format=absolute --git-common-dir) && exec \"$d/roomkey/roomkey\" hook {agent}"
    );
    let mut spec = json!({"hooks":[{"type":"command","command":command,"timeout":if event=="SessionEnd"{3}else{20}}]});
    if event == "PreToolUse" {
        spec["matcher"] = json!("Bash");
    }
    spec
}

struct Change {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}
impl Change {
    fn apply(&self) -> Result<()> {
        if self.before == self.after {
            return Ok(());
        }
        ensure!(
            read(&self.path)? == self.before,
            "Settings changed during setup. Try again"
        );
        match &self.after {
            Some(data) => write(&self.path, data, 0o600)?,
            None => fs::remove_file(&self.path)?,
        }
        Ok(())
    }
}

impl Repo {
    fn hooks(&self, agent: &str, remove: bool) -> Result<Change> {
        let rel = relative(agent);
        let path = self.main.join(rel);
        let before = read(&path)?;
        ensure!(
            self.git(&["ls-files", "--", rel])?.is_empty(),
            "Refusing to edit tracked settings in {rel}"
        );
        let mut config = match &before {
            Some(bytes) => serde_json::from_slice::<Value>(bytes)
                .with_context(|| format!("Invalid JSON in {rel}. Your file was left alone"))?,
            None => json!({}),
        };
        ensure!(config.is_object(), "Expected a settings object in {rel}");
        let original = config.clone();
        let hooks = config
            .as_object_mut()
            .unwrap()
            .entry("hooks")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .context("Expected a hooks object")?;
        let mut events = vec!["SessionStart", "SessionEnd", "PreToolUse"];
        if agent == "claude" {
            events.extend(["WorktreeCreate", "WorktreeRemove"]);
        }
        for event in events {
            let spec = group(agent, event);
            if remove && !hooks.contains_key(event) {
                continue;
            }
            let list = hooks
                .entry(event)
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .context("Expected a hook list")?;
            if remove {
                list.retain(|item| item != &spec);
                if list.is_empty() {
                    hooks.remove(event);
                }
            } else if !list.contains(&spec) {
                if event.starts_with("Worktree") && !list.is_empty() {
                    bail!(
                        "Another {event} hook is installed. Keep one worktree manager per repository"
                    );
                }
                list.push(spec);
            }
        }
        if hooks.is_empty() {
            config.as_object_mut().unwrap().remove("hooks");
        }
        let after = if config == original {
            before.clone()
        } else if remove && config == json!({}) && self.get(&format!("{agent}-created"))?.is_some()
        {
            None
        } else {
            Some(format!("{}\n", serde_json::to_string_pretty(&config)?).into_bytes())
        };
        Ok(Change {
            path,
            before,
            after,
        })
    }

    fn exclusions(&self, remove: bool) -> Result<()> {
        let path = self.common.join("info/exclude");
        let before = read(&path)?;
        let mut text = String::from_utf8(before.clone().unwrap_or_default())?;
        let block = format!("\n{BEGIN}\n/.claude/settings.local.json\n/.codex/hooks.json\n{END}\n");
        if text.contains(BEGIN) {
            ensure!(
                text.contains(&block),
                "The local exclude block changed. Inspect .git/info/exclude"
            );
            if remove {
                text = text.replacen(&block, "", 1);
            }
        } else if !remove {
            text.push_str(&block);
        }
        Change {
            path,
            before,
            after: Some(text.into_bytes()),
        }
        .apply()
    }

    pub fn install(&self, root: Option<&Path>) -> Result<()> {
        let plans = AGENTS
            .iter()
            .map(|a| self.hooks(a, false))
            .collect::<Result<Vec<_>>>()?;
        self.configure_root(root)?;
        self.exclusions(false)?;
        for agent in AGENTS {
            self.git(&["check-ignore", "-q", "--", relative(agent)])
                .context("Git would expose local settings. Check ignore rules")?;
        }
        let binary = self.home.join("roomkey");
        let source = std::env::current_exe()?;
        if source != binary {
            write(&binary, &fs::read(source)?, 0o700)?;
        }
        for (plan, agent) in plans.iter().zip(AGENTS) {
            if plan.before.is_none() {
                self.set(&format!("{agent}-created"), "1")?
            }
            if plan.before != plan.after {
                self.set(&format!("{agent}-seen"), "0")?;
            }
            plan.apply()?;
        }
        self.set("installed", "yes")?;
        Ok(())
    }

    pub fn status(&self) -> Result<()> {
        if self.get("installed")?.as_deref() != Some("yes") {
            println!("Roomkey is disconnected. Run roomkey init to reconnect.");
            return Ok(());
        }
        println!("Workspaces in {}", self.root()?.display());
        if crate::ports::enabled(self)?.is_some() {
            println!("Automatic ports enabled. Start your app with roomkey dev.");
        }
        let mut ready = true;
        for agent in AGENTS {
            let label = if agent == "claude" {
                "Claude Code"
            } else {
                "Codex"
            };
            let plan = self.hooks(agent, false)?;
            if plan.before != plan.after || !self.home.join("roomkey").is_file() {
                println!("{label} needs repair. Run roomkey init.");
                ready = false;
            } else if self.get(&format!("{agent}-seen"))?.as_deref() == Some("1") {
                println!("{label} connected.");
            } else {
                ready = false;
                let step = if agent == "claude" {
                    "Open a new local session and review project hooks if prompted."
                } else {
                    "Review project hooks in Settings > Hooks or /hooks, then open a new local session."
                };
                println!("{label} is configured. {step}");
            }
        }
        if ready {
            println!("You're all set. Time to build.");
        } else {
            println!("You can skip agents you don't use. Run roomkey status to check again.");
        }
        Ok(())
    }

    pub fn uninstall(&self) -> Result<()> {
        ensure!(
            self.here == self.main,
            "Run uninstall from the permanent checkout"
        );
        if self.get("installed")?.as_deref() != Some("yes") {
            println!("Already disconnected.");
            return Ok(());
        }
        let plans = AGENTS
            .iter()
            .map(|a| self.hooks(a, true))
            .collect::<Result<Vec<_>>>()?;
        crate::ports::disable(self)?;
        for plan in plans {
            plan.apply()?;
        }
        for agent in AGENTS {
            self.db.execute(
                "DELETE FROM config WHERE key=?1",
                [format!("{agent}-created")],
            )?;
            self.set(&format!("{agent}-seen"), "0")?;
        }
        self.exclusions(true)?;
        let binary = self.home.join("roomkey");
        if binary.try_exists()? {
            fs::remove_file(binary)?;
        }
        self.set("installed", "no")?;
        println!("Disconnected. Existing workspaces and their private registry were preserved.");
        Ok(())
    }
}
