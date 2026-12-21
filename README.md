<p align="center">
  <img src="https://raw.githubusercontent.com/rehearsal-labs/roomkey/main/.github/roomkey.svg" width="380" alt="Roomkey">
</p>

<p align="center"><strong>Automatic workspace management for AI coding agents.</strong></p>

<p align="center">
  <a href="#why-roomkey">Why Roomkey?</a> ·
  <a href="#getting-started">Get started</a> ·
  <a href="#run-agents-side-by-side">Run agents</a> ·
  <a href="#cleanup">Cleanup</a>
</p>

Roomkey is an open-source command-line tool for running coding agents side by side on the same project. Each task gets its own folder and Git branch, so two agents can edit the same file without overwriting each other’s changes.

## Why Roomkey?

Git worktrees let you check out several branches at once. Roomkey keeps track of which worktrees are in use and which ones you can remove.

- **Use your preferred agent.** Open a workspace in any agent that accepts a local folder. Agents with shell access can create their own.
- **Find your work.** See each task, its folder and whether the workspace is still active.
- **Keep unfinished changes.** Roomkey checks for edits, untracked files and unmerged commits before removing a workspace.
- **Preview cleanup.** See what Roomkey would remove and why it kept the rest. Worktrees you created outside Roomkey stay untouched.

Try it without an agent account. The demo shows how Roomkey removes a clean workspace and keeps one with a draft. It runs in a temporary repository and deletes it afterward.

```sh
npx roomkey demo
```

## Getting started

Run this once at the root of a Git repository with at least one commit.

```sh
npx roomkey init
```

Or paste this into your coding agent.

> Set up Roomkey in this repository using https://raw.githubusercontent.com/rehearsal-labs/roomkey/main/setup.md and tell me if I need to approve anything.

Roomkey runs on macOS and Linux (x64 and ARM64). You need Git and `lsof`. On Debian and Ubuntu, install `lsof` and `procps`. The `npx` commands require Node.js 20 or newer.

### Homebrew or Cargo

```sh
brew install rehearsal-labs/tap/roomkey
```

```sh
cargo install roomkey --locked
```

With either installation, run `roomkey init` and use `roomkey` in place of `npx roomkey` below.

## Run agents side by side

Say you want one agent to update the navigation and another to fix checkout. From your original project folder, create a workspace for each task.

```sh
npx roomkey create navigation
npx roomkey create checkout
npx roomkey list
```

Each `create` command prints a folder path. Open each folder in a separate agent session. In a desktop app, choose **Local** if available. The app’s own worktree option may create another folder.

For a project called `shop`, the default layout looks like this.

| Task | Folder | Branch |
| --- | --- | --- |
| Navigation | `../.roomkey/shop/navigation` | `roomkey/navigation` |
| Checkout | `../.roomkey/shop/checkout` | `roomkey/checkout` |

Each branch starts at the latest commit on your current branch. Your uncommitted edits stay in the original folder. To start from another local branch, use `npx roomkey create pricing --base main`.

Review and merge changes as you normally would. After closing each session, return to your original folder and finish its task.

```sh
npx roomkey finish navigation
npx roomkey finish checkout
```

`finish` releases the workspace and tries to remove it. If Roomkey keeps it, the command tells you why.

### Built-in integrations

Claude Code and Codex also have dedicated launchers. Run each command in a separate terminal from your original project folder.

```sh
npx roomkey claude navigation
npx roomkey codex checkout
```

Each launcher creates a workspace, starts the installed agent CLI and tries to clean up when the agent exits. You can skip the manual `create` and `finish` steps.

For sessions you start directly, `init` installs local hooks for Claude Code and Codex. The hooks give agents workspace instructions and track active sessions. Review any hook prompts, then open a new session. In Codex, use **Settings → Hooks** or `/hooks`. Run `npx roomkey status` to check the connection.

## Cleanup

If an agent leaves a draft in the checkout workspace, you’ll see why Roomkey kept it.

```text
Removed navigation.
roomkey: Kept checkout: Modified, untracked or ignored files remain
```

Inspect your workspaces and preview cleanup from your original project folder.

```sh
npx roomkey audit
npx roomkey clean --dry-run
```

Run `npx roomkey clean` to retry cleanup. Roomkey only removes released workspaces. Ignored files, open files, Git locks and other registered sessions can also keep a workspace in place. A squash merge, rebase or interrupted session may need manual review.

Worktrees separate files and share Git history and configuration. You resolve any merge conflicts as usual. Agents still share access to ports, services and databases. Other processes can write files during cleanup.

## Project settings

To choose where workspaces go, run `npx roomkey init --root /path/to/workspaces/shop` during setup. Choose a dedicated folder outside the repository.

Roomkey stores its executable and workspace records in `.git/roomkey/`. It adds hooks to `.claude/settings.local.json` and `.codex/hooks.json` and excludes both files through `.git/info/exclude`. Setup stops if either file is tracked or another tool manages Claude’s worktree hooks.

Run `npx roomkey uninstall` to remove the hooks and local executable. Your workspaces and their records stay in place.

## Development

Build from source with Rust 1.89 or newer and Node.js 20 or newer.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
npm run build
```

## License

[Apache-2.0](LICENSE)
