# NB Code

NB Code is a desktop workspace for people who work with coding agents. It runs the agents you already have (Claude Code, Codex, Cursor, a model on your own computer, or an API key) next to each other in one window, keeps every conversation, and shows what they changed.

**[Install](#install)** on Mac, Linux or Windows · Open source, [MIT license](LICENSE)

![NB Code with example projects: an agent answers with a chart and a diagram](apps/web/public/app.jpg)

- Many conversations at once, in as many projects as you like, each with its own agent and model.
- Changes, files, a terminal and a browser beside the conversation. Point at something on a page to say what should change.
- Goals that an agent works toward until they are met, and pull requests from the first commit to the merge.
- Issues from GitHub, GitLab, Linear and Jira beside your code: read them, mention them, and hand one to an agent.
- Separate working copies, so two agents don't edit the same files.
- One conversation can lead a whole project: it starts others, and you see, message and stop them in one panel.
- A sandbox that lets agents write only in their project and keeps your keys from them, on macOS and Linux. It is off until you turn it on.
- Agents spread their work over the computers you name, and see how busy each one is.
- Long chats make room by themselves, and commands they left running go on.
- Automations that start on a schedule or when something happens, and the same prompt sent to several models to compare.
- Works from your phone and other computers through your own Tailscale network.

NB Code requires no account and sends no usage data. The agents and models you connect have their own accounts and prices.

## Install

**Mac** (Apple chip) **or Linux** (x86_64), in a terminal:

```bash
curl -fsSL https://github.com/rmb707/norfbay-code/releases/latest/download/install.sh | sh
```

**Windows** (10 or 11, x64), in PowerShell:

```powershell
irm https://github.com/rmb707/norfbay-code/releases/latest/download/install.ps1 | iex
```

Or with a package manager:

| | |
| --- | --- |
| Homebrew, on a Mac | `brew install --cask rmb707/tap/nb-code` |
| Scoop, on Windows | `scoop bucket add rmb707 https://github.com/rmb707/scoop-bucket`, then `scoop install rmb707/nb-code` |

Or download it yourself: the [Mac disk image](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-macos-arm64.dmg), the [Windows installer](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-windows-x64-setup.exe), or for Linux the [AppImage](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-linux-x64.AppImage) or [.deb](https://github.com/rmb707/norfbay-code/releases/latest/download/NB-Code-linux-x64.deb). [SHA256SUMS](https://github.com/rmb707/norfbay-code/releases/latest/download/SHA256SUMS) has their checksums.

- The Mac app is signed and checked by Apple. The Windows installer is not signed, so Windows warns when you open one that you downloaded yourself.
- NB Code needs [Git](https://git-scm.com/downloads) 2.38 or newer. On Windows that is [Git for Windows](https://git-scm.com/download/win): agents run their commands in its Git Bash. On a Mac with an Apple chip, agents' pages open in the bundled NB Browser (Chrome or Chromium is still used for supervised chats, pop-out windows and video). On Windows and Linux, the built-in browser needs Chrome or Chromium.
- Linux has to be Ubuntu 24.04 or as new. For an older one, an Intel Mac or Linux on Arm, [build it yourself](#build-it-yourself).
- The one-line installers check what they download against the checksum of the release, and ask for no administrator rights.

**To update:** on a Mac, the app does it itself. On Linux and Windows, quit NB Code and run the same line again, or `scoop update nb-code`. Your conversations and settings stay.

### Which systems

| | macOS 13+ | Linux | Windows 10/11 |
| --- | --- | --- | --- |
| NB Code in a web browser | yes | yes | yes |
| Desktop app (Tauri) | yes (`.app`/`.dmg`) | yes (`.deb`/`.AppImage`) | yes (`.exe`) |
| Seeing and controlling this computer's screen | yes | no | no |
| Seeing and controlling Windows PCs over SSH ([setup](ARCHITECTURE.md#your-own-servers-and-computers)) | yes | yes | yes |
| Dictation | in English with Riku, a 58 MB download the first time; in other languages with `mlx-audio` or `whisper.cpp`, and `ffmpeg` | Riku, or `whisper.cpp` and `ffmpeg` | Riku, or `whisper.cpp` and `ffmpeg` |
| Reading aloud | yes | with `espeak-ng` | no |
| Saved secrets store | macOS Keychain | Secret Service, or `secrets.json` without a keyring | Windows Credential Manager |
| Saved browser sign-ins for agents | yes | no | no |
| Keep computer awake while working | yes (`caffeinate`) | yes (`systemd-inhibit`) | yes (`SetThreadExecutionState`) |
| List of running dev servers | yes | yes, with `lsof` or `ss` | yes; it knows the project only if the server's command names its folder |
| Threads in a container or over SSH | yes | yes | no |
| Agents that may only look are kept from changing files by the system | yes | no, only by their instructions and tools | no, only by their instructions and tools |
| Programs of agents that take all the memory are ended | yes | yes | no |
| Agents in the tray / menu bar, system notifications | desktop app | desktop app (`notify-send` / tray) | desktop app (Windows toast / tray) |
| Updates from inside the app | desktop app only | no | no |

A Windows or Linux PC can also [use another machine's NB Code from its browser](#use-it-from-your-other-devices).

## What is live, what we are fixing, and what is in beta

`main` is the production branch (tested, signed releases). New features land on `beta` first and merge into `main` once they pass checks.

**Live in production (`0.16.6`)**
- Desktop and web workspace on macOS (Apple silicon, signed and notarized with in-app auto-updates), Linux (Ubuntu 24.04+ x86_64 `.deb`/`.AppImage`) and Windows 10/11 (x64 `.exe`, Scoop).
- Multi-agent orchestration across Claude Code, Codex, Cursor, GitHub Copilot, Grok, ACP-installable agents, Ollama/LM Studio and API keys — with parallel threads, git worktrees, master threads, 7 verified helper agents, `/goal`, `/compare` and automatic rate-limit resume.
- Code review, PRs, `nb.json` actions, automations, webhooks, `nb run` CLI, VS Code extension, and GitHub, GitLab, Linear, Jira and Slack integrations.
- Bundled NB Browser on Apple silicon Macs (with Chrome fallback for supervised chats, pop-out windows and video), kept-password support when a site refuses sign-in, live sessions, page annotations, test recording and Tailscale phone/tablet access.

**Currently open and being fixed**
- **Windows installer signing:** the Windows `.exe` installer is unsigned and triggers a SmartScreen warning while code signing is set up.
- **NB Browser on Windows and Linux (and pop-out windows):** moving all platforms and pop-out windows onto NB Browser so Chrome is no longer required.
- **Mobile apps on the stores:** native iOS and Android apps (`apps/ios`, `apps/android`) are built and signed for store submission, not yet live on the App Store or Google Play. Background notifications when closed currently work only through the browser app over Tailscale.
- **Platform parity:** the OS sandbox, dev containers, SSH threads and runaway-memory guard are macOS and Linux only; local screen control and saved browser sign-ins are macOS only; read-aloud is macOS and Linux only.

**Working on in `beta`**
- First-class **Kimi, GLM, Mistral and DeepSeek** providers with live usage and billing tracking (usable today via OpenRouter or local servers).
- Full **NB Browser** cross-platform parity without Chrome, including lightweight pop-out windows.
- Long-session webview memory bounds.

## Build it yourself

For a system without a download, or to change NB Code. You need:

| | |
| --- | --- |
| [Rust](https://rustup.rs) | current stable |
| [Bun](https://bun.sh) 1.3 or newer, or npm with Node 20 or newer | builds the interface |
| [Git](https://git-scm.com/downloads) 2.38 or newer and a C compiler | `xcode-select --install` on a Mac |

**On a Mac or Linux.** On a new Ubuntu or Debian, this installs what you need:

```bash
sudo apt install build-essential curl git unzip
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
curl -fsSL https://bun.sh/install | bash
```

The Git of Ubuntu 22.04 is too old. For a newer one, run `sudo add-apt-repository -y ppa:git-core/ppa` first.

Open a new terminal, so that it finds them. Then:

```bash
git clone https://github.com/rmb707/norfbay-code.git
cd norfbay-code
cd apps/web && bun install && bun run build && cd ../..
cargo build --release --bin nbd
./nb-code
```

With npm, the third line is `cd apps/web && npm install && npm run build && cd ../..`. The first `cargo build` takes several minutes.

Then open <http://127.0.0.1:7337>. NB Code runs until you press `Ctrl+C` or close the terminal. To keep it running without one: `nohup ./nb-code > nb-code.log 2>&1 &`.

**On Windows**, install [Rust](https://rustup.rs) (MSVC toolchain), [Node.js](https://nodejs.org) 24+ and Git for Windows. Then in PowerShell:

```powershell
git clone https://github.com/rmb707/norfbay-code.git
cd norfbay-code
cd apps\web; npm install; npm run build; cd ..\..
cargo build --release --bin nbd
.\target\release\nbd.exe
```

**The desktop app.** Build the interface as above, install Python 3, and run:

```bash
node scripts/build-installer.mjs
```

On Ubuntu or Debian this also needs `sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf`. It makes a `.exe`, or a `.deb` and an `.AppImage`, in `apps/web/src-tauri/target/release/bundle`. They are not signed.

On a Mac with an Apple chip, run `scripts/release.sh <version>` with the version from `Cargo.toml`. It runs all tests first, so it takes a while. The app is then in `dist-releases`. It is not signed, so it opens on your own Mac only.

**To update** what you built, run `git pull`, build again with the same commands, and start NB Code again.

## First steps

1. **Choose an agent.** Setup lists what it finds on your computer, and installs others with a click. No agent yet? Start [Ollama](https://ollama.com) or [LM Studio](https://lmstudio.ai) with a model: that is free and works offline.
2. **Choose a folder**, or let NB Code make a new one.
3. **Send the message** that is waiting for you. The agent reads the project and answers.

New projects start **supervised**: the agent edits files and runs ordinary commands by itself, and asks before a risky one, such as `git push` or deleting a folder. The button below the message box switches a project to unsupervised. Only do that for folders you could afford to lose.

`⌘K` finds every action. In the text of a file it asks for an edit of the chosen lines instead. Where this page says `⌘`, press `Ctrl` on Linux and Windows. Settings can open setup again.

## Working with agents

- **While an agent works**, `Return` steers it and `⌘Return` lines the message up for afterwards. Messages between threads arrive the same way: the agent reads them at its next step, and nothing is stopped.
- **A thread you stop stays stopped**, also after a restart. Stop ends its helpers and what they left running as well. Whatever other agents, automations or pull requests send it waits above the message box and goes to the agent with your next message. Threads that it leads go on, unless you stop all of them.
- **In the message box**, `@` finds files and threads, `#` pull requests and issues, also those of Linear and Jira, `/` commands. `⌘S` puts a message aside and brings it back. A long paste becomes a file.
- **Files open large.** Click a file, a picture or a diagram in an answer to read it in one big window. Zoom with two fingers, or with `⌘+`, `⌘−` and `⌘0`. Right-click it to copy the file, save it or show it in its folder. A button in the window moves it beside the conversation.
- **Dictate** with the microphone or `⇧⌘D`. Your words are written down on your computer and no recording leaves it. For English, NB Code offers to download Riku, NorfBay's own speech model. For other languages it uses `mlx-audio` or `whisper.cpp`, if you have one.
- **`/goal`** gives an agent something to reach. It keeps going, checks itself after each reply, and stops when it is done, stuck, or at the limit you set.
- **A refusal is not the end.** When a provider has too many requests, a plan is used up or the connection drops, the thread says when it tries again and goes on by itself, also after a restart. It stays on its model and waits. If you would rather not wait, *When a subscription is used up* in Settings → Behavior lets helpers and new threads whose provider NB Code picked go on with another subscription. **Try now** and **Stop** are beside it.
- **Answers you can see**: when there are numbers to compare, steps or a layout, agents answer with a chart, a diagram or a small preview instead of a long text. Charts are drawn by NB Code from the numbers in the answer; point at one or use the arrow keys to read its values, or switch it to a table. Ask for one any time ("show me that as a chart"), or turn the default off in Settings → Behavior. *Comment* on a demo lets you click something in it and write what should change.
- **Changes** shows what an agent did. Comment on a line, and the comment goes out with your next message. The same works for pull requests, with their checks, reviews and merging.
- **In a company**, people can sign in with their company account, and a log keeps who did what. [How to set it up](docs/company.md).
- **GitHub Copilot** brings its models, commands and custom agents. Choose a custom agent in the mode menu, go on with a conversation from the terminal through `⌘K`, "Earlier agent conversations", and see what is left of your plan with the other limits.
- [**Live sessions**](docs/live-sessions.md) let you take over a page in a reply, compare two signed-in users, open private SSH previews and run an approved Linux program on its own display.
- **The browser** is shared by you and your agents. Click something on a page, or draw on it, and write a note about it, try phone and tablet sizes, compare before and after, or record what you do and get a video, the steps and a Playwright test. Agents use it, and the screens of your computers, without opening a window or taking yours; press *Show* to watch. All pages of an account share one Chrome, so whoever signs in, you or an agent, does it for all of them, and it lasts for as long as the site allows. When you open a window for an account, the pages that agents have there load again in it.
- **Models and accounts**: setup finds the agents on your computer, and installs and signs in to others with one click. **Settings → Providers** adds API keys, a second Claude or Codex account, or a server of your own.
- **Sign-ins**: when an agent gets to a login, your Mac asks for your fingerprint, or for the Mac's password if it has no reader. NB Code then types the password for the agent and takes it out of the page before the agent looks again. A password goes only to the site you saved it for; for another site of the same owner, the question names both. For a site you use all day, turn on **Without asking** in the list, and agents sign in there by themselves. Save sign-ins in the browser panel or import them from another password app. Codes from an authenticator app and passkeys work too. This has [limits you should know](SECURITY.md#passwords-in-the-built-in-browser). On Linux and Windows nothing is saved, and you sign in yourself.
- **In a container, or on another computer**: *Container or SSH* above the message box chooses where a thread works. A container uses Docker and the project's `devcontainer.json`, and asks before it does what that file wants. SSH takes a name from `~/.ssh/config`, or `user@host`. The files stay the same here and there.
- **Several models at once**: `/compare`, or *Compare models* in the `+` menu, gives one job to up to four models. They work side by side, each in its own copy of the project. Merge the one you like best.
- **Many threads** stay in order: they name themselves, and you can pin, snooze, settle and search them.
- **Your computer keeps running** when something an agent started would take all its memory, such as a test browser with a leak: NB Code ends that program, and the agent hears why.

## Projects that set themselves up

*Actions* in the command palette or a project's menu runs the project's own commands and shows their output in a terminal tab. Without any preparation it offers what it finds in `package.json`, a `justfile`, a `Makefile`, `Cargo.toml` or `t3.json`. To choose them yourself, edit them there, or put an `nb.json` in the repository:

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

- `setup` runs in every new separate copy, and the agent waits for it. `cleanup` runs before the copy is removed.
- `copy` names files that git ignores and a separate copy needs.
- `agent` and `supervision` are only offered: `supervised`, `within-limits` or `unsupervised`.
- **Nothing in a repository runs until you have agreed to that exact command.** When the command, or a package script, recipe or shell script behind it, changes, NB Code asks again. It can't tell when the packages a command installs or the source code it starts have changed.

## Work that starts by itself

An automation sends a prompt at set times, or when something happens: a new or changed pull request or issue, a failed check, a changed file, the end of another automation, or a request to its own secret address. It can have several steps and wait for your yes in between. *Test with an example* shows what would start it and what the agent would get, before you turn it on.

They run while NB Code runs. A request from the internet needs a way in, which you open yourself. This makes the addresses of automations public, and nothing else:

```bash
tailscale funnel --bg --https=8443 --set-path=/api/webhooks http://127.0.0.1:7337/api/webhooks
```

## GitLab, Linear, Jira and Slack

**Settings → Integrations** connects them. Tokens go to the keychain, not into a settings file.

`⌘K`, "Pull requests and issues" lists what is open in a project, with a tab for each of them. **Work on this** gives one to an agent in its own copy of the project. Mention an issue with `#` and its key, such as `#WEB-42`, and the agent gets what it says. What other people wrote in it is marked as a quotation.

- **GitLab**, gitlab.com or your own server: merge requests and issues work where GitHub's do. Paste a personal access token with the `api` scope.
- **Linear**: paste an API key. When the pull request of a thread that began with an issue is there, you can post it on the issue.
- **Jira** works with its cloud and with a company's own server. Paste an API token, then choose which Jira project a project here belongs to. You can make issues, comment on them and move them. So can agents, as you.
- **Slack**: mention your bot, or message it, and a thread starts in the project you chose. Only the people and channels you list can do that. The thread works in a copy of the project and asks you before every change and command, even in an unsupervised project. It sees no other threads and none of what agents remember, and its last message is posted back. The project has to be a Git repository, and its agent Claude Code or a model with an API key: Codex and the others decide themselves what is harmless.

For Slack, make an app at [api.slack.com/apps](https://api.slack.com/apps) with the bot scopes `app_mentions:read`, `chat:write` and `im:history`, and paste its signing secret and bot token into Settings. Switch Slack on there first, because it only answers while it is on. Open the way in as for automations above, then give the app `https://<computer>.<tailnet>.ts.net:8443/api/webhooks/slack` as its request URL and subscribe to `app_mention` and `message.im`.

## From scripts, CI and your editor

`nb run` gives an agent a job from the terminal ([where `nb` comes from](#use-it-from-your-other-devices)), prints its answer, and says in its exit code how it went:

```bash
nb run "Fix the failing test"                       # in the project around the current folder
nb run - --json --timeout 600 < task.md              # the prompt from the input, the answer as lines of JSON
nb run --ephemeral --unsupervised "Update the docs"  # in CI, without the app
```

| It ends with | when |
| --- | --- |
| 0 | the agent is done |
| 1 | it failed, or could not start |
| 2 | an option was wrong, or the input was empty, longer than 1 MB or not text |
| 3 | the agent stopped before it was done: it waits for a person, refused, or reached a limit |
| 124 | the time was up (`--timeout`, usually 1800 seconds, reading the input included) |
| 130, 143 | it was stopped with Ctrl+C, or by the system |

With `--json`, `exit_code` in the last line is the same number. Claude Code and Codex report a refusal or a cut-off reply as an error, which ends with 1, and Cursor doesn't say when a reply was cut short, so that ends with 0. `--worktree` works in a separate copy, `--provider` and `--model` choose who does it. `--ephemeral` starts an NB Code only for this run; the agent has to be installed and signed in there, and `--unsupervised` lets it run commands without asking, so use that only where nothing can be damaged. Agents can't use `--ephemeral`: what they start runs in the app, under its rules. `nb status`, `nb threads`, `nb diff` and `nb doctor` take `--json` too.

**In your editor**: the arrow in an open file, or beside a changed line, opens it at that line in VS Code, Cursor, Zed, IntelliJ IDEA or Xcode. The other way round, the [extension for VS Code](extensions/vscode-nb-code/README.md) sends code and problems to a thread.

## Security

NB Code can read your files, run commands and use a browser, because the agents need that. So:

- It listens on `127.0.0.1` only. Other websites, other computers, other users of this computer and other Tailscale accounts are refused.
- Every caller needs a key: programs running as you on this computer read `~/.nb-code/access-key.json` (containers and sandboxed apps that can reach `127.0.0.1` cannot), and every browser gets its own key after you allow it once. Don't run NB Code on an account you share.
- "Supervised" asks before risky commands. What agents can reach is up to the sandbox, which macOS or Linux enforces. It is off until you turn it on, and then agents run with your permissions. Turn it on when you make a project, or under the message box, for the project or for one chat. **Settings → Sandbox** has a choice for all new projects:
  - **Workspace**: agents and their commands write only in the project and in a folder for temporary files and downloads that is the project's own, so the first build downloads its packages again. They can't read `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.netrc`, your keychain, your browsers' data, the sign-ins of other agents, other chats or NB Code's own files. So `gh` doesn't work in it, and neither does `git push` over SSH, or over HTTPS with a password from the keychain or a file. Of the keys you saved in NB Code they get those of their own project; for any other one you are asked each time. They also can't reach programs that already listen on this computer, such as a database or Docker, and get no desktop, clipboard or simulator. Xcode doesn't build in it, because it writes in folders that all projects share; `swift build --disable-sandbox` does. To let a project use a database, name its port under **Local ports** in the same menu.
  - **Offline**: the same, and commands reach no network. It is for models that NB Code runs itself; other agents need the internet and don't start with it.
  - Claude Code, Codex, Cursor and Grok get a settings folder of their own for each chat, with your settings and sign-in but without your other conversations. Other agents use their usual folder and can write only their conversations there.
  - If your computer can't enforce what you chose, commands fail and say why; they never run without it. The message box shows that too. On Linux, install `bubblewrap`. There is no sandbox on Windows yet.
  - Git runs in the sandbox too, whatever NB Code does with it there: an agent can put a link in the place of any file that Git writes. Your own hooks run in there as well, and see no more than an agent does. Only fetching and pushing for pull requests happens outside, in a Git folder of NB Code's own (`~/.nb-code/git-remotes`) that no agent can write to. It goes where the project's remotes led when you turned the sandbox on. When a remote is new, leads somewhere else or uses a proxy, NB Code shows you the address and asks first. Certificates, `http.sslVerify` and sign-in programs count only from your own Git settings there, never from the project's. A partial clone has to be made whole first. If your own Git settings (not the project's) ask for signed commits (`commit.gpgSign`), NB Code signs outside what you commit or merge in the app, and without a signature there is no commit. Commits that agents make themselves aren't signed.
  - What Git starts for a project, such as hooks, filters and merge tools, runs only once you allowed it under Changes. When it changes, NB Code leaves it out and asks you again. After you turn the sandbox off, it asks once more for the project and for each copy that agents worked in, and from then on for every change. A branch that brings other hooks starts none of them before you allowed them. The same goes for the settings that agents follow, such as `.claude/settings.json`, and then also for chats that never ask. NB Code reads the scripts that are named there, but not installed packages, build folders, or the tests and settings of the tools they start. Git LFS needs no yes. Where a filter that has to run is left out, NB Code refuses to commit those files or to bring them back.
  - Git follows links in its own folder. If agents left one there that leads out of the project, NB Code doesn't use Git in it once the sandbox is off, and names the link.
  - It doesn't cover everything:
    - Agents can read the rest of your files, such as a `.env` in the project. Commands can read the sign-in of the coding agent that runs them, and send it somewhere.
    - On a Mac, an agent such as Claude Code or Cursor can have its sign-in in the keychain. The keychain is then open to its commands: they can read and change other entries too, also keys you saved in NB Code, and you are not asked. It stays closed when the agent has an API key, a server of yours or its sign-in in a file.
    - NB Code takes a renewed sign-in back from the sandbox, but no sign-in to another account. Not every agent's sign-in says whose it is, so for those an agent could still swap it. Sign in outside of the sandbox.
    - What agents write in the project runs without the sandbox when you start it yourself. That includes Git in your terminal inside a repository that an agent made. If the project is your whole home folder, so are the files that your shell starts with.
    - Servers you connected and web pages that agents open run outside of it.
    - It is only on this computer. A thread in a container is held by the container instead, and an agent that works over SSH or on a rented computer can do there what its user can. What NB Code runs here for such a thread, such as Git with a project's hooks, is in the sandbox of the project.
    - A program that starts to listen while an agent works is not closed to it. On a Mac neither are those of other users of the computer. On Linux ports 80 and 443 of this computer are always open to it.
    - Before Linux 6.7 agents can still reach your other programs. Before 6.12 they can end them, and reach those that listen under an abstract name, which can include your desktop.
    - On Linux, when you change a project's Git settings in a terminal while a command of an agent runs, that command can change them too until it ends.
- What other people write in pull requests, issues and requests reaches an agent marked as a quotation. That helps, but no agent is immune to it, so an automation starts only for people who can write to the repository unless you say otherwise.
- What you send goes to the agent or model you chose, under your agreement with that company. A model on your own computer keeps it there.
- NB Code itself connects to: the services of the agents and models you use, to show balances and new versions; GitHub, for its own updates and, through `gh`, for your pull requests and issues; GitLab, Linear, Jira and Slack, once you connect them; your company's sign-in service and log system, if one is set up; NorfBay's sign-in and relay, once you sign in to reach this computer from elsewhere; `updates.norfbay.com`, when you dictate (at most once a day to check the signed list for a newer Riku speech model, and to download the model if you choose to; no audio or text is sent); agentclientprotocol.com, for the list of agents you can install; models.dev, for the list of what models cost, without saying which ones you use; and Tailscale, if you have it, to find your other computers. It looks for new versions of your agents at their makers or npm. Installing an agent downloads it from npm, PyPI or its maker. If you turn on notifications, they travel through the push service of your browser's maker, encrypted so that only your device can read them. A page or preview made by an agent, when you look at it, may load code and fonts from cdnjs, jsDelivr, unpkg, Tailwind and Google Fonts, and from nowhere else. Agents, connectors and the built-in browser make their own connections. Sharing with your team and saving conversations as training data are off until you turn them on.

[SECURITY.md](SECURITY.md) says how to report a problem.

## Use it from your other devices

Put [Tailscale](https://tailscale.com) on both devices. Then open **Settings → Phone and tablet**: it gives NB Code an address, shows a code to scan, and the phone says what is left to do there.

Open that address on your phone, tablet or PC. Each browser gets its own key after you scan the code or allow it on your computer (matching the 4-digit number shown on both). Programs on another device stay out until you turn them on for that device in **Settings → Phone and tablet**, and you can remove any device there at any time. `NB_CODE_ALLOWED_LOGINS` adds other accounts.

On a phone or tablet, choose *Add to Home Screen* in the browser's menu to use it like any other app. An iPhone or iPad shows notifications only from there.

**Settings → Notifications** tells you there, and on any computer, when an agent needs an answer or an approval, fails or is finished. You can answer many of them right in the notification. Nothing comes while you look at the thread, or during your quiet hours. Agents can only work while the computer is awake: **Settings → Behavior** keeps it awake while they do.

Agents on those devices can work in NB Code too, through MCP, with the `nb` command. The installers for Mac and Linux put it in `~/.local/bin` (add that to your `PATH` if the terminal doesn't find it). Homebrew and Scoop call it `nb-code` (`nb-code open`), because other programs are called `nb`. After another installer on Windows it is `& "$env:LOCALAPPDATA\NB Code\nbd.exe" cli`. In a build of your own it is the program under another name: `mkdir -p ~/.local/bin && ln -s "$PWD/target/release/nbd" ~/.local/bin/nb`.

```bash
nb open       # opens NB Code in your browser (or prints a one-time link)
nb connect    # prints the exact commands for your other computers
nb tools      # lists the tools
nb doctor     # says whether everything works, and what to do if not
```

## Where your data is

Everything is in `~/.nb-code`, or in the folder named by `NB_CODE_HOME`. It has to be on a drive that can lock files, so that
two NB Codes never use the same folder. Some network drives can't. What matters most there:

| | |
| --- | --- |
| `nb-code.sqlite` | projects and conversations |
| `backups/` | the last two daily copies of that file, and for 30 days those from before you restored one. Restore them in Settings, under Privacy |
| `settings.json` | settings |
| `access-key.json`, `devices.json` | the key for your own programs on this computer, and which browsers and devices are allowed (stored as hashes, never raw browser keys) |
| `alerts.json` | which devices get notifications, what is muted, and the key that signs them |
| `shortcuts.json`, `prices.json` | the keys and model prices you changed, only if you did |
| `browser-profile/`, `browser-profiles/` | the built-in browser: cookies and what sites store, and with them where you are signed in |
| `browser-pages.json` | the addresses of pages agents had open in the last 24 hours, so they come back after a restart |
| `sign-ins.json` | on a Mac, passwords and passkeys you saved for agents. Only your fingerprint or the Mac's password opens them, except those you marked "Without asking" |
| `crashes.json`, `running.json` | what failed in NB Code itself, for **Settings → Health**, and whether it was asked to end the last time. It has no text of your chats, and nothing sends it anywhere |
| `worktrees/` | separate working copies: **may hold changes you haven't merged** |
| `scratch/` | folders of threads without a project: **may hold files made there** |
| `attachments/`, `media/` | files you added and pictures agents made |
| `training/` | conversations saved as training data, if you turned that on |
| `accounts/` | the sign-ins and settings of second Claude and Codex accounts: leave it out of backups you share |
| `untracked/` | what Git last made of files it doesn't track, so that checkpoints are quick. Can be deleted at any time |
| `fleet.json` | your own servers and computers, only if you write one (see [ARCHITECTURE.md](ARCHITECTURE.md#your-own-servers-and-computers)) |

API keys are kept where the system keeps passwords: in macOS Keychain, in Windows Credential Manager, and on Linux in the keyring of your desktop (Secret Service). Without a keyring, as on most servers, they are in `secrets.json` in this folder, and move into the keyring once NB Code finds one that is unlocked. Most have names that start with `dev.nbcode.` or `nb-code`. Secrets that you or an agent added have the name they were given: **Settings → Privacy** lists those and can delete them. When the `secrets.json` fallback is used, nothing is encrypted inside that file, so leave it out of backups you share.

To make a backup, quit NB Code and copy the folder. To **move to another computer**, put that copy in the same place there, and your projects in the same folders as before. Then sign in to your agents again. Keys from the macOS Keychain and saved sign-ins do not come along: enter them again.

## Remove it

1. Delete your secrets in **Settings → Privacy**. Then quit NB Code, and stop `nbd` if you started it yourself.
2. Merge or copy anything you need from `~/.nb-code/worktrees` and `~/.nb-code/scratch`.
3. Remove the program, the way you installed it:
   - Homebrew: `brew uninstall --cask nb-code`. Scoop: `scoop uninstall nb-code`.
   - Windows, any other way: *NB Code* in Settings → Apps.
   - Mac: delete `NB Code.app` from Applications, and `~/.local/bin/nb`.
   - Linux: `rm -rf ~/.local/share/nb-code ~/.local/share/applications/nb-code.desktop ~/.local/bin/nb-code ~/.local/bin/nb`, or `sudo apt remove nb-code` for the `.deb`.
   - A build of your own: delete its folder.

   None of this touches `~/.nb-code`, where your conversations are. Delete that folder too if you don't want to keep them.
4. On a Mac, search for `nbcode` and `nb-code` in Keychain Access and delete what is left. On Linux, look for `NB Code` in your keyring.
5. If you shared it: `tailscale serve --https=7337 off`.

Your files and your agents' own settings stay as they are. In projects that use Git, NB Code also kept the states you can go back to. To remove those, run this in each project:

```bash
git for-each-ref --format='delete %(refname)' refs/nb-code refs/nb | git update-ref --stdin && git worktree prune
```

Branches that start with `nb/` are the agents' work in separate copies. They stay until you delete them.

## More

- [ARCHITECTURE.md](ARCHITECTURE.md): how it is built
- [HARNESS.md](HARNESS.md): what NB Code adds around a model
- [docs/agents.md](docs/agents.md): the agents that come with it, how their work is checked, and what we measured
- [docs/masters.md](docs/masters.md): one chat that leads others
- [CONTRIBUTING.md](CONTRIBUTING.md): how to work on it

NB Code is open source under the [MIT license](LICENSE): anyone may use, change and share it, also at work.

The names and logos belong to NorfBay LLC and are not part of that. [TRADEMARKS.md](TRADEMARKS.md) says what you can do with them.

The libraries NB Code is built with have their own licenses. The app carries them in `licenses.txt`. Code, lists and icons that were copied into this repository have them beside them.
