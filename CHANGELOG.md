# Changelog

## 0.2.0 (unreleased)

### Worktree audit

Run `roomkey audit` before setup to inspect every linked worktree, including ones you created with Git. The report shows disk usage, local changes and which workspaces are ready for cleanup. It also flags missing folders and shows how to save a detached commit on a branch.

Use `roomkey audit --base main` to compare worktrees with `main`. This only changes the report.

### Keep a workspace

Run `roomkey keep checkout` to keep the `checkout` workspace after a session ends, even if it’s clean. When you’re done, run `roomkey finish checkout` from the original checkout. Roomkey checks for unfinished work before removing it.

### Local URLs

Run the same app in multiple workspaces without choosing ports by hand. Enable [Portless](https://github.com/vercel-labs/portless) with `roomkey init --ports`, then run `roomkey dev` in each workspace. Use `roomkey list` to find the running apps. This optional feature requires Node.js 24 or newer and npm.

### Fixes

- Cleanup keeps a workspace when Git skips unreadable files, even if Git reports success.
- Roomkey preserves Git’s worktree registration when a workspace folder goes missing.

### Upgrading from 0.1.0

After updating Roomkey, run `roomkey init` in each original checkout. This refreshes the local executable and hooks and keeps your existing workspaces.
