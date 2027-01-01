<p align="center">
  <a href="../README.md">Overview</a> · <a href="../docs/FEATURES.md">Features</a> · <a href="../docs/UPDATES.md">Updates</a> · <a href="../CHANGELOG.md">Changelog</a> · <strong>Reference</strong> · <a href="../SECURITY.md">Security</a>
</p>

# NB Code reference

[Platform support](#which-systems) · [Commands](#working-with-agents) · [Project setup](#projects-that-set-themselves-up-nbjson) · [CLI](#from-scripts-ci-and-your-editor) · [Backups](#where-your-data-is) · [Uninstall](#remove-it)

## Which systems

| Capability | macOS 13+ | Linux | Windows 10/11 |
| --- | --- | --- | --- |
| NB Code in a web browser | yes | yes | yes |
| Desktop app (Tauri) | yes (`.app`/`.dmg`) | yes (`.deb`/`.AppImage`) | yes (`.exe`) |
| Seeing and controlling this computer's screen | yes | no | no |
| Seeing and controlling Windows PCs over SSH ([setup](../ARCHITECTURE.md#your-own-servers-and-computers)) | yes | yes | yes |
| Local dictation | English via Riku (58 MB first download); other languages via `mlx-audio` or `whisper.cpp` + `ffmpeg` | Riku, or `whisper.cpp` + `ffmpeg` | Riku, or `whisper.cpp` + `ffmpeg` |
| Reading aloud | yes | with `espeak-ng` | no |
| Saved secrets store | macOS Keychain | Secret Service, or `secrets.json` without a keyring | Windows Credential Manager |
| Saved browser sign-ins for agents | yes (fingerprint) | yes (a click) | yes (a click) |
| Keep computer awake while working | yes (`caffeinate`) | yes (`systemd-inhibit`) | yes (`SetThreadExecutionState`) |
| List of running dev servers | yes | yes (`lsof` or `ss`) | yes (matches project if command names folder) |
| Threads in a container or over SSH | yes | yes | no |
| OS-enforced read-only / workspace sandbox | yes (Seatbelt) | workspace/offline via `bubblewrap`; read-only by instructions/tools | no (instructions/tools only) |
| Runaway-memory guard (OOM killer for agent children) | yes | yes | no |
| Tray / menu bar & system notifications | desktop app | desktop app (`notify-send` / tray) | desktop app (Windows toast / tray) |
| In-app self-updates | desktop app only | no | no |

A Windows or Linux PC can also [use another machine's NB Code from its browser](#use-it-from-your-other-devices).

---

## First steps

1. **Choose an agent.** Setup detects agents already installed on your machine and installs others with one click. No agent yet? Start [Ollama](https://ollama.com) or [LM Studio](https://lmstudio.ai) with a local model — free and completely offline.
2. **Choose a folder**, or let NB Code create a new one.
3. **Send the starter message.** The agent reads your project and replies.

New projects start **supervised**: the agent edits files and runs ordinary commands on its own, and asks before risky actions such as `git push` or deleting a folder. The button below the composer switches a project to unsupervised — only use that on folders you can afford to lose.

`⌘K` finds every action (press `Ctrl` instead of `⌘` on Linux and Windows). Selecting lines inside an open file lets `⌘K` request an inline edit on those lines. Settings can reopen setup at any time.

## Working with agents

- **While an agent works**, `Return` steers it immediately and `⌘Return` queues a message for afterwards. Messages between threads arrive the same way: the agent reads them at its next step without stopping.
- **A thread you stop stays stopped**, even across restarts. Stopping ends its helpers and background commands too. Incoming messages from other agents, automations, or pull requests wait above the composer until your next message. Child threads led by a master keep running unless you stop all of them.
- **In the composer**, `@` finds files and threads, `#` finds pull requests and issues (including Linear and Jira), and `/` runs commands. `⌘S` stashes and restores a draft. Long pastes automatically become file attachments.
- **Files open large.** Click any file, image, or diagram in an answer to inspect it in a full viewer. Zoom with two fingers or `⌘+` / `⌘−` / `⌘0`, right-click to copy/save/reveal, or dock it beside the conversation.
- **Local dictation** with the microphone button or `⇧⌘D`. The desktop app transcribes audio locally. Sending the resulting message shares its text with the chosen provider. For English, NB Code downloads Riku (NorfBay's speech model); for other languages it uses `mlx-audio` or `whisper.cpp`.
- **`/goal`** gives an agent a finish condition. It iterates, evaluates itself after each turn, and stops when done, blocked, or at your limit.
- **Automatic rate-limit recovery.** When a provider throttles requests, exhausts a plan, or drops the connection, the thread shows when it will retry and resumes on its own (even after a restart). Under **Settings → Behavior** (*When a subscription is used up*), helpers and auto-picked threads can also spill over to another subscription. **Try now** and **Stop** are always right beside it.
- **Visual answers:** When comparing numbers, flows, or layouts, agents reply with native charts, diagrams, or interactive previews. Point or use arrow keys to inspect chart values, toggle to a table, or click *Comment* on a live preview to point at what should change.
- **Changes & Pull Requests:** Inspect diffs beside the chat, comment on any line (sent with your next message), view CI checks and reviews, and merge directly from the workspace.
- **Company SSO & audit logs:** Teams can sign in with a company identity provider and keep an audit log of actions ([`docs/company.md`](company.md)).
- **GitHub Copilot:** Brings Copilot models, commands, custom agents in the mode menu, terminal conversation resume via `⌘K` ("Earlier agent conversations"), and plan quota tracking alongside your other providers.
- [**Live sessions**](live-sessions.md) let you take over a page inside a reply, compare two signed-in users side by side, open private SSH previews, and run an approved Linux program on its own display.
- **Shared browser & screen control:** Annotate pages, test phone/tablet sizes, compare before/after, or record interactions into a video, step list, and Playwright test. Agents work without stealing your window; press *Show* to watch. Pages of an account share one browser profile so sign-ins persist across agent and human sessions.
- **Models and accounts:** **Settings → Providers** adds API keys, additional Claude or Codex accounts, or your own OpenAI-compatible servers.
- **Browser sign-ins.** See [Connect a login](FEATURES.md#connect-a-login) for the setup and [security limits](../SECURITY.md#passwords-in-the-built-in-browser) for what an agent can do.
- **Containers & SSH:** *Container or SSH* above the composer runs a thread inside Docker (`devcontainer.json`, asking before executing container setup) or over SSH (`~/.ssh/config` host or `user@host`), keeping files synced.
- **`/compare`:** Gives one task to up to four models in parallel isolated worktrees so you can merge the best result.
- **Thread organization:** Threads auto-title and support pinning, snoozing, settling, and full-text search.
- **Runaway-memory guard (macOS & Linux):** If an agent child process (such as a leaking test browser) threatens to exhaust RAM, NB Code terminates it and tells the agent why.

## Projects that set themselves up (`nb.json`)

*Actions* in the command palette or project menu runs project commands in a terminal tab. Out of the box it discovers scripts from `package.json`, `justfile`, `Makefile`, `Cargo.toml`, or `t3.json`. Customize them in the UI or commit an `nb.json`:

```json
{
  "name": "Shop",
  "icon": "public/icon.png",
  "supervision": "supervised",
  "copy": ["config/theme.local.json"],
  "actions": {
    "setup": "npm install",
    "run": { "command": "npm run dev", "url": "http://localhost:3000" },
    "test": "npm test",
    "cleanup": "docker compose down",
    "seed": { "name": "Fill the database", "command": "npm run seed", "folder": "server" }
  }
}
```

- `setup` runs in every new git worktree before the agent starts; `cleanup` runs before the worktree is removed.
- `copy` lists gitignored files to copy into each new worktree.
- `agent` and `supervision` (`supervised`, `within-limits`, or `unsupervised`) are suggestions only.
- **Review the exact command before approving a project action.** If a command, package script, recipe, or referenced shell script changes, NB Code asks again. (It cannot detect changes inside installed packages or the application source code a command executes.)

## Automations

An automation sends a prompt on a schedule or when an event occurs: a new or updated pull request or issue, a failed CI check, a changed file, another automation finishing, or a webhook request to its secret URL. Automations can run multiple steps and pause for your approval between steps. *Test with an example* previews the exact trigger and agent payload before you enable it.

Automations run while NB Code is running. To expose webhook URLs (and nothing else) to the internet via Tailscale Funnel:

```bash
tailscale funnel --bg --https=8443 --set-path=/api/webhooks http://127.0.0.1:7337/api/webhooks
```

## GitLab, Linear, Jira and Slack

Connect them in **Settings → Integrations** (check the saved secrets store for your OS in the table above).

`⌘K` → *"Pull requests and issues"* lists open items with a tab per source. **Work on this** hands an issue to an agent in a dedicated worktree. Mention any issue with `#` and its key (e.g. `#WEB-42`); content written by other people is marked as a quotation.

- **GitLab** (`gitlab.com` or self-hosted): merge requests and issues work alongside GitHub. Paste a personal access token with the `api` scope.
- **Linear:** Paste an API key; when a thread started from an issue opens a PR, you can post it back to the issue.
- **Jira** (Cloud or Data Center): Paste an API token and map a Jira project to your repo. Both you and your agents can create, comment on, and transition issues as you.
- **Slack:** Mention your bot or DM it to start a thread in the mapped project (restricted to your allowlisted people and channels). Slack threads always run in a separate worktree, ask before every edit and command (even in unsupervised projects), cannot read other threads or agent memory, and post only their final reply back. Requires a Git repo and Claude Code or an API-key model. Create a Slack app at [api.slack.com/apps](https://api.slack.com/apps) with `app_mentions:read`, `chat:write`, and `im:history`, enable Slack in Settings, expose `/api/webhooks` as above, set the request URL to `https://<computer>.<tailnet>.ts.net:8443/api/webhooks/slack`, and subscribe to `app_mention` and `message.im`.

## From scripts, CI and your editor

`nb run` dispatches an agent task from your terminal or CI ([where `nb` comes from](#use-it-from-your-other-devices)), streams its answer, and reports the outcome via exit code:

```bash
nb run "Fix the failing test"                       # in the project around the current folder
nb run - --json --timeout 600 < task.md              # prompt from stdin, NDJSON output
nb run --ephemeral --unsupervised "Update the docs"  # headless in CI, without the desktop app
```

| Exit code | Meaning |
| --- | --- |
| `0` | Agent finished |
| `1` | Failed or could not start |
| `2` | Invalid option, or empty / >1 MB / non-text input |
| `3` | Stopped early: waiting for human input, refused, or hit a limit |
| `124` | Timed out (`--timeout`, default 1800s including stdin read) |
| `130`, `143` | Stopped by `Ctrl+C` or OS signal |

With `--json`, `exit_code` on the final line matches the process exit code. (Claude Code and Codex report refusals/truncations as errors -> `1`; Cursor does not report truncated replies -> `0`.) Useful flags: `--worktree`, `--provider`, `--model`, `--ephemeral` (starts a throwaway daemon for CI; disallowed for agent-spawned processes), and `--unsupervised`. `nb status`, `nb threads`, `nb diff`, and `nb doctor` also support `--json`.

**In your editor:** Click the open-in-editor arrow on any file or diff line to jump straight to that line in VS Code, Cursor, Zed, IntelliJ IDEA, or Xcode. In the other direction, the [VS Code extension](../extensions/vscode-nb-code/README.md) sends selected code and diagnostics directly to a thread.

## Security

NB Code reads files, runs commands, and drives a browser because coding agents need those capabilities. Review these settings before granting access.

- **Local binding.** By default, the local daemon listens on `127.0.0.1`. Review the [device access settings](#use-it-from-your-other-devices) before enabling remote connections.
- **Per-caller authentication:** Local CLI callers read `~/.nb-code/access-key.json` (inaccessible to containers/sandboxed apps), and every browser pairs its own key after explicit approval. Do not run NB Code on a shared OS user account.
- **Opt-in OS sandbox (macOS Seatbelt / Linux `bubblewrap`):** Off by default; enable per-project, per-chat, or globally in **Settings → Sandbox**:
  - **Workspace:** Writes are restricted to the project and a per-project temp/downloads directory. Blocks reads of `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.netrc`, browser profiles, other agents' sign-ins, other chats, and NB Code's own data. Allowlist specific local ports (e.g. a database) under **Local ports**.
  - **Offline:** Same as Workspace with all network access blocked (for local models).
  - **Fail-closed enforcement:** If the OS cannot enforce the selected sandbox mode, commands fail with an explanation instead of running unsandboxed. On Linux, install `bubblewrap`. (No OS sandbox on Windows yet.)
- **Prompt-injection hardening:** Content authored by third parties in PRs, issues, and external requests is framed as a quotation; automations trigger only for users with repo write access unless you opt in.
- **No telemetry:** Remote model calls send prompts and context to the provider you select. The tools you connect can make their own network requests.

<details>
<summary><strong>Full sandbox mechanics, Git isolation, known limits, and outbound network list</strong></summary>

- **Per-chat agent settings:** Claude Code, Codex, Cursor, and Grok receive an isolated settings folder per chat (with your settings and sign-in, without other conversations). Other agents use their standard folder with write access restricted to their own conversation.
- **Sandboxed Git & hooks:** Git operations inside the workspace run inside the sandbox. Fetching and pushing for PRs run outside in an agent-unwritable directory (`~/.nb-code/git-remotes`) locked to the remotes present when the sandbox was enabled; new, changed, or proxied remotes prompt for approval. User-level `commit.gpgSign` signs UI commits/merges outside the sandbox (agent commits are unsigned). Project hooks, filters, merge tools, and repo-level agent config (such as `.claude/settings.json`) require explicit approval and re-prompt whenever changed. If an agent leaves a symlink inside `.git` pointing outside the project, NB Code refuses to run Git there once the sandbox is off and names the link.
- **Known sandbox limits:**
  - Agents can read files inside the project (including a project `.env`), and commands can read the sign-in of the coding agent running them.
  - On macOS, if an agent (such as Claude Code or Cursor) stores its sign-in in Keychain, its commands can access Keychain entries without prompting. Keychain stays closed when using an API key, a local server, or file-based sign-in.
  - NB Code preserves renewed tokens from inside the sandbox, not account switches; sign in outside the sandbox.
  - Code or Git repositories written by agents run unsandboxed when you execute them yourself in your own terminal.
  - Connected MCP servers and browser pages opened by agents run outside the sandbox.
  - The sandbox applies only on the local machine; container threads are bounded by Docker, and SSH threads run with the remote user's permissions.
  - Processes that start listening *while* an agent runs are not blocked; on macOS, other local users' listeners are not blocked; on Linux, local ports 80 and 443 remain reachable.
  - On Linux kernels older than 6.7, agents can reach other local processes; older than 6.12, they can signal them and reach abstract Unix sockets. On Linux, editing a project's Git config in a terminal while an agent command is running allows that command to edit it until it exits.
  - `gh`, SSH `git push`, and Xcode builds (which write to shared folders) do not work inside Workspace mode; `swift build --disable-sandbox` does.
- **Outbound connections made by NB Code itself:** The providers/models you configure (for balances and version checks); GitHub (updates, and PRs/issues via `gh`); GitLab, Linear, Jira, and Slack once connected; your company SSO/audit endpoint if configured; `updates.norfbay.com` when dictating (at most daily to check/download the signed Riku speech model; no audio or text is sent); `agentclientprotocol.com` (installable ACP agent catalog); `models.dev` (model pricing table, without reporting which models you use); Tailscale (peer discovery); package registries (`npm`, `PyPI`, vendor releases) when installing/updating agents; your browser vendor's encrypted push service when notifications are enabled; and `cdnjs`, `jsDelivr`, `unpkg`, Tailwind, and Google Fonts when viewing agent-generated HTML previews. Team sharing and training-data export are off unless you explicitly turn them on.

</details>

See [SECURITY.md](../SECURITY.md) for vulnerability reporting.

## Use it from your other devices

Install [Tailscale](https://tailscale.com) on both devices, then open **Settings → Phone and tablet** to get your private address and QR code.

### Found at home

While that private address is on, a Mac or Linux computer tells every local network it is in its name, that address and, like any device that announces something, its numbers in that network. The iPhone and iPad app lists it as **Found in your network**. An app that never had a computer connects by itself when it finds exactly one. **Cancel** stops that for good. The app only uses an https address that Tailscale itself confirms as a computer of your Tailscale network, and where NB Code answers. In a Tailscale network that you share with others, look at the address below the name: one of their computers can announce itself too. Finding a computer lets nobody in: the rules below decide that. Windows computers are not announced yet, so scan their code. To announce nothing, start NB Code with `NB_CODE_NEARBY=off`.

### Trusted by owner

Open the server’s HTTPS Tailscale address in NB Code on another device. When Tailscale Serve and the server’s own tailscaled confirm an untagged, unshared node with the same user ID, the app can connect without a pairing question. NB Code checks the source address, stable node ID and owner against both WhoIs and the network map. Results are cached briefly. A failed lookup does not confer automatic access. An explicit browser approval or the usual pairing prompt can still be used where permitted. Added logins do not get owner trust. Funnel, websites, shared nodes and tagged machines do not qualify.

**Trust applies to a machine, not a person sitting at it.** Programs on the same machine can make browser requests too. They can read projects, files and conversations, send messages, answer questions, approve supervised steps, run terminal commands and affect the workspace. Such work can spend subscription quota, modify files and use configured integrations. Treat every machine on the account as part of the security boundary. The separate Programs switch is not enabled automatically.

Your own devices need no second approval. Automatic access includes saved sign-ins, secrets, project keys, connectors and MCP, just like a browser you approved by hand. You can also add, import, change and delete saved sign-ins there. **The terminal runs as the server user.** Anyone with shell access can read that user’s files, use local services, generate approval links and change device access. Treat automatic access as shell access to the server. Letting in or removing other devices and a few other host-only actions still require the local owner interface. Agents that say who they are, and browsers that agents drive, never get automatic access. A worker with access to a project may still be able to act using the project’s environment and connected services. Never put secrets into messages or project files.

On the host, **Settings → Phone and tablet** labels trusted devices and lets you turn automatic trust off. That also turns Programs off for the device. **Remove** also revokes existing device permissions and remembers the exclusion across restarts. Explicitly restore automatic access from the excluded list to re-enable it.

If the device list becomes unreadable, automatic access stays off across restarts. Restore a known good device list before restarting to keep old exclusions. If none is available, **Reset automatic access** in the host settings keeps the current list and exclusions, but machines whose exclusions were lost can connect again.

### Connect a program on this device

In NB Code on the machine running your MCP client, open **Settings → Phone and tablet → Device approvals → Programs on this device**. Turn it on, then reconnect your client. This grants all programs on that machine access to the server, including commands and project files. It applies only to the current machine. Turning the switch off revokes general program access, including direct MCP access. Separate browser permissions still work. Programs can still act like browsers and run terminal commands through automatic owner access. Disable automatic access for this machine on the server to close that path.

Any browser or app of that machine that was let in itself can change this switch. One that only gets in because Programs is on cannot.

### Approve another device

An owner in the host interface can choose **Enable device approvals** and enter the single-use setup code in the other app under **Settings → Phone and tablet**. It expires in three minutes. Only the enrolled browser on that device can review requests. This permission can be withdrawn separately on the host. No agent or program approval is granted by enrollment.

The app shows the requesting device and four matching digits. Choose **Allow** only when the digits match and you started the request. Choose **Don’t allow** to refuse it, or dismiss and return to the list in Settings. Notifications open the request for review and never decide it. The native mobile notification bridge requires the app to be open.


On a phone or tablet, choose **Add to Home Screen** in your browser to run it like a native app (required on iPhone/iPad for push notifications). Configure alerts and quiet hours in **Settings → Notifications**, and keep your computer awake while agents work in **Settings → Behavior**.

Agents on your other devices can also talk to NB Code over MCP using the `nb` CLI. The Mac/Linux installers place `nb` in `~/.local/bin` (Homebrew and Scoop install it as `nb-code`; on Windows manual installs it is `& "$env:LOCALAPPDATA\NB Code\nbd.exe" cli`; for source builds, symlink `target/release/nbd` to `~/.local/bin/nb`):

```bash
nb open       # opens NB Code in your browser (or prints a one-time link)
nb connect    # prints the exact setup commands for your other computers
nb tools      # lists available MCP tools
nb doctor     # checks your environment and explains how to fix issues
```

## Where your data is

<details>
<summary><strong>Local data in <code>~/.nb-code</code> (or <code>NB_CODE_HOME</code>) — backup, migration &amp; file layout</strong></summary>

`~/.nb-code` must reside on a filesystem that supports file locking so two daemons never share a data directory.

| Path | Contents |
| --- | --- |
| `nb-code.sqlite` | Projects and conversations |
| `backups/` | Last two daily DB copies plus 30-day pre-restore backups (restore in **Settings → Privacy**) |
| `settings.json` | Settings |
| `access-key.json`, `devices.json` | Local CLI key and approved browser/device key hashes (never raw browser keys) |
| `alerts.json` | Notification targets, mute rules, and signing key |
| `shortcuts.json`, `prices.json` | Custom shortcuts and model price overrides, if configured |
| `browser-profile/`, `browser-profiles/` | Built-in browser cookies and site storage |
| `browser-pages.json` | Open agent page URLs from the last 24 hours for restart recovery |
| `sign-ins.json` | List of saved browser passwords and passkeys. On a Mac they are sealed in it (gated by Touch ID / Mac password unless marked "Without asking"). On Linux and Windows the passwords are in the secret store below |
| `crashes.json`, `running.json` | Local crash diagnostics for **Settings → Health** (no chat text, never sent anywhere) |
| `worktrees/` | Separate git working copies — **may contain unmerged changes** |
| `scratch/` | Folders for projectless threads — **may contain files created there** |
| `attachments/`, `media/` | Attached files and agent-generated images |
| `training/` | Exported training conversations (only if enabled) |
| `accounts/` | Secondary Claude/Codex account credentials — exclude from shared backups |
| `untracked/` | Cached untracked-file snapshots for fast checkpoints (safe to delete) |
| `fleet.json` | Optional multi-machine fleet config ([`ARCHITECTURE.md`](../ARCHITECTURE.md#your-own-servers-and-computers)) |

API keys are stored in macOS Keychain, Windows Credential Manager, or Linux Secret Service (falling back to unencrypted `secrets.json` on headless servers without a keyring — exclude from shared backups). Most entries use the `dev.nbcode.` or `nb-code` prefix; custom secrets can be managed in **Settings → Privacy**.

To **back up or migrate**, quit NB Code, copy `~/.nb-code` to the same location on the new machine with your projects in matching paths, and re-sign-in to your agents (keys and website passwords in a keychain, keyring or Credential Manager do not transfer, and neither do sign-ins saved on a Mac). On Linux without a keyring, this copy contains your website passwords and API keys as plain text: keep it private.

</details>

## Remove it

<details>
<summary><strong>Clean uninstall steps (macOS, Linux, Windows, Tailscale &amp; Git refs)</strong></summary>

1. Delete saved secrets in **Settings → Privacy**, quit NB Code, and stop `nbd` if started manually.
2. Merge or copy anything you need from `~/.nb-code/worktrees` and `~/.nb-code/scratch`.
3. Remove the binary/app:
   - **Homebrew:** `brew uninstall --cask nb-code` · **Scoop:** `scoop uninstall nb-code`
   - **Windows (installer):** uninstall *NB Code* in **Settings → Apps**
   - **macOS (direct):** delete `/Applications/NB Code.app` and `~/.local/bin/nb`
   - **Linux:** `rm -rf ~/.local/share/nb-code ~/.local/share/applications/nb-code.desktop ~/.local/bin/nb-code ~/.local/bin/nb` (or `sudo apt remove nb-code` for `.deb`)
   - **Source build:** delete the checkout directory
   - Delete `~/.nb-code` as well if you do not want to keep conversation history.
4. Remove remaining `nbcode` / `nb-code` entries in macOS Keychain Access or `NB Code` in your Linux keyring.
5. If you exposed it over Tailscale: `tailscale serve --https=7337 off`.

To remove NB Code's Git checkpoint refs in any repository:

```bash
git for-each-ref --format='delete %(refname)' refs/nb-code refs/nb | git update-ref --stdin && git worktree prune
```

Branches prefixed with `nb/` hold agent worktree commits and remain until you delete them.

</details>
