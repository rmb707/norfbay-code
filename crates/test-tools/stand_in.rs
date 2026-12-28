// A program for tests that is really a Bash script. Tests take this file in with `#[path]`.

use std::path::{Path, PathBuf};

/// Puts `script` where `program` is asked for, and tells the name to start it by.
#[cfg(unix)]
pub fn stand_in(program: &Path, script: &str) -> PathBuf {
    write_program(program, &format!("#!/bin/bash\n{script}"));
    program.into()
}

/// Writes a program that a test starts. Linux refuses to start one that is still open for writing somewhere, and whatever
/// another test starts at this moment holds on to every file this process has open. So another process writes it.
#[cfg(unix)]
pub fn write_program(path: &Path, text: &str) {
    use std::io::Write;
    let mut writer = std::process::Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    writer.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(writer.wait().unwrap().success());
}

/// Windows starts no scripts, so a small program next to it hands the script and what it was given to Git Bash.
#[cfg(windows)]
pub fn stand_in(program: &Path, script: &str) -> PathBuf {
    static STARTER: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let folder = std::env::temp_dir();
        let ready = folder.join("nb-stand-in-2.exe");
        if !ready.exists() {
            let made = folder.join(format!("nb-stand-in-{}", std::process::id()));
            let source = made.with_extension("rs");
            std::fs::write(&source, include_str!("starter.rs")).unwrap();
            let exe = made.with_extension("exe");
            let done = std::process::Command::new("rustc").arg(&source).arg("-o").arg(&exe).current_dir(&folder).status().unwrap();
            assert!(done.success(), "the starter for test scripts was not built");
            // Another test program may have been faster.
            let _ = std::fs::rename(&exe, &ready);
            for left in ["rs", "pdb", "exe"] {
                let _ = std::fs::remove_file(made.with_extension(left));
            }
        }
        ready
    });
    let given = r#"mapfile -d $'\x1f' -t given < <(printf %s "$NB_GIVEN"); unset NB_GIVEN; set -- "${given[@]}"; unset given"#;
    std::fs::write(program.with_extension("sh"), format!("{given}\n{script}")).unwrap();
    let program = program.with_extension("exe");
    std::fs::copy(&*STARTER, &program).unwrap();
    std::fs::write(program.with_extension("bash"), nb_core::git_bash().to_str().unwrap()).unwrap();
    program
}

/// Where the script of a program that `stand_in` made is.
#[allow(dead_code)]
pub fn script_of(program: &Path) -> PathBuf {
    if cfg!(windows) { program.with_extension("sh") } else { program.into() }
}

/// A path as scripts write it, in quotation marks.
#[allow(dead_code)]
pub fn in_script(path: &Path) -> String {
    let path = path.display().to_string();
    format!("'{}'", if cfg!(windows) { path.replace('\\', "/") } else { path })
}
