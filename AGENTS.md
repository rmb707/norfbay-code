# Rules for agents working on NB Code

NB Code is often developed from inside NB Code. The copy you are running in is somebody's working tool, with live conversations in every project.

## Never touch the running copy

Don't edit, build, restart or stop:

- the daemon on port `7337`
- its data in `~/.nb-code`
- `/Applications/NB Code.app`
- the checkout the running copy was built from (`$NB_LIVE_DIR`, if it is set)

Stopping it ends every running conversation. To stop a daemon you started, use its process id, never its name: other sandboxes run the same program.

## Where to work

Work in a separate git worktree. If `$NB_STAGING_DIR` is set, that is the one to use; don't make another for each task.

Try a build in a sandbox. It has its own home folder, example projects and a scripted model:

```bash
cd apps/web && node e2e/sandbox.mjs 7401
```

[CONTRIBUTING.md](CONTRIBUTING.md) has the build commands and the checks to run before you say you are finished.

If NB Code started you, your shell has the owner's own settings (`NB_…`), and tests would talk to real servers. The gate and the sandbox clear them. For `cargo test`, do it yourself first: `for name in $(compgen -e NB_); do unset "$name"; done` in bash.

## Putting a build into use

Only when the owner asks, and only with the scripts:

1. Commit. Both scripts install what is committed in the worktree they are in, and `safe-swap.sh` refuses to run with other changes. Push only if the owner asked for that.
2. `scripts/staging-test.sh [--desktop] [--serve]` builds, runs the tests and tries the result on port `7338`. It refuses to run on the live checkout, port or data. `--serve` leaves it running so you can look at it.
3. `scripts/safe-swap.sh --check` shows what is running now.
4. `scripts/safe-swap.sh --wait-idle --detach [--desktop]` waits until nothing is running, replaces the interface and the daemon together, checks the new one, and goes back to the previous one if a check fails.

The result is in `~/.nb-code/last-swap-result.json` and at `GET /api/updates/swap-status`.

## Style

- Simple, direct code like the code around it. No unused options, and no wrappers with one caller.
- Comments say why, not what.
- Nothing about one person's computer: no addresses, folders or names. `.github/check-private-values.sh` looks for them.
- Text in the interface is short and plain, without internal names.
