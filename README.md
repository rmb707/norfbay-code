<div align="center">

<img src="apps/web/public/icon-192.png" alt="NB Code" width="76" height="76" />

# NB Code

**The open-source, model-agnostic desktop workspace for running coding agents in parallel.**

Run Claude Code, Codex, Cursor, GitHub Copilot, Grok, ACP agents, local models, or raw API keys side by side in isolated git worktrees — with inline diffs, PR review, visual answers, a shared browser, an opt-in OS sandbox, and private phone access over Tailscale.

[![MIT License](https://img.shields.io/badge/license-MIT-2563eb.svg)](LICENSE)
[![Latest Release](https://img.shields.io/github/v/release/rmb707/norfbay-code?label=release&color=2563eb)](https://github.com/rmb707/norfbay-code/releases/latest)
[![Platforms](https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20Windows-111827.svg)](#which-systems)
[![Stack](https://img.shields.io/badge/built%20with-Rust%20%2B%20Tauri%20%2B%20React-1f2937.svg)](ARCHITECTURE.md)
[![Branches](https://img.shields.io/badge/branches-main%20(prod)%20%2B%20beta-10b981.svg)](#what-is-live-what-we-are-fixing-and-what-is-in-beta)

[Install](#install) · [Why NB Code](#why-nb-code) · [Status & Beta](#what-is-live-what-we-are-fixing-and-what-is-in-beta) · [Security](#security) · [CLI & CI](#from-scripts-ci-and-your-editor) · [Build It Yourself](#build-it-yourself)

<br />

<img src="docs/media/hero-workspace.gif" alt="NB Code workspace tour: visual answers, inline diff review, pull requests, and light/midnight themes" width="960" />

*Zero vendor lock-in. Zero subscription markup. Zero telemetry. Requires no NB Code account.*

</div>

---

## Why NB Code

Most AI coding tools lock you into one provider, one editor, or one thread at a time. NB Code is a local-first Rust + Tauri + React cockpit built for engineers who run multiple agents across multiple repositories all day:

| Pillar | What NB Code gives you |
| --- | --- |
| **Model- & agent-agnostic cockpit** | Run **Claude Code, Codex, Cursor, GitHub Copilot, Grok, ACP-installable agents, Ollama / LM Studio, and raw API keys** side by side — including multiple Claude or Codex accounts. No vendor lock-in, no markup, and no telemetry. |
| **True parallel execution** | Give every task its own **isolated git worktree**, run **Master threads** that coordinate up to **7 verified helper agents**, benchmark up to 4 models head-to-head with **`/compare`**, run autonomous **`/goal`** loops, and let auto-compact + automatic rate-limit resume keep long jobs moving. |
| **Built-in verification & visual answers** | Review **line-by-line diffs and GitHub/GitLab PRs** beside the chat, read answers as **interactive charts, diagrams, live previews, and 3D models**, annotate a **shared agent/human browser** with Playwright test recording, and automate recurring work with **`nb.json`** actions and webhooks. |
| **Real security & remote control** | Listens strictly on **`127.0.0.1`**. Adds an **opt-in OS sandbox** (macOS Seatbelt / Linux `bubblewrap`), Docker dev containers, SSH threads, and a runaway-memory guard on Mac & Linux, **Touch ID browser sign-ins** on Mac, and encrypted remote control from your phone or tablet over **Tailscale**. |

---

## Parallel Execution, `/compare` Arena & Master Threads

<p align="center">
  <img src="docs/media/compare-and-crew.gif" alt="NB Code /compare arena, Master threads, /goal autonomous loops, and interactive plans" width="960" />
</p>

- **`/compare` Arena:** Send one prompt to up to **4 models** at once, each in its own isolated git worktree. Run checks across all four, inspect diffs side by side, and merge the winner cleanly.
- **Master threads & 7 verified helpers:** Let one lead thread plan, spawn, and coordinate parallel worker threads across your repo while you steer, answer questions, or stop everything from one panel ([`docs/masters.md`](docs/masters.md), [`docs/agents.md`](docs/agents.md)).
- **`/goal` autonomous loops:** Give an agent a concrete target — it iterates, self-checks after every reply, and stops when tests pass, it gets stuck, or it hits your turn limit.
- **Interactive plans & resilient threads:** Edit plan steps and verification commands before building. Long conversations compact automatically, running commands survive restarts, and rate-limited threads resume automatically once quota returns.

---

## Shared Browser, Automations, Integrations & OS Sandbox

<p align="center">
  <img src="docs/media/browser-and-security.gif" alt="NB Code opt-in OS sandbox, scheduled automations, multi-provider setup, and GitLab/Linear/Jira/Slack integrations" width="960" />
</p>

- **Shared agent/human browser:** On Apple silicon Macs, agent pages run in the bundled **NB Browser** (Chrome/Chromium is still used for supervised chats, pop-out windows, and video; on Windows and Linux, Chrome/Chromium powers the built-in browser). Click or draw annotations on live pages, test phone/tablet viewports, compare before/after, or record flows straight into a video, steps, and a Playwright test.
- **Touch ID browser sign-ins (macOS):** When an agent hits a login wall on macOS, Touch ID fills the saved credential and strips it from the page before the agent looks again — supporting passkeys and TOTP codes (see [limits](SECURITY.md#passwords-in-the-built-in-browser)).
- **Opt-in OS sandbox (macOS & Linux):** Enforced by macOS Seatbelt or Linux `bubblewrap`. Confines writes to the project workspace and blocks reads of `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, browser profiles, and other chats — plus an **Offline** mode for local models.
- **Automations & native integrations:** Trigger agents on schedules, PR events, failed CI checks, file changes, or webhooks. Connect **GitHub, GitLab, Linear, Jira, and Slack** with tokens stored in your OS keychain.

---

## Steer Agents from Your Phone & Tablet

<p align="center">
  <img src="docs/media/mobile-remote.gif" alt="NB Code mobile web workspace over Tailscale: approve prompts, inspect diffs and diagrams, light and dark themes" width="960" />
</p>

- **Private Tailscale access:** Pair your iPhone, iPad, Android phone, or another computer in **Settings → Phone and tablet** using a QR code and a 4-digit verification match — no cloud relay required.
- **Approve & steer on the move:** Tap quick replies, answer waiting agents, inspect charts and diffs, and receive push notifications when you add the web app to your Home Screen.
- **Native mobile apps status:** Native iOS and Android apps (`apps/ios`, `apps/android`) are built and signed for store submission, not yet live on the App Store or Google Play; mobile browser access over Tailscale is live today.

---

## Install

**macOS** (Apple silicon) **or Linux** (`x86_64`), in a terminal:

```bash
curl -fsSL https://github.com/rmb707/norfbay-code/releases/latest/download/install.sh | sh
```

**Windows** (10 or 11, `x64`), in PowerShell:

```powershell
irm https://github.com/rmb707/norfbay-code/releases/latest/download/install.ps1 | iex
```

Or with a package manager:

| Platform | Command |
| --- | --- |
| **Homebrew** (macOS) | `brew install --cask rmb707/tap/nb-code` |
| **Scoop** (Windows) | `scoop bucket add rmb707 https://github.com/rmb707/scoop-bucket` && `scoop install rmb707/nb-code` |

Or download directly: [macOS `.dmg`](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-macos-arm64.dmg) · [Windows `.exe`](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-windows-x64-setup.exe) · [Linux `.AppImage`](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-linux-x64.AppImage) · [Linux `.deb`](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-linux-x64.deb) · [`SHA256SUMS`](https://github.com/rmb707/norfbay-code/releases/latest/download/SHA256SUMS)

- The Mac app is signed and notarized by Apple. The Windows installer is currently unsigned, so SmartScreen warns when you open a manual download.
- NB Code requires [Git](https://git-scm.com/downloads) 2.38 or newer. On Windows that is [Git for Windows](https://git-scm.com/download/win) (agents run commands in Git Bash). On Apple silicon Macs, agents' pages open in the bundled NB Browser (Chrome or Chromium is still used for supervised chats, pop-out windows, and video). On Windows and Linux, the built-in browser needs Chrome or Chromium.
- Linux releases target Ubuntu 24.04 or newer (`x86_64`). For older distros, Intel Macs, or Linux ARM64, [build it yourself](#build-it-yourself).
- The one-line installers verify release checksums and require no administrator rights.

**To update:** On macOS, the desktop app updates itself in-app. On Linux and Windows, quit NB Code and run the same install command again, or `scoop update nb-code`. Your conversations and settings stay intact.

### Which systems

| Capability | macOS 13+ | Linux | Windows 10/11 |
| --- | --- | --- | --- |
| NB Code in a web browser | yes | yes | yes |
| Desktop app (Tauri) | yes (`.app`/`.dmg`) | yes (`.deb`/`.AppImage`) | yes (`.exe`) |
| Seeing and controlling this computer's screen | yes | no | no |
| Seeing and controlling Windows PCs over SSH ([setup](ARCHITECTURE.md#your-own-servers-and-computers)) | yes | yes | yes |
| Local dictation | English via Riku (58 MB first download); other languages via `mlx-audio` or `whisper.cpp` + `ffmpeg` | Riku, or `whisper.cpp` + `ffmpeg` | Riku, or `whisper.cpp` + `ffmpeg` |
| Reading aloud | yes | with `espeak-ng` | no |
| Saved secrets store | macOS Keychain | Secret Service, or `secrets.json` without a keyring | Windows Credential Manager |
| Saved browser sign-ins for agents | yes | no | no |
| Keep computer awake while working | yes (`caffeinate`) | yes (`systemd-inhibit`) | yes (`SetThreadExecutionState`) |
| List of running dev servers | yes | yes (`lsof` or `ss`) | yes (matches project if command names folder) |
| Threads in a container or over SSH | yes | yes | no |
| OS-enforced read-only / workspace sandbox | yes (Seatbelt) | workspace/offline via `bubblewrap`; read-only by instructions/tools | no (instructions/tools only) |
| Runaway-memory guard (OOM killer for agent children) | yes | yes | no |
| Tray / menu bar & system notifications | desktop app | desktop app (`notify-send` / tray) | desktop app (Windows toast / tray) |
| In-app self-updates | desktop app only | no | no |

A Windows or Linux PC can also [use another machine's NB Code from its browser](#use-it-from-your-other-devices).

---

## What is live, what we are fixing, and what is in beta

`main` is the production branch (tested, signed releases). New features land on `beta` first and merge into `main` once they pass checks.

**Live in production (`0.16.6`)**
- Desktop and web workspace on macOS (Apple silicon, signed and notarized with in-app auto-updates), Linux (Ubuntu 24.04+ `x86_64` `.deb`/`.AppImage`), and Windows 10/11 (`x64` `.exe`, Scoop).
- Multi-agent orchestration across Claude Code, Codex, Cursor, GitHub Copilot, Grok, ACP-installable agents, Ollama/LM Studio, and API keys — with parallel threads, git worktrees, master threads, 7 verified helper agents, `/goal`, `/compare`, and automatic rate-limit resume.
- Code review, PRs, `nb.json` actions, automations, webhooks, `nb run` CLI, VS Code extension, and GitHub, GitLab, Linear, Jira, and Slack integrations.
- Bundled NB Browser on Apple silicon Macs (with Chrome fallback for supervised chats, pop-out windows, and video), kept-password support when a site refuses sign-in, live sessions, page annotations, test recording, and Tailscale phone/tablet access.

**Currently open and being fixed**
- **Windows installer signing:** the Windows `.exe` installer is unsigned and triggers a SmartScreen warning while code signing is set up.
- **NB Browser on Windows and Linux (and pop-out windows):** moving all platforms and pop-out windows onto NB Browser so Chrome is no longer required.
- **Mobile apps on the stores:** native iOS and Android apps (`apps/ios`, `apps/android`) are built and signed for store submission, not yet live on the App Store or Google Play. Background notifications when closed currently work only through the browser app over Tailscale.
- **Platform parity:** the OS sandbox, dev containers, SSH threads, and runaway-memory guard are macOS and Linux only; local screen control and saved browser sign-ins are macOS only; read-aloud is macOS and Linux only.

**Working on in `beta`**
- First-class **Kimi, GLM, Mistral, and DeepSeek** providers with live usage and billing tracking (usable today via OpenRouter or local servers).
- Full **NB Browser** cross-platform parity without Chrome, including lightweight pop-out windows.
- Long-session webview memory bounds.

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
- **Local dictation** with the microphone button or `⇧⌘D`. Audio never leaves your machine. For English, NB Code downloads Riku (NorfBay's speech model); for other languages it uses `mlx-audio` or `whisper.cpp`.
- **`/goal`** gives an agent a finish condition. It iterates, evaluates itself after each turn, and stops when done, blocked, or at your limit.
- **Automatic rate-limit recovery.** When a provider throttles requests, exhausts a plan, or drops the connection, the thread shows when it will retry and resumes on its own (even after a restart). Under **Settings → Behavior** (*When a subscription is used up*), helpers and auto-picked threads can also spill over to another subscription. **Try now** and **Stop** are always right beside it.
- **Visual answers:** When comparing numbers, flows, or layouts, agents reply with native charts, diagrams, or interactive previews. Point or use arrow keys to inspect chart values, toggle to a table, or click *Comment* on a live preview to point at what should change.
- **Changes & Pull Requests:** Inspect diffs beside the chat, comment on any line (sent with your next message), view CI checks and reviews, and merge directly from the workspace.
- **Company SSO & audit logs:** Teams can sign in with a company identity provider and keep an audit log of actions ([`docs/company.md`](docs/company.md)).
- **GitHub Copilot:** Brings Copilot models, commands, custom agents in the mode menu, terminal conversation resume via `⌘K` ("Earlier agent conversations"), and plan quota tracking alongside your other providers.
- [**Live sessions**](docs/live-sessions.md) let you take over a page inside a reply, compare two signed-in users side by side, open private SSH previews, and run an approved Linux program on its own display.
- **Shared browser & screen control:** Annotate pages, test phone/tablet sizes, compare before/after, or record interactions into a video, step list, and Playwright test. Agents work without stealing your window; press *Show* to watch. Pages of an account share one browser profile so sign-ins persist across agent and human sessions.
- **Models and accounts:** **Settings → Providers** adds API keys, additional Claude or Codex accounts, or your own OpenAI-compatible servers.
- **Browser sign-ins (macOS):** When an agent reaches a login form, Touch ID (or your Mac password) fills the saved credential and removes it from the page before the agent looks again. Credentials only fill on the exact saved site (cross-site reuse prompts with both domains). Supports TOTP codes, passkeys, password-manager import, and a per-site **Without asking** toggle. See [security limits](SECURITY.md#passwords-in-the-built-in-browser). On Linux and Windows nothing is saved and you sign in yourself.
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
  "agent": { "provider": "claude-code", "model": "claude-opus-5-6", "effort": "high" },
  "supervision": "supervised",
  "copy": [".env", "config/*.local.json"],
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
- **Nothing in a repository runs until you approve that exact command.** If a command, package script, recipe, or referenced shell script changes, NB Code asks again. (It cannot detect changes inside installed packages or the application source code a command executes.)

## Work that starts by itself (Automations)

An automation sends a prompt on a schedule or when an event occurs: a new or updated pull request or issue, a failed CI check, a changed file, another automation finishing, or a webhook request to its secret URL. Automations can run multiple steps and pause for your approval between steps. *Test with an example* previews the exact trigger and agent payload before you enable it.

Automations run while NB Code is running. To expose webhook URLs (and nothing else) to the internet via Tailscale Funnel:

```bash
tailscale funnel --bg --https=8443 --set-path=/api/webhooks http://127.0.0.1:7337/api/webhooks
```

## GitLab, Linear, Jira and Slack

Connect them in **Settings → Integrations** (tokens are stored in your OS keychain, never in a plain settings file).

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

**In your editor:** Click the open-in-editor arrow on any file or diff line to jump straight to that line in VS Code, Cursor, Zed, IntelliJ IDEA, or Xcode. In the other direction, the [VS Code extension](extensions/vscode-nb-code/README.md) sends selected code and diagnostics directly to a thread.

## Security

NB Code reads files, runs commands, and drives a browser because coding agents need those capabilities. It enforces strict local boundaries:

- **Local-only binding:** Listens exclusively on `127.0.0.1`. Other websites, LAN hosts, other OS users, and other Tailscale accounts are rejected.
- **Per-caller authentication:** Local CLI callers read `~/.nb-code/access-key.json` (inaccessible to containers/sandboxed apps), and every browser pairs its own key after explicit approval. Do not run NB Code on a shared OS user account.
- **Opt-in OS sandbox (macOS Seatbelt / Linux `bubblewrap`):** Off by default; enable per-project, per-chat, or globally in **Settings → Sandbox**:
  - **Workspace:** Writes are restricted to the project and a per-project temp/downloads directory. Blocks reads of `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.netrc`, your keychain, browser profiles, other agents' sign-ins, other chats, and NB Code's own data. Allowlist specific local ports (e.g. a database) under **Local ports**.
  - **Offline:** Same as Workspace with all network access blocked (for local models).
  - **Fail-closed enforcement:** If the OS cannot enforce the selected sandbox mode, commands fail with an explanation instead of running unsandboxed. On Linux, install `bubblewrap`. (No OS sandbox on Windows yet.)
- **Prompt-injection hardening:** Content authored by third parties in PRs, issues, and external requests is framed as a quotation; automations trigger only for users with repo write access unless you opt in.
- **No telemetry:** Your prompts go only to the provider or local model you select.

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
- **Outbound connections made by NB Code itself:** Only the providers/models you configure (for balances and version checks); GitHub (updates, and PRs/issues via `gh`); GitLab, Linear, Jira, and Slack once connected; your company SSO/audit endpoint if configured; NorfBay's sign-in and relay if you enable remote relay; `updates.norfbay.com` when dictating (at most daily to check/download the signed Riku speech model; no audio or text is sent); `agentclientprotocol.com` (installable ACP agent catalog); `models.dev` (model pricing table, without reporting which models you use); Tailscale (peer discovery); package registries (`npm`, `PyPI`, vendor releases) when installing/updating agents; your browser vendor's encrypted push service when notifications are enabled; and `cdnjs`, `jsDelivr`, `unpkg`, Tailwind, and Google Fonts when viewing agent-generated HTML previews. Team sharing and training-data export are off unless you explicitly turn them on.

</details>

See [SECURITY.md](SECURITY.md) for vulnerability reporting.

## Use it from your other devices

Install [Tailscale](https://tailscale.com) on both devices, then open **Settings → Phone and tablet** to get your private address and QR code.

Each browser gets its own hashed device key after you scan the QR code or approve the matching 4-digit code on your computer. Revoke any device at any time in **Settings → Phone and tablet**. (`NB_CODE_ALLOWED_LOGINS` allows additional Tailscale accounts.)

On a phone or tablet, choose **Add to Home Screen** in your browser to run it like a native app (required on iPhone/iPad for push notifications). Configure alerts and quiet hours in **Settings → Notifications**, and keep your computer awake while agents work in **Settings → Behavior**.

Agents on your other devices can also talk to NB Code over MCP using the `nb` CLI. The Mac/Linux installers place `nb` in `~/.local/bin` (Homebrew and Scoop install it as `nb-code`; on Windows manual installs it is `& "$env:LOCALAPPDATA\NB Code\nbd.exe" cli`; for source builds, symlink `target/release/nbd` to `~/.local/bin/nb`):

```bash
nb open       # opens NB Code in your browser (or prints a one-time link)
nb connect    # prints the exact setup commands for your other computers
nb tools      # lists available MCP tools
nb doctor     # checks your environment and explains how to fix issues
```

## Build it yourself

<details>
<summary><strong>Prerequisites, macOS / Linux / Windows source builds, and desktop installer builds</strong></summary>

Requirements:
- [Rust](https://rustup.rs) (current stable; MSVC toolchain on Windows)
- [Bun](https://bun.sh) 1.3+ (or npm with Node 20+; Node 24+ on Windows)
- [Git](https://git-scm.com/downloads) 2.38+ and a C compiler (`xcode-select --install` on macOS)

**macOS or Linux** (on fresh Ubuntu/Debian, install `build-essential curl git unzip`, Rust, and Bun; Ubuntu 22.04 needs `sudo add-apt-repository -y ppa:git-core/ppa` for Git 2.38+):

```bash
git clone https://github.com/rmb707/norfbay-code.git
cd norfbay-code
cd apps/web && bun install && bun run build && cd ../..
cargo build --release --bin nbd
./nb-code
```

With npm, replace the third line with `cd apps/web && npm install && npm run build && cd ../..`. Open <http://127.0.0.1:7337> (or run in the background with `nohup ./nb-code > nb-code.log 2>&1 &`).

**Windows** (PowerShell):

```powershell
git clone https://github.com/rmb707/norfbay-code.git
cd norfbay-code
cd apps\web; npm install; npm run build; cd ..\..
cargo build --release --bin nbd
.\target\release\nbd.exe
```

**Desktop app bundles:** After building `apps/web` (with Python 3 installed), run `node scripts/build-installer.mjs` (on Ubuntu/Debian also install `libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf`). Output lands in `apps/web/src-tauri/target/release/bundle` (unsigned). On Apple silicon Macs, run `scripts/release.sh <version>` (matching `Cargo.toml`) to run tests and produce an unsigned bundle in `dist-releases`.

To update a source build, `git pull`, rebuild with the same commands, and restart.

</details>

## Where your data is

<details>
<summary><strong>Everything lives locally in <code>~/.nb-code</code> (or <code>NB_CODE_HOME</code>) — backup, migration &amp; file layout</strong></summary>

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
| `sign-ins.json` | macOS saved browser passwords/passkeys (gated by Touch ID / Mac password unless marked "Without asking") |
| `crashes.json`, `running.json` | Local crash diagnostics for **Settings → Health** (no chat text, never sent anywhere) |
| `worktrees/` | Separate git working copies — **may contain unmerged changes** |
| `scratch/` | Folders for projectless threads — **may contain files created there** |
| `attachments/`, `media/` | Attached files and agent-generated images |
| `training/` | Exported training conversations (only if enabled) |
| `accounts/` | Secondary Claude/Codex account credentials — exclude from shared backups |
| `untracked/` | Cached untracked-file snapshots for fast checkpoints (safe to delete) |
| `fleet.json` | Optional multi-machine fleet config ([`ARCHITECTURE.md`](ARCHITECTURE.md#your-own-servers-and-computers)) |

API keys are stored in macOS Keychain, Windows Credential Manager, or Linux Secret Service (falling back to unencrypted `secrets.json` on headless servers without a keyring — exclude from shared backups). Most entries use the `dev.nbcode.` or `nb-code` prefix; custom secrets can be managed in **Settings → Privacy**.

To **back up or migrate**, quit NB Code, copy `~/.nb-code` to the same location on the new machine with your projects in matching paths, and re-sign-in to your agents (macOS Keychain keys and saved sign-ins do not transfer).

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

## More

- [ARCHITECTURE.md](ARCHITECTURE.md) — how NB Code is built
- [HARNESS.md](HARNESS.md) — what NB Code adds around a model
- [docs/agents.md](docs/agents.md) — bundled helper agents, verification, and measurements
- [docs/masters.md](docs/masters.md) — master threads that coordinate other threads
- [CONTRIBUTING.md](CONTRIBUTING.md) — how to contribute

NB Code is open source under the [MIT license](LICENSE): anyone may use, modify, and share it, including at work. The NB Code names and logos belong to NorfBay LLC and are not covered by the MIT license — see [TRADEMARKS.md](TRADEMARKS.md). Third-party licenses ship in `licenses.txt`.
