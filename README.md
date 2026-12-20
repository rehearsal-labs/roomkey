<p align="center">
  <img src="https://raw.githubusercontent.com/rehearsal-labs/roomkey/main/.github/roomkey.svg" width="380" alt="Roomkey">
</p>

<p align="center"><strong>Automatic workspace management for AI coding agents.</strong></p>

<p align="center">
  <a href="#getting-started">Get started</a> ·
  <a href="#run-agents-side-by-side">Run agents</a> ·
  <a href="#cleanup">Cleanup</a> ·
  <a href="#project-settings">Settings</a>
</p>

Run Claude Code and Codex side by side, even when they’re editing the same files. Roomkey gives each agent its own Git worktree. When a session ends, Roomkey cleans up idle worktrees and keeps unfinished work.

## Getting started

Run this once at the root of your repository.

```sh
npx roomkey init
```

Or paste this into Claude Code, Codex, Antigravity, or any coding agent you prefer.

> Set up Roomkey in this repository using https://raw.githubusercontent.com/rehearsal-labs/roomkey/main/setup.md and tell me if I need to approve anything.

Roomkey has built-in hooks for Claude Code and Codex. Open a new session and review the hooks if prompted. Other agents can [manage workspaces through the CLI](#manage-a-workspace-yourself) if they can run shell commands.

To see which agents have connected, run `npx roomkey status`. In Codex, you can review pending hooks under **Settings → Hooks** or with `/hooks`.

Roomkey needs Git and a repository with at least one commit. Cleanup uses `lsof`. On Debian and Ubuntu, install `lsof` and `procps`. The `npx` command requires Node.js 20 or newer.

### Homebrew and Cargo

You can also install the native CLI with Homebrew or Cargo.

```sh
brew install rehearsal-labs/tap/roomkey
```

```sh
cargo install roomkey --locked
```

After either installation, run `roomkey init` in your repository. You can use `roomkey` in place of `npx roomkey` throughout this guide.

## Run agents side by side

Run each command in a separate terminal from your project root.

```sh
npx roomkey claude navigation
npx roomkey codex checkout
```

Each command starts the installed agent CLI in a new worktree based on your current branch. The agents can edit the same files independently. Uncommitted changes stay in your original checkout.

For a project named `shop`, Roomkey puts worktrees in `../.roomkey/shop/`. Choose a different directory outside the repository with `npx roomkey init --root /path/to/workspaces/shop` during setup.

In a desktop app, open the workspace folder in Local mode. The app’s own Worktree button may use a different location.

## Cleanup

Roomkey removes a workspace only after its owner releases it. It checks for edits, untracked and ignored files, unmerged commits, Git locks, open files and other registered sessions.

If a workspace stays behind, check why and preview what Roomkey can remove.

```sh
npx roomkey audit
npx roomkey clean --dry-run
```

Run `npx roomkey clean` to retry cleanup. A squash merge, rebase or interrupted session may need manual review. Roomkey leaves worktrees it didn’t create alone.

Git worktrees share history, refs and Git configuration. They also share access to ports, services and databases. Roomkey cannot prevent another process from writing files during cleanup.

## Manage a workspace yourself

```sh
npx roomkey create pricing --base main
npx roomkey list
```

When you’re done, return to your original checkout and run `npx roomkey finish pricing`. This releases the workspace and runs the same cleanup checks.

## Project settings

Roomkey stores its executable and workspace records in `.git/roomkey/`. It adds local hooks to `.claude/settings.local.json` and `.codex/hooks.json` and excludes both files through `.git/info/exclude`. Setup stops if either file is tracked or another tool manages Claude’s worktree hooks.

Run `npx roomkey uninstall` to remove the hooks and local executable. Your workspaces and their records stay in place.

## Development

Build from source with Rust 1.89 or newer and Node.js 20 or newer.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
npm run build
```

Run `./target/release/roomkey demo` to try cleanup in a disposable repository without an agent account.

## License

[Apache-2.0](LICENSE)
