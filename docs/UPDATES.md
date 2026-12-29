<p align="center">
  <a href="../README.md">Overview</a> · <a href="../docs/FEATURES.md">Features</a> · <strong>Updates</strong> · <a href="../CHANGELOG.md">Changelog</a> · <a href="../docs/REFERENCE.md">Reference</a> · <a href="../SECURITY.md">Security</a>
</p>

# Updates

**[Latest stable release](https://github.com/rmb707/norfbay-code/releases/latest)** · [All downloads](https://github.com/rmb707/norfbay-code/releases) · [Changes by version](../CHANGELOG.md) · [Verification](#verification-and-known-gaps)

## Check your installation

![NB Code opens Settings, selects Updates, checks the installed build and opens What's new.](media/update.gif)

*Recorded in the 0.16.7 Mac release with a sample workspace. [Still image](media/updates.jpg)*

1. Open **Settings → Updates**. The first row shows your NB Code version. Select **Check now**. If it says **Latest version unknown**, the check did not establish whether an update exists.
2. Select **What's new** for release notes. Choose another version to see earlier changes. If a newer build is available, **Read all** opens its details.
3. Save independent work before restarting. NB Code checkpoints running chats for supported in-app updates. An external command may still be interrupted. Check the version and resumed tasks after launch.

### Which update do I need?

| What you installed | How to update |
| --- | --- |
| Mac desktop app on Apple silicon | Choose **Update and restart** when offered. If you see **Open the download page**, use the signed disk image. |
| Windows installer | Quit NB Code and run the new x64 setup program or repeat the [PowerShell installer](../README.md#install). |
| Linux AppImage | Quit NB Code and replace the AppImage or repeat the [Linux installer](../README.md#install). |
| Linux Debian package | Install the new `.deb` with your package manager. Avoid installing a second copy as an AppImage. |
| Homebrew or Scoop | Check the package version first. Run `brew upgrade --cask nb-code` or `scoop update nb-code`. These catalogs may lag GitHub. |
| Source checkout | Commit or stash local changes, pull with `git pull --ff-only`, then [rebuild](../README.md#build-it-yourself). A source update can take several minutes. |
| Phone or tablet | Update the native app through its store. The live workspace comes from your computer, so check its desktop version too. |

The **Command-line tools** section updates installed agent CLIs separately. **New models** changes your model picker. Neither replaces the desktop app.

### Stable, beta, and automatic checks

Choose **Stable** for published releases or **Beta** to include prereleases. The beta source branch can contain changes that have no downloadable build. The selector does not check out a Git branch. Switching back to Stable does not immediately downgrade an installed prerelease.

Under **Automatic updates**, set the check interval to 1, 6, 12, or 24 hours. You can also control whether new models appear automatically and whether release notes open after an update. Checking for a new version does not install it. Leave the custom feed unset unless you manage a trusted update source.

## Release files

For **[0.16.7](https://github.com/rmb707/norfbay-code/releases/tag/v0.16.7)**, choose one installer. The other files support verification and updates.

| File | Purpose |
| --- | --- |
| [NB-Code-macos-arm64.dmg](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-macos-arm64.dmg) | Apple silicon Mac. Open the disk image and drag NB Code to Applications. |
| [NB-Code-windows-x64-setup.exe](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-windows-x64-setup.exe) | Windows 10/11 x64. Unsigned, so SmartScreen may warn. |
| [NB-Code-linux-x64.deb](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-linux-x64.deb) | Debian package for supported x86_64 systems. |
| [NB-Code-linux-x64.AppImage](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-linux-x64.AppImage) | Portable Linux build. Mark it executable before launch. |
| [install.sh](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/install.sh) · [install.ps1](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/install.ps1) | Mac/Linux shell and Windows PowerShell installers with pinned checksums. |
| [SHA256SUMS](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/SHA256SUMS) | SHA-256 values for the four installers and Mac update archive. |
| [Mac update archive](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-macos-arm64.tar.gz) · [archive hash](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-macos-arm64.tar.gz.sha256) | Application bundle and checksum used by the Mac updater. |
| [feed.json](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/feed.json) | Machine-readable version, channel, release highlights, and download metadata. |

The [video tour](https://github.com/rmb707/norfbay-code/releases/download/v0.16.7/NB-Code-0.16.7-tour.mp4) is optional. It is separate from the ten release and update files.

GitHub also creates source archives. They contain the repository at the tag and need a build toolchain.

## Verify a download

Download **SHA256SUMS** and your installer from the **same version**. Run the appropriate command in the downloads folder. A checksum detects a changed download. It does not establish the publisher's identity by itself.

**macOS**

```sh
grep '  NB-Code-macos-arm64.dmg$' SHA256SUMS | shasum -a 256 -c -
```

**Linux** · Use the name of the file you downloaded.

```sh
grep '  NB-Code-linux-x64.deb$' SHA256SUMS | sha256sum -c -
# For AppImage instead
grep '  NB-Code-linux-x64.AppImage$' SHA256SUMS | sha256sum -c -
```

**Windows PowerShell**

```powershell
$file = 'NB-Code-windows-x64-setup.exe'
$line = @(Get-Content .\SHA256SUMS | Where-Object { $_.EndsWith("  $file") })
if ($line.Count -ne 1 -or (Get-FileHash -Algorithm SHA256 $file).Hash -ne ($line[0] -split '  ')[0]) {
    throw 'Checksum missing or incorrect'
}
'Checksum verified'
```

Stop if verification fails. Download the file and checksums again from the release page. If the error persists, keep the previous installation and [report it](https://github.com/rmb707/norfbay-code/issues).

## Verification and known gaps

| 0.16.7 check | Result |
| --- | --- |
| Mac | Apple notarized the app and disk image. The release workspace tests and installer checks passed locally. |
| Linux | Both packages contained the checked browser. The Ubuntu 24.04 smoke test loaded a local page and rejected an unauthenticated workspace request. |
| Windows | The [Windows packaging run](https://github.com/rmb707/norfbay-code/actions/runs/52563566285) tested installation, browser identity, update, and removal. The installer is unsigned. |
| Authentication | Tests used disposable accounts. Real Keychain visibility, password manager behavior, and MFA depend on the site and device. |
| General CI | [PR #1's full run](https://github.com/rmb707/norfbay-code/actions/runs/52551331560) failed Linux and browser checks. The Mac job was cancelled after failures. Some checks expected Chrome, and others reported sandbox, process, sign-in, or timing failures. The release-specific checks do not resolve those failures. |

If an update fails, open **Settings → Health** and **Settings → Updates**. Record the installed version, operating system, installer type, and exact error. Keep credentials, device keys, and private logs out of public issues. For security reports use [the private reporting route](../SECURITY.md#report-a-problem).
