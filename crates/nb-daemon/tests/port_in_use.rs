use std::net::TcpListener;
use std::process::Command;

/// Two daemons on one home would each settle and restart the other's work.
#[test]
fn a_second_daemon_exits_without_touching_the_home() {
    let root = std::env::temp_dir().join(nb_core::new_id("nbd-port"));
    let home = root.join("nb-home");
    std::fs::create_dir_all(&root).unwrap();
    let live = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = live.local_addr().unwrap().to_string();

    let second = Command::new(env!("CARGO_BIN_EXE_nbd"))
        .env("HOME", &root)
        .env("NB_CODE_HOME", &home)
        .env("NB_CODE_BIND", &address)
        .output()
        .unwrap();

    let error = String::from_utf8_lossy(&second.stderr).to_string();
    assert!(!second.status.success());
    assert!(error.contains(&address), "{error}");
    assert!(!home.exists());
    std::fs::remove_dir_all(&root).unwrap();
}

/// `nbd --help` used to start a server on the user's own data.
#[test]
fn an_unknown_argument_is_refused() {
    let root = std::env::temp_dir().join(nb_core::new_id("nbd-argument"));
    let home = root.join("nb-home");
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();

    let refused = Command::new(env!("CARGO_BIN_EXE_nbd"))
        .arg("--help")
        .env("NB_CODE_HOME", &home)
        .env("NB_CODE_BIND", taken.local_addr().unwrap().to_string())
        .output()
        .unwrap();

    let error = String::from_utf8_lossy(&refused.stderr).to_string();
    assert!(!refused.status.success());
    assert!(error.contains("--help") && error.contains("nb help"), "{error}");
    assert!(!root.exists());
}

#[test]
fn a_second_daemon_on_another_port_leaves_the_running_work_alone() {
    let home = std::env::temp_dir().join(nb_core::new_id("nbd-home"));
    let store = nb_core::Store::open(&home.join("nb-code.sqlite")).unwrap();
    let lock = std::fs::File::create(home.join("nbd.lock")).unwrap();
    lock.lock().unwrap();
    let before = std::fs::read_dir(&home).unwrap().count();

    let second = Command::new(env!("CARGO_BIN_EXE_nbd"))
        .env("HOME", &home)
        .env("NB_CODE_HOME", &home)
        .env("NB_CODE_BIND", "127.0.0.1:0")
        .output()
        .unwrap();

    let error = String::from_utf8_lossy(&second.stderr).to_string();
    assert!(!second.status.success());
    assert!(error.contains("already running with the folder"), "{error}");
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), before);
    drop(store);
    std::fs::remove_dir_all(&home).unwrap();
}
