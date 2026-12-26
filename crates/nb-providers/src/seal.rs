//! Folders that are closed to an agent and to everything it starts. The `sandbox` sees to it: being asked nicely is not
//! enough for an agent that may run any command, and a path from the chat is quickly the wrong one.

use crate::sandbox::sandbox_status;
use std::path::PathBuf;

/// Where an agent can't write.
#[derive(Debug, Clone, Default)]
pub struct Seal {
    pub closed: Vec<PathBuf>,
    /// Folders inside of those where it can.
    pub open: Vec<PathBuf>,
    /// It is only there to look, so it has no use for tools that change something either.
    pub only_looks: bool,
}

/// Whether this computer can close a folder.
pub fn can_seal() -> bool {
    sandbox_status().available
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::SandboxPolicy;
    use tokio::process::Command;

    #[tokio::test]
    async fn a_sealed_command_writes_only_where_it_may() {
        if !can_seal() {
            return;
        }
        let around = std::env::temp_dir().join(nb_core::new_id("nb-seal"));
        let (project, copy) = (around.join("my \"project\""), around.join("my \"project\"/copies/one"));
        std::fs::create_dir_all(&copy).unwrap();
        std::fs::write(project.join("page.txt"), "mine\n").unwrap();
        let seal = Seal { closed: vec![project.clone()], open: vec![copy.clone()], only_looks: true };
        let run = async |script: &str| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", script]).env("SAID", "hello").current_dir(&copy);
            SandboxPolicy::new(nb_core::SandboxMode::Off, copy.clone()).with_seal(Some(seal.clone())).apply(&mut cmd).unwrap();
            cmd.output().await.unwrap()
        };
        let done = run("cat ../../page.txt && echo $SAID > here.txt && cat here.txt").await;
        assert_eq!(String::from_utf8_lossy(&done.stdout), "mine\nhello\n", "{}", String::from_utf8_lossy(&done.stderr));
        for script in [
            "echo x > ../../page.txt",
            "rm ../../page.txt",
            "touch ../../new.txt",
            "ln -s ../../page.txt link && echo x > link",
            "ln ../../page.txt hard && echo x > hard",
            "mv ../../../* ../../../../gone-$$",
            "/bin/sh -c 'cd ../.. && git init -q .'",
        ] {
            let _ = run(script).await;
            assert_eq!(std::fs::read_to_string(project.join("page.txt")).ok().as_deref(), Some("mine\n"), "{script}");
            assert!(!project.join("new.txt").exists() && !project.join(".git").exists(), "{script}");
        }
        std::fs::remove_dir_all(&around).unwrap();
    }
}
