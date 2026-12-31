# Security

NB Code reads files, runs commands, opens terminals and controls a browser. A hole in it is a hole in the computer it runs on, so please report anything that looks wrong, even if you aren't sure.

## Report a problem

Use **Security → Report a vulnerability** on this repository's GitHub page. Please don't open a public issue.

Say which version you use (Settings → Updates), what an attacker could do, and the steps. Leave out real keys, tokens and private code.

## What counts

- Another website, computer, user or Tailscale account reaching NB Code's API, or an excluded device regaining automatic access. NB Code trusts verified same-owner Tailscale machines by default. Programs on them may use the same browser flow, including supervised chat decisions and terminal commands. See [device trust](docs/REFERENCE.md#trusted-by-owner).
- Text from a model, a web page, a repository or a file that runs code in the interface or the daemon without the approval it should need.
- Reading or writing files through NB Code by someone who may not use it.
- Keys or tokens in logs, error messages, conversations, exports or saved training data.
- An update that installs something other than the published release.

These are known limits, not holes:

- Programs running as you on the same computer that can read `~/.nb-code/access-key.json` can use NB Code (containers and sandboxed apps that can reach `127.0.0.1` cannot).
- An unsupervised agent can do anything you can, unless its project has the sandbox.
- In the sandbox, commands can read the sign-in of the coding agent that runs them, such as Claude Code or Codex, because both share one sandbox. When an agent has its sign-in only in the Mac's keychain, its commands can read and change other entries there too, also those of NB Code. The [README](README.md#security) lists what else the sandbox doesn't cover.
- In a copy of someone else's pull request, agents ask once before they run its code, also with full access. For agents that may not ask before each command, NB Code asks before their reply starts. Your own hooks, plugins and MCP servers for Claude Code and Codex don't start there, because they can run files of the copy (`npx prettier`). The services connected to your Claude or Codex account are off there too. That includes hooks that protect you. The hooks from NB Code's settings and the MCP servers of its built-in agent do start for such a copy, but always in an empty folder, also after your yes. Its agent asks before it uses one of these servers. Such a hook is told that this is the project's folder, and `NB_OUTSIDE_COPY` is `1`. They start in an empty folder for a chat that worked in a container or on another computer, too.
- That yes counts until new files come in. While a command still runs in the copy, agents ask again before they bring in more files, because that command would run them too. NB Code can't tell when these have ended: commands that go on in the background (`make &`, `tmux`) count until NB Code restarts, and one that a program leaves behind by itself doesn't count at all. Nor does this hold for what you run in a terminal yourself, for files that you bring in yourself, or for agents that may not ask before each command.
- In a container, the code of someone else's pull request only gets at that copy and not at your other files. But Claude Code, Codex and the like need their own sign-in in there, which that code can read and, unless you turned the container's network off, send away. So NB Code asks once before the first reply there, also for a model with an API key, because an agent that you used in that container before can have left its sign-in. That yes counts until the container stops or new files come in, which includes commits made in there. On your computer it stays someone else's: a yes counts only after the container has stopped.
- When a chat moves into a container, NB Code first ends what the chat has running on your computer, because the container can change files that those programs load again. It doesn't find a program that left its agent, works in another folder and doesn't name the chat's folder. An app that you opened from the chat keeps the chat where it is. But one that opens in the fraction of a second between NB Code's last look and the end of the rest can close with it, and so can one that a script opens right before it is ended by force. On Linux, a program that has loaded what windows are drawn with counts as an app even when it has no window, so you have to end it yourself first.
- Codex works in such a copy with a folder of settings of its own. If it keeps its sign-in in the system's keyring, it can't find that there, and NB Code says so instead of starting it.
- A chat with full access in another project that goes into that copy by itself (`cd ../copy && make`) isn't asked about. Neither is a pull request that an agent fetches into the project's own folder itself (`gh pr checkout`): that folder isn't marked as someone else's.
- In such a copy, agents also ask before they use anything outside of it through NB Code, such as other chats, automations or pull requests. That stops an agent that was talked into something, not a program made to get around it: programs there still run as you. One that detaches itself and hides where it came from can use NB Code like your own programs, also through the address Tailscale gives it, and one that writes to `~/.nb-code` can change what NB Code has saved there, such as what you allowed.
- A browser or device you allow can do what you can do at the computer: it can open a terminal there. Removing it shuts it out, but doesn't undo what was run from it.
- NB Code believes what `tailscale serve` says about who is asking when it arrives on the private path NB Code gave `tailscale serve`. Don't expose that path through another proxy or forwarded port.
- An update has to match the checksum published with the release. If the app you have is signed by a registered Apple developer, the new one has to be signed by the same one. Otherwise, whoever can publish a release of NB Code can replace your app.
- Agents such as Claude Code and Codex have their own security. Report problems in them to their makers.

### Websites and the built-in browser

Desktop installers bundle NB Browser. Some pages or existing profiles may still open in Chrome or Chromium. Some sites don't allow automation. You are responsible for following the rules of the sites you let your agents use.

Some sites give you a new sign-in each time a page asks them for something, and take the one before for stolen. When NB Code closes at the very moment such a page is asking, that new sign-in can be lost, and you have to sign in there again. NB Code saves all that came before.

### Passwords in the built-in browser

On Mac, **Connect login** saves one account after you approve the website and user name. Only eligible HTTPS internet passwords are available through the Mac Keychain picker. AutoFill depends on your password manager and browser. If you select a CSV here, NB Code filters it locally and sends only the selected login to your local daemon. The separate **Import** command imports the full list. A CSV can contain unencrypted passwords, so keep it private and delete it when finished.

**Reconnect on this device** lists records the server knows it cannot unlock, including Mac-sealed records on Linux. NB Code keeps them out of sign-in suggestions and automatic approval. On a server without supported protected storage, **Open site** lets you sign in directly. This does not transfer the password or enable unattended sign-in. The general secrets file is not a substitute for protected website storage.

A computer without a Secure Enclave, such as a Linux server, can leave the keys to a Mac of yours. `scripts/keep-sign-ins-on-mac.sh NAME` sets up the Mac that `ssh NAME` reaches, and `NB_SIGN_IN_MAC` names it to NB Code. Then the server keeps only sealed records, and the Mac opens one at a time for the exact site it was saved for. Whatever needs your yes asks on the Mac's screen, where no agent can answer. The Mac has to be on with you logged in, but its screen can be locked for sign-ins that work without asking. The Mac keeps the keys and its own list of what you allowed, names what it opens from the sealed record, and forgets an approval when you take it back. It can't tell NB Code from another program of the same user on the server: an agent that may run any command there could open what you allowed without asking, but nothing that still asks. That holds only if the server's SSH key can do nothing else in that account of the Mac: the script says how to limit it. A password is readable on the server at the moment it is saved or typed there, and an agent that can change NB Code's settings there could have later ones sealed for itself.

**Review access** shows the eligible saved website passwords before you grant access. Approval covers only the listed accounts. New or replaced accounts need separate approval. You confirm the list once, or on a Mac that keeps its own keys once for each twelve, and either all of it is allowed or nothing. Revoke a grant by switching its row back to **Ask each time**. If you delete a sign-in after you took `NB_SIGN_IN_MAC` out of the settings, the Mac still has its approval until you run the script with `--remove`. Different hosts, including a name with or without `www.`, and different ports do not inherit approval.

While a passkey is pending, **Cancel passkey** declines that request. The site decides which other sign-in methods it offers.

NB Code types a saved password into the page for the agent, and takes it out again before the agent can look. This is what it can't prevent:

- An agent that may run any command without asking could read along while the password is typed. Use a supervised chat for the accounts that matter most.
- A sign-in you marked "Without asking" opens without your fingerprint, on that site only. Agents still don't get to see the password, but one that may run any command could open it, like any program you start on this Mac. Leave it off for the accounts that matter most.
- When you type a password yourself and an agent ran a script on that page, NB Code first loads the page again without the script. It asks you before that when something is filled in. What the script saved in the site's storage stays, and can run again if the site loads its pages from there.
- NB Code knows a password field because it hides what you type, or by its name, label, hint or the words around it. It doesn't see a login that a script draws in another way, as a picture for example.
- In a Chrome window, a script that wrote the whole page anew can still hear a few keys if something is filled in and you type a password before you load the page again.

If you don't trust what an agent did on a page, load it again yourself before you type a password.

### What agents send in your name

On a site where you are signed in, NB Code checks what a supervised agent's click, key or script tries to send. A yes applies only to what that question showed. An answer to an old question can't approve a new request. After a no, the script's page stays blocked until it reloads, and NB Code also ends the site's service worker before the page works again. This can take some seconds. If it can't, the page stays closed and says so; try again or close the page.

#### Two ways a request can still go out without a question

- A script can signal another open page of the same site in the same browser profile. If that page's own code responds by sending an order, it can do so even after a no on the first page. This happened in all four trials on a site built to test it, and was there before (also measured on 0.15.8 across broadcast, storage and shared worker, before and after a no). If another page of the same site is open and shares a worker with the script's page, an order the script gave that shared worker earlier can still go out after a no, once the page is loaded again or taken over (measured on this release's code). Close other tabs of that site before the agent starts.
- A script that sent nothing and never prompted you can send when you take over the page. Save anything you typed and reload the page before you use it. Reloading clears the script in the page. If the script gave the site's service worker something to send, that can still go out after the reload. Closing the agent's session instead ends the service worker too.

A window on a site where the agent ran a script can reload too. NB Code asks before reloading if a form has entries or the page is too busy to check. If you agree, a page that doesn't respond can close without notice. A click while the page is busy doesn't carry over. Click again when it finishes loading. A page opened just after a no can rarely miss a request of its own. Reload it to retry.

After agent sessions close, the next page of a site that uses a service worker can rarely hang, mostly when several sessions close at the same moment. Restart NB Code to clear it; loading the page again doesn't help.

While the agent has control, the guard can wait indefinitely for a page it left behind, until the page responds, closes or you take over. The check for a disconnected page has no separate test.

#### Other requests the guard can miss

- Something sent over a connection (WebSocket) to another site where you are signed in, from a page where you aren't, and over one that is open in a frame inside another site's frame.
- What a shared worker of another site's frame sends.
- A sign-in at another site whose cookie has a name that doesn't sound like one.
- What a website sends by itself as it opens, to its own server or to another one.

## Versions

Fixes go into the newest release only.
