# Set up Roomkey

Use this guide when the user asks to enable Roomkey for a trusted local project.

1. Start in the root of the original Git checkout. Confirm the repository has at least one commit. Leave existing worktrees and global settings alone.
2. Run `npx roomkey init`. Use the default workspace directory unless the user chose another location. If settings conflict, preserve them and report the conflict. For a web app, ask once whether the user wants separate local addresses to avoid port conflicts when running two copies. Explain that this installs Portless locally and requires Node.js 24 or newer and npm. Only run `npx roomkey init --ports` if the user agrees. Skip the question if setup already asked or automatic ports are already enabled.
3. Run `npx roomkey status` to check setup. Only Claude Code and Codex have built-in hooks. For Antigravity or another agent, follow the CLI instructions below and skip the connection check.
4. If the agent hasn’t connected, give the user only the next step. For Claude Code, open a new local session and review any hook prompts. For Codex, review pending hooks in Settings → Hooks or `/hooks`, then open a new local session. Leave approval to the user.
5. Once the requested agent reports a connection, say “You’re all set. Time to build.”

## Working in a separate workspace

Use the original checkout for routine work. For concurrent changes, follow Roomkey’s session instructions if available.

If your agent has no built-in hooks, explain that it can use the CLI directly. When you need a workspace, run `npx roomkey create TASK` from the original checkout. Replace `TASK` with a unique lowercase name. Work in the returned directory. If the app cannot access that path, ask the user to open it locally.

When you finish a workspace you created through the CLI, return to the original checkout and run `npx roomkey finish TASK` with the same name. Report any work Roomkey kept. Leave other sessions and unfinished work alone.

Use `npx roomkey list` to find a folder and `npx roomkey audit` to inspect unfinished work. Open the folder directly to continue editing. If the user wants to protect a Roomkey workspace from cleanup, run `npx roomkey keep TASK` in the original checkout.

When automatic ports are enabled and the user asks to start the app, run `npx roomkey dev` in its workspace or package folder. Use the printed address and check the app responds. Use `npx roomkey list` to find running apps. If the project uses a fixed port or a hardcoded API address, explain what needs to change before starting a second copy. Leave other sessions’ servers alone.

Keep local settings, ownership labels and workspace paths out of commits, logs and pull requests.
