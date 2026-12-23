mod agents;
mod audit;
mod install;
mod ports;
mod repo;
mod rooms;
use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
use repo::{Repo, git_at};
use std::{env, fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    action: Action,
}
#[derive(Args)]
struct Launch {
    /// A short task name
    task: String,
    /// Local branch to start from
    #[arg(long)]
    base: Option<String>,
    /// Optional arguments to the installed agent CLI
    #[arg(last = true)]
    args: Vec<String>,
}
#[derive(Subcommand)]
enum Action {
    /// Connect Claude Code and Codex in this repository
    Init {
        /// Choose a dedicated workspace directory outside the checkout
        #[arg(long)]
        root: Option<PathBuf>,
        /// Enable automatic ports without a prompt
        #[arg(long, conflicts_with = "no_ports")]
        ports: bool,
        /// Skip or disable automatic ports
        #[arg(long)]
        no_ports: bool,
    },
    /// Show setup progress and the next step for each agent
    Status,
    /// Try workspace creation and cleanup in a disposable local repository
    Demo,
    /// Start Claude Code in its own workspace
    Claude(Launch),
    /// Start Codex in its own workspace
    Codex(Launch),
    /// Create a workspace from a local branch
    Create {
        name: String,
        #[arg(long)]
        base: Option<String>,
        #[arg(long, hide = true, default_value = "manual")]
        owner: String,
    },
    /// Show linked worktrees and their local URLs
    List,
    /// Run the development server with automatic ports
    Dev {
        /// Optional server command after -- (use {PORT} for a custom port)
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Inspect managed and unmanaged workspaces without deleting anything
    Audit {
        /// Compare worktree tips with this branch or commit
        #[arg(long)]
        base: Option<String>,
    },
    /// Protect a workspace from cleanup until you finish it
    Keep { name: String },
    /// Release a workspace and remove it if clean, merged and idle
    Finish {
        name: String,
        #[arg(long, hide = true, default_value = "manual")]
        owner: String,
    },
    /// Retry safe cleanup of previously released workspaces
    Clean {
        #[arg(long)]
        dry_run: bool,
    },
    /// Remove local integrations and keep existing workspaces
    Uninstall,
    #[command(hide = true)]
    Hook { agent: String },
    #[command(hide = true)]
    RetryCleanup { name: String, owner: String },
}

fn demo() -> Result<()> {
    let dir = tempfile::Builder::new().prefix("roomkey-demo-").tempdir()?;
    // macOS exposes its temporary directory through the /var symlink.
    let main = dir.path().canonicalize()?.join("sample");
    fs::create_dir(&main)?;
    let git = |args: &[&str]| git_at(&main, args);
    git(&["init", "-q", "-b", "main"])?;
    git(&["config", "core.hooksPath", "/dev/null"])?;
    git(&[
        "-c",
        "user.name=Demo",
        "-c",
        "user.email=demo@example.invalid",
        "commit",
        "--no-gpg-sign",
        "-qm",
        "Initial demo",
        "--allow-empty",
    ])?;
    let repo = Repo::open(&main, true)?;
    let root = main.parent().unwrap().join("workspaces");
    fs::create_dir(&root)?;
    repo.set("root", repo::path_str(&root)?)?;
    println!("Trying two simulated agents in a disposable Git repository.");
    let a = repo.create("claude-example", "manual", None)?;
    let b = repo.create("codex-example", "manual", None)?;
    ensure!(a != b, "Expected two workspaces");
    fs::write(b.join("draft.txt"), "example")?;
    repo.finish(&repo.room("claude-example")?, "manual")?;
    ensure!(!a.exists(), "Clean workspace remains");
    println!("Removed the clean workspace.");
    let blocked = repo
        .finish(&repo.room("codex-example")?, "manual")
        .err()
        .context("Expected protection for the example draft")?;
    ensure!(
        b.join("draft.txt").is_file() && blocked.to_string().starts_with("Modified"),
        "Unexpected cleanup result"
    );
    println!("Kept the unfinished workspace and its draft.");
    drop(repo);
    dir.close()?;
    println!("Demo complete. Removed the disposable repository.");
    Ok(())
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let dir = env::current_dir()?;
    match cli.action {
        Action::Init {
            root,
            ports,
            no_ports,
        } => {
            Repo::open(&dir, true)?.install(root.as_deref())?;
            ports::setup(&dir, ports, no_ports)?;
            Repo::inspect(&dir)?.status()?;
        }
        Action::Dev { command } => ports::launch(&dir, &command)?,
        Action::Audit { base } => audit::report(&Repo::inspect(&dir)?, base.as_deref())?,
        Action::List => Repo::inspect(&dir)?.list()?,
        Action::Demo => demo()?,
        Action::RetryCleanup { name, owner } => agents::retry_cleanup(&name, &owner)?,
        Action::Hook { agent } => agents::handle(&agent)?,
        Action::Claude(ref opts) | Action::Codex(ref opts) => {
            let agent = if matches!(cli.action, Action::Claude(_)) {
                "claude"
            } else {
                "codex"
            };
            let exit = agents::session(agent, &opts.task, opts.base.as_deref(), &opts.args)?;
            return Ok(ExitCode::from(exit.code().unwrap_or(1) as u8));
        }
        other => {
            let repo = Repo::open(&dir, false)?;
            match other {
                Action::Status => repo.status()?,
                Action::Create { name, base, owner } => {
                    agents::verify_owner(&owner)?;
                    println!("{}", repo.create(&name, &owner, base.as_deref())?.display());
                }
                Action::Keep { name } => repo.keep(&name)?,
                Action::Finish { name, owner } => {
                    agents::verify_owner(&owner)?;
                    let room = repo.room(&name)?;
                    repo.finish(&room, &owner)
                        .with_context(|| format!("Kept {name}"))?;
                    println!("Removed {name}.");
                }
                Action::Clean { dry_run } => repo.clean(dry_run)?,
                Action::Uninstall => repo.uninstall()?,
                _ => unreachable!(),
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}
fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("roomkey: {err:#}");
            ExitCode::FAILURE
        }
    }
}
