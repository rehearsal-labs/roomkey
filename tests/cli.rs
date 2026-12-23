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
    let audit = p.ok(&["audit"]);
    let preview = p.ok(&["clean", "--dry-run"]);
    let clean = p.ok(&["clean"]);
    fs::set_permissions(&cache, original).unwrap();

    assert!(
        audit.contains("No worktrees are ready for automatic cleanup."),
        "{audit}"
    );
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

#[test]
fn audit_ranks_measured_worktrees_and_keeps_cleanup_counts_separate() {
    let p = Project::new();
    let empty = p.ok(&["audit"]);
    assert!(empty.contains("No linked worktrees."), "{empty}");
    assert!(!empty.contains("Disk usage"));
    p.ok(&["init"]);
    let small = PathBuf::from(p.ok(&["create", "small"]));
    fs::create_dir(small.join("cache")).unwrap();
    fs::write(small.join("cache/ignored"), "ignored only").unwrap();
    let large = p.main.parent().unwrap().join("large");
    p.git(&[
        "worktree",
        "add",
        "-b",
        "feature/large",
        large.to_str().unwrap(),
    ]);
    fs::write(large.join("draft"), vec![1u8; 2 * 1024 * 1024]).unwrap();
    let report = p.ok(&["audit"]);
    let header = report.split_once("\nDetails").unwrap().0;
    for phrase in [
        "Roomkey  /  Worktree audit",
        "2 linked worktrees",
        "MiB on disk",
        "1 with local changes",
        "Roomkey manages 1 of 2",
        "This needs attention",
        "Reclaim disk space",
        "1 untracked",
        "No worktrees are ready for automatic cleanup.",
    ] {
        assert!(header.contains(phrase), "{report}");
    }
    let ranked = header.split_once("Disk usage").unwrap().1;
    assert!(
        ranked.find("feature/large").unwrap() < ranked.find("small").unwrap(),
        "{report}"
    );
    fs::write(small.join("pending"), "local draft").unwrap();
    p.blocked(&["finish", "small"]);
    fs::remove_file(small.join("pending")).unwrap();
    let report = p.ok(&["audit"]);
    assert!(
        report.contains("No worktrees are ready for automatic cleanup."),
        "{report}"
    );
    fs::remove_file(small.join("cache/ignored")).unwrap();
    let report = p.ok(&["audit"]);
    assert!(report.contains("1 worktree ready for cleanup"), "{report}");
    let candidates = report
        .split_once("Reclaim disk space")
        .unwrap()
        .1
        .split_once("This needs attention")
        .unwrap()
        .0;
    assert!(
        candidates.contains("small") && !candidates.contains("feature/large"),
        "{report}"
    );
    assert!(small.exists() && large.join("draft").exists());
}

#[test]
fn audit_keeps_file_sizes_out_of_cleanup_recommendations() {
    let p = Project::new();
    let path = p.main.parent().unwrap().join("audit");
    p.git(&[
        "worktree",
        "add",
        "-b",
        "feature/audit",
        path.to_str().unwrap(),
    ]);
    fs::write(
        path.join(".gitignore"),
        "node_modules/\n.terraform/\noutputs/\n",
    )
    .unwrap();
    for name in ["package.json", "package-lock.json", ".terraform.lock.hcl"] {
        fs::write(path.join(name), "{}").unwrap();
    }
    let bytes = vec![77; 2 * 1024 * 1024];
    for dir in [
        "node_modules",
        ".terraform/providers",
        "outputs/release/node_modules",
        "other/node_modules",
        "tracked/node_modules",
    ] {
        fs::create_dir_all(path.join(dir)).unwrap();
        fs::write(path.join(dir).join("data"), &bytes).unwrap();
    }
    fs::write(path.join("outputs/release/package.json"), "{}").unwrap();
    fs::write(path.join("outputs/release/package-lock.json"), "{}").unwrap();
    fs::write(path.join("tracked/package.json"), "{}").unwrap();
    fs::write(path.join("tracked/package-lock.json"), "{}").unwrap();
    p.git(&[
        "-C",
        path.to_str().unwrap(),
        "add",
        "-f",
        "tracked/node_modules/data",
    ]);
    fs::write(path.join(".terraform/terraform.tfstate"), "private state").unwrap();
    fs::write(path.join("outputs/image.tvm"), &bytes).unwrap();
    symlink(
        path.join("outputs/image.tvm"),
        path.join("outputs/alias.tvm"),
    )
    .unwrap();

    // A second hard link and an external directory symlink must not inflate usage.
    fs::hard_link(
        path.join("node_modules/data"),
        path.join("node_modules/alias"),
    )
    .unwrap();
    let outside = p.main.parent().unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("extra"), vec![1u8; 6 * 1024 * 1024]).unwrap();
    symlink(&outside, path.join("node_modules/external")).unwrap();
    let report = p.ok(&["audit"]);
    for phrase in [
        "Node dependencies  outputs/release/node_modules",
        "2.0 MiB  Node dependencies  node_modules",
        "Terraform providers  .terraform/providers",
        "VM archive  outputs/image.tvm",
        "No worktrees are ready for automatic cleanup.",
        "Nothing changed.",
    ] {
        assert!(report.contains(phrase), "{report}");
    }
    for phrase in [
        "alias.tvm",
        "terraform.tfstate",
        "Reinstall",
        "terraform init",
        "Rebuildable",
        "roomkey clean",
        "\x1b[",
    ] {
        assert!(!report.contains(phrase), "{report}");
    }
    let decisions = report.split_once("Disk usage").unwrap().0;
    for phrase in [
        "Node dependencies",
        "Terraform",
        "VM archive",
        "node_modules",
    ] {
        assert!(!decisions.contains(phrase), "{report}");
    }
    assert_eq!(fs::read(path.join("outputs/image.tvm")).unwrap(), bytes);
}

#[test]
fn audit_and_save_detached_work_before_setup() {
    let p = Project::new();
    let folder = p.main.parent().unwrap().join("old task");
    let path = folder.to_str().unwrap();
    p.git(&["worktree", "add", "--detach", path]);
    p.git(&[
        "-C",
        path,
        "commit",
        "--allow-empty",
        "-qm",
        "detached change",
    ]);
    let tip = p.git(&["-C", path, "rev-parse", "HEAD"]);
    fs::write(folder.join(".gitignore"), "cache/\n*.tmp\n").unwrap();
    fs::write(folder.join("draft\nnotes"), "local work").unwrap();
    fs::write(folder.join("example.tmp"), "ignored").unwrap();
    let before = p.git(&["worktree", "list", "--porcelain"]);
    let report = p.ok(&["audit"]);
    for phrase in [
        "Unmanaged",
        "detached HEAD",
        "1 changed",
        "1 untracked",
        "1 ignored",
        "1 ahead of main",
    ] {
        assert!(report.contains(phrase), "{report}");
    }
    p.blocked(&["audit", "--base", "missing"]);
    assert_eq!(p.git(&["worktree", "list", "--porcelain"]), before);
    assert!(report.contains(&format!("git branch saved-work {tip}")));
    assert!(p.git(&["branch", "--list", "saved-work"]).is_empty());
    p.git(&["branch", "saved/draft", &tip]);
    assert_eq!(p.git(&["rev-parse", "saved/draft"]), tip);
    assert!(!p.ok(&["audit"]).contains("git branch saved-work"));
    assert!(
        p.ok(&["audit", "--base", "saved/draft"])
            .contains("tip in saved/draft")
    );
    assert_eq!(p.git(&["worktree", "list", "--porcelain"]), before);
    assert!(p.git(&["-C", path, "branch", "--show-current"]).is_empty());
    assert_eq!(
        fs::read_to_string(folder.join("draft\nnotes")).unwrap(),
        "local work"
    );
    assert!(!p.main.join(".git/roomkey").exists());
    assert!(!p.main.join(".codex").exists());
    assert!(!p.main.join(".claude").exists());
}

#[test]
fn external_worktrees_are_listed_without_cleanup_rights() {
    let p = Project::new();
    let folder = p.main.parent().unwrap().join("custom");
    let path = folder.to_str().unwrap();
    p.git(&["worktree", "add", "-b", "feature", path]);
    assert!(p.ok(&["list"]).contains(path));
    assert!(!p.main.join(".git/roomkey").exists());
    p.ok(&["init"]);
    p.git(&["worktree", "lock", path]);
    assert!(p.ok(&["audit"]).contains("Locked"));
    p.git(&["worktree", "unlock", path]);
    assert!(p.ok(&["list"]).contains("External"));
    p.blocked(&["keep", "custom"]);
    p.blocked(&["finish", "custom"]);
    p.ok(&["clean"]);
    assert!(p.ok(&["audit"]).contains("Unmanaged"));
    assert_eq!(p.git(&["-C", path, "branch", "--show-current"]), "feature");
}

#[test]
fn keep_protects_released_and_agent_owned_work_until_finished() {
    let p = Project::new();
    p.ok(&["init"]);
    let path = p.ok(&["create", "draft"]);
    let folder = Path::new(&path);
    let file = folder.join("notes");
    fs::write(&file, "in progress").unwrap();
    p.blocked(&["finish", "draft"]);
    assert!(p.ok(&["audit"]).contains("roomkey keep draft"));
    p.ok(&["keep", "draft"]);
    assert_eq!(fs::read_to_string(&file).unwrap(), "in progress");
    fs::remove_file(file).unwrap();
    assert!(p.ok(&["clean"]).contains("Kept"));
    assert!(folder.exists());
    p.ok(&["finish", "draft"]);
    assert!(!folder.exists());
    for agent in ["codex", "claude"] {
        let context = p.event(agent, "SessionStart", "owner", &p.main, json!({}), true);
        let owner = context
            .split("--owner ")
            .nth(1)
            .unwrap()
            .split(',')
            .next()
            .unwrap();
        let path = p.ok(&["create", "task", "--owner", owner]);
        p.ok(&["keep", "task"]);
        p.blocked(&["finish", "task"]);
        p.event(agent, "SessionEnd", "owner", &p.main, json!({}), true);
        assert!(p.ok(&["list"]).contains("manual | kept"));
        assert!(p.ok(&["clean"]).contains("Kept"));
        assert!(Path::new(&path).exists());
        p.ok(&["finish", "task"]);
    }
}

#[test]
fn missing_worktree_preserves_git_registration_and_commit() {
    let p = Project::new();
    let old = p.main.parent().unwrap().join("old");
    let path = old.to_str().unwrap();
    p.git(&["worktree", "add", "--detach", path]);
    p.git(&["-C", path, "commit", "--allow-empty", "-qm", "keep me"]);
    let tip = p.git(&["-C", path, "rev-parse", "HEAD"]);
    let moved = old.with_file_name("moved");
    fs::rename(&old, &moved).unwrap();
    let report = p.ok(&["audit"]);
    assert!(report.contains("Missing folder"), "{report}");
    assert!(report.contains("Disk usage unavailable"), "{report}");
    assert!(report.contains("1 with unknown change status"), "{report}");
    assert!(report.contains(&format!("git branch saved-work {tip}")));
    p.git(&["branch", "rescue", &tip]);
    assert_eq!(p.git(&["rev-parse", "rescue"]), tip);
    assert!(p.git(&["worktree", "list", "--porcelain"]).contains(path));
    assert!(moved.join(".git").exists());
}

#[test]
fn keep_after_a_launcher_exits_without_finishing() {
    let p = Project::new();
    p.ok(&["init"]);
    let bin = p._temp.path().join("tools");
    fs::create_dir(&bin).unwrap();
    use std::{
        io::{BufRead, BufReader},
        os::unix::fs::PermissionsExt,
    };
    let tool = bin.join("codex");
    fs::write(&tool, "#!/bin/sh\necho draft > notes\npwd\nread line\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let mut launcher = Command::new(BIN)
        .args(["codex", "interrupted"])
        .current_dir(&p.main)
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut read = BufReader::new(launcher.stdout.take().unwrap());
    let mut line = String::new();
    read.read_line(&mut line).unwrap();
    let path = line.trim().to_owned();
    assert!(!path.is_empty());
    p.blocked(&["finish", "codex-interrupted"]);
    // Interrupt only this test's launcher, then close the simulated agent's stdin.
    launcher.kill().unwrap();
    launcher.wait().unwrap();
    assert_eq!(read.read_line(&mut line).unwrap(), 0);
    assert!(p.ok(&["audit"]).contains("interrupted launcher"));
    p.ok(&["keep", "codex-interrupted"]);
    assert_eq!(
        fs::read_to_string(Path::new(&path).join("notes")).unwrap(),
        "draft\n"
    );
    assert!(p.ok(&["list"]).contains("manual | kept"));
}

#[test]
fn replaced_workspace_is_refused() {
    let p = Project::new();
    p.ok(&["init"]);
    let foreign = p.main.parent().unwrap().join("foreign");
    let path = foreign.to_str().unwrap();
    p.git(&["worktree", "add", "--detach", path]);
    let dest = foreign.with_file_name("renamed");
    fs::rename(&foreign, &dest).unwrap();
    symlink(&dest, &foreign).unwrap();
    assert!(p.ok(&["audit"]).contains("redirected path"));
    let owned = p.ok(&["create", "draft"]);
    let dir = Path::new(&owned);
    fs::write(dir.join("notes"), "keep").unwrap();
    p.blocked(&["finish", "draft"]);
    let moved = dir.with_file_name("moved");
    fs::rename(dir, &moved).unwrap();
    fs::create_dir(dir).unwrap();
    fs::copy(moved.join(".git"), dir.join(".git")).unwrap();
    p.blocked(&["keep", "draft"]);
    p.ok(&["clean"]);
    assert_eq!(fs::read_to_string(moved.join("notes")).unwrap(), "keep");
}

#[test]
fn optional_ports_are_local_and_session_guidance_follows_configuration() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new();
    let manifest = r#"{"scripts":{"dev":"vite"}}"#;
    fs::write(p.main.join("package.json"), manifest).unwrap();
    p.ok(&["init"]);
    p.blocked(&["dev"]);
    let bin = p._temp.path().join("tools");
    fs::create_dir(&bin).unwrap();
    let tool = |name: &str, body: &str| {
        let file = bin.join(name);
        fs::write(&file, format!("#!/bin/sh\nset -eu\n{body}")).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    };
    tool(
        "node",
        r#"if [ "$1" = "--version" ]; then echo v24.12.0; exit; fi
test -f "$1"
shift
if [ "$*" = "--version" ]; then echo 0.19.0; exit; fi
if env | grep -q ^PORTLESS_TUNNEL_OVERRIDE=; then exit 1; fi
test "$PORTLESS_UNPRIVILEGED" = 1
test "$PORTLESS_HTTPS" = 0
test "$PORTLESS_SYNC_HOSTS" = 0
if [ "$*" = "list --json" ]; then
printf '{"routes":[{"hostname":"shop.localhost","pid":%s},{"hostname":"orphan.localhost","pid":0}]}' "$PPID"
else
echo "launch:$*"
fi"#,
    );
    let invoke = |args: &[&str], success: bool| {
        let out = Command::new(BIN)
            .args(args)
            .current_dir(&p.main)
            .env(
                "PATH",
                format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
            )
            .env("PORTLESS_TUNNEL_OVERRIDE", "1")
            .output()
            .unwrap();
        let msg = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert_eq!(out.status.success(), success, "{args:?} {msg}");
        msg
    };
    tool("npm", "exit 1");
    invoke(&["init", "--ports"], false);
    assert!(!p.ok(&["status"]).contains("Automatic ports enabled"));
    tool(
        "npm",
        r#"test "$1" = install
test "$2" = --prefix
test "$3" = "$PWD"
case "$*" in *--ignore-scripts*portless@0.19.0) ;; *) exit 1;; esac
mkdir -p node_modules/portless/dist
touch node_modules/portless/dist/cli.js"#,
    );
    invoke(&["init", "--ports"], true);
    assert_eq!(
        fs::read_to_string(p.main.join("package.json")).unwrap(),
        manifest
    );
    assert!(!p.main.join("node_modules").exists());
    for agent in ["claude", "codex"] {
        assert!(
            p.event(agent, "SessionStart", "dev", &p.main, json!({}), true)
                .contains("roomkey dev")
        );
    }
    assert!(invoke(&["dev"], true).contains("launch:"));
    assert!(invoke(&["dev", "--", "node", "app.js"], true).contains("launch:run node app.js"));
    for script in [
        "vite --port 3000",
        "roomkey dev",
        "portless run vite",
        "vite build",
        "unknown-server",
    ] {
        fs::write(
            p.main.join("package.json"),
            json!({"scripts":{"dev":script}}).to_string(),
        )
        .unwrap();
        invoke(&["dev"], false);
    }
    fs::write(
        p.main.join("package.json"),
        r#"{"scripts":{"start":"ng serve"}}"#,
    )
    .unwrap();
    assert!(invoke(&["dev"], true).contains("launch:--script start"));
    fs::write(p.main.join("package.json"), r#"{"workspaces":["apps/*"]}"#).unwrap();
    fs::create_dir_all(p.main.join("apps/web")).unwrap();
    fs::write(p.main.join("apps/web/package.json"), manifest).unwrap();
    p.git(&["add", "apps/web/package.json"]);
    assert!(invoke(&["dev"], true).contains("launch:"));
    let state = p.main.join(".git/roomkey/proxy");
    fs::create_dir(&state).unwrap();
    fs::write(state.join("routes.json"), "[]").unwrap();
    let listing = invoke(&["list"], true);
    assert!(
        listing.contains("http://shop.localhost:") && !listing.contains("orphan"),
        "{listing}"
    );
    p.ok(&["init", "--no-ports"]);
    p.blocked(&["dev"]);
    assert!(
        !p.event("codex", "SessionStart", "dev", &p.main, json!({}), true)
            .contains("roomkey dev")
    );
}
