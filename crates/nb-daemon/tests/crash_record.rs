//! What a start of NB Code says about how the one before it ended, and who may do what with the record.
use nb_core::access_key;
use serde_json::{Value, json};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const PERSON: (&str, &str) = ("x-test", "person");

struct Nbd {
    program: Child,
    url: String,
}

fn begin(home: &Path) -> Nbd {
    let address = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let mut command = Command::new(env!("CARGO_BIN_EXE_nbd"));
    command.env("HOME", home).env("USERPROFILE", home).env("NB_CODE_HOME", home.join("home")).env("NB_CODE_BIND", &address);
    #[cfg(windows)]
    {
        // Only a group of its own can be asked to end without the one that runs the tests.
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
    }
    let program = command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    Nbd { program, url: format!("http://{address}/api") }
}

async fn start(home: &Path) -> Nbd {
    let mut nbd = begin(home);
    while reqwest::get(format!("{}/health", nbd.url)).await.is_err() {
        assert!(nbd.program.try_wait().unwrap().is_none(), "nbd did not start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    nbd
}

impl Nbd {
    /// Asks as one of the owner's own programs, with `more` as another header.
    async fn ask(&self, home: &Path, method: &str, path: &str, more: (&str, &str), body: Value) -> (u16, Value) {
        let key: String = serde_json::from_slice(&std::fs::read(home.join("home/access-key.json")).unwrap()).unwrap();
        let request = reqwest::Client::new().request(method.parse().unwrap(), format!("{}/{path}", self.url));
        let answer = request.header(access_key::HEADER, key).header(more.0, more.1).json(&body).send().await.unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap_or_default())
    }

    async fn crashes(&self, home: &Path) -> Vec<Value> {
        self.ask(home, "GET", "crashes", PERSON, Value::Null).await.1["entries"].as_array().unwrap().clone()
    }

    fn quit(mut self) {
        #[cfg(unix)]
        assert!(Command::new("kill").args(["-TERM", &self.program.id().to_string()]).status().unwrap().success());
        #[cfg(windows)]
        // SAFETY: it only sends a signal to the group that `start` made.
        unsafe {
            use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
            assert_ne!(GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, self.program.id()), 0);
        }
        assert_eq!(self.program.wait().unwrap().code(), Some(0));
    }
}

#[tokio::test]
async fn an_end_that_nobody_asked_for_is_in_the_record_of_the_next_start() {
    let home = std::env::temp_dir().join(nb_core::new_id("nbd-crash"));
    std::fs::create_dir_all(&home).unwrap();

    let first = start(&home).await;
    assert_eq!(first.crashes(&home).await, Vec::<Value>::new());
    first.quit();
    let mut second = start(&home).await;
    assert_eq!(second.crashes(&home).await, Vec::<Value>::new(), "the first was asked to end");
    second.program.kill().unwrap();
    second.program.wait().unwrap();

    let third = start(&home).await;
    let found = third.crashes(&home).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((&found[0]["part"], &found[0]["kind"], &found[0]["count"]), (&"engine".into(), &"ended".into(), &1.into()));
    third.quit();

    let fourth = start(&home).await;
    assert_eq!(fourth.crashes(&home).await[0]["count"], 1, "it is kept, and counts once");
    fourth.quit();
    remove(&home);
}

/// Someone who quits at once waits for nothing, and nothing failed.
#[tokio::test]
async fn it_can_be_asked_to_end_while_it_still_starts() {
    let home = std::env::temp_dir().join(nb_core::new_id("nbd-early"));
    std::fs::create_dir_all(&home).unwrap();
    let mut first = begin(&home);
    while !home.join("home/running.json").exists() {
        assert!(first.program.try_wait().unwrap().is_none(), "nbd did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    first.quit();
    let second = start(&home).await;
    assert_eq!(second.crashes(&home).await, Vec::<Value>::new());
    second.quit();
    remove(&home);
}

/// A program that nbd asked for its version may still write its settings there for a moment.
fn remove(home: &Path) {
    let is_gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        std::fs::remove_dir_all(home).is_ok()
    });
    assert!(is_gone, "{} can't be removed", home.display());
}

#[tokio::test]
async fn a_page_reports_an_agent_reads_and_a_person_says_it_is_fixed() {
    let home = std::env::temp_dir().join(nb_core::new_id("nbd-page"));
    std::fs::create_dir_all(home.join("home/logs")).unwrap();
    // The app wrote this while the daemon was still off.
    let case = r#"{"id":"1-main","at":1798319315969,"version":"0.16.1","window":"main","failed":"no_picture","tried":[],"came_back":null}"#;
    std::fs::write(home.join("home/logs/window.jsonl"), format!("{case}\n")).unwrap();
    let nbd = start(&home).await;
    let port = nbd.url.trim_end_matches("/api").rsplit(':').next().unwrap().to_string();
    let error = |text: &str| json!({ "kind": "TypeError", "text": text, "place": "main.js?thread=thr_secret#frag", "version": "0.16.1" });
    let key = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

    assert_eq!(nbd.ask(&home, "POST", "crashes", PERSON, error(&format!("row 1 broke with {key}"))).await.0, 204);
    assert_eq!(nbd.ask(&home, "POST", "crashes", PERSON, error(&"x".repeat(20_000))).await.0, 413);
    let without_key = reqwest::Client::new().get(format!("{}/crashes", nbd.url)).send().await.unwrap();
    assert_eq!(without_key.status().as_u16(), 401);

    // Through its tools, and in a browser it drives.
    for agent in [("x-nb-asker", "thread"), ("nb_agent_browser", port.as_str())] {
        let (status, found) = nbd.ask(&home, "GET", "crashes", agent, Value::Null).await;
        assert_eq!((status, found["entries"].as_array().unwrap().len()), (200, 2), "{agent:?} {found}");
        assert!(
            !found.to_string().contains(key) && !found.to_string().contains("thr_secret") && !found.to_string().contains("#frag"),
            "{found}"
        );
        let id = found["entries"][0]["fingerprint"].as_str().unwrap();
        assert_eq!(nbd.ask(&home, "POST", &format!("crashes/{id}/fixed"), agent, Value::Null).await.0, 403, "{agent:?}");
    }

    let found = nbd.crashes(&home).await;
    let page = found.iter().find(|entry| entry["part"] == "page").unwrap();
    assert_eq!(page["place"], "main.js");
    let window = found.iter().find(|entry| entry["part"] == "display").unwrap();
    assert_eq!((&page["fixed_in"], &window["count"]), (&Value::Null, &1.into()));
    let path = format!("crashes/{}/fixed", page["fingerprint"].as_str().unwrap());
    assert_eq!(nbd.ask(&home, "POST", &path, PERSON, Value::Null).await.0, 204);
    assert_eq!(nbd.ask(&home, "POST", "crashes/unknown/fixed", PERSON, Value::Null).await.0, 404);
    let found = nbd.crashes(&home).await;
    assert_eq!(found.iter().find(|entry| entry["part"] == "page").unwrap()["fixed_in"], env!("CARGO_PKG_VERSION"));

    // A page that fails all the time.
    let mut answers = Vec::new();
    for n in 0..70 {
        answers.push(nbd.ask(&home, "POST", "crashes", PERSON, error(&format!("row {n} broke"))).await.0);
    }
    assert!(answers.starts_with(&[204; 50]) && answers.ends_with(&[429; 5]), "{answers:?}");

    // What `nb_health` says too.
    let doctor = Command::new(env!("CARGO_BIN_EXE_nbd"))
        .args(["cli", "doctor"])
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("NB_CODE_HOME", home.join("home"))
        .env("NB_CODE_URL", nbd.url.trim_end_matches("/api"))
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&doctor.stdout);
    assert!(said.contains("Page, TypeError: row") && said.contains("The window showed no picture"), "{said}");
    nbd.quit();
    remove(&home);
}

#[tokio::test]
async fn window_app_end_records_only_for_unrequested_same_boot_death() {
    let home = std::env::temp_dir().join(nb_core::new_id("nbd-app-crash"));
    let nb_home = home.join("home");
    std::fs::create_dir_all(&nb_home).unwrap();
    let boot = nb_core::system_start().unwrap_or_default().trim_matches(['\0', '\n', '\r', ' ']).to_string();
    let now_ms = chrono::Utc::now().timestamp_millis();

    let write_note = |was_asked: bool, sys: &str, pid: u32| {
        std::fs::write(
            nb_home.join("desktop-running.json"),
            json!({
                "version": "0.16.1",
                "pid": pid,
                "started_at_ms": now_ms - 60_000,
                "alive_at_ms": now_ms - 5_000,
                "system_start": sys,
                "was_asked_to_end": was_asked,
            })
            .to_string(),
        )
        .unwrap();
    };

    // Quit or update -> no crash entry.
    write_note(true, &boot, 2_000_000_001);
    let first = start(&home).await;
    assert_eq!(first.crashes(&home).await, Vec::<Value>::new());
    first.quit();

    // Computer restart (different system_start) -> no crash entry of the app.
    write_note(false, "other-boot-session", 2_000_000_002);
    let second = start(&home).await;
    assert_eq!(second.crashes(&home).await, Vec::<Value>::new());
    second.quit();

    // Killed hard on same boot -> one window entry, counted once across reads and restarts.
    write_note(false, &boot, 2_000_000_003);
    let third = start(&home).await;
    let found = third.crashes(&home).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((&found[0]["part"], &found[0]["count"]), (&"window".into(), &1.into()));
    assert_eq!(third.crashes(&home).await[0]["count"], 1);
    third.quit();

    let fourth = start(&home).await;
    assert_eq!(fourth.crashes(&home).await[0]["count"], 1);
    fourth.quit();
    remove(&home);
}
