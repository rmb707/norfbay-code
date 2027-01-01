//! The person's own computers that `ssh` reaches: those in their `~/.ssh/config`, or any `user@host`. Keys, passwords and
//! jump hosts are up to `ssh` and that file.

use crate::away::OWN;
use anyhow::{Result, bail};
use nb_core::Thread;
use nb_providers::away::{Away, AwayKind};
use portable_pty::CommandBuilder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

/// Where copies are on such a computer when the person named no other folder, below their home folder.
const FOLDER: &str = ".nb-code/workspaces";

/// The way to one of them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Way {
    /// A name from `~/.ssh/config`, `host` or `user@host`.
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The folder that holds the copies there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

#[derive(Debug, Default, Serialize, PartialEq)]
pub struct Host {
    pub name: String,
    pub address: Option<String>,
    pub user: Option<String>,
}

impl Way {
    pub fn check(&self) -> Result<()> {
        // Otherwise `ssh` would take it for an option, or a shell for more than a name.
        let is_name = |c: char| c.is_alphanumeric() || "@._-:%[]+".contains(c);
        let is_part = |part: &str| !part.is_empty() && !part.starts_with('-');
        if !self.host.split('@').all(is_part) || !self.host.chars().all(is_name) {
            bail!("`{}` is no name of a computer. Use one from ~/.ssh/config, or user@host.", self.host);
        }
        if self.port == Some(0) {
            bail!("A port is a number from 1 to 65535.");
        }
        let is_path = |c: char| !c.is_control() && !"'\"`$\\".contains(c);
        if self.folder.as_deref().is_some_and(|folder| !folder.starts_with('/') || !folder.chars().all(is_path)) {
            bail!("The folder there has to be a whole path, such as /srv/work.");
        }
        Ok(())
    }

    /// The options before a command.
    fn options(&self, chat: &str) -> Result<Vec<String>> {
        let folder = nb_core::nb_home_dir().join("away");
        std::fs::create_dir_all(&folder)?;
        // All calls of a chat to a computer share one connection, because making one takes longer than most of them.
        // `ssh` takes whatever is open there and doesn't ask where it leads.
        let whose = format!("{chat} {} {:?}", self.host, self.port);
        let shared = folder.join(format!("own-{}", &hex::encode(Sha256::digest(whose))[..12]));
        let shared = format!("ControlPath=\"{}\"", shared.display());
        let settings = ["ControlMaster=auto", &shared, "ControlPersist=600", "ConnectTimeout=15", "ServerAliveInterval=15"];
        let more = ["ServerAliveCountMax=4", "BatchMode=yes", "LogLevel=ERROR"];
        let mut options: Vec<String> = settings.iter().chain(&more).flat_map(|it| ["-o".to_string(), it.to_string()]).collect();
        if let Some(own) = config().filter(|_| std::env::var_os("NB_SSH_CONFIG").is_some()) {
            options.extend(["-F".into(), own.to_string_lossy().into_owned()]);
        }
        options.extend(self.port.iter().flat_map(|port| ["-p".to_string(), port.to_string()]));
        options.extend(["--".into(), self.host.clone()]);
        Ok(options)
    }

    fn away(&self, chat: &str, root: String) -> Result<Away> {
        self.check()?;
        Ok(Away {
            label: self.host.clone(),
            name: format!("{OWN}{}{}", self.host, self.port.map(|port| format!(":{port}")).unwrap_or_default()),
            chat: chat.into(),
            shell: [program()].into_iter().chain(self.options(chat)?).collect(),
            gone: Arc::default(),
            kind: AwayKind::Own { root },
            courier: None,
        })
    }

    /// Gets it ready for a chat, and finds out whether everything an agent needs is there.
    pub async fn connect(&self, chat: &str) -> Result<Away> {
        let away = self.away(chat, String::new())?;
        away.prepare().await?;
        let hello = away.hello().await?;
        if hello["git"].is_null() {
            bail!("Git is not installed on {}. Install it there, then try again.", self.host);
        }
        let home = hello["home"].as_str().unwrap_or_default();
        self.away(chat, self.folder.clone().unwrap_or_else(|| format!("{home}/{FOLDER}")).trim_end_matches('/').into())
    }

    /// Runs a Python program there that is no chat's.
    pub fn asking(&self, program_there: &str) -> Result<Command> {
        self.check()?;
        let there = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, program_there);
        let mut command = Command::new(program());
        command.args(self.options("computers")?);
        command.arg(format!(r#"exec bash -lc 'exec python3 -c "import base64;exec(base64.b64decode(\"{there}\"))"'"#));
        Ok(command)
    }

    /// Ends the connection of a chat, if there is one.
    pub async fn disconnect(&self, chat: &str) {
        let Ok(options) = self.options(chat) else { return };
        let mut end = Command::new(program());
        end.args(["-O", "exit"]).args(options);
        let _ = nb_core::running::output(&mut end, Duration::from_secs(10)).await;
    }

    /// A terminal in the chat's copy there, or in the home folder as long as there is none.
    pub fn terminal(&self, thread: &Thread) -> Result<CommandBuilder> {
        self.check()?;
        let mut shell = CommandBuilder::new(program());
        shell.arg("-tt");
        shell.args(self.options(&thread.id)?);
        let root = self.folder.clone().unwrap_or_else(|| format!("$HOME/{FOLDER}"));
        let copy = thread.worktree_path.as_deref().unwrap_or_default().replace(['\'', '"', '`', '$', '\\'], "?");
        // On Windows the login would go to the home folder again, unless it is told to stay.
        let stay = "2>/dev/null && export CHERE_INVOKING=1";
        shell.arg(format!(r#"exec sh -c 'cd "{root}{copy}" {stay}; exec "${{SHELL:-/bin/sh}}" -l'"#));
        Ok(shell)
    }
}

fn program() -> String {
    #[cfg(all(test, unix))]
    return super::testing::folder().join("ssh").to_string_lossy().into_owned();
    #[cfg(not(all(test, unix)))]
    "ssh".into()
}

fn config() -> Option<PathBuf> {
    std::env::var_os("NB_SSH_CONFIG").map(PathBuf::from).or_else(|| std::env::home_dir().map(|home| home.join(".ssh/config")))
}

/// The computers the person has given a name.
pub fn hosts() -> Vec<Host> {
    let mut hosts = Vec::new();
    if let Some(file) = config() {
        read(&file, 0, &mut hosts);
    }
    hosts
}

fn read(file: &Path, depth: u8, hosts: &mut Vec<Host>) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    // The ones that the lines after a `Host` are about.
    let mut current = 0..0;
    for line in text.lines().map(str::trim).filter(|line| !line.starts_with('#')) {
        let Some((key, value)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else { continue };
        let value = value.trim_start_matches([' ', '\t', '=']).trim().trim_matches('"');
        match key.to_ascii_lowercase().as_str() {
            "host" => {
                let start = hosts.len();
                for name in value.split_whitespace().map(|name| name.trim_matches('"')) {
                    let way = Way { host: name.into(), ..Way::default() };
                    if way.check().is_ok() && hosts.iter().all(|host| host.name != name) {
                        hosts.push(Host { name: name.into(), ..Host::default() });
                    }
                }
                current = start..hosts.len();
            }
            "match" => current = 0..0,
            // Like `ssh`, the first one that says it counts.
            "hostname" => {
                hosts[current.clone()].iter_mut().filter(|host| host.address.is_none()).for_each(|host| host.address = Some(value.into()))
            }
            "user" => hosts[current.clone()].iter_mut().filter(|host| host.user.is_none()).for_each(|host| host.user = Some(value.into())),
            "include" if depth < 4 => value.split_whitespace().flat_map(included).for_each(|file| read(&file, depth + 1, hosts)),
            _ => {}
        }
    }
}

/// The files that `Include` names, from the folder of the person's own file. The last part can have a `*`.
fn included(named: &str) -> Vec<PathBuf> {
    let named = named.trim_matches('"');
    let path = match (named.strip_prefix("~/"), std::env::home_dir()) {
        (Some(inside), Some(home)) => home.join(inside),
        _ => config().and_then(|file| Some(file.parent()?.join(named))).unwrap_or_else(|| named.into()),
    };
    let (Some(folder), Some(name)) = (path.parent(), path.file_name().map(|name| name.to_string_lossy().into_owned())) else {
        return Vec::new();
    };
    let Some((start, end)) = name.split_once('*') else { return vec![path] };
    let fits =
        |name: &str| name.len() >= start.len() + end.len() && name.starts_with(start) && name.ends_with(end) && !name.starts_with('.');
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().filter(|file| fits(&file.file_name().to_string_lossy()));
    let mut files: Vec<PathBuf> = files.map(|file| file.path()).filter(|file| file.is_file()).collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_computers_that_have_a_name() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-ssh"));
        std::fs::create_dir_all(folder.join("more.d")).unwrap();
        std::fs::write(folder.join("more.d/one.conf"), "Host gpu\n  HostName=198.51.100.7\n  User ubuntu\n").unwrap();
        std::fs::write(folder.join("more.d/two.txt"), "Host not-this-one\n").unwrap();
        let text = format!(
            "Include {}/more.d/*.conf\n# Host commented\nHost *\n  User everybody\nHost dev \"build\" !not *.example\n  hostname 192.0.2.15\n  User me\nHost dev\n  User later\nMatch all\n  User nobody\n",
            folder.display()
        );
        std::fs::write(folder.join("config"), text).unwrap();
        let mut hosts = Vec::new();
        read(&folder.join("config"), 0, &mut hosts);
        let host =
            |name: &str, address: &str, user: &str| Host { name: name.into(), address: Some(address.into()), user: Some(user.into()) };
        assert_eq!(hosts, [host("gpu", "198.51.100.7", "ubuntu"), host("dev", "192.0.2.15", "me"), host("build", "192.0.2.15", "me")]);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_name_is_never_an_option_or_a_command() {
        let way = |host: &str| Way { host: host.into(), ..Way::default() };
        for host in ["dev", "me@192.0.2.1", "me@[2001:db8::1]"] {
            way(host).check().unwrap();
        }
        for host in ["", "-oProxyCommand=id", "me@-oProxyCommand=id", "@dev", "dev;id", "dev id", "$(id)", "a'b"] {
            assert!(way(host).check().is_err(), "{host}");
        }
        for folder in ["relative", "/a'b", "/$(id)", "/a\nb"] {
            assert!(Way { folder: Some(folder.into()), ..way("dev") }.check().is_err(), "{folder}");
        }
        let options = way("dev").options("chat").unwrap();
        assert_eq!(options[options.len() - 2..], ["--", "dev"]);
    }

    #[test]
    fn a_connection_leads_to_one_computer() {
        let way = |host: &str, port| Way { host: host.into(), port, ..Way::default() };
        let shared = |way: Way, chat: &str| {
            let options = way.options(chat).unwrap();
            options.into_iter().find(|it| it.starts_with("ControlPath=")).unwrap()
        };
        let first = shared(way("dev", None), "computers");
        assert_eq!(shared(way("dev", None), "computers"), first);
        for (other, chat) in [(way("build", None), "computers"), (way("dev", Some(2222)), "computers"), (way("dev", None), "chat")] {
            assert_ne!(shared(other, chat), first);
        }
    }

    #[test]
    fn everything_there_is_below_one_folder() {
        let way = Way { host: "dev".into(), folder: Some("/srv/work".into()), ..Way::default() };
        let away = way.away("chat", "/srv/work".into()).unwrap();
        assert_eq!(away.path_there(Path::new("/home/me/copy")), "/srv/work/home/me/copy");
        assert_eq!(away.name, "ssh:dev");
    }
}
