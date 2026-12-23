<p align="center">
  <img src="https://raw.githubusercontent.com/rehearsal-labs/roomkey/main/.github/roomkey.svg" width="380" alt="Roomkey">
</p>

<p align="center"><strong>Automatic workspace management for AI coding agents.</strong></p>

<p align="center">
  <a href="#why-roomkey">Why Roomkey?</a> ·
  <a href="#getting-started">Get started</a> ·
  <a href="#run-agents-side-by-side">Run agents</a> ·
  <a href="#existing-worktrees">Existing worktrees</a> ·
  <a href="#local-urls">Local URLs</a> ·
  <a href="#cleanup">Cleanup</a>
</p>

Roomkey is an open-source command-line tool for running coding agents side by side on the same project. Each task gets its own folder and Git branch, so two agents can edit the same file without overwriting each other’s changes.

## Why Roomkey?

Git worktrees let you check out several branches at once. When the tasks pile up, it gets harder to remember which folders still hold work you need. Roomkey tracks each workspace from creation through cleanup.

- **Use your preferred agent.** Open a workspace in any agent that accepts a local folder. Agents with shell access can create their own.
- **Find unfinished work.** [Audit existing worktrees](#existing-worktrees) for local changes, unmerged commits and disk usage, even before setup.
- **Run the same app twice.** Give each workspace its own [local URL](#local-urls) so both copies can run side by side.
- **Keep a workspace.** Use `roomkey keep` to save a clean workspace for your next session. Roomkey already protects local changes and unmerged commits.
- **Preview cleanup.** See what Roomkey would remove and why it kept the rest. Roomkey leaves worktrees created elsewhere alone.

Try it without an agent account. The demo shows how Roomkey removes a clean workspace and keeps one with a draft. It runs in a temporary repository and deletes it afterward.

```sh
npx roomkey demo
```

## Getting started

Run this in the original checkout of a Git repository with at least one commit.

```sh
npx roomkey init
```

Or paste this into your coding agent.

> Set up Roomkey in this repository using https://raw.githubusercontent.com/rehearsal-labs/roomkey/main/setup.md and tell me if I need to approve anything.

During interactive setup, Roomkey can offer [separate local URLs](#local-urls) for supported apps. You can skip this and turn it on later.

**Upgrading from 0.1.0?** After updating Roomkey, run `roomkey init` again in each project to refresh its local executable and hooks. With npm, use `npx roomkey@latest init`. Your existing workspaces stay in place.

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

## Existing worktrees

Already have worktrees? Run an audit from your repository. You can do this before setup. The audit reads Git’s worktree list without installing hooks or changing any files.

```sh
npx roomkey audit
```

- **Reclaim disk space** lists released Roomkey workspaces that pass cleanup checks. Active sessions keep their workspaces even when they’re clean.
- **This needs attention** flags work you may want to review, such as a missing folder or a detached commit.
- **Disk usage** ranks folders by estimated size. The breakdown helps you see where the space went. A large folder such as `node_modules` explains disk usage. Roomkey only recommends removing whole workspaces that pass cleanup checks.
- **Details** shows the branch, path and changes for each linked worktree. An ignored directory can count as one item.

Worktrees you created outside Roomkey appear in the report. Roomkey leaves their folders and branches alone.

By default, Roomkey compares each managed workspace with its original base. For other worktrees it uses the branch checked out in the original folder. Use `npx roomkey audit --base main` to compare all worktrees with `main` without changing cleanup rules. A commit can still appear ahead after a squash merge or rebase.

### Keep a workspace

Run `npx roomkey list` to find the folder. Open it in your editor or agent to pick up where you left off.

To keep a Roomkey workspace even when it’s clean, run this in the original checkout.

```sh
npx roomkey keep checkout
```

When you’re done, run `npx roomkey finish checkout`. Roomkey checks for unfinished work before removing it.

If a worktree has a detached commit without a branch, the audit shows how to give it a branch name with Git. This preserves the commit only. If a folder is missing, check for a moved folder or a disconnected drive before pruning anything.

## Local URLs

Start the same app twice and both copies may try to use port 3000. Roomkey can give each copy its own port and a local URL powered by [Portless](https://github.com/vercel-labs/portless).

Say yes during setup or run `npx roomkey init --ports` in the original checkout. Roomkey installs Portless locally for this project. You’ll need Node.js 24 or newer and npm.

In each workspace, run the same command.

```sh
npx roomkey dev
```

Open the address it prints. For example, two copies of a project named `shop` might look like this.

```text
navigation   http://navigation.shop.localhost:51432
checkout     http://checkout.shop.localhost:51432
```

The addresses share a local proxy. Each app listens on its own port. Run `npx roomkey list` to find the addresses again. Check the page before testing it. A listening server can still be starting up.

Roomkey recognizes common `dev` and `start` scripts, including Vite, Next.js, Astro, Nuxt and Angular. In an npm or pnpm workspace, run it from the root for the workspace apps or from a package to start just that app. Portless can also read your existing `portless.json`. An app that always calls `localhost:3000` still needs to use its workspace’s API address.

For a custom server, pass a command that reads `PORT` or use `{PORT}` as a separate argument.

```sh
npx roomkey dev -- python3 -m http.server {PORT} --bind 127.0.0.1
```

Only apps started with `roomkey dev` use this integration. Setup leaves your scripts and dependencies alone. The local HTTP proxy stays available between runs. Stop your apps, then run `npx roomkey init --no-ports` to stop the proxy and disable the integration.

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

Run `npx roomkey clean` to retry cleanup. Roomkey checks each released workspace again before removing its folder and branch. If Git warns that it couldn’t inspect every file, Roomkey keeps the workspace. Ignored files, open files, Git locks and other registered sessions can also keep a workspace in place. A squash merge, rebase or interrupted session may need manual review.

Worktrees separate files and share Git history and configuration. You resolve any merge conflicts as usual. Agents still share the machine’s services and databases. Other processes can write files during cleanup.

## Project settings

To choose where workspaces go, run `npx roomkey init --root /path/to/workspaces/shop` during setup. Choose a dedicated folder outside all Git checkouts.

Roomkey stores its executable and workspace records in `.git/roomkey/`. It adds hooks to `.claude/settings.local.json` and `.codex/hooks.json` and excludes both files through `.git/info/exclude`. Setup stops if either file is tracked or another tool manages Claude’s worktree hooks.

Run `npx roomkey uninstall` to remove the hooks and local executable. Your workspaces and their records stay in place.

## Development

Build from source with Rust 1.89 or newer and Node.js 20 or newer.

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
npm run build
```

## Changelog

See [what changed in each version](https://github.com/rehearsal-labs/roomkey/blob/main/CHANGELOG.md).

## License

[Apache-2.0](LICENSE)
