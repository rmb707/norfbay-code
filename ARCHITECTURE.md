# Architecture

NB Code is one Rust daemon, `nbd`, that serves a React interface and an HTTP API on `127.0.0.1:7337`. The desktop app is a thin Tauri shell that starts the daemon and shows the same page. Closing the window doesn't stop the agents.

```text
interface (apps/web)  ──HTTP, SSE, WebSocket──▶  nbd (crates/nb-daemon)
                                                  ├─ nb-providers  ──▶  Claude Code, Codex, Cursor, APIs, local servers
                                                  ├─ nb-context    ──▶  git, notes, code index
                                                  ├─ nb-training   ──▶  saved training data (off by default)
                                                  └─ nb-core       ──▶  ~/.nb-code (SQLite, settings)
```

## The parts

**`nb-core`**: the types everything shares, the SQLite store with full-text search, settings, redaction of secrets before anything is stored, project profiles, the import from T3 Code (it only reads T3 Code's files), and `fleet.json`. `leaving_t3` moves servers and keys that NB Code used to read from T3 Code into its own settings and the keychain, once.

**`nb-providers`**: one `ProviderAdapter` for every way to reach a model.

- `openai_compat`: any OpenAI-compatible server, streamed, with NB Code's own tools.
- `anthropic`: the Anthropic API.
- `cli_bridges`: Claude Code, Cursor and Muse Code, started as programs.
- `codex_turn`, `codex_server`: Codex through its app server, one process per thread that works. It waits 20 seconds for the next message, longer while a command it started runs, and takes those commands with it when it ends. Every message brings its own limits, speed and mode, since Codex would go on with those of the one before. The session itself is opened read-only: Codex trusts a project for good once it may write there. A Codex before 0.150 runs once per reply, through `cli_bridges`.
- `acp`: agents that speak the Agent Client Protocol, such as Antigravity and Grok. `acp_offers` reads which models, levels, speeds and modes an agent reports, and picks its mode for a turn; the menus list nothing else.
- `acp_install`: installs agents, and copies the Antigravity of T3 Code once to `~/.nb-code/providers/antigravity`, where NB Code runs it.
- `tools`, `computer_tools`, `browser`, `computer`, `desk`, `mcp`: what an agent can do here: files, commands, a browser, screens, and connectors. Pages and desktops share one set of tools.
- `claude_shared`, `claude_program`: one Claude Code for up to 50 helpers with the same account, rights, model and project. Its first agent only starts the others, and NB Code tells it by hooks what each is for. Every step and tool call is checked by the id of the agent that makes it, which Claude Code sets and no model can. `Place::with` says who gets a program of their own: a helper in a sandbox, on a stranger's files or on another computer, one with a goal, and one whose project has hooks or servers of its own. After a crash each goes on in a new program. The limiter counts such a program once (`share_group`).
- `claude_waits`: a chat that does nothing but wait for its helpers has no Claude Code meanwhile. NB Code waits for it and then resumes its session. `share_programs` in the settings turns off both.
- `mcp_shared`, `mcp_of_claude`, `mcp_of_codex`: the person's tool servers that run once in the daemon instead of once for each agent. `scope_of` names those that can, and whether one program works for everyone, for one folder or for one chat: a server that nobody looked into starts with each agent. The program starts with the first call and ends when idle, as what it offers is known from a copy in `runtime/shared-servers`. Agents reach them at `/api/mcp/shared/<id>` with the ticket of their chat, which names the servers it is good for. The commands and keys of a server stay in the daemon. `share_programs` turns off this too.
- `browser_sign_in`, `browser_typed`, `browser_passkeys`, `browser_asks`: signing in to a page for an agent. The password goes from the store into the page, and no tool gives it to the agent: before that the page is loaded again without anything the agent's scripts left there, and the agent gets it back only once the password is out of its fields, text, address and log. That doesn't hold for an agent with a free shell, which can ask NB Code's local API as if it were the owner while the password is typed. A passkey signs one request, only after the owner agreed to it, and `browser_passkeys` makes that signature itself, so the page never comes near the key. `sign_ins` and `fingerprint` in `nb-core` keep them: on a Mac sealed for a key in its Secure Enclave, which asks for the fingerprint each time. NB Code drives its browsers over a pipe that only the two of them hold, so none of them listens on a port. A program that runs as the owner can still read what those keep, as it can with any other browser of theirs.
- `away`: an agent on another computer. `away.py` goes there and starts the agent, and the agent's input and output come back over the same connection. It ends with the connection. The keys of this computer and NB Code's own tools don't go along.
- `usage`: remaining quota and balances.

**`nb-context`**: what an agent is told about a project: a card of notes, git state, a code index when [Repowise](https://pypi.org/project/repowise/) is installed, and earlier conversations. It also has its own index of functions, types and imports, which needs nothing installed (`code_index.rs`). It keeps the unchanging part first, so models can reuse their cache.

**`nb-training`**: if the user turns it on, saves finished replies as redacted JSONL files and can copy them to the user's own cloud folder with `rclone`.

**`nb-attest`**: checks the signed proof that a model runs on protected hardware (Intel TDX, AMD SEV-SNP and NVIDIA), before anything encrypted is sent there. The interface uses the same code as WebAssembly.

**`nb-daemon`**: the server, and everything that runs without a window open.

- `access`: who may call the API. This computer, the app's own pages, and the owner's Tailscale devices through `tailscale serve`, once each is allowed. Only the secret addresses of automations answer without knowing who asks.
- `orchestrator`: running replies, helpers (subagents), approvals and restarts.
- `project_file`, `behind`, `project_actions`, `processes`, `copy_setup`: what `nb.json` says, what a command runs in turn, the owner's consent to each command, running it without leaving processes behind, and setting up and cleaning up separate copies.
- `automation_triggers`, `webhooks`, `automation_preview`: what starts an automation, the secret addresses other services call, and trying one with an example. What happened is saved under a key of its own before anything starts, so one event starts one run, also after a crash.
- `automations`, `hooks`, `compaction`, `branching`, `checkpoints`, `thread_worktrees`: scheduled prompts, commands on events, summaries of long threads, forks, undo, and separate working copies.
- `environments`: threads in a container or on another computer over SSH. A container has the thread's copy and a Git repository of its own. Its commits are fetched from there, and nothing in it gets a key to NB Code.
- `away`: threads on a rented machine. `mirror` keeps the thread's own copy the same on both computers through Git: what each side has is a commit that no branch leads to, only what is new travels, and changes from both sides are merged here. `machines` rents one machine per project.
- `alerts`, `web_push`: who is told that an agent needs them. Every window says what someone looks at; the daemon keeps one notice per thread, holds it while someone looks, and takes it back once it is dealt with. An answer from a notice counts once, and only for the request that was shown.
- `devices`: which of the owner's devices are allowed, in `devices.json`. A code on this computer's screen lets one in: it works once and for ten minutes. A device without one waits for a yes here. Removing it ends its open connections, its notifications, and what a paired website could do on it.
- `web_pairing`: lets one website, which the owner allows on this computer, use the API with a token that normally ends after 30 days. It is off until then, and turning it off ends every token.
- `phone`, `keep_awake`: the address for a phone through Tailscale, and keeping the computer awake while agents work. The system's own program does that for as long as a pipe from `nbd` is open, so it ends with it.
- `company`, `company_sign_in`, `activity`: what a company asks for ([docs/company.md](docs/company.md)). `access` lets nothing but the sign-in through while nobody is signed in, `metering` starts no turn, and open connections end. `activity` keeps its record in `activity.db`, each entry sealed with the one before. A new route is recorded as "Changed something" until `name_of` has words for it.
- `issues`: an issue of Jira or Linear as an agent gets it, from `#WEB-42` in a message or from *Work on this*. What other people wrote is quoted there and nowhere else.
- `jira`, `nb_mcp_jira`: the owner's Jira, for the app and for agents, through version 2 of its REST API, which both its cloud and a company's own server have. The token is in the keychain and goes only to the address it was entered for: redirects aren't followed.
- `agent_history`: custom agents, and conversations that someone had with an agent outside of NB Code. Opening one makes a thread that goes on with the agent's own session.
- `nb_mcp`, `nb_mcp_app`, `app_view`: NB Code as an MCP server for agents on any device, with pictures of the app.
- `show`: "Show and tell", the small chat over other apps. It starts `NB Code Screen.app` for it while it is on, tells it about one thread, and takes what the person says and draws around. [docs/show-and-tell.md](docs/show-and-tell.md) has the messages between them.
- `setup`: what the first-run screen finds on the computer.
- `crashes`: notices when NB Code itself fails: a panic, an end nobody asked for, errors of the page (`health/reportError.ts`), and what the desktop app wrote about its windows in `logs/window.jsonl`. `crashes` in `nb-core` keeps one redacted entry for each kind of failure. Health shows them, and `nb_health` gives them to agents. Nothing leaves the computer.
- `provider_models`: the models of each provider. The menus, the checks and agents all get the same list. What a model can take, and the names of its levels, are in `model_catalog` in `nb-core`.
- `updater`, `keychain_vault`, `sign_in_api`, `pty`, `dev_servers`, `team`, `voice`.

**`apps/web`**: React 19, TypeScript, Tailwind 4. A link can open an exact place: `?thread=`, `?project=`, `?panel=`, `?pane=1`, `?lane=`, `?settings=`. `src-tauri` is the desktop shell, with the menu bar item and the system's notifications, and `e2e` holds the browser checks.

## Safety outside the model

Instructions can be ignored; these are code:

1. **Each role has a fixed set of abilities.** A reviewer or scout can't write files, whatever its prompt says.
2. **Edits are tied to what was read.** A write to a file that changed since the agent read it is refused.
3. **Actions are written down before they run.** After a crash, NB Code looks at the result instead of doing the action again.
4. **An approval covers one exact call**: the tool, its arguments and the state it was based on.
5. **A helper can't declare itself finished.** Its checks must pass first.
6. **A repository can't run anything by itself.** The owner agrees to each exact command, including the package scripts, recipes and shell scripts behind it, and a change asks again.

This covers NB Code's own tools. Agents that run as their own program (Claude Code, Codex, Cursor) use their own permission system, which NB Code starts in the mode the project asks for. What Claude Code and Codex ask before a step is answered by the same rules as NB Code's own tools, or by the user.

## The sandbox

`nb-providers/src/sandbox.rs` is the only place that builds one: `SandboxPolicy::new(mode, folder)`, then `apply` on the command. It holds commands, whole coding agents, terminals that agents open, project actions that agents start, the checks that helpers name, and what NB Code starts on the files of a project: language servers, Repowise and an agent that shortens its session. macOS uses Seatbelt. Linux uses bubblewrap, with Landlock for what bubblewrap can't close and seccomp for kinds of connections that Landlock doesn't know. `sandbox_status()` tries it out once, and a mode that can't be enforced is an error.

- The mode of a chat goes before the one of its project. It is read again for each command, but a coding agent keeps the one it was started with until its next message.
- What runs later and outside can't be written: Git's hooks and settings, also those of repositories inside of the project, its `alternates`, and the files with which a coding agent starts. Repositories are looked for at every depth, but not in `node_modules`, `target` and `.venv`, and only as a command starts: one that a command makes is its own until the next one. On Linux bubblewrap accepts at most 9,000 arguments, so a project with hundreds of nested repositories refuses to start with a plain error instead of leaving some unprotected.
- An agent can put a link where NB Code looks for a Git folder or a worktree. macOS compares real paths. bubblewrap follows links as it mounts, so `Mounts` leaves out what is a link, and a shell in the sandbox compares `/proc/self/mountinfo` with what was meant before the program starts (and before applying `LD_*` and similar variables). A worktree counts when its `.git` leads back, and in NB Code's folder only below `worktrees`. On Linux the folders around nested repositories are bound onto themselves, so moving them away fails with `Device or resource busy` while normal renames inside them still work. Programs of the person that run outside, such as connected servers and their own hooks, start in an empty folder (`folder_to_start_in`), so nothing an agent left in the project decides what runs.
- On macOS the profile starts with `(deny default)`. What stays open is in `MAC_BASE` and the constants after it, because common tools don't work without it: reading settings of apps (`cfprefsd`, which refuses to write them), users and groups (`opendirectoryd`), watching files (`FSEvents`), the folder for temporary files (`dirhelper`, which gives the programs of a project one of their own there), the log, system notices such as a new time zone, keeping the computer awake during a build, and for the network names and certificates. A tool that needs another one gets it there, not a wider rule.
- `agent_home.rs` gives a coding agent a settings folder of its own for each chat, because what it leaves in the person's folder would run in their other chats. Agents that can't be told of another folder only write their conversations in the usual one. Downloads and caches are the project's own for the same reason (`CACHES`). A sign-in in a file is copied to `sandbox-sign-in`, and only a renewal of the same account goes back (`renewed`). A token that doesn't say whose it is can't be checked. The Mac's keychain is open only for an agent without a key and without such a file.
- Every sandbox is marked with its chat and its project in a way that no program in it can change: an empty mount on Linux, a rule on macOS (`is_in`). `still_running.rs` finds with it what a chat left running, which `stop_command` and `nb_stop_command` end, because `kill` doesn't reach out of the sandbox of one command. Where Linux lets a program make a user namespace of its own, one can leave the mark behind.
- What NB Code itself does with the files of an agent goes through `nb_core::inside`, which follows no link that came in between.
- NB Code's own Git runs outside, because it needs the person's keys, and goes into no repository inside of such a project. What the project names for Git runs in the sandbox after a yes: Git gets `nbd in-sandbox …` in its place (`Launch` in `nb_core::git`, `start_for_git`). Hooks only do so for the person's own acts, which are routes with `in_sandbox::done_by_the_person`. A yes counts while the programs are what they were (`nb_core::git::question`, which reads them with `behind.rs`). That can't see everything, so it comes on top of the sandbox and not in its place. `outside.rs` remembers where an agent had one, and there NB Code goes on comparing until the next yes.
- Commands in the sandbox can't read `access-key.json`, so the daemon refuses them. The tools of a coding agent show a ticket instead (`tools_ticket.rs`), which is good for `/api/mcp` and what is below it. Agents outside the sandbox show one too, unless tool servers aren't shared (`shared_mcp_api.rs`): with another chat's ticket they are refused, and one in the sandbox, with a stranger's files or that somebody outside asked never reaches a shared server. It names the agent's chat and the sandbox it was started in.
- What an agent has NB Code do for it is held to the same (`in_sandbox.rs` in `nb-daemon`): it reaches only the project it works in (`stays_in_its_project` looks at the ids in the path, `stays_in` at those in the body), gives work only where the sandbox is at least as strict, asks the person for each saved key that isn't its project's, and an automation it makes keeps its sandbox. Workflows of the router only run dry there. `of_project` holds what NB Code starts on the files to the strictest sandbox of any chat or helper in the project. An agent in it gets no desktop, and `FROM_SANDBOX` in `nb_mcp.rs` names the tools it may use. A new tool has to be sorted there, or a test fails.
- `local_ports.rs` closes the ports on which other programs already listen when a command starts. Those of programs in the project's folder stay open, and so do the ones the person allowed for the project.
- Codex runs in it as a whole, with its own sandbox off, because macOS starts none inside of another.

## Helpers

| Role | Does | May change files |
| --- | --- | --- |
| `steward` | Keeps a project's long conversation and hands out work | no |
| `builder` | Makes one change in its own working copy | yes |
| `reviewer` | Looks for bugs in a change | no |
| `scout` | Finds things out, with sources | no |
| `operator` | Uses a browser or a screen, and proves it with a picture | no |
| `verifier` | Runs tests and builds | no |
| `switchyard` | Picks the model for a task | no |

## Your own servers and computers

Most people don't need this. If you run a model router, a search server, or Windows PCs that agents may use, describe them in `~/.nb-code/fleet.json` and restart NB Code. Without the file, those features stay hidden.

```json
{
  "env": {
    "NB_FLEET_HARNESS_URL": "http://127.0.0.1:4100",
    "NB_SEARXNG_URL": "http://10.0.0.5:8888/search"
  },
  "computers": [
    { "id": "studio", "label": "Studio PC", "role": "3D and games", "aliases": ["gaming"], "folders": ["C:\\dev"] }
  ],
  "model_nodes": [{ "address": "10.0.0.5:8090", "name": "studio", "route": "studio-coder" }],
  "profiles": [
    { "id": "work", "name": "Work", "icon": "briefcase", "color": "#60a5fa", "description": "Client sites", "sort_order": 0 }
  ],
  "profile_keywords": [["work", ["client", "invoice"]]]
}
```

| Field | Meaning |
| --- | --- |
| `env` | Environment variables for the daemon. One that is already set wins. |
| `computers` | Windows PCs. `id` is the name in `~/.ssh/config`. Their projects in `folders` are matched to yours. |
| `model_nodes` | Servers behind a LiteLLM router, so a conversation stays on the one that has it cached. |
| `model_names` | Readable names for the router's models. |
| `local_provider_aliases` | Provider ids in older or imported chats that now mean the router. |
| `local_nodes`, `profiles` | What Settings starts with. |
| `profile_keywords` | Words in a project's title or folder that put it in a profile, tried in order. |
| `hidden_ports`, `hidden_processes` | Services to leave out of the list of dev servers. |

**The screen of a Windows PC.** Agents can see it, click and type once NB Code Screen is on the PC. NB Code brings it along:

1. On the PC, turn on *OpenSSH Server* in Windows' optional features, and let this computer sign in with a key and an administrator's account.
2. List the PC under `computers` as above, and sign in to Windows on it.
3. In NB Code, open the Browser panel, choose the PC under *Computers*, and click *Set up*.

It opens no network port: every request comes through SSH. Agents get no input through while the PC is locked, while Windows asks for a password or a permission, and for 20 seconds after someone used its mouse or keyboard. Its program and its requests are in folders only administrators can write to. That can't protect an account that is taken over already: whoever can change its PowerShell profile also decides what its SSH sessions run. The setup downloads Python and Pillow from their makers, checks both against known checksums, and keeps them to itself. *Remove* in the same place takes everything off again. The code is in `crates/nb-providers/native/windows-screen`.

A misspelled field is an error: NB Code ignores the file and says so in its log.

Models you trained yourself can have a badge in the menus. Say in `~/.nb-code/settings.json` what their names start with: `"own_models": { "prefix": "acme-", "badge": "ACM", "title": "Acme's own model" }`.

NB Code asks each agent how much of its plan is left. If you have more accounts than that, for example behind a proxy of your own, a program of yours can say what is left of them. Without `usage_command` no such program runs.

```json
"usage_command": "~/bin/my-usage --json",
"usage_labels": { "spare": "Spare accounts", "my-cloud": "Cloud machines" }
```

`usage_command` is a program and its arguments, separated by spaces, with no shell in between. Only the program can start with `~/`. Refresh in the app adds `--refresh`, which means not to answer from anything kept. The program has 25 seconds to print one JSON object. If it fails, the last figures stay for a day and are marked as old. `usage_labels` names what is no provider in NB Code, by its id.

| Field | Meaning |
| --- | --- |
| `accounts` | A list of accounts: `hub` (the id of the provider or plan they belong to), `email`, `enabled`, `leftPercent`, `windows`, and if there is one `disabledReason`, `resetsAt` or `error`. An account that is not `enabled` is left out of what a hub has left in total. Only with `"disabledReason": "quota_exhausted"`, exactly so, it still counts: your program paused it because it is used up. It is then empty, unless its `windows` say that a longer limit has something left, and unknown once they are all past their `resetsAt`. |
| `pools` | Optional: what is known about each `hub` as a whole, by any key. `providerInstanceId` is its id. With `healthyAccounts`, `totalAccounts`, `bestLeftPercent`, `avgLeftPercent`, `status`, `error`. |
| `directProviders` | Plans with one account, by their id: `windows`, and optional `status` (such as `available`, `expired`, `unavailable`), `stale`, `error`. |
| Any other name | Rented computing time, if the object has `remainingHours` or `includedHours`. Also `activeHosts` and `periodEnd`. Several can be together under `hours`. |
| `observedAt` or `observedUtc` | When this was read, in UTC like `2026-12-25T11:59:00Z`. Each entry can have its own. |
| `hubError` | Why the accounts could not be read. Their figures are then shown as old. |

A window is one limit: `id`, `usedPercent` or `leftPercent`, `resetsAt`, `durationMinutes`, and `model` if it only holds for one model.

| Variable | Meaning |
| --- | --- |
| `NB_CODE_HOME` | Data folder instead of `~/.nb-code`. Can't be set in `fleet.json`. |
| `NB_BROWSER_BIN` | A browser based on Chromium to use instead of the installed one, or NB Browser (`blood-browser`): then Chrome does only what that can't, and the answer says why. Can't be set in `fleet.json`. |
| `NB_BROWSER_TRIES` | The SHA-256 of the one NB Browser program that is taken although NB Code's checks have not passed with it yet. For those checks. Can't be set in `fleet.json`. |
| `NB_CODE_BIND` | Address and port, normally `127.0.0.1:7337`. Only addresses of this computer itself are allowed |
| `NB_CODE_ALLOWED_LOGINS` | Other Tailscale accounts that may use this computer's NB Code |
| `NB_FLEET_HARNESS_URL`, `NB_FLEET_FALLBACK_URL` | Your model router, and where to go when it doesn't answer |
| `NB_FLEET_HARNESS_DIR` | Its source folder, for its workflows |
| `NB_SEARXNG_URL` | A SearXNG server for web search |
| `NB_RERANK_URL` | A reranking server for searching earlier conversations |
| `NB_OBSIDIAN_DIR` | A folder in an Obsidian vault for project notes |
| `NB_CLAUDE_HUB_URL`, `NB_CODEX_HUB_URL` | Your own proxies for Claude Code and Codex |
| `NB_LSP_SERVERS` | Language servers to use instead of the usual ones: a JSON list with `language`, `server`, `command`, `args` and `extensions`, see `known_servers` in `crates/nb-daemon/src/lsp.rs` |
| `NB_BOAT_SCRIPT` | A script that rents cloud machines, see [below](#threads-on-rented-machines) |
| `NB_AGENT_COMPUTERS` | Your other computers that agents may open threads on by themselves, and how many agents may work there at once: `studio=6 laptop=2`. The names are from `~/.ssh/config`. `nb_status` shows agents how busy each one is and which coding agents are installed there, and NB Code picks the one with the most room that has the agent. A program `nb-load` on such a computer can say that better than NB Code's own look, see `crates/nb-daemon/src/computers.py` |
| `NB_BOAT_SIZE` | The size of a machine it rents, normally `default` |

## Threads on rented machines

With `NB_BOAT_SCRIPT` set to a script of your own, a thread can work on a rented Linux machine instead of on your computer. The app calls these machines Boat: pick it above the message box. All threads of a project share one machine, and so far they work with Claude.

NB Code calls the script with `python3`. It prints JSON:

| Call | Does |
| --- | --- |
| `list` | `hosts`, each with `task` (its name), `parent` (the project's id) and `phase`, which is `active` for one that can be used |
| `create NAME --size default --hours 2 --project TITLE --parent ID` | Rents one, and says in `auto_stop_utc` when it stops |
| `connect NAME` | Makes it reachable, and gives its login shell `ANTHROPIC_BASE_URL` and a key or a stand-in for one |
| `ssh NAME [ssh options] COMMAND` | Runs a command there, with input and output |
| `extend NAME --hours 2` | Keeps it for longer. NB Code asks for this while an agent works |
| `stop NAME` | Gives it back |
| `limits` | What is left of the plan, for Settings |

The machine needs Claude Code, Git and Python 3. The script decides when a machine without work is stopped. NB Code opens a `tmux` session there while an agent works, so it can tell.

What goes there: the thread's files that Git doesn't ignore, its last 200 commits, the conversation, your `CLAUDE.md` with the files it names, and files you attach. Keys, `.env` files and other folders stay on your computer. They still do when an agent there changes a `.gitignore`: NB Code tells you, and doesn't send them.

What comes back: files and commits every 30 seconds while the agent works (less often for a big project), and everything once more after its reply. Changes you made meanwhile stay.

| When | NB Code |
| --- | --- |
| Both sides changed the same lines | Waits for the end of the reply, then puts both versions in the file and says so |
| Both sides committed | Keeps your branch, and puts the commits from there on `<branch>-boat` |
| You are merging or rebasing here | Leaves that alone, and puts the commits from there on `<branch>-boat` |
| A new file has the name of one that Git doesn't know here | Leaves yours as it is |
| The connection is lost | Goes on by itself once it is back |
| The machine is stopped | Uses what it saw last, says until when that was, and rents another one for the next message |

Files from there count as files from outside: setup commands need a new yes for that copy, and hooks don't run when you merge it.

It needs your computer to be on. It isn't for projects with Git LFS or other Git filters, and agents there don't have NB Code's own tools yet. Repositories inside the project travel as plain files, without their history.
