#!/usr/bin/env python3
"""Writes the version and checksums of a release into everything that installs NB Code.

  scripts/package-release.py VERSION FOLDER            writes SHA256SUMS, install.sh, install.ps1 and packages/
  scripts/package-release.py VERSION FOLDER --check    fails when any of them disagree with the files
  scripts/package-release.py VERSION FOLDER --others   only checks the files for Windows and Linux

FOLDER holds the files of the release. What goes onto the GitHub release stays at its top; packages/ holds what
goes to the Homebrew tap, the Scoop bucket, winget and npm. Nothing is uploaded.
"""

import argparse
import hashlib
import io
import json
import plistlib
import re
import shutil
import sys
import tarfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAC_DMG = "NB-Code-macos-arm64.dmg"
MAC_APP = "NB-Code-macos-arm64.tar.gz"
WINDOWS = "NB-Code-windows-x64-setup.exe"
APPIMAGE = "NB-Code-linux-x64.AppImage"
DEB = "NB-Code-linux-x64.deb"
OTHERS = (WINDOWS, APPIMAGE, DEB)


def mac_version(path):
    with tarfile.open(path) as archive:
        return plistlib.loads(archive.extractfile("NB Code.app/Contents/Info.plist").read())["CFBundleShortVersionString"]


def deb_version(path):
    """A .deb is an `ar` archive: an 8 byte mark, then files with 60 byte headers, padded to even sizes."""
    data = path.read_bytes()
    at = 8
    while at + 60 <= len(data):
        name, size = data[at : at + 16].decode().strip(), int(data[at + 48 : at + 58])
        if name.startswith("control.tar"):
            with tarfile.open(fileobj=io.BytesIO(data[at + 60 : at + 60 + size])) as archive:
                control = next(m for m in archive if m.name.removeprefix("./") == "control")
                return re.search(r"^Version: (.+)$", archive.extractfile(control).read().decode("utf-8"), re.M)[1]
        at += 60 + size + size % 2
    raise ValueError("no control file")


def windows_version(path):
    """The ProductVersion in the version resource: UTF-16 names and values, with zeros between them."""
    data = path.read_bytes()
    name = "ProductVersion\0".encode("utf-16-le")
    at = data.index(name) + len(name)
    while data[at : at + 2] == b"\0\0":
        at += 2
    end = at
    while data[end : end + 2] not in (b"\0\0", b""):
        end += 2
    return data[at:end].decode("utf-16-le")


def check_files(folder, names, version):
    missing = [name for name in names if not (folder / name).is_file()]
    if missing:
        sys.exit(f"ERROR: {folder} lacks {', '.join(missing)}.")
    # A file of another release in the folder would get this release's name and checksum.
    readers = {MAC_APP: mac_version, WINDOWS: windows_version, DEB: deb_version}
    for name in names:
        if name not in readers:
            continue
        try:
            found = readers[name](folder / name)
        except Exception as error:
            sys.exit(f"ERROR: {name} does not say which version it is ({error!r}).")
        if found != version:
            sys.exit(f"ERROR: {name} is NB Code {found}, not {version}.")


def sha256(path):
    with open(path, "rb") as file:
        return hashlib.sha256(file.read()).hexdigest()  # file_digest needs a newer Python than a Mac has


def render(folder, version, releases):
    """What the files of the release make of the templates: {path in the folder: content}."""
    check_files(folder, (MAC_DMG, MAC_APP, *OTHERS), version)
    sums = {name: sha256(folder / name) for name in sorted((MAC_DMG, MAC_APP, *OTHERS))}
    manifest = json.loads((ROOT / "releases/manifest.json").read_text(encoding="utf-8"))
    entry = next((r for r in manifest["releases"] if r["version"] == version), None)
    if entry is None:
        sys.exit(f"ERROR: releases/manifest.json does not describe version {version}.")
    feed = folder / "feed.json"
    if feed.is_file():
        said = next((r.get("sha256") for r in json.loads(feed.read_text(encoding="utf-8"))["releases"] if r["version"] == version), None)
        if said != sums[MAC_APP]:
            sys.exit(f"ERROR: feed.json does not have the checksum of {MAC_APP}.")

    # The installers check the unpacked engine against the first (current) entry for each OS, matching build-installer.mjs.
    engine = (ROOT / "crates/nb-providers/src/browser_engine.rs").read_text(encoding="utf-8")
    browsers: dict[str, str] = {}
    for os_name, digest in re.findall(r'^ +\("(linux|windows)", "([a-f0-9]{64})"\),', engine, re.M):
        browsers.setdefault(os_name, digest)
    values = {
        "SHA256_BROWSER_LINUX": browsers.get("linux", ""),
        "SHA256_BROWSER_WINDOWS": browsers.get("windows", ""),
        "VERSION": version,
        "RELEASES": releases,
        "RELEASE_DATE": entry["released_at"],
        "SHA256_MACOS_DMG": sums[MAC_DMG],
        "SHA256_MACOS_TARGZ": sums[MAC_APP],
        "SHA256_LINUX_APPIMAGE": sums[APPIMAGE],
        "SHA256_WINDOWS": sums[WINDOWS],
        "SHA256_WINDOWS_UPPER": sums[WINDOWS].upper(),
    }

    def fill(template):
        text = re.sub(r"@([A-Z][A-Z0-9_]+)@", lambda m: values[m[1]], (ROOT / template).read_text(encoding="utf-8"))
        return text.encode()

    out = {
        "SHA256SUMS": "".join(f"{digest}  {name}\n" for name, digest in sums.items()).encode(),
        # Installed apps ask for this one by name when they update.
        f"{MAC_APP}.sha256": f"{sums[MAC_APP]}\n".encode(),
        "install.sh": fill("scripts/install.sh"),
        "install.ps1": fill("scripts/install.ps1"),
        "packages/homebrew-tap/Casks/nb-code.rb": fill("packaging/homebrew/Casks/nb-code.rb"),
        "packages/scoop-bucket/bucket/nb-code.json": fill("packaging/scoop/nb-code.json"),
    }
    for template in sorted((ROOT / "packaging/winget").glob("*.yaml")):
        out[f"packages/winget/manifests/n/NorfBay/NBCode/{version}/{template.name}"] = fill(f"packaging/winget/{template.name}")
    for name in ("package.json", "cli.js", "README.md"):
        out[f"packages/npm/{name}"] = fill(f"packaging/npm/{name}")
    out["packages/npm/install.sh"] = out["install.sh"]
    out["packages/npm/install.ps1"] = out["install.ps1"]
    out["packages/npm/LICENSE"] = (ROOT / "LICENSE").read_bytes()
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("version")
    parser.add_argument("folder", type=Path)
    parser.add_argument("--check", action="store_true", help="compare, write nothing")
    parser.add_argument("--others", action="store_true", help="only check the files for Windows and Linux")
    parser.add_argument("--releases", help="address above the v<version> folders (default: the GitHub releases)")
    args = parser.parse_args()
    version, folder = args.version.removeprefix("v"), args.folder
    if not re.fullmatch(r"\d+\.\d+\.\d+(-(alpha|beta|rc)\.\d+)?", version):
        sys.exit(f"ERROR: '{version}' is not a version.")
    if args.others:
        check_files(folder, OTHERS, version)
        return
    repo = json.loads((ROOT / "releases/manifest.json").read_text(encoding="utf-8"))["repo"]
    releases = (args.releases or f"https://github.com/{repo}/releases/download").rstrip("/")
    # Plain http is only for trying the installers on this computer.
    if not re.match(r"https://|http://(127\.0\.0\.1|localhost)[:/]", releases):
        sys.exit(f"ERROR: {releases} has to start with https://.")

    out = render(folder, version, releases)
    if args.check:
        wrong = [name for name, content in out.items() if not (folder / name).is_file() or (folder / name).read_bytes() != content]
        # Such as the manifests of an earlier version, which would be handed on with these.
        wrong += sorted(
            path.relative_to(folder).as_posix()
            for path in (folder / "packages").rglob("*")
            if path.is_file() and path.relative_to(folder).as_posix() not in out
        )
        if wrong:
            sys.exit(f"ERROR: These do not agree with the files of {version}:\n  " + "\n  ".join(wrong))
        print(f"Everything in {folder} agrees with version {version}.")
        return
    shutil.rmtree(folder / "packages", ignore_errors=True)
    for name, content in out.items():
        path = folder / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
    for name in ("install.sh", "packages/npm/install.sh", "packages/npm/cli.js"):
        (folder / name).chmod(0o755)
    print(f"Wrote the installers and packages of {version} into {folder}.")


if __name__ == "__main__":
    main()
