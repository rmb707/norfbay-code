# Contributing

## Set up

You need what the [README](README.md#build-it-yourself) lists for building, with Chrome or Chromium, and also Node 24 or newer for the checks. All commands here start in the main folder.

```bash
(cd apps/web && bun install && bun run build)    # apps/web/dist, which nbd serves
cargo build -p nb-daemon                         # target/debug/nbd
```

Try your build in a sandbox, not with your own data. It has its own home folder, example projects and a scripted model, and it costs nothing. It takes your newest build, and `Ctrl+C` ends it:

```bash
(cd apps/web && node e2e/sandbox.mjs 7401)
```

To start with an empty home instead: `NB_CODE_HOME=/tmp/nb-try NB_CODE_BIND=127.0.0.1:7402 target/debug/nbd`.

## Check

These run for every pull request:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets
cargo test --workspace
cd apps/web
npx tsc --noEmit --noUnusedLocals
bun test --timeout 60000 src
npx vite build
npm run e2e                                      # needs the two builds above
```

On Linux, the tests of the sandbox need `bubblewrap`, and Ubuntu has to let it work: `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`.
Tests marked `#[cfg(unix)]` don't run on Windows: they are about file rights, links, pipes and signals, or start a shell script as a program. For a new test that needs such a program, use `crates/test-tools/stand_in.rs`, which works on both.

One area at a time: `cargo test -p nb-core settings`, and in `apps/web` `npm run e2e first-run`.

`scripts/audit-gate.sh` runs these on your own computer, with the most telling of the browser checks, and takes care not to fill its memory.

## Branches

- **`main`** is the production branch. Every release ships from `main`.
- **`beta`** is where new features and fixes land and get tested before merging into `main`. Open feature pull requests against `beta` (and urgent production fixes against `main`).

## Change something

- A bug fix comes with a test that fails without it.
- Changes to the database or to saved settings keep old data working, with a test.
- The database only grows: tables and columns are added, never renamed, changed or removed. After an update that failed, the version before opens the same file. The tests in `older_versions.rs` check that for every release.
- Nothing about one person's computer goes in the code: no addresses, folders or names. Settings, detection, or [`fleet.json`](ARCHITECTURE.md#your-own-servers-and-computers).
- A new dependency needs a reason in the commit message.
- Text in the interface is short and plain. Colors come from the theme variables in `index.css`. Everything works with the keyboard, at phone size, and in light and dark.
- One subject per commit. The message says why.

By sending a change you agree that NorfBay LLC may publish it under the [license of NB Code](LICENSE) and under other terms.

Report security problems as [SECURITY.md](SECURITY.md) says, not in a pull request.

## Publish a release

On a Mac with an Apple chip, with the version described in `releases/manifest.json`:

1. `scripts/release.sh <version> --prepare`, then commit, tag `v<version>` and push both.
2. Run `node scripts/build-installer.mjs` on Windows and Linux. Set `NB_BROWSER_PROGRAM` to the checked `blood-browser.exe` or `blood-browser` for that system. The Installers workflow takes an HTTPS URL for each file. Once the engine passes NB Code's checks, record its SHA-256 beside its system name in `PASSED` in `crates/nb-providers/src/browser_engine.rs`. The build then requires that exact file. Collect the installers from both `bundle/release` folders into one folder.
3. `NB_OTHER_FILES=<folder> scripts/release.sh <version> --publish`, with the certificate settings named at the top of that script. It builds, signs and uploads everything, with `SHA256SUMS`, `install.sh` and `install.ps1`. A beta is never the latest release, so the one-line installers don't offer it.

What it wrote in `dist-releases/v<version>/packages` goes out next:

- `homebrew-tap/` into the repository `rmb707/homebrew-tap`.
- `scoop-bucket/` into the repository `rmb707/scoop-bucket`.
- `winget/manifests/` as a pull request to `microsoft/winget-pkgs`, and `npm/` with `npm publish`, run in that folder. NB Code is in neither yet: add them to the README once it is.

`scripts/package-release.py <version> dist-releases/v<version> --check` fails when any of these disagrees with the files. `scripts/test-installers.sh` (Mac or Linux) and `scripts/test-installers.ps1` (Windows) run the installers against a local server.
