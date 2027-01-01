<p align="center">
  <a href="README.md">Overview</a> · <a href="docs/FEATURES.md">Features</a> · <a href="docs/UPDATES.md">Updates</a> · <strong>Changelog</strong> · <a href="docs/REFERENCE.md">Reference</a> · <a href="SECURITY.md">Security</a>
</p>

# NB Code changelog

## Unreleased

- NB Code starts far fewer Git and GitHub programs in the background, so they take less of the processor from your agents and your other work.
- Where an agent works in a chat that no window or phone has open, its count of changed lines can now be a minute behind instead of 15 seconds. Open chats, finished replies, commits and a window you come back to are as quick as before.
- A watched pull request of a chat whose agent is at work is looked up every two minutes. As soon as the agent stops, it is looked up as often as before.
- A chat on another computer no longer stops with “revision walk setup failed” after a restart or a lost connection in the middle of a copy. NB Code now sends the end of the history first, and repairs a copy that is already damaged by itself.
- On a Mac reached over SSH, an agent now ends when the connection is lost, as on Linux and Windows.

## 0.16.9 beta

December 29, 2026 · Desktop preview

- On a Windows computer reached over SSH, what an agent or a command started there is now ended when the connection is lost. While an agent works, what a stopped command leaves running is ended too if its shell is from the same Cygwin as NB Code’s helper, also a program started with `nohup`. Other shells, such as Git Bash, are only cleared when the connection is lost.
- On a Windows computer reached over SSH, a command that an API or local model runs, and the chat’s terminal, start in the chat’s folder instead of your home folder.
- Your own devices no longer stop at “This action needs an explicit approval”. Sign-ins, secrets, project keys and MCP work there as soon as [Tailscale confirms the device is yours](docs/REFERENCE.md#trusted-by-owner).
- Linux and Windows keep website sign-ins in the local secret store, so agents can use a saved password without a Mac.
- [Project Loops](docs/FEATURES.md#project-loops) keep the goal, task order, evidence and activity together across chats and restarts.
- The iPhone and iPad app finds a Mac or Linux computer in your home network, and connects by itself the first time. [How it works](docs/REFERENCE.md#found-at-home)
- Dispatch independent tasks in parallel. Apply checked edits from isolated copies before dependent tasks run. A separate reviewer checks the goal.
- Schedule recurring read-only checks with a launch limit. The included templates start paused and need access to evidence in your project.

## 0.16.8

December 29, 2026 · [Installers](https://github.com/rmb707/norfbay-code/releases/tag/v0.16.8) · [Compare with 0.16.7](https://github.com/rmb707/norfbay-code/compare/v0.16.7...v0.16.8)

- Agent actions wait while you sign in on another tab of the same browser profile.
- Password protection stays active when a page rewrites itself. Sandboxed pages without a site origin cannot request that site’s passkeys.
- If unsaved changes prevent a browser switch, the action explains why the page stayed open.

## 0.16.7

[Installers](https://github.com/rmb707/norfbay-code/releases/tag/v0.16.7) · [Update instructions](docs/UPDATES.md) · [Release checks and limitations](docs/UPDATES.md#verification-and-known-gaps)

December 29, 2026 · [Compare with 0.16.6](https://github.com/rmb707/norfbay-code/compare/9875f41...v0.16.7)

### Website sign-ins on Mac

- **Sign-ins → Connect login** lets you choose one account from Mac Keychain, password manager AutoFill where available, or an existing Google or Apple password CSV. Review the site and account before allowing agents to sign in without prompting each time. The approved copy stays on your Mac.
- A background login now dismisses the waiting prompt. Two tabs waiting on the same site in one profile share a single request. NB Code prefers the approved login when the same account has several matches.
- Switch a login back to **Ask each time** from the Sign-ins list. Sandboxed agents still need approval. [Read the security limits](SECURITY.md#passwords-in-the-built-in-browser).

### Browser and dictation

- Mac, Windows, and Linux installers now include NB Browser. Supervised browsing, private previews, recording, and screenshots use the bundled engine. A sign-in page can open in a separate NB Code window.
- The dictation bar shows microphone activity and offers a way to switch inputs when it hears silence. Mac capture handles unsupported audio settings, selects the active microphone channel, and avoids adding silence when converting 48 kHz audio to 16 kHz.

### Models and long sessions

- Connect Kimi, GLM, Mistral, and DeepSeek directly. Check usage and balances where the provider reports them.
- Find local llama.cpp, vLLM, and MLX servers and see which models fit in memory.
- Agents recheck rate limits after a reset. Long conversations retain fewer offscreen messages and cached media in memory.

## 0.16.6

December 28, 2026 · [Source](https://github.com/rmb707/norfbay-code/commit/9875f41)

- Bundled NB Browser on Apple silicon Macs.
- Kept passwords rejected by a site as untested, preserving the previous working login.

## Earlier versions

The [in-app history](releases/manifest.json) also lists intermediate builds. Only some have [public installers](https://github.com/rmb707/norfbay-code/releases).

<details>
<summary>Browse earlier builds and their main changes</summary>

| Version | Date | Main change |
| --- | --- | --- |
| 0.16.5 | 2026-12-28 | NB Browser on the Mac, and uploads that arrive |
| 0.16.4 | 2026-12-27 | Installs in one line, and safer on Windows and phones |
| 0.16.3 | 2026-12-27 | Safer commands, and answers that arrive once |
| 0.16.2 | 2026-12-27 | NB Code notices when something goes wrong |
| 0.16.1 | 2026-12-26 | More of what you know from Chrome |
| 0.16.0 | 2026-12-26 | Many more helpers at once, and pages you share with your agent |
| 0.15.8 | 2026-12-25 | Agents see how busy each of your computers is |
| 0.15.7 | 2026-12-25 | Agents spread their work over your computers |
| 0.15.6 | 2026-12-25 | Long chats make room by themselves |
| 0.15.5 | 2026-12-25 | Open to everyone |
| 0.15.0 | 2026-12-24 | Faster, and it plans first |
| 0.13.0 | 2026-12-24 | One chat leads the work |
| 0.12.0 | 2026-12-23 | Works on one bar, and nothing you write is lost |
| 0.11.0 | 2026-12-23 | Answers you can see, agents with a name |
| 0.10.0 | 2026-12-22 | Give it a goal, let it work |
| 0.9.0 | 2026-12-22 | Say it, steer it, watch it work |
| 0.8.0 | 2026-12-21 | NB Code for every agent on every machine |
| 0.7.2 | 2026-12-21 | Recovers when macOS restarts its display |
| 0.7.1 | 2026-12-21 | Keys without pasting them into a chat |
| 0.7.0 | 2026-12-21 | Browser profiles, screen control and one side panel |
| 0.6.0 | 2026-12-20 | Rewind, search everywhere and more terminals |
| 0.5.2 | 2026-12-20 | Drop files anywhere |
| 0.5.1 | 2026-12-20 | Choose how much an agent may do alone |
| 0.5.0 | 2026-12-20 | Work with Git in the app |
| 0.4.0 | 2026-12-20 | Find what needs you |
| 0.3.1 | 2026-12-20 | A centered message box |
| 0.3.0 | 2026-12-20 | Update without losing work |
| 0.2.1 | 2026-12-20 | Usage and safer updates |
| 0.2.0 | 2026-12-19 | Tools and models stay up to date |
| 0.1.0 | 2026-12-18 | The first version |

</details>
