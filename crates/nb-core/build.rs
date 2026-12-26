//! Builds the part that asks for a fingerprint. Apple offers it to Swift only.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=native/touch.swift");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = std::env::var("OUT_DIR").expect("cargo sets it");
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        _ => "x86_64",
    };
    let library = Path::new(&out).join("libnbtouch.a");
    let built = Command::new("xcrun")
        .args(["swiftc", "-O", "-parse-as-library", "-emit-library", "-static", "-module-name", "NBTouch"])
        .args(["-target", &format!("{arch}-apple-macos13.0"), "native/touch.swift", "-o"])
        .arg(&library)
        .status();
    assert!(built.is_ok_and(|status| status.success()), "swiftc failed. It comes with Xcode's command line tools: xcode-select --install");

    let compiler = Command::new("xcrun").args(["--find", "swiftc"]).output().expect("xcrun just ran").stdout;
    let toolchain = Path::new(String::from_utf8_lossy(&compiler).trim()).join("../../lib/swift/macosx");
    let sdk = Command::new("xcrun").args(["--show-sdk-path"]).output().expect("xcrun just ran").stdout;
    let sdk = Path::new(String::from_utf8_lossy(&sdk).trim()).join("usr/lib/swift");
    for folder in [Path::new(&out), &toolchain, &sdk] {
        println!("cargo:rustc-link-search=native={}", folder.display());
    }
    println!("cargo:rustc-link-lib=static=nbtouch");
    for framework in ["AppKit", "CryptoKit", "Foundation", "LocalAuthentication", "Security"] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
}
