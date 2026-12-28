//! What commands of the sandbox left running, such as a web server. Nothing in the sandbox can end a program of another
//! command, so an agent asks NB Code to do it. Which sandbox a program is in, the system says.

use crate::sandbox;
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Duration;

/// How long a program gets to end by itself.
const PATIENCE: Duration = Duration::from_secs(5);

struct Program {
    parent: i32,
    command: String,
}

/// Every program of this computer.
fn programs() -> io::Result<BTreeMap<i32, Program>> {
    let listed = std::process::Command::new("ps").args(["-axww", "-o", "pid=,ppid=,command="]).output()?;
    let all: BTreeMap<_, _> = String::from_utf8_lossy(&listed.stdout).lines().filter_map(read).collect();
    if all.is_empty() { Err(io::Error::other("the system did not say what runs")) } else { Ok(all) }
}

fn read(line: &str) -> Option<(i32, Program)> {
    let (pid, rest) = line.trim_start().split_once(' ')?;
    let (parent, command) = rest.trim_start().split_once(' ')?;
    Some((pid.parse().ok()?, Program { parent: parent.parse().ok()?, command: command.trim().into() }))
}

/// Whether anything still runs that was started in the sandbox of the project in `folder`: an agent, a command, or what
/// one of them left behind. Not what got away into a sandbox of its own, where Linux lets a program make one.
pub fn any_in(folder: &Path) -> io::Result<bool> {
    let mark = sandbox::name_of(folder);
    Ok(programs()?.keys().any(|pid| sandbox::is_in(*pid, &mark)))
}

/// Whether a program is in the sandbox of one of these chats or helpers.
pub fn is_of(pid: i32, chats: &[String]) -> bool {
    sandbox::is_in_any(pid, chats)
}

/// What this chat left running, without its agent and the commands that it waits for.
fn left_by(chat: &str) -> io::Result<BTreeMap<i32, Program>> {
    let mut all = programs()?;
    let me = std::process::id() as i32;
    let is_waited_for =
        |pid: &i32| std::iter::successors(Some(*pid), |pid| Some(all.get(pid)?.parent)).take(all.len()).any(|pid| pid == me);
    let left: Vec<i32> = all.keys().copied().filter(|pid| sandbox::is_in(*pid, chat) && !is_waited_for(pid)).collect();
    all.retain(|pid, _| left.contains(pid));
    Ok(all)
}

/// Ends what this chat left running under `pid`, with everything that it started, or says what there is.
pub async fn stop(chat: &str, pid: Option<i32>) -> Result<String> {
    let left = left_by(chat)?;
    let listed = || {
        let first = left.iter().filter(|(_, program)| !left.contains_key(&program.parent));
        first.map(|(pid, program)| format!("{pid}  {}\n", program.command.chars().take(200).collect::<String>())).collect::<String>()
    };
    let Some(pid) = pid else {
        return Ok(if left.is_empty() { "This chat left nothing running.".into() } else { format!("Still running:\n{}", listed()) });
    };
    if !left.contains_key(&pid) {
        bail!("{pid} is nothing that this chat left running. {}", if left.is_empty() { "There is nothing.".into() } else { listed() });
    }
    let mut ending = vec![pid];
    let mut next = 0;
    while let Some(&pid) = ending.get(next) {
        ending.extend(left.iter().filter(|(_, program)| program.parent == pid).map(|(pid, _)| *pid));
        next += 1;
    }
    // Another program can have the number by now.
    let still_there = || ending.iter().copied().filter(|pid| sandbox::is_in(*pid, chat)).collect::<Vec<_>>();
    send(&still_there(), false);
    let since = std::time::Instant::now();
    while !still_there().is_empty() {
        if since.elapsed() > PATIENCE {
            send(&still_there(), true);
        }
        if since.elapsed() > 2 * PATIENCE {
            bail!("{pid} does not end.");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(format!("Ended: {}", left[&pid].command))
}

#[cfg(unix)]
fn send(pids: &[i32], by_force: bool) {
    for &pid in pids {
        // SAFETY: only sends a signal.
        unsafe { libc::kill(pid, if by_force { libc::SIGKILL } else { libc::SIGTERM }) };
    }
}

/// There is no sandbox here, and so nothing to end.
#[cfg(not(unix))]
fn send(_: &[i32], _: bool) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_system_lists() {
        let (pid, program) = read("  812     1 node server.js --port 3000").unwrap();
        assert_eq!((pid, program.parent, program.command.as_str()), (812, 1, "node server.js --port 3000"));
        assert!(read("").is_none() && read("PID PPID COMMAND").is_none());
    }
}
