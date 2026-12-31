<p align="center">
  <a href="../README.md">Overview</a> · <strong>Features</strong> · <a href="../docs/UPDATES.md">Updates</a> · <a href="../CHANGELOG.md">Changelog</a> · <a href="../docs/REFERENCE.md">Reference</a> · <a href="../SECURITY.md">Security</a>
</p>

# What you can do in NB Code

A thread holds the conversation, tools, and changes for one task. Start with one agent. Give a second agent its own copy when you want another approach without disturbing the first.

[Models](#choose-a-model) · [Composer](#steer-a-thread) · [Compare](#compare-solutions) · [Helpers](#delegate-work) · [Review](#review-the-work) · [Browser](#use-the-browser) · [Sign-ins](#connect-a-login) · [Automations](#automate-recurring-work) · [Mobile](#work-from-a-phone-or-tablet)

**[Download the walkthrough](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-0.16.7-tour.mp4)** · 01:06 · MP4 · No audio

00:00 Review a diff · 00:09 Compare models · 00:16 Automations · 00:23 Updates · 00:31 Physical iPad

## Choose a model

| What you already have | Where to start | What to check |
| --- | --- | --- |
| Claude Code, Codex, Cursor, Copilot, Grok, or an ACP agent | **Settings → Providers** | Install or sign in to the relevant tool. Each exposes different models, commands, and permissions. |
| A provider account or API key | Add a provider, including Kimi, GLM, Mistral, DeepSeek, or an OpenAI-compatible endpoint | Choose the right plan and region. A subscription to a chat product may not include API access. |
| A local model | **Settings → Local models** | Discover Ollama, LM Studio, llama.cpp, vLLM, or MLX servers. Check the estimated memory requirement before downloading. A model that fits can still be slow. |
| Multiple accounts | Choose the provider and model below the composer | Check the selected account before sending. Usage and reset times depend on what the provider reports. |

**Speed** appears in the model picker when the selected provider offers a choice for that model. Models list their available speeds by name. Choose **Usual** to return to the standard rate. Faster responses can use more of your allowance or cost extra. A speed flagged as paid must be selected again when changing models or subscriptions. Effort controls how much reasoning the model uses and is independent of speed.

**Usage and plans** shows reported limits and estimates. Model prices can change, and a missing figure does not imply free usage. If a limit is reached, the thread can wait for a reset. Check **Settings → Behavior** for retry preferences.

## Steer a thread

- **Give context.** Type `@` for a file or thread, `#` for an issue or pull request, and `/` for available commands. Attach files and images or paste a long document.
- **Change direction.** Press Return while the agent works to steer it. On Mac, ⌘Return queues a message for later. Use `/btw` for a read-only side question, or start a new thread from an earlier message to explore a different approach.
- **Speak.** Click the microphone or use ⇧⌘D on Mac. Check the activity meter and switch microphones if the input is silent. English dictation uses a local Riku download. Other languages need an additional speech engine. Read-aloud support varies by platform.
- **Find your place.** Search with ⌘K or Ctrl+K. Pin, snooze, or settle threads and filter for work that needs you. Stop a task to end its active helpers and commands. Inspect changes separately, as stopping does not undo edits.
- **Reduce context.** `/compact` summarizes earlier work. `/clear` starts fresh. Check important decisions after a summary because details can be lost.

## Compare solutions

![Typing /compare opens the job, optional check, and model selectors in a real NB Code thread.](media/compare.gif)

*Recorded in 0.16.7 with sample models. The clip ends before dispatch. It shows setup, not a benchmark.*

Try `/compare` with “Keep the map usable when the network drops.” Choose up to four candidates and provide a check such as `npm test` if the project defines it. Each model works in its own Git worktree. Read each diff, check what ran, then merge the candidate you want and archive the others.

Worktrees isolate files. They can still compete for ports, databases, disk space, and provider quota. Use separate services or a container when those resources also need isolation.

## Delegate work

| Command | When to use it |
| --- | --- |
| `/plan` | Ask for steps first, then edit the plan and verification commands before implementation. |
| `/goal` | Define a finish condition. The agent checks progress between turns until it finishes, hits a limit, or gets blocked. |
| `/spawn` · `/swarm` | Hand off one bounded job or split independent work across helpers. Give each a way to check the result. |
| `/agents` | Inspect or customize the seven built-in roles. Scout finds evidence, Bugs diagnoses failures, Build implements, Design handles UI, Speed measures performance, Tester operates the app, and Review checks the diff. |
| `/remember` · `/refine` | Save a preference or review lessons from recent work. Inspect project rules and accepted memories in Insights. |
| `/skills` · `/mcp` | Manage reusable instructions and connect external tools. Check their permissions before sharing a project. |

A [master thread](masters.md) coordinates other threads and receives their results. A [helper](agents.md) works on one assignment and reports back to the calling chat. A passing command establishes only what it checked. Look at the evidence before merging.

For a different runtime, choose a dev container or an SSH computer above the composer. The remote account and container configuration determine what commands can access. The local sandbox does not travel with the thread. See the [platform matrix](REFERENCE.md#which-systems) and [host setup](../ARCHITECTURE.md#your-own-servers-and-computers).

### Project Loops

Each saved Loop is a project thread. Select its sidebar thread to chat. The header keeps the goal, progress and current action in view. Choose **Tasks** or a progress update to open the board. **Loops** beside New thread, the project menu and the command palette open the board directly. Sending a chat message does not start a paused plan or approve an edit.

**Running** counts a Loop once, even when several workers are active. **Waiting for provider** means the worker is queued and will retry automatically. **Needs you** brings up blocked work and decisions. Use **See blocker**, **Review request** or **Review changes** to jump to the task inline. Expand the agent to see its evidence. **Retry with guidance** switches the message box to that task. **Back to chat** or Escape returns to your original draft. **Send and retry** passes directions to the blocked task for one retry. The task keeps its existing permissions and the launch counts toward the same limit. Older boards acquire a thread on startup without launching another copy of the plan. Their earlier evidence stays in Tasks and Activity.

**Loop models.** Automatic routing uses frontier subscriptions. The dispatcher checks the provider and the model together, skips exhausted or disabled choices and never substitutes a local worker. If the eligible subscriptions are out of quota, the task waits and checks again in a minute without spending a launch. Other ready tasks can continue. If a board explicitly names a provider, the board keeps that choice.

To set a preferred order for automatic routing, save a private `~/.config/nb-code/loop-models.json` on the computer running the daemon. Each entry in `routes` names a provider, a model for scouts and builders, and a model for coordination and review. Replace these example IDs with enabled subscription and model IDs. Only listed pairs are tried. Optional project IDs in `use_standard_routing` keep the usual frontier ranking. The file is read at dispatch time and needs no credentials.

```json
{
  "routes": [
    { "provider": "team-plan", "work": "worker-model", "review": "review-model" }
  ],
  "use_standard_routing": []
}
```

1. State a checkable goal and list the tasks. Select the earlier tasks each one needs. **First hour** and **Channel health** are editable examples. Point them at evidence in the project. They do not connect a game or social account.
2. Leave the check command empty for a read-only assignment. A command makes the task a build in an isolated Git copy. Review the command before starting. Normal project permission checks still apply. **Repeat** allows read-only tasks only.
3. Choose a parallel limit and launch budget. **Save loop** leaves it paused. **Start loop** lets NB Code spend provider quota. Each new worker, replacement, and final review consumes a launch. This is not a spending limit on tokens or provider retries.
4. Expand a task to see its evidence or open the agent. Checked edits wait for **Apply changes**. A failed check leaves the task blocked and prevents dependents from running. Inspect it before retrying.
5. A separate reviewer checks the goal after all tasks finish. It can ask for one more read-only pass. A missing verdict or unresolved finding never counts as success. Recurring read-only monitoring continues on schedule when a complete review reports a routine finding. Decisions, approvals, failed tasks and exhausted limits still stop dispatch. Missed intervals do not cause catch-up runs.

**After a failed review.** On a paused plan or a blocked final review, choose **Investigate evidence** for a read-only worker or **Fix in a copy** for a builder. File repairs require a Git project with a commit. Each cycle allows one repair and one fresh review within the existing budget. A second failed review, a missing verdict or a request for owner action stops automatic dispatch. For an existing blocked review, confirming the repair starts it now.

A repair in a separate copy runs `git diff --check`, which catches whitespace problems. Inspect the actual tests and behavior before you apply changes. The next reviewer waits for your approval if files changed. Recurring plans keep their original read-only tasks. Only a separately approved repair can edit a copy. Turn off repairs to prevent future dispatches. This does not cancel a worker already assigned.

**Hand off a master.** Ask a lead to propose a read-only plan with `nb_thread_manage` and `propose_loops`. Review the named sources, goals, tasks, frequency and limit. Choose **Save paused**, **Start read-only loops**, or **Cancel**. Each project gets its own board with links to the original chats. You can include top-level planning chats from before Master mode. Existing tasks, alerts and schedules keep their current owners. A proposal cannot add shell commands or duplicate an unfinished handoff. Loops use frontier models only, including retries and final reviews. Automatic routing stops if no eligible subscription is available. Local helper preferences still apply outside Loops. A provider interruption cannot prove a task complete. When a corrected report replaces an old stop notice, a blocked read-only handoff can request a new review on startup within its remaining launch budget. Open **Loops** in the lead’s header to return to its board.

Stopping a conversation also pauses new dispatch. **Pause** lets active workers finish and holds new launches. **Stop** cancels active workers and ends the loop. It cannot undo changes you already applied. Use **Copy as draft** to revise a plan. Deleting the Loop archives the conversation. The Activity tab keeps the most recent 120 events and links to worker records. After a restart, interrupted work without a recorded result may require your review.

## Review the work

![Trail Maps with the conversation, pending approval and a nine-line Git diff open side by side.](media/changes.jpg)

*Still from the sample workspace. The test count in the conversation belongs to the example.*

Open **Changes** to keep, stage, undo, or comment on individual parts. Select code and use the command palette for inline edits. Open a file at a line in your editor or keep it docked next to the thread. View GitHub pull requests, GitLab merge requests, reviews, and CI checks before merging.

Answers can include tables, charts, Mermaid diagrams, images, video, 3D models, and interactive HTML. Zoom a large answer, inspect values, or comment on a preview. A rendered chart or preview reflects its inputs. Check the underlying data and test the running product.

## Use the browser

Ask an agent to open a page, switch to the **Browser** panel, and take over when you need to interact. You can annotate an element, compare screenshots, test mobile layouts, or record steps for a Playwright test. [Live sessions](live-sessions.md) also cover private previews and remote screens. Desktop control requires OS permission and is available only on supported hosts.

NB Browser is bundled with all three desktop packages. Some pages or profiles still fall back to Chrome. Existing tabs, scripts, and shared workers can affect other pages in the same profile. Keep sensitive accounts separate and read the [browser guard limits](../SECURITY.md#what-agents-send-in-your-name).

## Connect a login

Open **Sign-ins** in the browser panel. On a Mac, **Connect login** takes one account from Keychain after you confirm the site. On Linux and Windows, save the website, user name and password there, or from **Use a saved login** on a supported sign-in page. Mark **Without asking** if agents should sign in on that exact site without waiting for you.

- Mac Keychain lookup is limited to eligible HTTPS internet passwords. Password manager AutoFill depends on what the browser and OS offer.
- Choosing a Google or Apple CSV here filters it locally and connects just the selected account. **Import** is a separate bulk action. Keep password files private.
- NB Code keeps a protected copy locally. It does not continuously sync Google or Apple passwords. To restore prompts, click **Without asking** in the list. Sandboxed agents still need approval.
- Supported sites can use passkeys or authenticator codes. Expired sessions, passkeys, device checks, and MFA can still require your participation. See [password security](../SECURITY.md#passwords-in-the-built-in-browser).

## Automate recurring work

![Opening the Fix failed checks template and inspecting its trigger, worktree and model options.](media/automations.gif)

*The recording opens a template without creating a live automation.*

Open **Automations** and start with a template. Choose a schedule, issue or PR event, failing check, file change, webhook, or completion of another automation. Decide whether to reuse a thread or start a separate copy. Test with an example before enabling it. **NB Code must be running.**

Use [project actions](REFERENCE.md#projects-that-set-themselves-up-nbjson) for repeatable setup, run, test, and cleanup commands. Review scripts before approval, particularly when a PR comes from outside your team.

## Work from a phone or tablet

![Physical iPad recording of the offline demo opening a sample project and handling an approval.](media/ipad.gif)

*Physical iPad Pro, companion build 0.16.6. The offline demo uses sample projects and runs no real commands.*

On the computer, open **Settings → Phone and tablet**. Connect to its Tailscale address in the native app. [Owner trust and device approvals](REFERENCE.md#trusted-by-owner) explain automatic access, its limits and how to exclude a machine. A paired device can follow replies, answer questions, approve or decline actions, and send text, files, and photos. Revoke unused devices in Settings.

[Android on Google Play](https://play.google.com/store/apps/details?id=com.norfbay.nbcode) · [Browser setup and notifications](REFERENCE.md#use-it-from-your-other-devices) · [iOS app](../apps/ios/README.md)

At the 0.16.7 desktop release, the iOS companion was in App Review. **Try the Demo** needs no account or computer. Its Changes panel requires a live connection. Native notifications require the app to be open. For background notifications, use the supported browser setup.

## Connect a team or pipeline

- **Issues and messaging.** Link GitHub, GitLab, Linear, Jira, or Slack. Start from an issue, follow its PR, or route a bot message to the right project. [Integration setup](REFERENCE.md#gitlab-linear-jira-and-slack)
- **CI and editors.** `nb run` can read a prompt from stdin, stream structured output, and signal when it needs help. `nb doctor` checks the environment. Use the editor extension to send a selection. [Commands and exit codes](REFERENCE.md#from-scripts-ci-and-your-editor)
- **Administration.** Configure company sign-in through OpenID Connect and review the [audit log and exclusions](company.md). Manage notifications, keyboard shortcuts, appearance, model preferences, and health reports in Settings.
- **Recovery.** Use **Settings → Privacy** for backups. The memory guard can stop runaway child processes on supported systems. [Storage and removal](REFERENCE.md#where-your-data-is) · [How the harness works](../HARNESS.md)
