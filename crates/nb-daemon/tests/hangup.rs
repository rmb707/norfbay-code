//! What closing the terminal does to an NB Code that was started in it.
#![cfg(unix)]
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

/// Starts nbd through `sh`, which runs `first` before it turns into nbd.
fn start(first: &str) -> (Child, std::path::PathBuf) {
    let root = std::env::temp_dir().join(nb_core::new_id("nbd-hangup"));
    std::fs::create_dir_all(&root).unwrap();
    let address: SocketAddr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let mut nbd = Command::new("/bin/sh");
    // Tests that were started with `nohup` pass on that a closed terminal means nothing, and `sh` can't take that back.
    // SAFETY: `signal` may be called between `fork` and `exec`.
    unsafe {
        nbd.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            Ok(())
        })
    };
    let mut nbd = nbd
        .args(["-c", &format!("{first} exec \"$0\""), env!("CARGO_BIN_EXE_nbd")])
        .env("HOME", &root)
        .env("NB_CODE_HOME", root.join("home"))
        .env("NB_CODE_BIND", address.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut connection = loop {
        assert!(nbd.try_wait().unwrap().is_none(), "nbd did not start");
        match TcpStream::connect(address) {
            Ok(connection) => break connection,
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    // It listens for signals from the moment it answers requests.
    write!(connection, "GET /api/health HTTP/1.1\r\nHost: {address}\r\n\r\n").unwrap();
    connection.read_exact(&mut [0]).unwrap();
    (nbd, root)
}

/// A program that nbd asked for its version may still write its settings there for a moment.
fn remove(root: &std::path::Path) {
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        std::fs::remove_dir_all(root).is_ok()
    });
    assert!(gone, "{} can't be removed", root.display());
}

fn signal(nbd: &Child, name: &str) {
    assert!(Command::new("kill").args([name, &nbd.id().to_string()]).status().unwrap().success());
}

#[test]
fn it_ends_its_work_when_the_terminal_closes() {
    let (mut nbd, root) = start("");
    signal(&nbd, "-HUP");
    assert_eq!(nbd.wait().unwrap().code(), Some(0), "it has to end by itself, or its agents go on alone");
    remove(&root);
}

#[test]
fn it_goes_on_when_started_to_outlive_the_terminal() {
    let (mut nbd, root) = start("trap '' HUP;");
    signal(&nbd, "-HUP");
    std::thread::sleep(Duration::from_millis(500));
    assert!(nbd.try_wait().unwrap().is_none());
    signal(&nbd, "-TERM");
    assert_eq!(nbd.wait().unwrap().code(), Some(0));
    remove(&root);
}
