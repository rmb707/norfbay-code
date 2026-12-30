<p align="center"><img src="docs/media/nb-code.svg" alt="NB Code — Own your agents." width="100%"></p>

<p align="center">
  <strong>Overview</strong> · <a href="docs/FEATURES.md">Features</a> · <a href="docs/UPDATES.md"><strong>Updates</strong></a> · <a href="CHANGELOG.md">Changelog</a> · <a href="docs/REFERENCE.md">Reference</a> · <a href="SECURITY.md">Security</a>
</p>

# Run coding agents side by side

Give several agents the same job, compare their changes, and merge the version you trust. **NB Code** is a free, open-source desktop workspace for your existing coding tools, API keys, and local models.

**[Download NB Code](https://github.com/rmb707/norfbay-code/releases/latest)** · [Download the 66-second tour](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-0.16.7-tour.mp4) · [Install](#install) · [What's new in 0.16.8](CHANGELOG.md#0168) · [Known limits](#before-you-start)

[![Recorded in NB Code. A developer opens a Git diff, marks a change as reviewed, stages it, then switches threads.](docs/media/review.gif)](docs/FEATURES.md#review-the-work)

*Recorded in the 0.16.7 release with the Trail Maps sample project. The diff and staging actions are real. The conversation, approval request, and test counts are demo data.*

## Install

| Your computer | Download | What to expect |
| --- | --- | --- |
| macOS 13+ · Apple silicon | [Disk image](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-macos-arm64.dmg) | Signed and notarized. In-app updates. |
| Windows 10 or 11 · x64 | [Setup](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-windows-x64-setup.exe) | Unsigned. SmartScreen may warn. Install [Git for Windows](https://git-scm.com/download/win). |
| Linux · x86_64 | [Debian package](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-linux-x64.deb) or [AppImage](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-linux-x64.AppImage) | Targets Ubuntu 24.04 or newer. Choose one format. |

You'll need [Git](https://git-scm.com/downloads) 2.38 or newer. [Verify a download](docs/UPDATES.md#verify-a-download) or [build from source](#build-it-yourself).

<details>
<summary><strong>Terminal installers and package managers</strong></summary>

Mac or Linux

```sh
curl -fsSL https://github.com/rmb707/norfbay-code/releases/latest/download/install.sh | sh
```

Windows PowerShell

```powershell
irm https://github.com/rmb707/norfbay-code/releases/latest/download/install.ps1 | iex
```

These commands run downloaded scripts. You can inspect [install.sh](scripts/install.sh) and [install.ps1](scripts/install.ps1) first. The release scripts verify the installer checksum.

Homebrew and Scoop are separate distributions. Check the [cask](https://github.com/rmb707/homebrew-tap/blob/main/Casks/nb-code.rb) or [bucket](https://github.com/rmb707/scoop-bucket/blob/main/bucket/nb-code.json) version first. These listings can lag behind the GitHub installers.

```sh
brew install --cask rmb707/tap/nb-code
```

```powershell
scoop bucket add rmb707 https://github.com/rmb707/scoop-bucket
scoop install nb-code
```

</details>

## First steps

1. **Choose a tool.** Setup detects installed agents. Connect Claude Code, Codex, Cursor, Copilot, Grok, or another [supported provider](docs/FEATURES.md#choose-a-model). A local model is an option too.
2. **Open a Git project.** Start supervised and try a small task you can check. For example, ask for a failing test that reproduces a bug.
3. **Review the diff.** Open **Changes**, comment on a line, and run the project's tests. Keep or undo individual parts before committing.

Try `/compare` when you want competing solutions. Each candidate uses its own Git worktree and its own model allowance. A worktree separates edits. It does **not** restrict access to your machine.

## Explore the workspace

| I want to… | Start here |
| --- | --- |
| Run one job with up to four models | [Compare changes](docs/FEATURES.md#compare-solutions) |
| Run a project goal across independent tasks (preview) | [Project Loops](docs/FEATURES.md#project-loops) |
| Give a lead agent a goal and a team | [Plans, helpers, and goals](docs/FEATURES.md#delegate-work) |
| Inspect a page, annotate a problem, or record a test | [Browser and live sessions](docs/FEATURES.md#use-the-browser) |
| Reuse an approved website login on Mac | [Connect a login](docs/FEATURES.md#connect-a-login) |
| Run checks on a schedule, on a PR, or from CI | [Automations](docs/FEATURES.md#automate-recurring-work) · [CLI and editors](docs/REFERENCE.md#from-scripts-ci-and-your-editor) |
| Answer a request away from my desk | [Phone and tablet](docs/FEATURES.md#work-from-a-phone-or-tablet) |
| Check for a release or change channels | [Updates](docs/UPDATES.md) |
| Find a shortcut, backup, or uninstall command | [Reference](docs/REFERENCE.md) |

## Before you start

- **Cost.** NB Code is free. A provider may require a subscription or bill API usage. Parallel runs can use several allowances at once.
- **Security.** New projects start supervised. OS sandboxing is a separate opt-in setting on Mac and Linux. Windows has no equivalent NB Code OS sandbox. [Read the boundaries](#security).
- **Browser.** Desktop installers bundle NB Browser. Some sites and profiles still require Chrome or Chromium. Automatic sign-in depends on the site, account, and approval.
- **Mobile.** The companion app needs a running desktop for live projects. The offline demo has sample conversations and approvals. It cannot open the live Changes panel.
- **Release checks.** All ten [stability checks](https://github.com/rmb707/norfbay-code/actions/runs/52607224068) passed before packaging. [See verification and known gaps](docs/UPDATES.md#verification-and-known-gaps).

## Security

Supervision asks before sensitive actions. The optional sandbox limits what local commands can read, write, and reach. Neither makes an untrusted repository safe. Commands can read files inside your workspace, including a project `.env`. Browser pages and connected MCP servers run outside the command sandbox.

Use a separate browser profile for sensitive accounts. Some requests can escape the approval flow. [Read the known cases](SECURITY.md#what-agents-send-in-your-name) and [report a vulnerability privately](SECURITY.md#report-a-problem).

[Platform support](docs/REFERENCE.md#which-systems) · [Data and backups](docs/REFERENCE.md#where-your-data-is) · [Network access](docs/REFERENCE.md#security) · [Company sign-in](docs/company.md)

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

**Desktop app bundles.** The [release instructions](CONTRIBUTING.md#publish-a-release) require a platform-specific NB Browser binary with a pinned SHA-256 digest for the Linux and Windows installers. This repository does not include those binaries. The commands above build the local daemon and web interface. The [published packages](https://github.com/rmb707/norfbay-code/releases/latest) already include the browser.

To update a source build, `git pull --ff-only`, rebuild with the same commands, and restart.

</details>

## Project documentation

- [ARCHITECTURE.md](ARCHITECTURE.md) — how NB Code is built
- [HARNESS.md](HARNESS.md) — what NB Code adds around a model
- [docs/agents.md](docs/agents.md) — bundled helper agents, verification, and measurements
- [docs/masters.md](docs/masters.md) — master threads that coordinate other threads
- [CONTRIBUTING.md](CONTRIBUTING.md) — how to contribute

NB Code is open source under the [MIT license](LICENSE): anyone may use, modify, and share it, including at work. The NB Code names and logos belong to NorfBay LLC and are not covered by the MIT license — see [TRADEMARKS.md](TRADEMARKS.md). Third-party licenses ship in `licenses.txt`.
