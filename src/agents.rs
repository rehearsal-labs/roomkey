use crate::{install::AGENTS, repo::Repo, rooms::valid};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    env,
    io::{self, Read},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitStatus, Stdio},
};

fn label(agent: &str, id: &str) -> String {
    let hash = format!("{:x}", Sha256::digest(id.as_bytes()));
    format!("{agent}:{}", &hash[..24])
}

pub fn retry_cleanup(name: &str, owner: &str) -> Result<()> {
    ensure!(owner.starts_with("native:claude:"), "Unknown native owner");
    cleanup_after_exit(name, owner)
}

// Child shells and the parent CLI can outlive an exit hook briefly.
// Release the lock between attempts and recheck ownership and safety each time.
fn cleanup_after_exit(name: &str, owner: &str) -> Result<()> {
    let cwd = env::current_dir()?;
    for wait_ms in [0, 150, 350, 750, 1500] {
        std::thread::sleep(std::time::Duration::from_millis(wait_ms));
        let repo = Repo::open(&cwd, false)?;
        let Some(room) = repo.rooms()?.into_iter().find(|r| r.name == name) else {
            return Ok(());
        };
        ensure!(
            room.owner == owner && (room.state == "released" || owner.starts_with("launcher:")),
            "Reservation changed"
        );
        match repo.finish(&room, owner) {
            Err(error) if error.is::<crate::rooms::Busy>() => continue,
            result => return result,
        }
    }
    Err(crate::rooms::Busy.into())
}

pub fn session(agent: &str, task: &str, base: Option<&str>, args: &[String]) -> Result<ExitStatus> {
    let cwd = env::current_dir()?;
    let name = format!("{agent}-{task}");
    let pid = std::process::id().to_string();
    let owner = format!("launcher:{pid}");
    let repo = Repo::open(&cwd, false)?;
    let auto_ports = crate::ports::enabled(&repo)?.is_some();
    let path = repo.create(&name, &owner, base)?;
    drop(repo);
    eprintln!("Workspace {}", path.display());
    let mut cmd = Command::new(agent);
    if auto_ports {
        if agent == "claude" && !args.iter().any(|a| a.starts_with("--append-system-prompt")) {
            cmd.args(["--append-system-prompt", crate::ports::GUIDANCE]);
        }
        eprintln!("Automatic ports enabled. Use roomkey dev inside this workspace.");
    }
    let result = cmd
        .args(args)
        .current_dir(path)
        .env("ROOMKEY_LAUNCHER", &pid)
        .status();
    if let Err(error) = cleanup_after_exit(&name, &owner) {
        eprintln!("Kept {name}. {error}. Run roomkey audit.");
    }
    result.with_context(|| format!("Could not launch {agent}"))
}

pub fn verify_owner(owner: &str) -> Result<()> {
    if owner == "manual" {
        return Ok(());
    }
    let (agent, tag) = owner.split_once(':').context("Invalid session label")?;
    ensure!(
        AGENTS.contains(&agent) && tag.len() == 24 && tag.bytes().all(|c| c.is_ascii_hexdigit()),
        "Invalid session label"
    );
    Ok(())
}

pub fn handle(agent: &str) -> Result<()> {
    ensure!(AGENTS.contains(&agent), "Unknown agent");
    let input: Value = serde_json::from_reader(io::stdin().take(1024 * 1024))?;
    let field = |k: &str| {
        input[k]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Missing hook field")
    };
    let event = field("hook_event_name")?;
    let cwd = Path::new(field("cwd")?);
    let repo = Repo::open(cwd, false)?;
    ensure!(
        repo.get("installed")?.as_deref() == Some("yes"),
        "Project is disconnected"
    );
    let rooms = repo.rooms()?;
    let current = rooms.iter().find(|room| room.path == repo.here);
    ensure!(
        repo.here == repo.main || current.is_some(),
        "Unmanaged checkout"
    );
    if event == "PreToolUse" {
        if let Some(command) = input["tool_input"]["command"].as_str() {
            let tokens: Vec<_> = command.split_whitespace().collect();
            if matches!(
                tokens.as_slice(),
                ["git", "worktree", "add" | "remove" | "move" | "prune", ..]
            ) {
                println!(
                    "{}",
                    json!({"hookSpecificOutput":{"hookEventName":event,"permissionDecision":"deny",
                    "permissionDecisionReason":"Use Roomkey to manage this project's workspaces."}})
                );
            }
        }
        return Ok(());
    }
    let owner = label(agent, field("session_id")?);
    // A child may be invoked from a checkout that it wants to release.
    env::set_current_dir(&repo.main)?;
    match event {
        "WorktreeCreate" if agent == "claude" => {
            let name = format!("claude-{}", field("name")?);
            ensure!(valid(&name), "Choose a short lowercase worktree name");
            let path = repo.create(&name, &format!("native:{owner}"), None)?;
            println!("{}", path.display());
        }
        "WorktreeRemove" if agent == "claude" => {
            let path = Path::new(field("worktree_path")?);
            let room = rooms
                .iter()
                .find(|r| r.path == path)
                .context("Unknown workspace. Nothing removed")?;
            repo.finish(room, &format!("native:{owner}"))?;
        }
        "SessionStart" => {
            if let Some(room) = current {
                let launcher = env::var("ROOMKEY_LAUNCHER")
                    .ok()
                    .map(|s| format!("launcher:{s}"));
                if room.owner != owner
                    && room.owner != format!("native:{owner}")
                    && launcher.as_deref() != Some(&room.owner)
                {
                    repo.db.execute(
                        "INSERT OR IGNORE INTO visitors VALUES(?1,?2)",
                        [&room.name, &owner],
                    )?;
                }
            }
            repo.set(&format!("{agent}-seen"), "1")?;
            let abandoned = rooms
                .iter()
                .any(|r| r.state == "creating" || (r.state == "active" && r.age > 86400));
            let mut context: String = if current.is_some() {
                "This session already has an isolated Git worktree. Work here. The owner manages cleanup.".into()
            } else {
                let count = rooms.len();
                format!(
                    "Roomkey is enabled here. There are {count} registered workspaces. Keep routine work in this checkout. For isolation, from this checkout run .git/roomkey/roomkey create {agent}-TASK --owner {owner}, replacing TASK with a short lowercase name. Work only in the returned directory. If you cannot access it, ask for access. Never clone a substitute. When done, from the permanent checkout run .git/roomkey/roomkey finish {agent}-TASK --owner {owner}. Report retained work. Leave other sessions alone. Keep local paths, labels and hook files out of shared artifacts."
                )
            };
            if crate::ports::enabled(&repo)?.is_some() {
                context.push_str(crate::ports::GUIDANCE);
            }
            if abandoned {
                context.push_str(" Roomkey found an old or incomplete reservation. Report it and leave it in place.");
            }
            println!(
                "{}",
                json!({"hookSpecificOutput":{"hookEventName":event,"additionalContext":context}})
            );
        }
        "SessionEnd" => {
            repo.db
                .execute("DELETE FROM visitors WHERE session=?1", [&owner])?;
            // Claude --worktree can send SessionEnd without WorktreeRemove.
            // The parent still has the worktree open until this hook returns.
            if let Some(room) = current
                && room.owner == format!("native:{owner}")
                && matches!(room.state.as_str(), "active" | "kept")
                && matches!(
                    input["reason"].as_str(),
                    Some("other" | "prompt_input_exit")
                )
            {
                repo.release(room, &room.owner)?;
                if room.state == "kept" {
                    return Ok(());
                }
                let _cleanup = Command::new(env::current_exe()?)
                    .arg("retry-cleanup")
                    .arg(&room.name)
                    .arg(&room.owner)
                    .current_dir(&repo.main)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .process_group(0)
                    .spawn()
                    .context("Workspace released. Run roomkey clean to retry")?;
            }
            for room in rooms
                .iter()
                .filter(|r| r.owner == owner && matches!(r.state.as_str(), "active" | "kept"))
            {
                if let Err(e) = repo.finish(room, &owner) {
                    eprintln!("Kept {}. {e}", room.name)
                }
            }
        }
        _ => anyhow::bail!("Unsupported hook event"),
    }
    Ok(())
}
