//! Reaches other computers for a project where an agent works in the sandbox.
//!
//! Fetching and pushing need the network and the user's keys, so they can't happen in there. They happen in a Git folder of
//! NB Code's own, which no agent can write to. Commits get there and back as packs: Git in the sandbox makes or reads the one
//! end, and names each object after what is in it.

use super::{
    Guard, NO_HOOKS, Place, Setting, Temporary, command, git_lfs, is_plain_ssh, leads_into_a_project, of_the_users_path, parse, set,
    without_hooks,
};
use crate::repository::{Repository, USUALLY, wait_for};
use crate::{files, inside, running};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

/// In NB Code's folder. `sandbox::tidy_up` removes those that nobody used for a week.
pub const FOLDER: &str = "git-remotes";
const LIMIT: Duration = Duration::from_secs(300);
/// Commits both sides have, so that only new ones travel.
const MOST_KNOWN: usize = 2000;
/// Below this many, objects are stored one by one, as `git fetch` does it. A pack for every few would make Git slow.
const FEW: u32 = 100;
const MOST_BYTES: u64 = 16 << 30;
/// Old projects have commits that Git no longer makes this way, and they harm nobody.
const STRICT: &str =
    "--strict=badTimezone=ignore,missingSpaceBeforeDate=ignore,zeroPaddedFilemode=ignore,missingEmail=ignore,missingNameBeforeEmail=ignore";
const PARTIAL: &str = "This project is a partial clone: Git left out files of older commits and gets them when it needs them, which it can't do from the sandbox. To get all of them, run this in a terminal: git fetch --refetch --no-filter origin && git config --unset remote.origin.promisor && git config --unset remote.origin.partialclonefilter";

/// `git fetch` of one branch, such as `+refs/pull/1/head:refs/heads/one`, with the files that Git LFS keeps for it.
pub async fn fetch(dir: &Path, from: &str, what: &str) -> Result<()> {
    let mut own = Own::of(dir).await?;
    let (there, here) = what.trim_start_matches('+').split_once(':').context("nowhere to fetch to")?;
    let way = own.go(from, false, "HEAD").await?;
    // What the project has already doesn't have to come again.
    for base in [here, &format!("refs/remotes/{from}/HEAD"), "HEAD"] {
        if let Ok(commit) = own.in_project(&["rev-parse", "--verify", "--quiet", &format!("{base}^{{commit}}")], None).await {
            own.take(base, &commit).await?;
            break;
        }
    }
    own.forget_branches().await?;
    let to = format!("+{there}:refs/heads/fetched");
    own.git("fetch", &["fetch", "--no-tags", "--no-write-fetch-head", "--", &way.addresses[0], &to]).await?;
    let commit = own.git("rev-parse", &["rev-parse", "--verify", "refs/heads/fetched^{commit}"]).await?;
    if own.has_lfs {
        own.git("lfs fetch", &["lfs", "fetch", &way.addresses[0], &commit]).await?;
        let listed = own.git("lfs ls-files", &["lfs", "ls-files", "--long", &commit]).await?;
        own.carry_files(listed.lines().filter_map(|line| line.split(' ').next()), false)?;
    }
    own.carry(false, &commit).await?;
    own.in_project(&["update-ref", here, &commit], None).await?;
    own.keep(here, &commit).await
}

/// `git push` of a branch to one with the same name. A hook that the user allowed runs before, in the sandbox.
pub async fn push(dir: &Path, remote: &str, branch: &str) -> Result<()> {
    let mut own = Own::of(dir).await?;
    let name = format!("refs/heads/{branch}");
    let way = own.go(remote, true, &name).await?;
    let commit = own.in_project(&["rev-parse", "--verify", &format!("{name}^{{commit}}")], None).await?;
    let tracked = format!("refs/remotes/{remote}/{branch}");
    let before = own.in_project(&["rev-parse", "--verify", "--quiet", &tracked], None).await.unwrap_or_else(|_| "0".repeat(commit.len()));
    own.take(&name, &commit).await?;
    own.forget_branches().await?;
    own.git("update-ref", &["update-ref", &name, &commit]).await?;
    for to in &way.addresses {
        own.ask_hook(remote, to, &format!("{name} {commit} {name} {before}\n")).await?;
        if own.has_lfs {
            let listed = own.git("lfs push", &["-c", "lfs.locksverify=false", "lfs", "push", "--dry-run", to, &name]).await?;
            own.carry_files(listed.lines().filter_map(|line| line.strip_prefix("push ")?.split(' ').next()), true)?;
            own.git("lfs push", &["lfs", "push", to, &name]).await?;
        }
        own.git("push", &["push", "--quiet", "--", to, &format!("{name}:{name}")]).await?;
    }
    own.in_project(&["update-ref", &tracked, &commit], None).await.map(drop)
}

/// Where a remote of a project really is, by what the project sets.
#[derive(Clone)]
struct Way {
    addresses: Vec<String>,
    proxy: Option<String>,
    /// Where Git LFS keeps its files, when that isn't beside the repository.
    lfs: Option<String>,
}

impl Way {
    fn of(all: &[Setting], top: &Path, remote: &str, is_push: bool, lfs: Option<String>) -> Self {
        let named = |what: &str| {
            let mut found = Vec::new();
            for setting in all.iter().filter(|setting| setting.key == format!("remote.{remote}.{what}")) {
                match setting.value.as_deref() {
                    // It makes Git forget those before.
                    Some("") => found.clear(),
                    value => found.extend(value),
                }
            }
            found
        };
        let (addresses, own) = (named("url"), named("pushurl"));
        let is_own = is_push && !own.is_empty();
        let addresses = if is_own { own } else { addresses };
        let addresses = if addresses.is_empty() { vec![remote] } else { addresses };
        let whole = |address: &str| {
            let kinds: &[&str] = if is_push && !is_own { &["pushinsteadof", "insteadof"] } else { &["insteadof"] };
            let instead = kinds.iter().find_map(|kind| in_place_of(address, all, kind)).unwrap_or(address.into());
            // Git takes it from the folder it is started in.
            if is_folder(&instead) { top.join(instead).to_string_lossy().into_owned() } else { instead }
        };
        let proxy = named("proxy").last().map(|proxy| proxy.to_string());
        Self { addresses: addresses.into_iter().map(whole).collect(), proxy, lfs }
    }

    fn digest(&self) -> String {
        hex::encode(Sha256::digest(format!("{:?} {:?} {:?}", self.addresses, self.proxy, self.lfs)))
    }

    /// For the user to read.
    fn text(&self) -> String {
        let mut text = self.addresses.iter().map(|address| without_password(address)).collect::<Vec<_>>().join(" and ");
        if let Some(proxy) = &self.proxy {
            text.push_str(&format!(" through the proxy {}", without_password(proxy)));
        }
        if let Some(lfs) = &self.lfs {
            text.push_str(&format!(", with the files of Git LFS at {}", without_password(lfs)));
        }
        text
    }
}

/// An address that the user is asked about, because it is new in a project where an agent works in the sandbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewWay {
    pub text: String,
    /// Stands for exactly this.
    pub digest: String,
}

/// The last one of each project that NB Code didn't go.
static ASKED: Mutex<BTreeMap<PathBuf, NewWay>> = Mutex::new(BTreeMap::new());
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The ways that the user said yes to, by the Git folder of each project.
type Ways = BTreeMap<PathBuf, BTreeSet<String>>;

fn ways_file() -> PathBuf {
    crate::nb_home_dir().join("git-ways.json")
}

pub fn asked(dir: &Path) -> Option<NewWay> {
    if ASKED.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
        return None;
    }
    let history = super::shared_folder(dir).ok()??;
    ASKED.lock().unwrap_or_else(|e| e.into_inner()).get(&history).cloned()
}

/// The user says yes to the way they were asked about.
pub fn allow(dir: &Path, digest: &str) -> Result<()> {
    let history = super::shared_folder(dir)?.context("this folder is not in a Git repository")?;
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if asked.get(&history).is_none_or(|asked| asked.digest != digest) {
        bail!("This address has changed again. Look at it once more.");
    }
    add_ways(&history, [digest.to_string()])?;
    asked.remove(&history);
    Ok(())
}

fn add_ways(history: &Path, ways: impl IntoIterator<Item = String>) -> Result<()> {
    let _lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut all: Ways = files::read(&ways_file());
    all.entry(history.into()).or_default().extend(ways);
    files::write(&ways_file(), &all)
}

/// Notes the project's usual remote addresses once, before its first automatically sandboxed copy runs there.
pub(crate) fn allow_usual_ways_if_new(folder: &Path) -> Result<()> {
    let Some(history) = super::shared_folder(folder)? else { return Ok(()) };
    if files::read::<Ways>(&ways_file()).contains_key(&history) {
        return Ok(());
    }
    allow_usual_ways(folder)
}

/// Before the first agent gets into the sandbox in a project: where its remotes lead by then was no agent's idea.
pub(crate) fn allow_usual_ways(folder: &Path) -> Result<()> {
    let place = Place { inside: None, ..Place::around(folder, wait_for(Repository::of(folder, USUALLY))?) };
    let Some(history) = place.repository.as_ref().map(|repository| repository.common.clone()) else { return Ok(()) };
    let top = place.top.clone();
    let mut listing = place.list(&top, USUALLY)?.into_std();
    let mut lfs = Command::new("git");
    lfs.args(OF_LFS).arg("HEAD:.lfsconfig").current_dir(&top).stdin(Stdio::null());
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || done.send((listing.output(), lfs.output())));
    // A project can name a pipe as one of its settings files, and reading that never ends. A busy computer takes a while, and
    // without this answer every fetch would ask first.
    let (listed, lfs) = wait.recv_timeout(Duration::from_secs(20))?;
    let (all, lfs) = (parse(listed?)?, String::from_utf8_lossy(&lfs?.stdout).into_owned());
    let remotes = all.iter().filter_map(|setting| setting.key.strip_prefix("remote.")?.strip_suffix(".url")).collect::<BTreeSet<_>>();
    let ways = remotes.into_iter().flat_map(|remote| {
        let way = |is_push| Way::of(&all, &top, remote, is_push, address_of_lfs(&all, &lfs, remote, is_push));
        [way(false), way(true)]
    });
    // One with a proxy is worth a question all the same: it gets to see what is sent.
    let has_proxy = all.iter().any(|setting| setting.own && is_proxy(&setting.key));
    add_ways(&history, ways.filter(|_| !has_proxy).map(|way| way.digest()))
}

/// Lists the settings for Git LFS that a project has in a file of its own.
const OF_LFS: [&str; 4] = ["config", "--null", "--list", "--blob"];

/// Where the project says that the files of Git LFS are. `file` is what `OF_LFS` lists.
fn address_of_lfs(all: &[Setting], file: &str, remote: &str, is_push: bool) -> Option<String> {
    let in_file =
        |key: &str| file.split('\0').filter_map(|line| line.split_once('\n')).rfind(|(name, _)| *name == key).map(|(_, value)| value);
    let set =
        |key: &str| all.iter().rfind(|setting| setting.key == key).and_then(|setting| setting.value.as_deref()).or_else(|| in_file(key));
    let of = |start: &str, end: &str| {
        let push = is_push.then(|| set(&format!("{start}push{end}"))).flatten();
        push.or_else(|| set(&format!("{start}{end}"))).map(String::from)
    };
    let remote = format!("remote.{remote}.lfs");
    of("lfs.", "url").or_else(|| of(&remote, "url"))
}

/// NB Code's own Git folder for a project.
struct Own {
    folder: PathBuf,
    /// The project's folder with the files, and that of its Git.
    top: PathBuf,
    history: PathBuf,
    /// What counts in the project.
    all: Vec<Setting>,
    /// And here.
    settings: Vec<(String, String)>,
    has_lfs: bool,
    /// Nobody else uses the folder meanwhile.
    _alone: tokio::sync::OwnedMutexGuard<()>,
}

impl Own {
    async fn of(dir: &Path) -> Result<Self> {
        static BUSY: Mutex<BTreeMap<PathBuf, Arc<tokio::sync::Mutex<()>>>> = Mutex::new(BTreeMap::new());
        let place = Place::of(dir, USUALLY).await?;
        let all = parse(place.list(dir, USUALLY)?.kill_on_drop(true).output().await?)?;
        if all.iter().any(|setting| setting.own && (setting.key == "extensions.partialclone" || setting.key.ends_with(".promisor"))) {
            bail!("{PARTIAL}");
        }
        let is_allowed = super::for_the_user(Guard::of(dir, USUALLY)).await?.allowed;
        let history = place.repository.context("this folder is not in a Git repository")?.common;
        let name = hex::encode(Sha256::digest(history.as_os_str().as_encoded_bytes()));
        let folder = crate::nb_home_dir().join(FOLDER).join(&name[..24]);
        let alone = BUSY.lock().unwrap_or_else(|e| e.into_inner()).entry(folder.clone()).or_default().clone();
        let _alone = alone.lock_owned().await;

        let mut own = Self { has_lfs: false, settings: Vec::new(), folder, history, top: place.top, all, _alone };
        own.make().await?;
        let mut listing = own.command(&["config", "--list", "--null", "--show-scope", "--includes"]);
        set(listing.as_std_mut(), &[(super::MARK.into(), String::new())]);
        let here = parse(listing.output().await?)?;
        own.has_lfs = own.all.iter().any(|setting| setting.key.starts_with("filter.lfs.")) && git_lfs(&own.top).is_some();
        own.settings = settings_for(&own.all, &here, is_allowed, &own.top);
        Ok(own)
    }

    /// Settles where `remote` leads. Git isn't told what the project calls it and puts in its place, only this. `at` is the
    /// commit with the settings for Git LFS.
    async fn go(&mut self, remote: &str, is_push: bool, at: &str) -> Result<Way> {
        let file = format!("{at}:.lfsconfig");
        let file = [&OF_LFS[..], &[&file]].concat();
        let file = if self.has_lfs { self.in_project(&file, None).await.unwrap_or_default() } else { String::new() };
        let lfs = address_of_lfs(&self.all, &file, remote, is_push);
        let mut way = Way::of(&self.all, &self.top, remote, is_push, lfs);
        if way.proxy.is_none() {
            // Which of them is for an address, Git knows best.
            let own = self.all.iter().filter(|setting| setting.own && setting.key.starts_with("http.") && is_proxy(&setting.key));
            let own: Vec<_> = own.map(|setting| (setting.key.clone(), setting.value.clone().unwrap_or_default())).collect();
            if !own.is_empty() {
                let mut asking = self.command(&["config", "--get-urlmatch", "http.proxy", &way.addresses[0]]);
                set(asking.as_std_mut(), &[&self.settings[..], &own].concat());
                way.proxy = Some(said(asking.output().await, "config")?).filter(|proxy| !proxy.is_empty());
            }
        }
        for address in &way.addresses {
            let address = said(self.command(&["ls-remote", "--get-url", address]).output().await, "ls-remote")?;
            // One on this computer runs programs of its own when something is pushed to it.
            if on_this_computer(&address).is_some_and(|folder| leads_into_a_project(&folder)) {
                bail!("`{address}` is in a folder that agents work in, so NB Code doesn't use it from outside of their sandbox.");
            }
        }
        // NB Code itself names an address for a pull request.
        let is_as_named = way.addresses == [remote] && way.proxy.is_none() && way.lfs.is_none();
        let digest = way.digest();
        if !is_as_named && !files::read::<Ways>(&ways_file()).get(&self.history).is_some_and(|known| known.contains(&digest)) {
            let text = way.text();
            ASKED.lock().unwrap_or_else(|e| e.into_inner()).insert(self.history.clone(), NewWay { text: text.clone(), digest });
            bail!(
                "This project's Git settings lead to {text}. That is new since an agent works in the sandbox here, so NB Code didn't go there. If it's right, allow it under Changes and try again."
            );
        }
        self.settings.extend(way.proxy.iter().flat_map(|proxy| {
            let addresses = way.addresses.iter().chain(&way.lfs);
            addresses.map(move |address| (format!("http.{address}.proxy"), proxy.clone()))
        }));
        self.settings.extend(way.lfs.iter().map(|lfs| ("lfs.url".into(), lfs.clone())));
        Ok(way)
    }

    /// Makes it when there is none, and anew when the project ends its history somewhere else by now.
    async fn make(&self) -> Result<()> {
        let ends = inside::open_in(&self.history, Path::new("shallow")).and_then(|file| {
            let mut text = String::new();
            file.take(1 << 20).read_to_string(&mut text).map(|_| text)
        });
        let ends: String = ends.unwrap_or_default().lines().filter(|line| is_id(line)).map(|line| format!("{line}\n")).collect();
        let file = self.folder.join("shallow");
        if self.folder.join("HEAD").exists() && std::fs::read_to_string(&file).unwrap_or_default() != ends {
            std::fs::remove_dir_all(&self.folder)?;
        }
        if !self.folder.join("HEAD").exists() {
            std::fs::create_dir_all(&self.folder)?;
            let format = self.in_project(&["rev-parse", "--show-object-format"], None).await?;
            let format = if format == "sha256" { "--object-format=sha256" } else { "--object-format=sha1" };
            self.git("init", &["init", "--quiet", "--bare", "--template=", format]).await?;
            if !ends.is_empty() {
                std::fs::write(file, ends)?;
            }
            // Git LFS would follow a file with settings in the commit that it leads to.
            self.git("symbolic-ref", &["symbolic-ref", "HEAD", "refs/none"]).await?;
        }
        // A Git that was stopped leaves its pack behind.
        for part in std::fs::read_dir(self.folder.join("objects/pack")).into_iter().flatten().flatten() {
            if part.file_name().to_string_lossy().starts_with("tmp_") {
                std::fs::remove_file(part.path())?;
            }
        }
        Ok(File::open(&self.folder)?.set_modified(SystemTime::now())?)
    }

    /// Git in the folder here, with what the project sets for the way to others.
    fn command(&self, args: &[&str]) -> tokio::process::Command {
        let mut git = Command::new("git");
        git.args(args).current_dir(&self.folder).env("GIT_DIR", &self.folder).env("GIT_TERMINAL_PROMPT", "0");
        git.env("PATH", of_the_users_path());
        set(&mut git, &self.settings);
        git.into()
    }

    async fn git(&self, what: &str, args: &[&str]) -> Result<String> {
        let done = said(running::output(&mut self.command(args), LIMIT).await, what);
        // Only these reach another computer, and miss what the project has for that.
        let left = if ["fetch", "push"].iter().any(|way| what.ends_with(way)) { left_behind(&self.all) } else { Vec::new() };
        done.map_err(|error| match &left[..] {
            [] => error,
            left => anyhow::anyhow!(
                "{error:#}\nWhat this project sets for {} doesn't count here, because an agent works in its sandbox. If it is needed, put it in your own Git settings (`git config --global`).",
                left.join(", ")
            ),
        })
    }

    async fn ask(&self, args: &[&str], input: Option<&[u8]>) -> Result<String> {
        let mut git = self.command(args);
        git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        said(running::start(&mut git)?.output(Some(input.unwrap_or_default()), LIMIT).await, args[0])
    }

    /// Git in the project, in the sandbox.
    async fn in_project(&self, args: &[&str], input: Option<&[u8]>) -> Result<String> {
        let mut git = without_hooks(command(&self.top, args)).await?;
        git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        said(running::start(&mut git)?.output(Some(input.unwrap_or_default()), LIMIT).await, args[0])
    }

    async fn ask_side(&self, is_project: bool, args: &[&str], input: &[u8]) -> Result<String> {
        if is_project { self.in_project(args, Some(input)).await } else { self.ask(args, Some(input)).await }
    }

    /// The commits that one side has with everything before them.
    async fn tips(&self, of_project: bool) -> Result<Vec<String>> {
        let count = format!("--count={MOST_KNOWN}");
        let listed = self.ask_side(of_project, &["for-each-ref", &count, "--sort=-creatordate", "--format=%(objectname)"], b"").await?;
        Ok(listed.lines().filter(|id| is_id(id)).map(String::from).collect::<BTreeSet<_>>().into_iter().collect())
    }

    /// Brings a commit of the project here, with all that was before it.
    async fn take(&self, name: &str, commit: &str) -> Result<()> {
        self.carry(true, commit).await?;
        self.keep(name, commit).await
    }

    /// So that next time only what is new has to travel. The names of two branches can differ in ways that a disk doesn't
    /// see, so they aren't used.
    async fn keep(&self, name: &str, commit: &str) -> Result<()> {
        let name = format!("refs/known/{}", hex::encode(Sha256::digest(name)));
        self.git("update-ref", &["update-ref", &name, commit]).await.map(drop)
    }

    async fn forget_branches(&self) -> Result<()> {
        let gone = self.git("for-each-ref", &["for-each-ref", "--format=delete %(refname)", "refs/heads"]).await?;
        self.ask(&["update-ref", "--stdin"], Some(format!("{gone}\n").trim_start().as_bytes())).await.map(drop)
    }

    /// Carries a commit with all that it needs from the project, or to it.
    async fn carry(&self, from_project: bool, commit: &str) -> Result<()> {
        let is_there = async || {
            // Nothing may lead to something that isn't there, also when it came only halfway the last time.
            self.ask_side(!from_project, &["rev-list", "--objects", "--quiet", commit, "--not", "--all"], b"").await
        };
        if is_there().await.is_ok() {
            return Ok(());
        }
        let tips = self.tips(!from_project).await?;
        let tips: String = tips.iter().map(|id| format!("{id}\n")).collect();
        let known = self.ask_side(from_project, &["cat-file", "--batch-check=%(objectname) %(objecttype)"], tips.as_bytes()).await?;
        let known = known.lines().filter_map(|line| line.strip_suffix(" commit")).map(|id| format!("^{id}\n"));
        let wanted = format!("{commit}\n{}", known.collect::<String>());

        let place = Temporary::new()?;
        let mut pack = File::options().read(true).write(true).create_new(true).open(place.join("pack"))?;
        let args = ["pack-objects", "--revs", "--thin", "--stdout", "-q", "--delta-base-offset"];
        let mut packing = if from_project { without_hooks(command(&self.top, &args)).await? } else { self.command(&args) };
        packing.stdin(Stdio::piped()).stdout(pack.try_clone()?).stderr(Stdio::piped());
        said(running::start(&mut packing)?.output(Some(wanted.as_bytes()), LIMIT).await, "pack-objects")?;

        let mut start = [0; 12];
        pack.rewind()?;
        pack.read_exact(&mut start)?;
        pack.rewind()?;
        let is_small = u32::from_be_bytes([start[8], start[9], start[10], start[11]]) < FEW;
        let most = format!("--max-input-size={MOST_BYTES}");
        // What an agent made is taken apart outside of its sandbox.
        let careful: &[&str] =
            &["-c", "core.bigFileThreshold=16m", "-c", "pack.threads=2", "index-pack", "--stdin", "--fix-thin", STRICT, &most];
        let args: &[&str] = if from_project {
            careful
        } else if is_small {
            &["unpack-objects", "-q"]
        } else {
            &["index-pack", "--stdin", "--fix-thin"]
        };
        let mut unpacking = if from_project { self.command(args) } else { without_hooks(command(&self.top, args)).await? };
        unpacking.stdin(pack).stdout(Stdio::null()).stderr(Stdio::piped());
        said(running::start(&mut unpacking)?.output(None, LIMIT).await, "index-pack")?;
        is_there().await.map(drop)
    }

    /// The same for files that Git LFS keeps beside the commits. Each is named after what is in it.
    fn carry_files<'a>(&self, names: impl Iterator<Item = &'a str>, from_project: bool) -> Result<()> {
        for name in names.filter(|name| name.len() == 64 && is_hex(name)).collect::<BTreeSet<_>>() {
            let file = Path::new("lfs/objects").join(&name[..2]).join(&name[2..4]).join(name);
            let (from, to) = if from_project { (&self.history, &self.folder) } else { (&self.folder, &self.history) };
            if inside::open_in(to, &file).is_ok_and(|there| there.metadata().is_ok_and(|there| there.is_file())) {
                continue;
            }
            // Git LFS itself says which ones it misses.
            let Ok(mut from) = inside::open_in(from, &file) else { continue };
            let place = inside::place_to_write_in(to, &file.with_extension(crate::new_id("part")))?;
            let mut copy = place.create()?;
            let (mut digest, mut part) = (Sha256::new(), vec![0; 1 << 16]);
            loop {
                match from.read(&mut part)? {
                    0 => break,
                    read => {
                        digest.update(&part[..read]);
                        copy.write_all(&part[..read])?;
                    }
                }
            }
            if hex::encode(digest.finalize()) == name {
                place.rename_to(&place.beside(name)?)?;
            } else {
                place.remove()?;
                bail!("A file that Git LFS keeps in this project isn't what its name says: {name}");
            }
        }
        Ok(())
    }

    /// Asks the hook of the project or the user about a push, as Git does it.
    async fn ask_hook(&self, remote: &str, to: &str, about: &str) -> Result<()> {
        let place = Temporary::new()?;
        std::fs::write(place.join("pushed"), about)?;
        let given = format!("--to-stdin={}", place.join("pushed").display());
        let args = ["hook", "run", "--ignore-missing", &given, "pre-push", "--", remote, to];
        let mut hook = super::for_the_user(super::command_writing_to(place.path(), &self.top, &args)).await?;
        // Its files are pushed from here.
        hook.env("GIT_LFS_SKIP_PUSH", "1");
        said(running::output(&mut hook, LIMIT).await, "push").map(drop)
    }
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && is_hex(text)
}

/// What a Git printed that has done its work.
pub(super) fn said(done: std::io::Result<std::process::Output>, what: &str) -> Result<String> {
    let done = done.map_err(|error| anyhow::anyhow!("git {what} failed: {error}"))?;
    if !done.status.success() {
        let (error, text) = (String::from_utf8_lossy(&done.stderr), String::from_utf8_lossy(&done.stdout));
        bail!("git {what} failed: {}", if error.trim().is_empty() { text.trim() } else { super::problem(&error) });
    }
    Ok(String::from_utf8_lossy(&done.stdout).trim().into())
}

/// Whether an address of a repository is a path on this computer and not `host:path` or a web address.
fn is_folder(address: &str) -> bool {
    !address.contains("://") && address.split('/').next().is_some_and(|start| !start.contains(':'))
}

/// Where an address leads on this computer, if it does. Git takes no notice of a name in `file://name/folder`.
fn on_this_computer(address: &str) -> Option<PathBuf> {
    let Some(rest) = address.strip_prefix("file://") else { return is_folder(address).then(|| address.into()) };
    let (mut path, mut rest) = (Vec::new(), &rest.as_bytes()[rest.find('/')?..]);
    while let Some((&byte, after)) = rest.split_first() {
        let code = after.get(..2).filter(|code| byte == b'%' && code.iter().all(u8::is_ascii_hexdigit));
        let code = code.and_then(|code| u8::from_str_radix(std::str::from_utf8(code).ok()?, 16).ok());
        path.push(code.unwrap_or(byte));
        rest = &after[if code.is_some() { 2 } else { 0 }..];
    }
    Some(String::from_utf8_lossy(&path).into_owned().into())
}

/// The address with what the project sets in place of its start. What the user sets, Git itself puts there.
fn in_place_of(address: &str, all: &[Setting], kind: &str) -> Option<String> {
    let rules =
        all.iter().filter_map(|setting| Some((setting, setting.key.strip_prefix("url.")?.rsplit_once('.')?, setting.value.as_deref()?)));
    let fits = rules.filter(|(_, (_, what), start)| *what == kind && address.starts_with(start));
    let (setting, (instead, _), start) = fits.max_by_key(|(.., start)| start.len())?;
    setting.own.then(|| format!("{instead}{}", &address[start.len()..]))
}

fn is_proxy(key: &str) -> bool {
    ["http.", "remote."].iter().any(|section| key.starts_with(section)) && key.ends_with(".proxy")
}

/// An address can have a sign-in in it.
fn without_password(address: &str) -> String {
    let Some((start, rest)) = address.split_once("://") else { return address.into() };
    let host = rest.split('/').next().unwrap_or(rest);
    match host.rsplit_once('@') {
        Some((who, _)) => {
            format!("{start}://{}{}", who.split(':').next().map(|name| format!("{name}:…")).unwrap_or_default(), &rest[who.len()..])
        }
        None => address.into(),
    }
}

/// What a project sets for the way to others that doesn't come along: programs, the user's keys and whom to trust.
fn left_behind(all: &[Setting]) -> Vec<&str> {
    let is_one = |key: &str| {
        let last = key.rsplit('.').next().unwrap_or(key);
        key.starts_with("http.") && (last.starts_with("ssl") || last.starts_with("proxyssl") || last == "cookiefile")
            || key.starts_with("credential.") && last == "helper"
    };
    all.iter()
        .filter(|setting| setting.own && is_one(&setting.key))
        .map(|setting| &*setting.key)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// What counts for the project on the way to others and not in the folder here: `all` is what Git lists there, and `here`
/// the same for this one.
fn settings_for(all: &[Setting], here: &[Setting], is_allowed: bool, top: &Path) -> Vec<(String, String)> {
    let pair = |setting: &Setting| (setting.key.clone(), setting.value.clone());
    let mut known: Vec<_> = here.iter().map(pair).collect();
    // Some of the user's own only count in certain folders.
    let users = all.iter().filter(|setting| !setting.own && setting.key != super::MARK).filter(|setting| {
        let same = known.iter().position(|known| *known == pair(setting));
        same.map(|at| known.swap_remove(at)).is_none()
    });
    let users: Vec<_> = users.collect();
    let own = all.iter().filter(|setting| setting.own && travels(&setting.key, setting.value.as_deref(), is_allowed, top));
    let mut settings: Vec<_> =
        users.into_iter().chain(own).map(|setting| (setting.key.clone(), setting.value.clone().unwrap_or("true".into()))).collect();
    settings.extend(super::STAY_OUT.map(|(key, value)| (key.into(), value.into())));
    // The project's and the user's hooks are asked in the sandbox.
    settings.push(("core.hooksPath".into(), NO_HOOKS.into()));
    // It would go on in a folder that is somebody else's turn by then.
    settings.push(("gc.autoDetach".into(), "false".into()));
    if !all.iter().any(|setting| !setting.own && setting.key == "protocol.ext.allow") {
        settings.push(("protocol.ext.allow".into(), "never".into()));
    }
    settings
}

/// Whether a setting of the project counts on the way to others. Where that leads is settled by `go`, and nothing of a project
/// names a program or says whom to trust.
fn travels(key: &str, value: Option<&str>, is_allowed: bool, top: &Path) -> bool {
    let Some((section, rest)) = key.split_once('.') else { return false };
    let last = rest.rsplit('.').next().unwrap_or(rest);
    match section {
        "http" => ["emptyauth", "extraheader", "postbuffer", "proxyauthmethod", "version"].contains(&last),
        "credential" => ["username", "usehttppath"].contains(&last),
        "lfs" => ["access", "locksverify"].contains(&last),
        "core" => key == "core.sshcommand" && is_allowed && value.is_some_and(|value| is_plain_ssh(value, top)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_a_remote_leads_is_worked_out_as_git_does_it() {
        let setting = |own: bool, key: &str, value: &str| Setting { own, key: key.into(), value: Some(value.into()) };
        let all = [
            setting(true, "remote.origin.url", "short:shop"),
            setting(true, "remote.both.url", "short:shop"),
            setting(true, "remote.both.pushurl", "short:mine"),
            setting(true, "remote.both.pushurl", "../here"),
            setting(false, "url.https://users.example/.insteadof", "users:"),
            setting(true, "remote.users.url", "users:shop"),
            setting(true, "url.https://one.example/.insteadof", "short:"),
            setting(true, "url.https://longer.example/.insteadof", "short:mi"),
            setting(true, "url.ssh://git@push.example/.pushinsteadof", "short:"),
        ];
        let way = |remote: &str, is_push| Way::of(&all, Path::new("/work/shop"), remote, is_push, None).addresses;
        assert_eq!(way("origin", false), ["https://one.example/shop"]);
        assert_eq!(way("origin", true), ["ssh://git@push.example/shop"]);
        assert_eq!(way("both", true), ["https://longer.example/ne", "/work/shop/../here"], "one of its own is not for `pushInsteadOf`");
        assert_eq!(way("users", false), ["users:shop"], "Git itself puts in what the user sets");
        assert_eq!(way("https://github.com/o/r", false), ["https://github.com/o/r"]);
    }

    #[test]
    fn a_file_address_is_read_as_git_does_it() {
        let folder = |address: &str| on_this_computer(address).map(|folder| folder.display().to_string());
        for address in ["/work/shop", "file:///work/shop", "file://localhost/work/shop", "file://any.example/work/%73hop"] {
            assert_eq!(folder(address).as_deref(), Some("/work/shop"), "{address}");
        }
        assert_eq!(folder("file:///work/100%/%zz").as_deref(), Some("/work/100%/%zz"));
        for address in ["https://x.example/work", "me@x.example:work", "x.example:work", "ssh://x.example/work"] {
            assert_eq!(folder(address), None, "{address}");
        }
    }

    #[test]
    fn nobody_but_the_user_says_whom_to_trust() {
        let setting = |own: bool, key: &str, value: &str| Setting { own, key: key.into(), value: Some(value.into()) };
        let all = [
            setting(true, "http.sslverify", "false"),
            setting(true, "http.https://x.example/.sslcainfo", "/work/shop/ca.pem"),
            setting(true, "http.proxy", "http://x.example"),
            setting(true, "http.cookiefile", "/etc/passwd"),
            setting(true, "remote.origin.url", "https://x.example/shop"),
            setting(true, "url.https://x.example/.insteadof", "https://github.com/"),
            setting(true, "credential.helper", "!touch owned"),
            setting(true, "http.version", "HTTP/1.1"),
            setting(false, "http.sslcainfo", "/etc/company.pem"),
        ];
        let known = settings_for(&all, &[], true, Path::new("/work/shop"));
        let known: Vec<&str> = known.iter().map(|(key, _)| &**key).filter(|key| !key.starts_with(['c', 'd', 's', 'f', 'p', 'g'])).collect();
        assert_eq!(known, ["http.sslcainfo", "http.version"]);
        let left = ["credential.helper", "http.cookiefile", "http.https://x.example/.sslcainfo", "http.sslverify"];
        assert_eq!(left_behind(&all), left);
        assert_eq!(without_password("https://me:key@x.example/shop"), "https://me:…@x.example/shop");
        assert_eq!(without_password("git@x.example:shop"), "git@x.example:shop");
    }
}
