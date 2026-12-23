use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::TempDir;
const BIN: &str = env!("CARGO_BIN_EXE_roomkey");

fn run(dir: &Path, cmd: &str, args: &[&str], success: bool) -> String {
    let out = Command::new(cmd)
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
    assert_eq!(out.status.success(), success, "{args:?} {text}");
    text.trim().into()
}
struct Project {
    _temp: TempDir,
    main: PathBuf,
}
impl Project {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let main = temp.path().canonicalize().unwrap().join("test repo");
        fs::create_dir(&main).unwrap();
        let p = Project { _temp: temp, main };
        p.git(&["init", "-q", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
            ("core.hooksPath", "/dev/null"),
            ("commit.gpgsign", "false"),
        ] {
            p.git(&["config", key, value]);
        }
        fs::write(p.main.join(".gitignore"), "cache/\n").unwrap();
        p.git(&["add", ".gitignore"]);
        p.git(&["commit", "-qm", "test: initial fixture"]);
        p
    }
    fn git(&self, args: &[&str]) -> String {
        run(&self.main, "git", args, true)
    }
    fn ok(&self, args: &[&str]) -> String {
        run(&self.main, BIN, args, true)
    }
    fn blocked(&self, args: &[&str]) -> String {
        run(&self.main, BIN, args, false)
    }
    fn event(
        &self,
        agent: &str,
        event: &str,
        session: &str,
        dir: &Path,
        extra: Value,
        success: bool,
    ) -> String {
        let file = if agent == "codex" {
            ".codex/hooks.json"
        } else {
            ".claude/settings.local.json"
        };
        let settings: Value =
            serde_json::from_slice(&fs::read(self.main.join(file)).unwrap()).unwrap();
        let cmd =
            settings["hooks"][event].as_array().unwrap().last().unwrap()["hooks"][0]["command"]
                .as_str()
                .unwrap();
        let mut payload = json!({"session_id":session,"hook_event_name":event,"cwd":dir});
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let mut child = Command::new("sh")
            .args(["-c", cmd])
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_eq!(
            out.status.success(),
            success,
            "{event} {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
}

#[test]
fn setup_preserves_other_hooks_and_reports_real_connections() {
    let p = Project::new();
    let path = p.main.join(".claude/settings.local.json");
    fs::create_dir(path.parent().unwrap()).unwrap();
    let original = json!({"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"true"}]}]},"custom":true});
    fs::write(&path, original.to_string()).unwrap();
    assert!(!p.ok(&["init"]).contains("Time to build"));
    let installed = fs::read(&path).unwrap();
    p.ok(&["init"]);
    assert_eq!(fs::read(&path).unwrap(), installed);
    assert_eq!(p.git(&["status", "--porcelain"]), "");
    for agent in ["claude", "codex"] {
        let reply = p.event(agent, "SessionStart", "test", &p.main, json!({}), true);
        assert!(reply.contains("Roomkey is enabled"));
        assert!(
            p.event(
                agent,
                "PreToolUse",
                "test",
                &p.main,
                json!({"tool_input":{"command":"git worktree add unwanted"}}),
                true
            )
            .contains("deny")
        );
    }
    assert!(p.ok(&["status"]).contains("Time to build"));
    let tree = PathBuf::from(p.ok(&["create", "keep"]));
    p.ok(&["uninstall"]);
    p.ok(&["uninstall"]);
    assert!(tree.exists());
    assert!(!p.main.join(".codex/hooks.json").exists());
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap(),
        original
    );
    assert!(p.ok(&["status"]).contains("disconnected"));
}

#[test]
fn unsafe_setup_and_foreign_paths_are_refused() {
    let p = Project::new();
    let external = p.main.parent().unwrap().join("outside");
    fs::create_dir(&external).unwrap();
    symlink(&external, p.main.join(".claude")).unwrap();
    p.blocked(&["init"]);
    assert_eq!(fs::read_dir(&external).unwrap().count(), 0);
    fs::remove_file(p.main.join(".claude")).unwrap();
    fs::create_dir(p.main.join(".codex")).unwrap();
    fs::write(p.main.join(".codex/hooks.json"), "{}").unwrap();
    p.git(&["add", ".codex/hooks.json"]);
    p.blocked(&["init"]);
    assert!(!p.main.join(".claude/settings.local.json").exists());
}

#[test]
fn unreadable_ignored_files_keep_the_workspace_registered() {
    use std::os::unix::fs::PermissionsExt;

    let p = Project::new();
    p.ok(&["init"]);
    let dir = PathBuf::from(p.ok(&["create", "private"]));
    let cache = dir.join("cache");
    fs::create_dir(&cache).unwrap();
    let draft = cache.join("draft");
    fs::write(&draft, "unfinished").unwrap();
    let before = p.git(&["worktree", "list", "--porcelain"]);
    let original = fs::metadata(&cache).unwrap().permissions();
    fs::set_permissions(&cache, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&cache).is_ok() {
        // Root can read mode 000, so this fixture needs an unprivileged user.
        fs::set_permissions(&cache, original).unwrap();
        return;
    }
    p.blocked(&["finish", "private"]);
    let preview = p.ok(&["clean", "--dry-run"]);
    let clean = p.ok(&["clean"]);
    fs::set_permissions(&cache, original).unwrap();

    for report in [preview, clean] {
        assert!(
            report.contains("Kept") && !report.contains("Would remove"),
            "{report}"
        );
    }
    assert_eq!(p.git(&["worktree", "list", "--porcelain"]), before);
    assert_eq!(
        run(&dir, "git", &["rev-parse", "--show-toplevel"], true),
        dir.to_str().unwrap()
    );
    assert_eq!(fs::read_to_string(draft).unwrap(), "unfinished");
}

#[test]
fn active_dirty_locked_and_unmerged_work_survives_until_safe() {
    let p = Project::new();
    p.ok(&["init"]);
    p.blocked(&["create", "../escape"]);
    let dir = PathBuf::from(p.ok(&["create", "example"]));
    p.blocked(&["create", "example"]);
    p.ok(&["clean"]);
    assert!(dir.exists());
    p.git(&["worktree", "lock", dir.to_str().unwrap()]);
    p.blocked(&["finish", "example"]);
    p.git(&["worktree", "unlock", dir.to_str().unwrap()]);
    fs::create_dir(dir.join("cache")).unwrap();
    for name in ["cache/ignored", "draft"] {
        let file = dir.join(name);
        fs::write(&file, "unfinished").unwrap();
        assert!(p.ok(&["clean"]).contains("Kept"));
        assert_eq!(fs::read_to_string(&file).unwrap(), "unfinished");
        fs::remove_file(file).unwrap();
    }
    fs::write(dir.join(".gitignore"), "changed\n").unwrap();
    p.blocked(&["finish", "example"]);
    run(&dir, "git", &["commit", "-qam", "test: change"], true);
    assert!(p.ok(&["clean"]).contains("Unmerged"));
    p.git(&["merge", "--ff-only", "roomkey/example"]);
    let held = fs::File::open(dir.join(".gitignore")).unwrap();
    assert!(p.ok(&["clean"]).contains("Kept"));
    drop(held);
    assert!(p.ok(&["clean", "--dry-run"]).contains("Would remove"));
    assert!(dir.exists());
    assert!(p.ok(&["clean"]).contains("Removed"));
    assert!(!dir.exists());
    assert_eq!(p.git(&["branch", "--list", "roomkey/example"]), "");
}

#[test]
fn independent_sessions_and_native_worktrees() {
    let p = Project::new();
    p.ok(&["init"]);
    let dir = PathBuf::from(p.event(
        "claude",
        "WorktreeCreate",
        "first",
        &p.main,
        json!({"name":"work"}),
        true,
    ));
    let remove = json!({"worktree_path":dir});
    p.event(
        "claude",
        "WorktreeRemove",
        "second",
        &p.main,
        remove.clone(),
        false,
    );
    p.event("codex", "SessionStart", "visitor", &dir, json!({}), true);
    p.event("claude", "WorktreeRemove", "first", &p.main, remove, false);
    assert!(dir.exists());
    p.event("codex", "SessionEnd", "visitor", &dir, json!({}), true);
    assert!(p.ok(&["clean"]).contains("Removed"));
    let output = p.event("codex", "SessionStart", "owner", &p.main, json!({}), true);
    let owner = output
        .split("--owner ")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap();
    let second = PathBuf::from(p.ok(&["create", "session", "--owner", owner]));
    p.event("codex", "SessionEnd", "other", &p.main, json!({}), true);
    assert!(second.exists());
    p.event("codex", "SessionEnd", "owner", &p.main, json!({}), true);
    assert!(!second.exists());
    let other = p.main.parent().unwrap().join("unmanaged");
    p.git(&["worktree", "add", "--detach", other.to_str().unwrap()]);
    assert!(p.ok(&["audit"]).contains("Unmanaged"));
    p.ok(&["clean"]);
    assert!(other.join(".git").exists());
}

#[test]
fn demo_needs_no_existing_project() {
    let temp = TempDir::new().unwrap();
    assert!(run(temp.path(), BIN, &["demo"], true).contains("Demo complete"));
    let alias = temp.path().join("alias");
    symlink(temp.path().canonicalize().unwrap(), &alias).unwrap();
    let demo = Command::new(BIN)
        .arg("demo")
        .env("TMPDIR", &alias)
        .output()
        .unwrap();
    assert!(
        demo.status.success(),
        "{}",
        String::from_utf8_lossy(&demo.stderr)
    );
    fs::remove_file(alias).unwrap();
    assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
}

#[test]
fn launcher_waits_for_a_closing_shell_and_rechecks_edits() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    p.ok(&["init"]);
    let bin = p._temp.path().join("commands");
    fs::create_dir(&bin).unwrap();
    let tool = bin.join("codex");
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    for (task, cmd) in [
        ("idle", "sleep 0.6"),
        ("busy", "sleep 0.25; echo unfinished > draft; sleep 0.35"),
    ] {
        fs::write(
            &tool,
            format!("#!/bin/sh\n( {cmd} ) </dev/null >/dev/null 2>&1 &\nexit 0\n"),
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let output = Command::new(BIN)
            .args(["codex", task])
            .current_dir(&p.main)
            .env("PATH", &path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let room = p
            .main
            .parent()
            .unwrap()
            .join(format!(".roomkey/test repo/codex-{task}"));
        if task == "idle" {
            assert!(!room.exists())
        } else {
            assert_eq!(
                fs::read_to_string(room.join("draft")).unwrap(),
                "unfinished\n"
            );
        }
    }
}

#[test]
fn native_exit_retries_after_claude_closes_and_preserves_drafts() {
    let p = Project::new();
    p.ok(&["init"]);
    for name in ["clean", "draft"] {
        let path = PathBuf::from(p.event(
            "claude",
            "WorktreeCreate",
            name,
            &p.main,
            json!({"name":name}),
            true,
        ));
        let open = fs::File::open(path.join(".gitignore")).unwrap();
        p.event(
            "claude",
            "SessionEnd",
            name,
            &path,
            json!({"reason":"clear"}),
            true,
        );
        assert!(p.ok(&["list"]).contains("active"));
        p.event(
            "claude",
            "SessionEnd",
            name,
            &path,
            json!({"reason":"other"}),
            true,
        );
        assert!(p.ok(&["list"]).contains("released"));
        if name == "draft" {
            fs::write(path.join("draft"), "unfinished").unwrap();
        }
        drop(open);
        if name == "clean" {
            for _ in 0..100 {
                if !path.exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(!path.exists());
        } else {
            assert!(p.ok(&["clean"]).contains("Kept"));
            assert_eq!(
                fs::read_to_string(path.join("draft")).unwrap(),
                "unfinished"
            );
        }
    }
}
