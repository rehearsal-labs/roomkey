use crate::repo::{Repo, git_at, plain};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    env, fs,
    io::{self, IsTerminal, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub const GUIDANCE: &str = " When asked to run the local app, use roomkey dev from the workspace or package folder. Run \"$(git rev-parse --path-format=absolute --git-common-dir)/roomkey/roomkey\" dev. Use the printed local URL and check it responds. Never stop another workspace's server.";
const VERSION: &str = "0.19.0";

fn manifest(path: &Path) -> Option<Value> {
    let file = path.join("package.json");
    if file.is_symlink() {
        return None;
    }
    serde_json::from_slice(&fs::read(file).ok()?).ok()
}

enum App {
    Workspace,
    Configured,
    Dev,
    Start,
    Existing,
    Fixed,
    Unknown,
}

fn detect(dir: &Path) -> App {
    let package = manifest(dir).unwrap_or_default();
    let app = script_type(&package);
    if matches!(app, App::Existing) {
        return App::Existing;
    }
    if dir.join("portless.json").is_file()
        || dir.join(".config/portless.json").is_file()
        || package["portless"].is_object()
    {
        return App::Configured;
    }
    let workspace =
        dir.join("pnpm-workspace.yaml").is_file() || package.get("workspaces").is_some();
    if workspace
        && let Ok(files) = git_at(dir, &["ls-files", "-z", "--", ":(glob)*/**/package.json"])
    {
        let mut found = false;
        for file in files.split('\0').filter(|p| !p.is_empty()) {
            let path = dir.join(file);
            if let Some(parent) = path.parent()
                && plain(parent).is_ok()
                && let Some(m) = manifest(parent)
                && m["scripts"]["dev"].is_string()
            {
                match script_type(&m) {
                    App::Existing => return App::Existing,
                    App::Fixed => return App::Fixed,
                    App::Dev => found = true,
                    _ => {}
                }
            }
        }
        if found {
            return App::Workspace;
        }
    }
    app
}

fn script_type(package: &Value) -> App {
    for script in ["dev", "start"] {
        let Some(text) = package["scripts"][script].as_str() else {
            continue;
        };
        let mut words = text.split_whitespace().skip_while(|s| {
            s.contains('=')
                || matches!(
                    *s,
                    "npx" | "bunx" | "pnpm" | "exec" | "yarn" | "pnpx" | "cross-env"
                )
        });
        let program = words.next().unwrap_or_default();
        let arg = words.next().unwrap_or_default();
        if matches!(program, "portless" | "roomkey") {
            return App::Existing;
        }
        if text.split_whitespace().any(|word| {
            matches!(word, "--port" | "-p")
                || word.starts_with("--port=")
                || word.starts_with("PORT=")
        }) {
            return App::Fixed;
        }
        let server = match program {
            "vite" | "parcel" => !matches!(arg, "build" | "test" | "lint" | "check"),
            "ng" | "vue-cli-service" => arg == "serve",
            "react-scripts" | "expo" => arg == "start",
            "vitepress" | "astro" | "nuxt" | "nuxi" | "next" | "react-router" | "svelte-kit"
            | "wrangler" | "remix" | "gatsby" => matches!(arg, "dev" | "develop" | "vite:dev"),
            "node" | "tsx" | "nodemon" | "bun" | "deno" | "ts-node" | "nest" | "fastify"
            | "webpack-dev-server" => true,
            _ => false,
        };
        if server {
            return if script == "dev" {
                App::Dev
            } else {
                App::Start
            };
        }
    }
    App::Unknown
}

pub fn enabled(repo: &Repo) -> Result<Option<u16>> {
    Ok(repo
        .get("ports")?
        .and_then(|s| s.parse::<u16>().ok())
        .filter(|p| *p >= 1024))
}

fn cli(root: &Path) -> PathBuf {
    root.join("node_modules/portless/dist/cli.js")
}

fn tool(repo: &Repo) -> PathBuf {
    repo.home.join(format!("portless-{VERSION}"))
}

fn check_node() -> Result<()> {
    let output = Command::new("node")
        .arg("--version")
        .output()
        .context("Portless needs Node.js 24 or newer")?;
    let major = std::str::from_utf8(&output.stdout)?
        .trim_start_matches('v')
        .split('.')
        .next()
        .unwrap_or_default()
        .parse::<u32>()?;
    ensure!(
        output.status.success() && major >= 24,
        "Portless needs Node.js 24 or newer"
    );
    Ok(())
}

fn check_install(path: &Path) -> Result<()> {
    let file = cli(path);
    plain(&file)?;
    ensure!(
        file.is_file(),
        "Run roomkey init --ports to install Portless"
    );
    let output = Command::new("node").arg(file).arg("--version").output()?;
    ensure!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == VERSION,
        "Portless failed its version check"
    );
    Ok(())
}

fn install(repo: &Repo) -> Result<()> {
    check_node()?;
    let target = tool(repo);
    plain(&target)?;
    if target.try_exists()? {
        return check_install(&target);
    }
    let tmp = tempfile::Builder::new()
        .prefix("ports-")
        .tempdir_in(&repo.home)?;
    fs::write(tmp.path().join("package.json"), r#"{"private":true}"#)?;
    let result = Command::new("npm")
        .current_dir(tmp.path())
        .args(["install", "--prefix"])
        .arg(tmp.path())
        .args([
            "--ignore-scripts",
            "--no-save",
            "--no-package-lock",
            "--no-audit",
            "--no-fund",
            "--fetch-retries=1",
        ])
        .arg(format!("portless@{VERSION}"))
        .stdin(Stdio::null())
        .output()
        .context("Install npm to enable automatic ports")?;
    ensure!(
        result.status.success(),
        "Could not install Portless. Check npm and your network"
    );
    check_install(tmp.path())?;
    fs::rename(tmp.path(), target)?;
    Ok(())
}

pub fn setup(dir: &Path, yes: bool, no: bool) -> Result<()> {
    let repo = Repo::inspect(dir)?;
    if no {
        return disable(&Repo::open(dir, false)?);
    }
    if !yes {
        if repo.get("ports")?.is_some() || !io::stdin().is_terminal() || !io::stdout().is_terminal()
        {
            return Ok(());
        }
        match detect(&repo.main) {
            App::Unknown | App::Existing | App::Fixed => return Ok(()),
            _ => {}
        }
        print!(
            "\nStart the same app twice and both copies may try to use port 3000.\nRoomkey can give each copy its own port and address.\n\n  login.shop.localhost    cart.shop.localhost\n\nInstall Portless locally for this project? [y/N] "
        );
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Repo::open(dir, false)?.set("ports", "off");
        }
    }
    // The interactive prompt and npm are outside the workspace lock.
    if let Err(err) = install(&repo) {
        if yes {
            return Err(err).context("Roomkey is installed, but automatic port setup failed");
        }
        eprintln!("Automatic port setup failed. {err}. Roomkey is still installed.");
        return Ok(());
    }
    let repo = Repo::open(dir, false)?;
    ensure!(
        repo.get("installed")?.as_deref() == Some("yes"),
        "Setup changed. Run roomkey init again"
    );
    if enabled(&repo)?.is_none() {
        let port = match saved_port(&repo) {
            Some(port) if owns_listener(&repo, port)? => port,
            _ => free_port()?,
        };
        repo.set("ports", &port.to_string())?;
    }
    Ok(())
}

fn command(repo: &Repo, port: u16) -> Result<Command> {
    let file = cli(&tool(repo));
    plain(&file)?;
    ensure!(
        file.is_file(),
        "Run roomkey init --ports to install Portless"
    );
    let state = repo.home.join("proxy");
    plain(&state)?;
    let mut cmd = Command::new("node");
    cmd.arg(file);
    // Never inherit tunnel, LAN or proxy settings from another project.
    for (key, _) in env::vars_os() {
        if key.to_string_lossy().starts_with("PORTLESS") {
            cmd.env_remove(key);
        }
    }
    cmd.env("PORTLESS_STATE_DIR", state)
        .env("PORTLESS_PORT", port.to_string())
        .env("PORTLESS_HTTPS", "0")
        .env("PORTLESS_SYNC_HOSTS", "0")
        .env("PORTLESS_HTTP_REDIRECT", "0")
        .env("PORTLESS_UNPRIVILEGED", "1");
    Ok(cmd)
}

fn free_port() -> Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port())
}

fn saved_port(repo: &Repo) -> Option<u16> {
    fs::read_to_string(repo.home.join("proxy/proxy.port"))
        .ok()?
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|p| *p >= 1024)
}

fn owns_listener(repo: &Repo, port: u16) -> Result<bool> {
    plain(&repo.home.join("proxy"))?;
    let pid = repo.home.join("proxy/proxy.pid");
    plain(&pid)?;
    let Some(pid) = fs::read_to_string(pid)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|p| *p > 0)
    else {
        return Ok(false);
    };
    let found = Command::new(crate::rooms::lsof()?)
        .args([
            "-nP",
            "-a",
            "-p",
            &pid.to_string(),
            &format!("-iTCP:{port}"),
            "-sTCP:LISTEN",
            "-Fp",
        ])
        .output()?;
    Ok(found.status.success()
        && String::from_utf8_lossy(&found.stdout)
            .lines()
            .any(|s| s == format!("p{pid}")))
}

pub fn disable(repo: &Repo) -> Result<()> {
    let Some(port) = enabled(repo)? else {
        return repo.set("ports", "off");
    };
    let lock = proxy_lock(repo)?;
    lock.try_lock()
        .context("A server is starting. Try again shortly")?;
    if owns_listener(repo, port)? {
        let file = repo.home.join("proxy/routes.json");
        plain(&file)?;
        let active: Vec<Value> = if file.try_exists()? {
            serde_json::from_slice(&fs::read(file)?)?
        } else {
            Vec::new()
        };
        ensure!(
            active.is_empty(),
            "Local apps are still running. Stop them before disabling automatic ports"
        );
        let stopped = command(repo, port)?
            .current_dir(&repo.home)
            .args(["proxy", "stop"])
            .status()?;
        ensure!(stopped.success(), "Could not stop the project proxy");
    }
    repo.set("ports", "off")
}

fn proxy_lock(repo: &Repo) -> Result<fs::File> {
    let path = repo.home.join("proxy.lock");
    plain(&path)?;
    Ok(fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?)
}

// Starting the shared proxy inside a worktree would keep that folder busy
// after its app exits. Serialize cold starts without locking workspace cleanup.
fn start_proxy(dir: &Path, repo: &Repo) -> Result<u16> {
    let lock = proxy_lock(repo)?;
    lock.lock()?;
    let mut port = enabled(repo)?.context("Automatic ports are disabled")?;
    if listening(port) {
        if owns_listener(repo, port)? {
            return Ok(port);
        }
        port = free_port()?;
        let writer = Repo::open(dir, false)?;
        ensure!(enabled(&writer)?.is_some(), "Automatic ports are disabled");
        writer.set("ports", &port.to_string())?;
    }
    let started = command(repo, port)?
        .current_dir(&repo.home)
        .args([
            "proxy",
            "start",
            "--unprivileged",
            "--no-tls",
            "-p",
            &port.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    ensure!(
        started.success(),
        "Could not start the local Portless proxy"
    );
    Ok(port)
}

pub fn launch(dir: &Path, args: &[String]) -> Result<()> {
    let repo = Repo::inspect(dir)?;
    ensure!(
        env::var_os("ROOMKEY_DEV").is_none(),
        "This app is already running through Roomkey. Check the development script"
    );
    enabled(&repo)?
        .context("Enable automatic ports with roomkey init --ports in the original checkout")?;
    check_node()?;
    let mut launch_args = Vec::new();
    if let Some(first) = args.first() {
        ensure!(
            !first.starts_with('-') && !matches!(first.as_str(), "portless" | "roomkey"),
            "Pass a server command after --"
        );
        launch_args.push("run");
        if args.iter().any(|arg| arg == "{PORT}") {
            // Keep arguments separate. No user input becomes shell source.
            launch_args.extend([
                "/bin/sh",
                "-c",
                r#"for arg do
    shift
    if [ "$arg" = '{PORT}' ]; then arg="$PORT"; fi
    set -- "$@" "$arg"
done
exec "$@""#,
                "roomkey",
            ]);
        }
        launch_args.extend(args.iter().map(String::as_str));
    } else {
        match detect(dir) {
            App::Start => {
                launch_args.extend(["--script", "start"]);
            }
            App::Existing => {
                bail!("This script already manages ports. Use your usual development command")
            }
            App::Fixed => bail!(
                "This script sets a port. Remove the fixed port or run roomkey dev -- COMMAND with {{PORT}} as a separate argument"
            ),
            App::Unknown => bail!(
                "No supported dev script here. Run roomkey dev -- COMMAND, or use your usual command"
            ),
            App::Workspace | App::Dev | App::Configured => {}
        }
    }
    let port = start_proxy(dir, &repo)?;
    let mut cmd = command(&repo, port)?;
    cmd.env("ROOMKEY_DEV", "1").args(launch_args);
    drop(repo);
    Err(cmd.exec()).context("Could not start Portless")
}

pub fn routes(repo: &Repo) -> Result<Vec<(PathBuf, String)>> {
    let Some(port) = enabled(repo)? else {
        return Ok(Vec::new());
    };
    let file = repo.home.join("proxy/routes.json");
    plain(&file)?;
    if !file.is_file() {
        return Ok(Vec::new());
    }
    let output = command(repo, port)?.args(["list", "--json"]).output()?;
    ensure!(
        output.status.success(),
        "Portless did not return any routes"
    );
    let info: Value = serde_json::from_slice(&output.stdout)?;
    let mut found = Vec::new();
    for route in info["routes"]
        .as_array()
        .context("Invalid Portless response")?
    {
        let Some(pid) = route["pid"]
            .as_u64()
            .filter(|p| *p > 0 && *p <= i32::MAX as u64)
        else {
            continue;
        };
        let Some(host) = route["hostname"].as_str().filter(|h| {
            h.ends_with(".localhost")
                && h.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        }) else {
            continue;
        };
        let cwd = Command::new(crate::rooms::lsof()?)
            .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn0"])
            .output()?;
        if cwd.status.success()
            && let Some(dir) = lsof_cwd(&cwd.stdout)
        {
            let url = format!("http://{host}:{port}");
            let ready = route["port"]
                .as_u64()
                .and_then(|p| u16::try_from(p).ok())
                .is_some_and(|upstream| listening(upstream) && listening(port));
            found.push((
                PathBuf::from(dir),
                if ready {
                    url
                } else {
                    format!("{url} (waiting for server)")
                },
            ));
        }
    }
    Ok(found)
}

fn listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &(Ipv4Addr::LOCALHOST, port).into(),
        std::time::Duration::from_millis(100),
    )
    .is_ok()
}

fn lsof_cwd(output: &[u8]) -> Option<&str> {
    // lsof -F0 separates fields with NUL and records with a newline.
    output.split(|&b| b == 0).find_map(|field| {
        let field = field.strip_prefix(b"\n").unwrap_or(field);
        std::str::from_utf8(field.strip_prefix(b"n")?)
            .ok()
            .filter(|dir| Path::new(dir).is_absolute())
    })
}

#[cfg(test)]
mod tests {
    use super::lsof_cwd;

    #[test]
    fn cwd_can_start_a_record_or_follow_the_descriptor() {
        assert_eq!(
            lsof_cwd(b"p17\0\nn/tmp/test repo \0\n"),
            Some("/tmp/test repo ")
        );
        assert_eq!(
            lsof_cwd(b"p17\0\nfcwd\0n/tmp/test repo\0\n"),
            Some("/tmp/test repo")
        );
        assert_eq!(lsof_cwd(b"p17\0\nfcwd\0\n"), None);
    }
}
