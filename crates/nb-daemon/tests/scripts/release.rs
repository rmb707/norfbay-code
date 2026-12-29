//! scripts/release.sh with the real version files and manifest, and stand-ins for every program that needs
//! a Mac, a certificate or an account. Each of them writes what it was asked to a log.

use crate::{NBD, git, without_settings, write, write_program};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const IDENTITY: &str = "Developer ID Application: Example (TEAM123456)";

/// Programs that only write down that they were called.
const LOGGED: [&str; 3] = ["codesign", "spctl", "gh"];
const STAND_INS: [(&str, &str); 7] = [
    ("uname", "echo \"$TEST_SYSTEM\""),
    ("security", "echo \"  1) ABC \\\"Developer ID Application: Example (TEAM123456)\\\"\""),
    (
        "xcrun",
        "[ \"$1\" != swiftc ] || { echo screen > \"${@: -1}\"; exit; }
        log xcrun \"$@\"; [ \"$2\" != submit ] || echo \"{\\\"status\\\": \\\"$TEST_NOTARY\\\", \\\"id\\\": \\\"17\\\"}\"",
    ),
    ("ditto", "if [ \"$1\" = -c ]; then echo zip > \"$5\"; else mkdir -p \"$(dirname \"$2\")\" && cp -R \"$1\" \"$2\"; fi"),
    ("hdiutil", "log hdiutil \"$1\"; echo disk > \"${@: -1}\""),
    (
        "bun",
        "case \"$*\" in
          'run build') mkdir dist; echo page > dist/index.html; [ ! -e .env ] || cp .env dist/ ;;
          'run tauri build'*) app=\"$CARGO_TARGET_DIR/release/bundle/macos/NB Code.app/Contents\"
            mkdir -p \"$app/MacOS\" \"$app/Resources\"; echo desktop > \"$app/MacOS/nb-code-desktop\"
            version=$(python3 -c 'import json; print(json.load(open(\"src-tauri/tauri.conf.json\"))[\"version\"])')
            echo \"<plist version='1.0'><dict><key>CFBundleShortVersionString</key><string>$version</string></dict></plist>\" > \"$app/Info.plist\" ;;
        esac",
    ),
    (
        "cargo",
        "log cargo \"$1\" \"$NB_BROWSER_SIGNED\"
        [ -z \"$NB_RECORD_DATABASE\" ] || { mkdir -p crates/nb-core/src/testdata; echo \"$TEST_DATABASE;\" > crates/nb-core/src/testdata/99.0.0.sql; }
        [ \"$1\" != build ] || { mkdir -p \"$CARGO_TARGET_DIR/release\"; cp \"$TEST_NBD\" \"$CARGO_TARGET_DIR/release/nbd\"; }",
    ),
];

/// A signature is in the file itself. `TEST_SIGNS_AGAIN` is for an app whose signing also signs what is inside.
const SIGNS: &str = "case \"${@: -1}\" in
    */blood-browser) echo signed >> \"${@: -1}\" ;;
    *'/NB Code.app') [ -z \"$TEST_SIGNS_AGAIN\" ] || echo signed >> \"${@: -1}/Contents/MacOS/blood-browser\" ;;
esac; ";

struct Repo {
    root: PathBuf,
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Repo {
    fn new() -> Self {
        let root = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb release"));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let repo = root.join("repo");
        for file in [
            "Cargo.toml",
            "Cargo.lock",
            "apps/web/package.json",
            "apps/web/src-tauri/Cargo.toml",
            "apps/web/src-tauri/Cargo.lock",
            "apps/web/src-tauri/tauri.conf.json",
            "releases/manifest.json",
            "crates/nb-providers/src/browser_engine.rs",
            "LICENSE",
            "scripts/install.sh",
            "scripts/install.ps1",
            "scripts/package-release.py",
            "packaging/homebrew/Casks/nb-code.rb",
            "packaging/scoop/nb-code.json",
            "packaging/winget/NorfBay.NBCode.yaml",
            "packaging/winget/NorfBay.NBCode.installer.yaml",
            "packaging/winget/NorfBay.NBCode.locale.en-US.yaml",
            "packaging/npm/package.json",
            "packaging/npm/cli.js",
            "packaging/npm/README.md",
        ] {
            write(&repo.join(file), &std::fs::read_to_string(source.join(file)).unwrap());
        }
        write_program(&repo.join("scripts/release.sh"), include_str!("../../../../scripts/release.sh"));
        write_program(&repo.join("scripts/build-screen-helper.sh"), include_str!("../../../../scripts/build-screen-helper.sh"));
        write_program(&repo.join("scripts/third-party-licenses.py"), "#!/bin/sh\necho MIT > \"$1\"\n");
        write(&repo.join(".gitignore"), "/target/\n/dist-releases/\n.env\n");
        write(&repo.join("apps/web/.env"), "VITE_PRIVATE=1");
        git(&root, &["init", "-q", "-b", "main", "repo"]);
        git(&root, &["init", "-q", "--bare", "origin"]);
        git(&repo, &["remote", "add", "origin", root.join("origin").to_str().unwrap()]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "Start"]);

        write_program(&root.join("nbd"), NBD);
        let logged = LOGGED.map(|name| (name, format!("log {name} \"$@\"; {SIGNS}[ \"$2\" != view ]")));
        for (name, text) in STAND_INS.map(|(name, text)| (name, text.to_string())).into_iter().chain(logged) {
            let log = "log() { echo \"$*\" >> \"$TEST_LOG\"; }";
            write_program(&root.join("bin").join(name), &format!("#!/bin/bash\n{log}\n{text}\n"));
        }
        Self { root }
    }

    /// Exercise stable installers and signing even when the checkout is a beta.
    fn stable() -> Self {
        let repo = Self::new();
        let path = repo.path().join("releases/manifest.json");
        let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let current = manifest["releases"].as_array_mut().unwrap().iter_mut().find(|r| r["version"] == VERSION).unwrap();
        if current["channel"] == "beta" {
            current["channel"] = "stable".into();
            manifest["latest"]["stable"] = VERSION.into();
            std::fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
            git(&repo.path(), &["commit", "-qam", "Prepare stable release"]);
        }
        repo
    }

    fn path(&self) -> PathBuf {
        self.root.join("repo")
    }

    /// A folder with stand-ins for the Windows and Linux installers, which say which version they are.
    fn other_files(&self, version: &str) -> String {
        let folder = self.root.join(format!("others-{version}"));
        std::fs::create_dir_all(&folder).unwrap();
        let exe: Vec<u8> = format!("MZ ProductVersion\0{version}\0").encode_utf16().flat_map(u16::to_le_bytes).collect();
        std::fs::write(folder.join("NB-Code-windows-x64-setup.exe"), exe).unwrap();
        std::fs::write(folder.join("NB-Code-linux-x64.AppImage"), "app image").unwrap();
        write(&folder.join("control"), &format!("Version: {version}\n"));
        let packed = Command::new("tar").args(["-czf", "control.tar.gz", "control"]).current_dir(&folder).status().unwrap();
        assert!(packed.success());
        let control = std::fs::read(folder.join("control.tar.gz")).unwrap();
        // A .deb is an `ar` archive.
        let mut deb =
            format!("!<arch>\n{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n", "control.tar.gz", 0, 0, 0, 100644, control.len()).into_bytes();
        deb.extend(control);
        std::fs::write(folder.join("NB-Code-linux-x64.deb"), deb).unwrap();
        folder.to_str().unwrap().to_string()
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("log")).unwrap_or_default()
    }

    fn release(&self, args: &[&str], envs: &[(&str, &str)]) -> (bool, String) {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let path = format!("{}:{}", self.root.join("bin").display(), std::env::var("PATH").unwrap());
        // Read by bash: Linux refuses to start a file that another test's new process still has open for writing.
        let mut command = Command::new("bash");
        command.arg(self.path().join("scripts/release.sh"));
        without_settings(&mut command);
        let Output { status, stdout, stderr } = command
            .args(args)
            .env("PATH", path)
            .env("NB_STAGING_PORT", port.to_string())
            .env("TEST_LOG", self.root.join("log"))
            .env("TEST_NBD", self.root.join("nbd"))
            .env("TEST_SYSTEM", "Darwin arm64")
            .env("TEST_NOTARY", "Accepted")
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        (status.success(), String::from_utf8_lossy(&stdout).to_string() + &String::from_utf8_lossy(&stderr))
    }

    /// Runs the script where it has to stop, and returns why it did.
    fn refusal(&self, args: &[&str], envs: &[(&str, &str)]) -> String {
        let (ok, text) = self.release(args, envs);
        assert!(!ok, "{text}");
        text
    }
}

#[test]
fn the_checked_in_manifest_builds_only_on_its_own_channel() {
    let repo = Repo::new();
    let channel = nb_core::current_release_entry().unwrap().channel;
    let other = if channel == "beta" { "stable" } else { "beta" };
    let refused = repo.refusal(&[VERSION, "--channel", other], &[]);
    assert!(refused.contains("releases/manifest.json"), "{refused}");
    assert!(!repo.log().contains("cargo build"));
    let (ok, text) = repo.release(&[VERSION, "--channel", &channel], &[]);
    assert!(ok && text.contains("Dry run finished"), "{text}");
}

#[test]
fn a_release_is_signed_and_notarized_before_anyone_can_get_it() {
    let repo = Repo::stable();
    let ready = [("NB_SIGN_IDENTITY", IDENTITY), ("NB_NOTARY_PROFILE", "nb")];
    let tag = format!("v{VERSION}");

    assert!(repo.refusal(&[VERSION, "--publish"], &ready).contains("tag"), "a release without a tag");
    git(&repo.path(), &["tag", &tag]);
    assert!(repo.refusal(&[VERSION, "--publish"], &ready[1..]).contains("NB_SIGN_IDENTITY"));
    assert!(repo.refusal(&[VERSION, "--publish"], &ready[..1]).contains("NB_NOTARY_PROFILE"));
    assert!(repo.refusal(&[VERSION, "--publish"], &ready).contains("Push the tag"));
    git(&repo.path(), &["push", "-q", "origin", &tag]);
    assert!(repo.refusal(&[VERSION, "--publish"], &ready).contains("NB_OTHER_FILES"), "without Windows and Linux");
    let (older, others) = (repo.other_files("0.0.1"), repo.other_files(VERSION));
    let refused = repo.refusal(&[VERSION, "--publish"], &[ready[0], ready[1], ("NB_OTHER_FILES", &older)]);
    assert!(refused.contains("is NB Code 0.0.1"), "{refused}");
    assert!(!repo.log().contains("cargo"), "all of that is known before the long build");
    let ready = [ready[0], ready[1], ("NB_OTHER_FILES", others.as_str())];

    let refused = repo.refusal(&[VERSION, "--publish"], &[ready[0], ready[1], ready[2], ("TEST_NOTARY", "Invalid")]);
    assert!(refused.contains("Apple did not accept"), "{refused}");
    assert!(!repo.log().contains("gh release create"), "{}", repo.log());

    std::fs::remove_file(repo.root.join("log")).unwrap();
    let (ok, text) = repo.release(&[VERSION, "--publish"], &ready);
    assert!(ok, "{text}");
    let log = repo.log();
    let at = |what: &str| log.find(what).unwrap_or_else(|| panic!("{what} is missing in:\n{log}"));
    let steps = [
        "cargo test",
        "cargo build",
        "codesign --force --timestamp --options runtime",
        "codesign --verify",
        "xcrun notarytool submit",
        "xcrun stapler staple",
        "spctl --assess --type execute",
        "hdiutil create",
        "codesign --timestamp --sign",
        "spctl --assess --type open",
        "gh release create",
    ];
    assert!(steps.windows(2).all(|pair| at(pair[0]) < at(pair[1])), "{log}");
    assert_eq!(log.matches(&format!("--sign {IDENTITY}")).count(), 5, "{log}");
    assert!(at("Helpers/NB Code Screen.app") < at("MacOS/nbd"), "what is inside the app is signed first: {log}");
    assert_eq!(log.matches("notarytool submit").count(), 2, "the app and the disk image: {log}");
    let uploaded = &log[at("gh release create")..];
    for file in [
        "NB-Code-macos-arm64.dmg",
        "NB-Code-macos-arm64.tar.gz.sha256",
        "NB-Code-windows-x64-setup.exe",
        "NB-Code-linux-x64.AppImage",
        "NB-Code-linux-x64.deb",
        "SHA256SUMS",
        "install.sh",
        "install.ps1",
        "feed.json",
    ] {
        assert!(uploaded.contains(file), "{file} is not uploaded: {log}");
    }

    let out = repo.path().join(format!("dist-releases/v{VERSION}"));
    let name = "NB-Code-macos-arm64.tar.gz".to_string();
    let files = Command::new("tar").arg("-tzf").arg(out.join(&name)).output().unwrap();
    let files = String::from_utf8_lossy(&files.stdout).to_string();
    assert!(
        files.contains("NB Code.app/Contents/MacOS/nbd")
            && files.contains("Helpers/NB Code Screen.app/Contents/MacOS/nb-screen")
            && files.contains("Resources/dist/nb-build.json")
            && files.contains("Resources/licenses.txt")
    );
    assert!(!files.contains(".env"), "a private file of the working folder got into the app");
    let feed: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("feed.json")).unwrap()).unwrap();
    let entry = feed["releases"].as_array().unwrap().iter().find(|entry| entry["version"] == VERSION).unwrap();
    assert!(entry["download_url"].as_str().unwrap().ends_with(&format!("/v{VERSION}/{name}")));
    let checksum = std::fs::read_to_string(out.join(format!("{name}.sha256"))).unwrap();
    assert_eq!(entry["sha256"], checksum.trim());
    assert_eq!(checksum.trim().len(), 64);
    let sums = std::fs::read_to_string(out.join("SHA256SUMS")).unwrap();
    assert!(sums.contains(&format!("{}  {name}", checksum.trim())), "{sums}");
    let installer = std::fs::read_to_string(out.join("install.sh")).unwrap();
    assert!(installer.contains(checksum.trim()) && installer.contains(&format!("version=\"{VERSION}\"")));
    assert!(out.join("packages/homebrew-tap/Casks/nb-code.rb").is_file() && out.join("packages/npm/package.json").is_file());
    assert_eq!(git(&repo.path(), &["worktree", "list"]).lines().count(), 1, "the checkout is removed again");
}

/// NB Code opens no other NB Browser, and people would get Chrome without knowing why.
#[test]
fn nb_browser_in_the_app_is_the_one_that_nb_code_was_built_with() {
    let repo = Repo::stable();
    let program = repo.root.join("blood-browser");
    write(&program, "engine\n");
    let given = ("NB_BROWSER_PROGRAM", program.to_str().unwrap());
    let sum = |text: &str| hex::encode(Sha256::digest(text));
    let refused = repo.refusal(&[VERSION], &[given]);
    assert!(refused.contains(&format!("have not passed with this NB Browser: {}", sum("engine\n"))), "{refused}");
    assert!(repo.refusal(&[VERSION], &[given, ("TEST_SYSTEM", "Linux x86_64")]).contains("only for the app"));
    assert!(!repo.log().contains("cargo"), "all of that is known before the long build");

    let list = repo.path().join("crates/nb-providers/src/browser_engine.rs");
    let text = std::fs::read_to_string(&list).unwrap();
    write(&list, &format!("{text}// \"{}\"\n", sum("engine\n")));
    git(&repo.path(), &["commit", "-qam", "The checks passed"]);
    let refused = repo.refusal(&[VERSION], &[given, ("TEST_SIGNS_AGAIN", "1")]);
    assert!(refused.contains("is not the one that NB Code was built with"), "{refused}");

    std::fs::remove_file(repo.root.join("log")).unwrap();
    let (ok, text) = repo.release(&[VERSION], &[given]);
    assert!(ok, "{text}");
    let log = repo.log();
    let signed = log.lines().find(|line| line.ends_with("/blood-browser")).unwrap();
    assert!(signed.contains("NbBrowser.plist"), "it may do less than the app: {signed}");
    assert!(log.contains(&format!("cargo build {}", sum("engine\nsigned\n"))), "{log}");
    assert_eq!(std::fs::read_to_string(&program).unwrap(), "engine\n", "the file that was given stays as it is");
    let out = repo.path().join(format!("dist-releases/v{VERSION}-unsigned"));
    let inside = std::fs::read_to_string(out.join("NB Code.app/Contents/MacOS/blood-browser")).unwrap();
    assert_eq!(inside, "engine\nsigned\n");
}

#[test]
fn a_dry_run_needs_no_credentials_and_only_committed_files() {
    let repo = Repo::stable();
    for system in ["Darwin arm64", "Linux x86_64"] {
        let (ok, text) = repo.release(&[VERSION], &[("TEST_SYSTEM", system)]);
        assert!(ok && text.contains("Dry run finished"), "{text}");
    }
    let log = repo.log();
    assert!(!log.contains("xcrun") && !log.contains("gh "), "{log}");
    assert!(log.contains("--sign -"), "the unsigned app still runs on this Mac: {log}");
    assert!(!repo.path().join(format!("dist-releases/v{VERSION}")).exists(), "it cannot be taken for a release");

    write_program(&repo.root.join("nbd"), "#!/bin/sh\necho broken build; exit 1\n");
    let broken = repo.refusal(&[VERSION], &[]);
    assert!(broken.contains("does not start") && broken.contains("broken build"), "{broken}");

    write(&repo.path().join("new-file.txt"), "");
    assert!(repo.refusal(&[VERSION], &[]).contains("not committed"));
}

#[test]
fn the_version_is_set_everywhere_or_nothing_is_built() {
    let repo = Repo::new();
    assert!(repo.refusal(&["99.0.0", "--prepare"], &[]).contains("Describe version 99.0.0"));
    let manifest = repo.path().join("releases/manifest.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let entry = r#""releases": [
    {"version": "99.0.0", "released_at": "2099-01-01", "channel": "stable", "headline": "Next", "summary": "s",
     "highlights": [{"badge": "NEW", "title": "t", "summary": "s"}]},"#;
    std::fs::write(&manifest, text.replacen("\"releases\": [", entry, 1)).unwrap();
    git(&repo.path(), &["commit", "-qam", "Describe the next version"]);
    let refused = repo.refusal(&["99.0.0"], &[]);
    assert!(refused.contains("Cargo.lock") && refused.contains("--prepare"), "{refused}");

    let (ok, text) = repo.release(&["99.0.0", "--prepare"], &[]);
    assert!(ok && text.contains("testdata/99.0.0.sql"), "{text}");
    git(&repo.path(), &["commit", "-qam", "Release 99.0.0"]);
    let refused = repo.refusal(&["99.0.0"], &[("TEST_DATABASE", "changed later")]);
    assert!(refused.contains("The database changed after --prepare"), "{refused}");
    let (ok, text) = repo.release(&["99.0.0"], &[]);
    assert!(ok, "{text}");
    assert!(repo.refusal(&["99.0"], &[]).contains("Usage"));
}

/// The desktop app is signed with these. What macOS allows it, everything it starts can use too.
#[test]
fn the_app_asks_macos_only_for_what_it_uses() {
    let tauri = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web/src-tauri");
    let entitlements = std::fs::read_to_string(tauri.join("Entitlements.plist")).unwrap();
    let info = std::fs::read_to_string(tauri.join("Info.plist")).unwrap();
    assert!(entitlements.contains("device.audio-input") && info.contains("NSMicrophoneUsageDescription"), "for dictation");
    for unused in ["device.camera", "disable-library-validation", "NSCameraUsageDescription", "NSAllowsArbitraryLoads"] {
        assert!(!entitlements.contains(unused) && !info.contains(unused), "nothing in NB Code needs {unused}");
    }
}
