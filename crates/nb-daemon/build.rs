use sha2::Digest;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    // macOS names the program that asks for a fingerprint, and would say "nbd". Without an identifier in it, the
    // permissions people gave NB Code stay.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=Info.plist");
        let names = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Info.plist");
        println!("cargo:rustc-link-arg-bin=nbd=-Wl,-sectcreate,__TEXT,__info_plist,{}", names.display());
    }
    check_speech_library();
    println!("cargo:rerun-if-env-changed=NB_BUILD_SHA");
    println!("cargo:rerun-if-env-changed=NB_BUILD_TIME");

    // Watch git HEAD (works in both primary repos and linked worktrees where .git is a file)
    if let Ok(out) = Command::new("git").args(["rev-parse", "--git-path", "HEAD"]).output()
        && out.status.success()
    {
        let head_path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !head_path.is_empty() {
            println!("cargo:rerun-if-changed={head_path}");
            if let Ok(head_text) = std::fs::read_to_string(&head_path)
                && let Some(ref_rel) = head_text.trim().strip_prefix("ref: ")
                && let Ok(ref_out) = Command::new("git").args(["rev-parse", "--git-path", ref_rel]).output()
                && ref_out.status.success()
            {
                let ref_path = String::from_utf8_lossy(&ref_out.stdout).trim().to_string();
                if !ref_path.is_empty() && PathBuf::from(&ref_path).exists() {
                    println!("cargo:rerun-if-changed={ref_path}");
                }
            }
        }
    }

    let sha = std::env::var("NB_BUILD_SHA")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            Command::new("git")
                .args(["rev-parse", "--short", "HEAD"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());

    let build_time = std::env::var("NB_BUILD_TIME")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            Command::new("date")
                .args(["-u", "+%Y-%m-%dT%H:%M:%SZ"])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());

    println!("cargo:rustc-env=NB_BUILD_SHA={sha}");
    println!("cargo:rustc-env=NB_BUILD_TIME={build_time}");
}

/// What sherpa-onnx 2.0.4 published, with the checksums GitHub gives for those files. The
/// speech library's own build script downloads one of them without checking it.
const SPEECH_LIBRARIES: [(&str, &str, &str, &str); 6] = [
    ("macos", "aarch64", "osx-arm64-static-lib", "9ad41dac6b0dec78a6750a494eb596c9eadce91e0f232bfe1b361b1ced7cd25e"),
    ("macos", "x86_64", "osx-x64-static-lib", "70a47de34c8a1708d80720940b3f197fefef690fd6837e1cbb1772527041a9a2"),
    ("linux", "x86_64", "linux-x64-static-lib", "26b2dcc7d07885bf3d0662c656bd6f8bdd24f83dad024fead68b1571aba052ed"),
    ("linux", "aarch64", "linux-aarch64-static-lib", "c0bf26fb6bee71201992fed8b331d5788041f95c5a38697f10d4926787502916"),
    ("windows", "x86_64", "win-x64-static-MT-Release-lib", "e20324f24f74efd6977b7b17bd21f0304e019c49f57f03fc81b40302c29a2be3"),
    ("windows", "aarch64", "win-arm64-static-MT-Release-lib", "dac9004b09269b4f529e011a3db311b0d4305a72468d764d817a43b2ac8f5a2a"),
];

/// Stops the build before `nbd` is linked when the downloaded library isn't the published one.
fn check_speech_library() {
    println!("cargo:rerun-if-env-changed=SHERPA_ONNX_LIB_DIR");
    // Libraries someone put there themselves are theirs to check.
    if std::env::var_os("SHERPA_ONNX_LIB_DIR").is_some() {
        return;
    }
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let Some((.., name, published)) = SPEECH_LIBRARIES.iter().find(|library| library.0 == os && library.1 == arch) else {
        panic!("No checksum is known for the speech library on {os} {arch}.");
    };
    // Where sherpa-onnx-sys keeps what it downloaded.
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| {
        let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
        out.ancestors().find(|path| path.file_name().is_some_and(|name| name == "target")).unwrap_or(&out).to_path_buf()
    });
    let archive = target.join("sherpa-onnx-prebuilt").join(format!("sherpa-onnx-v2.0.4-{name}.tar.bz2"));
    println!("cargo:rerun-if-changed={}", archive.display());
    let bytes =
        std::fs::read(&archive).unwrap_or_else(|error| panic!("The speech library {} can't be checked: {error}", archive.display()));
    let found: String = sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    assert_eq!(&found, published, "{} isn't the published file. Delete it and its folder, and build again.", archive.display());
}
