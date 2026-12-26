//! Rents the machines on Boat that chats work on, with the person's own script. All chats of a project share one,
//! and the script stops it once nothing has happened there for a while.

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use nb_core::Project;
use nb_providers::away::{Away, AwayKind, last_line};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Command;

pub const LABEL: &str = "Boat";
/// How long a machine is rented for at a time. It is extended while an agent works.
const HOURS: i64 = 2;
/// A new machine starts from nothing.
const START_LIMIT: u64 = 15 * 60;
/// One that nobody used for longer may have been stopped meanwhile. A way to it that leads nowhere takes a minute to notice.
const SURE_FOR: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Machine {
    pub name: String,
    pub until: Option<DateTime<Utc>>,
    pub cores: Option<u64>,
    /// Why there is none, or what it is doing before it is ready.
    pub note: Option<String>,
    pub ready: bool,
    /// When it was last known to be there.
    #[serde(skip)]
    seen: Option<Instant>,
}

/// Where the machine of each project stands. Only one task at a time gets it ready.
#[derive(Default)]
pub struct Machines {
    known: Mutex<HashMap<String, Machine>>,
    getting_ready: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

fn script() -> Result<PathBuf> {
    #[cfg(all(test, unix))]
    return Ok(super::tests::boat_script());
    #[cfg(not(all(test, unix)))]
    script_in(std::env::var_os("NB_BOAT_SCRIPT").map(PathBuf::from))
}

#[cfg_attr(all(test, unix), expect(dead_code, reason = "tests have a script of their own"))]
fn script_in(named: Option<PathBuf>) -> Result<PathBuf> {
    let script = named.context("Boat is not set up")?;
    if !script.is_file() {
        bail!("NB_BOAT_SCRIPT points to {}, which is not a file", script.display());
    }
    Ok(script)
}

/// The size of a new machine, as the script calls it.
fn size() -> String {
    std::env::var("NB_BOAT_SIZE").ok().filter(|size| !size.trim().is_empty()).unwrap_or_else(|| "default".into())
}

pub fn is_set_up() -> bool {
    script().is_ok()
}

/// Runs the person's script, which prints JSON.
async fn boat(args: &[&str], seconds: u64) -> Result<Value> {
    let mut command = Command::new("python3");
    command.arg(script()?).args(args);
    let done = nb_core::running::output(&mut command, Duration::from_secs(seconds))
        .await
        .with_context(|| format!("Boat could not {}", args[0]))?;
    if !done.status.success() {
        bail!("Boat could not {}: {}", args[0], last_line(&done.stderr));
    }
    let said = String::from_utf8_lossy(&done.stdout);
    Ok(serde_json::from_str(said.trim()).unwrap_or_else(|_| json!({ "raw": said.trim() })))
}

/// The machines that can be used, each with whom it was rented for.
async fn active() -> Result<Vec<(String, String)>> {
    let listed = boat(&["list"], 60).await?;
    let hosts = listed["hosts"].as_array().context("Boat did not say which machines there are")?;
    let named = |host: &Value| Some((host["task"].as_str()?.to_string(), host["parent"].as_str().unwrap_or_default().to_string()));
    Ok(hosts.iter().filter(|host| host["phase"] == "active").filter_map(named).collect())
}

/// Every machine the person rents, for the settings.
pub async fn status() -> Value {
    if let Err(e) = script() {
        return json!({ "available": false, "error": e.to_string() });
    }
    let (list, limits) = tokio::join!(boat(&["list"], 30), boat(&["limits"], 30));
    let said = |answer: Result<Value>| answer.unwrap_or_else(|e| json!({ "error": e.to_string() }));
    json!({ "available": true, "list": said(list), "limits": said(limits) })
}

fn until(said: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(said["auto_stop_utc"].as_str()?).ok().map(|time| time.to_utc())
}

/// The machine and the way to it, for one chat.
fn reach(name: &str, chat: &str) -> Result<Away> {
    let folder = nb_core::nb_home_dir().join("away");
    std::fs::create_dir_all(&folder)?;
    // All calls share one connection, because making one takes longer than most of them.
    let shared = format!("ControlPath=\"{}\"", folder.join("ssh-%C").display());
    let options =
        ["ControlMaster=auto", &shared, "ControlPersist=600", "ServerAliveInterval=15", "ServerAliveCountMax=4", "LogLevel=ERROR"];
    let shell = ["python3".into(), script()?.to_string_lossy().into_owned(), "ssh".into(), name.to_string()];
    let shell = shell.into_iter().chain(options.iter().flat_map(|option| ["-o".to_string(), option.to_string()]));
    Ok(Away {
        label: LABEL.into(),
        name: name.into(),
        chat: chat.into(),
        shell: shell.collect(),
        gone: Arc::default(),
        kind: AwayKind::Rented,
        courier: None,
    })
}

/// Stands in for a machine that isn't there any more.
pub fn gone(chat: &str) -> Away {
    Away {
        label: LABEL.into(),
        name: String::new(),
        chat: chat.into(),
        shell: Vec::new(),
        gone: Arc::default(),
        kind: AwayKind::Rented,
        courier: None,
    }
}

impl Machines {
    pub fn of(&self, project: &str) -> Option<Machine> {
        self.known.lock().expect("machines lock").get(project).cloned()
    }

    /// Finds out whether the project's machine was stopped meanwhile, because nobody used it.
    pub async fn look(&self, project: &str) {
        let Some(machine) = self.of(project).filter(|machine| machine.ready) else { return };
        self.is_there(&machine.name).await;
    }

    /// Whether a machine can still be used. One that is being stopped can't, although it answers for a while.
    pub async fn is_there(&self, name: &str) -> bool {
        let Ok(active) = active().await else { return true };
        let is_there = active.iter().any(|(it, _)| it == name);
        self.known.lock().expect("machines lock").retain(|_, known| {
            if known.name == name {
                known.seen = Some(Instant::now());
            }
            is_there || known.name != name
        });
        is_there
    }

    fn note(&self, project: &str, change: impl FnOnce(&mut Machine)) {
        change(self.known.lock().expect("machines lock").entry(project.into()).or_default());
    }

    #[cfg(all(test, unix))]
    pub fn nobody_was_there_lately(&self) {
        self.known.lock().expect("machines lock").values_mut().for_each(|machine| machine.seen = None);
    }

    /// Stops a machine by its name.
    pub async fn stop(&self, name: &str) -> Result<Value> {
        let said = boat(&["stop", name], 180).await?;
        self.known.lock().expect("machines lock").retain(|_, machine| machine.name != name);
        Ok(said)
    }

    /// Looks for it anew next time.
    pub fn forget(&self, project: &str) {
        self.note(project, |machine| *machine = Machine::default());
    }

    /// The way to the project's machine for one chat, once it is ready for an agent.
    pub async fn ready(&self, project: &Project, chat: &str) -> Result<Away> {
        let lock = self.getting_ready.lock().expect("machines lock").entry(project.id.clone()).or_default().clone();
        let _one_at_a_time = lock.lock().await;
        if let Some(machine) = self.of(&project.id).filter(|machine| machine.ready) {
            let sure = machine.seen.is_some_and(|seen| seen.elapsed() < SURE_FOR);
            if sure || self.is_there(&machine.name).await {
                return reach(&machine.name, chat);
            }
        }
        let found = self.find_or_rent(project).await;
        if let Err(e) = &found {
            self.note(&project.id, |machine| *machine = Machine { note: Some(format!("{e:#}")), ..Machine::default() });
        }
        reach(&found?, chat)
    }

    /// The way to the project's machine, or `None` when it was stopped.
    pub async fn find(&self, project: &Project, chat: &str) -> Result<Option<Away>> {
        let active = active().await?;
        let Some((name, _)) = active.into_iter().find(|(_, parent)| *parent == project.id) else { return Ok(None) };
        let away = reach(&name, chat)?;
        away.prepare().await?;
        Ok(Some(away))
    }

    async fn find_or_rent(&self, project: &Project) -> Result<String> {
        let say = |note: &str| self.note(&project.id, |machine| machine.note = Some(note.into()));
        say("Looking for the project's machine…");
        let active = active().await?;
        super::mirror::forget_all_but(&active.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), &project.id);
        let (name, connected) = match active.into_iter().find(|(_, parent)| *parent == project.id) {
            Some((name, _)) => (name, true),
            None => {
                say("Starting a machine…");
                let name = name_for(&project.title);
                let (size, hours, label) = (size(), HOURS.to_string(), plain(&project.title));
                let order = ["create", &name, "--size", &size, "--hours", &hours, "--project", &label, "--parent", &project.id];
                let rented = boat(&order, START_LIMIT).await?;
                self.note(&project.id, |machine| machine.until = until(&rented));
                (name, false)
            }
        };
        let away = reach(&name, "")?;
        if !connected {
            say("Connecting…");
            boat(&["connect", &name], 300).await?;
        }
        let mut hello = say_hello(&away).await;
        if connected && !matches!(&hello, Ok(said) if said["models"] == true) {
            // The way to it is lost when this computer was off or asleep.
            say("Connecting again…");
            boat(&["connect", &name], 300).await?;
            hello = say_hello(&away).await;
        }
        let hello = hello?;
        if hello["git"].is_null() {
            bail!("Git is missing on {name}");
        }
        if hello["models"] == json!(false) {
            bail!("The models can't be reached from {name}");
        }
        self.note(&project.id, |machine| {
            let cores = hello["cores"].as_u64();
            *machine = Machine { name: name.clone(), until: machine.until, cores, note: None, ready: true, seen: Some(Instant::now()) };
        });
        Ok(name)
    }

    /// Rents the machine for longer when its time is nearly up. Call this while an agent works there. `last` is what this
    /// said last: another chat can have forgotten the machine meanwhile, because it could not reach it.
    pub async fn keep(&self, project: &str, name: &str, last: Option<DateTime<Utc>>) -> Result<Option<DateTime<Utc>>> {
        let known = self.of(project).filter(|machine| machine.name == name).and_then(|machine| machine.until);
        let ends = known.max(last);
        if ends.is_some_and(|ends| ends - Utc::now() > chrono::Duration::hours(1)) {
            return Ok(ends);
        }
        let ends = until(&boat(&["extend", name, "--hours", &HOURS.to_string()], 120).await?);
        self.known
            .lock()
            .expect("machines lock")
            .values_mut()
            .filter(|machine| machine.name == name)
            .for_each(|machine| machine.until = ends);
        Ok(ends)
    }
}

/// The way to the models can take a moment to open.
async fn say_hello(away: &Away) -> Result<Value> {
    away.prepare().await?;
    let mut said = away.hello().await?;
    for _ in 0..10 {
        if said["models"] == true {
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        said = away.hello().await?;
    }
    Ok(said)
}

fn plain(title: &str) -> String {
    let words = title.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect::<String>();
    let words: Vec<&str> = words.split('-').filter(|word| !word.is_empty()).collect();
    let mut name = words.join("-");
    name.truncate(20);
    let name = name.trim_matches('-');
    if name.is_empty() { "project".into() } else { name.into() }
}

/// A name can't be used twice, also not after its machine is gone.
fn name_for(title: &str) -> String {
    let id = nb_core::new_id("");
    let id: String = id.chars().filter(char::is_ascii_alphanumeric).take(10).collect();
    format!("nb-{}-{id}", plain(title))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_machine_has_a_name_that_boat_takes() {
        assert_eq!(plain("NB Code"), "nb-code");
        assert_eq!(plain("Größe & Maß: das lange Projekt"), "gr-e-ma-das-lange-pr");
        assert_eq!(plain("日本"), "project");
        let name = name_for(&"Long ".repeat(20));
        assert!(name.len() <= 41 && name.chars().all(|c| matches!(c, 'a'..='z' | '0'..='9' | '-')), "{name}");
        assert_ne!(name, name_for(&"Long ".repeat(20)));
    }
}
