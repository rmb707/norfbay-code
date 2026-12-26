//! Signs what the person commits where an agent works in the sandbox. Git runs in there and doesn't get to their keys, so
//! the commit is made without a signature first. Then the same one is signed outside, in a Git folder that no agent can write
//! to, and takes its place. Its name, which Git makes from what is in it, is another one then.

use super::own_repository::said;
use super::{Place, Setting, Temporary, command, is_on, of_the_users_path, parse, set, without_hooks};
use crate::repository::USUALLY;
use crate::running;
use anyhow::{Context, Result, ensure};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Somebody may have to type a password for the key.
const LIMIT: Duration = Duration::from_secs(300);

tokio::task_local! {
    pub(super) static UNSIGNED: ();
}

/// Does `work`, which makes no more than one commit, and signs that if the person's settings ask for it. Without the
/// signature there is no commit either.
pub async fn signed<T>(dir: &Path, work: impl Future<Output = Result<T>>) -> Result<T> {
    let place = Place::of(dir, USUALLY).await?;
    if place.inside.is_none() {
        return work.await;
    }
    let all = parse(place.list(dir, USUALLY)?.kill_on_drop(true).output().await?)?;
    // An agent can write the project's own. They could choose a key, or have something signed that nobody asked for.
    let asks = all.iter().rfind(|setting| !setting.own && setting.key == "commit.gpgsign");
    if !asks.is_some_and(|setting| is_on(setting.value.as_deref())) {
        return UNSIGNED.scope((), work).await;
    }
    let head = async || ask(dir, &["rev-parse", "--verify", "--quiet", "HEAD"], None).await.unwrap_or_default();
    let before = head().await;
    let done = UNSIGNED.scope((), work).await?;
    let made = head().await;
    if made != before
        && let Err(error) = sign(dir, &all, &before, &made).await
    {
        let is_merge = ask(dir, &["rev-parse", "--verify", "--quiet", &format!("{made}^2")], None).await.is_ok();
        match (before.as_str(), is_merge) {
            ("", _) => ask(dir, &["update-ref", "-d", "HEAD", &made], None).await?,
            // The files go back too, but not what is new in them.
            (_, true) => ask(dir, &["reset", "--quiet", "--keep", &before], None).await?,
            _ => ask(dir, &["update-ref", "HEAD", &before, &made], None).await?,
        };
        return Err(error.context("Nothing was committed, because the commit could not be signed"));
    }
    Ok(done)
}

/// Git in the project, in the sandbox.
async fn ask(dir: &Path, args: &[&str], input: Option<&[u8]>) -> Result<String> {
    let mut git = without_hooks(command(dir, args)).await?;
    git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    said(running::start(&mut git)?.output(Some(input.unwrap_or_default()), LIMIT).await, args[0])
}

async fn sign(dir: &Path, all: &[Setting], before: &str, made: &str) -> Result<()> {
    let read = async |kind: &str, id: &str| -> Result<Vec<u8>> {
        let done = without_hooks(command(dir, &["cat-file", kind, id])).await?.stdin(Stdio::null()).output().await?;
        ensure!(done.status.success(), "{id} could not be read");
        Ok(done.stdout)
    };
    let commit = String::from_utf8(read("commit", made).await?).context("its text isn't in UTF-8")?;
    let (about, message) = commit.split_once("\n\n").context("it has no text")?;
    let named = |what: &str| about.lines().filter_map(|line| line.strip_prefix(what)?.strip_prefix(' ')).collect::<Vec<_>>();
    let (trees, parents) = (named("tree"), named("parent"));
    let tree = *trees.first().context("it has no files")?;
    // Another one took its place meanwhile, which an agent made.
    ensure!(parents.first().copied().unwrap_or_default() == before, "another commit was made at the same time");

    let place = Temporary::new()?;
    let folder = place.path();
    // As the person has it, also when it is only for some folders.
    let key = |setting: &&Setting| !setting.own && (setting.key == "user.signingkey" || setting.key.starts_with("gpg."));
    let settings: Vec<_> = all.iter().filter(key).map(|setting| (setting.key.clone(), setting.value.clone().unwrap_or_default())).collect();
    let git = async |args: &[&str], more: &[(&str, String)], input: &[u8]| {
        let mut git = Command::new("git");
        git.args(args).current_dir(folder).env("GIT_DIR", folder).env("PATH", of_the_users_path());
        set(&mut git, &settings);
        git.envs(more.iter().map(|(name, value)| (name, value)));
        git.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        said(running::start(&mut git.into())?.output(Some(input), LIMIT).await, args[0])
    };
    let format = format!("--object-format={}", if made.len() == 64 { "sha256" } else { "sha1" });
    git(&["init", "--quiet", "--bare", "--template=", &format], &[], b"").await?;
    // Git looks whether they are there, and no further. Their names say what is in them.
    for (kind, id) in std::iter::once(("tree", tree)).chain(parents.iter().map(|parent| ("commit", *parent))) {
        let stored = git(&["hash-object", "-w", "-t", kind, "--stdin", "--literally"], &[], &read(kind, id).await?).await?;
        ensure!(stored == id, "{id} isn't what its name says");
    }

    let mut who = Vec::new();
    for (line, [name, email, date]) in [
        ("author", ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_AUTHOR_DATE"]),
        ("committer", ["GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "GIT_COMMITTER_DATE"]),
    ] {
        let lines = named(line);
        let (person, rest) = lines.first().and_then(|line| line.split_once(" <")).context("it has no author")?;
        let (address, time) = rest.split_once("> ").context("it has no date")?;
        who.extend([(name, person.to_string()), (email, address.to_string()), (date, format!("@{time}"))]);
    }
    let parents: Vec<&str> = parents.iter().flat_map(|parent| ["-p", parent]).collect();
    let signed = git(&[&["commit-tree", "-S"], &parents[..], &["-F", "-", tree]].concat(), &who, message.as_bytes()).await?;
    // To the last byte, because its name depends on that.
    let mut reading = Command::new("git");
    reading.args(["cat-file", "commit", &signed]).current_dir(folder).env("GIT_DIR", folder).env("PATH", of_the_users_path());
    let text = reading.output()?.stdout;
    let stored = ask(dir, &["hash-object", "-w", "-t", "commit", "--stdin"], Some(&text)).await?;
    ensure!(stored == signed, "it could not be stored");
    ask(dir, &["update-ref", "-m", "commit: signed", "HEAD", &signed, made], None).await.map(drop)
}
