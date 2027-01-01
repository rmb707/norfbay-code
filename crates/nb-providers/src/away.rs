//! Another computer that an agent works on, for a chat that shouldn't slow this one down.
//!
//! It is reached with a program such as `ssh`, and everything NB Code does there goes through `away.py`. The agent's
//! input and output come over the same connection, so a chat there works like any other.

use crate::shell;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::future::BoxFuture;
use nb_core::ProviderInstanceConfig;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::process::Command;
use tokio::sync::Notify;

const HELPER: &str = include_str!("away.py");

/// By its content, so that an update of NB Code doesn't meet an older one there.
static HELPER_FILE: LazyLock<String> = LazyLock::new(|| {
    let digest = hex::encode(Sha256::digest(HELPER));
    format!("$HOME/.nb-code/away-{}.py", &digest[..12])
});

/// Settings that tell an agent how to work with NB Code. What names a folder of this computer or holds a key stays here.
const GO_ALONG: [&str; 3] =
    ["CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "CLAUDE_CODE_SKIP_FAST_MODE_ORG_CHECK", "CLAUDE_CODE_DISABLE_AUTO_MEMORY"];

/// What `ssh` ends with when it can't get through, or not any more.
pub(crate) const NOT_REACHED: i32 = 255;

/// Everything an agent starts in a container has this variable, so it can be found and ended there.
const STARTED_BY: &str = "NB_CODE_RUN";
/// The same for whatever the agents of a chat start in its container, and not for what the person does there.
const AGENT_OF: &str = "NB_CODE_AGENT_OF";

/// Which kind of place it is, as far as that changes how it is used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AwayKind {
    /// A machine rented for NB Code alone. Folders have the same path there as here.
    Rented,
    /// The person's own computer, reached with `ssh`. Copies of folders are below `root` there, and everything else on it
    /// is left alone.
    Own { root: String },
    /// A container on this computer. It has the chat's folder under the same path. `run` is this one reply.
    Container { docker: String, run: String },
}

/// The connection went away while the agent worked, so nobody knows its answer.
#[derive(Debug)]
pub struct Lost(pub String);

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "The connection to {} was lost.", self.0)
    }
}

impl std::error::Error for Lost {}

/// Keeps both folders the same around each command, for a model whose other tools change the files on this computer.
/// One command at a time: another one would find the files of the first half done.
pub struct Courier {
    pub carry: Box<dyn Fn() -> BoxFuture<'static, Result<()>> + Send + Sync>,
    pub one_at_a_time: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for Courier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Courier")
    }
}

#[derive(Clone, Debug)]
pub struct Away {
    /// What the person calls it, such as "Boat".
    pub label: String,
    /// The computer or container, and the chat whose folder is there.
    pub name: String,
    pub chat: String,
    /// The program that runs a command there, with everything that goes before the command.
    pub shell: Vec<String>,
    /// Told when the computer is being stopped, which can take minutes in which the agent gets no answers.
    pub gone: Arc<Notify>,
    pub kind: AwayKind,
    pub courier: Option<Arc<Courier>>,
}

/// Ends once the computer is gone, and never without one.
pub(crate) async fn is_gone(away: Option<&Away>) {
    match away {
        Some(away) => away.gone.notified().await,
        None => std::future::pending().await,
    }
}

impl Away {
    pub fn container(label: String, name: String, chat: String, docker: String) -> Self {
        let shell = [docker.as_str(), "exec", "-i", &name, "sh", "-lc"].map(String::from).to_vec();
        let kind = AwayKind::Container { docker, run: nb_core::new_id("run") };
        Self { label, name, chat, shell, gone: Arc::default(), kind, courier: None }
    }

    pub fn is_container(&self) -> bool {
        matches!(self.kind, AwayKind::Container { .. })
    }

    /// What a path of this computer is called there.
    pub fn path_there(&self, path: &Path) -> String {
        match &self.kind {
            AwayKind::Own { root } => format!("{root}{}", path.display()),
            AwayKind::Rented | AwayKind::Container { .. } => path.to_string_lossy().into_owned(),
        }
    }

    fn command(&self, script: &str) -> Command {
        let (program, before) = self.shell.split_first().expect("a computer that is reached somehow");
        let mut command = Command::new(program);
        command.args(before).arg(script).kill_on_drop(true);
        command
    }

    /// The command of a provider, for `away`, or else where it is on this computer.
    pub(crate) fn program_of(away: Option<&Self>, provider: &ProviderInstanceConfig) -> Result<PathBuf> {
        match away {
            Some(_) => Ok(provider.driver.cli().context("this agent only works on this computer")?.command.into()),
            None => provider.find_program().map_err(anyhow::Error::msg),
        }
    }

    /// Whether a command-line agent is installed there.
    pub async fn check_cli(&self, name: &str) -> Result<()> {
        let script = format!("command -v {name} >/dev/null 2>&1");
        let script = if self.is_container() { script } else { as_the_person(&format!("{script} || exit 1")) };
        let done = nb_core::running::output(&mut self.command(&script), Duration::from_secs(60)).await;
        if done.as_ref().is_ok_and(|done| done.status.code() == Some(NOT_REACHED)) || done.is_err() {
            return self.heard(done.map(|done| (done.status, done.stderr)));
        }
        if !done?.status.success() {
            bail!("`{name}` is not installed on {}. Install it there, or pick another model or place for this chat.", self.label);
        }
        Ok(())
    }

    /// Whether the computer still answers. A container always does.
    pub async fn answers(&self) -> bool {
        self.is_container()
            || nb_core::running::output(&mut self.command("exit 0"), Duration::from_secs(30)).await.is_ok_and(|done| done.status.success())
    }

    /// Runs a command that a model wrote, in the folder that is `folder` here.
    pub async fn run_shell(&self, command: &str, folder: &Path, limit: Duration) -> Result<shell::Finished> {
        let _turn = match &self.courier {
            Some(courier) => {
                let turn = courier.one_at_a_time.lock().await;
                (courier.carry)().await?;
                Some(turn)
            }
            None => None,
        };
        // What is still at work there when nobody waits for it any more is ended.
        let mut there = self.clone();
        if let AwayKind::Container { run, .. } = &mut there.kind {
            *run = nb_core::new_id("run");
        }
        let mut local = Command::new("sh");
        local.args(["-lc", command]).current_dir(folder);
        let mut leftovers = Leftovers(Some(there.clone()));
        let done = shell::follow(&mut there.run_there(&local, None), limit).await?;
        if !done.timed_out {
            leftovers.0 = None;
        }
        if let Some(courier) = &self.courier {
            (courier.carry)().await?;
        }
        Ok(done)
    }

    /// Runs a command in a container, and ends what that leaves at work there.
    pub async fn check(&self, command: &str, folder: &Path, limit: Duration) -> Result<shell::Finished> {
        let mut leftovers = Leftovers(Some(self.clone()));
        let mut local = Command::new("sh");
        local.args(["-lc", command]).current_dir(folder);
        let done = shell::follow(&mut self.run_there(&local, None), limit).await;
        self.end_run().await;
        leftovers.0 = None;
        Ok(done?)
    }

    /// The words that run a line in its container from a terminal of this computer. `end_run` ends that too.
    pub fn in_terminal(&self, folder: &Path, line: &str) -> Vec<String> {
        let AwayKind::Container { docker, run } = &self.kind else { return Vec::new() };
        let mark = format!("{STARTED_BY}={run}");
        [docker, "exec", "-it", "-w", &self.path_there(folder), "-e", &mark, &self.name, "sh", "-lc", line].map(String::from).to_vec()
    }

    /// Ends what this reply started in its container. Stopping `docker exec` doesn't do that.
    pub async fn end_run(&self) {
        if let AwayKind::Container { run, .. } = &self.kind {
            self.end_all_with(&format!("{STARTED_BY}={run}")).await;
        }
    }

    /// Ends whatever agents started in this container, also in earlier replies.
    pub async fn end_agents(&self) {
        self.end_all_with(&format!("{AGENT_OF}={}", self.chat)).await;
    }

    async fn end_all_with(&self, mark: &str) {
        let AwayKind::Container { docker, .. } = &self.kind else { return };
        let script = format!(
            r#"all() {{ for one in /proc/[0-9]*; do tr '\0' '\n' < $one/environ 2>/dev/null | grep -qx {mark} && echo ${{one#/proc/}}; done; }}
found=$(all); [ -z "$found" ] || {{ kill -TERM $found 2>/dev/null; sleep 2; found=$(all); [ -z "$found" ] || kill -KILL $found 2>/dev/null; }}"#
        );
        let mut command = Command::new(docker);
        command.args(["exec", "-u", "0", &self.name, "sh", "-c", &script]);
        if let Err(e) = nb_core::running::output(&mut command, Duration::from_secs(60)).await {
            tracing::warn!("what ran in {} could not be ended: {e}", self.name);
        }
    }

    /// Puts the helper there. Every rented machine also gets a key to the person's other computers, for which an agent of
    /// NB Code has no use, so that goes first. On a computer of their own, `~/.ssh` is theirs.
    pub async fn prepare(&self) -> Result<()> {
        let tidy = if self.kind == AwayKind::Rented { r#"rm -f "$HOME/.ssh/boat_agent_ed25519" "$HOME/.ssh/config" && "# } else { "" };
        // The person's own shell there may not be one that understands this.
        let script =
            format!(r#"exec sh -c '{tidy}mkdir -p "$HOME/.nb-code" && cat > "{0}.new.$$" && mv "{0}.new.$$" "{0}"'"#, *HELPER_FILE);
        let mut command = self.command(&script);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let done = nb_core::running::start(&mut command)?.output(Some(HELPER.as_bytes()), Duration::from_secs(60)).await;
        self.heard(done.map(|done| (done.status, done.stderr))).context("NB Code could not get it ready")
    }

    /// What is there for an agent.
    pub async fn hello(&self) -> Result<Value> {
        let script = as_the_person(&self.helper("hello", None));
        let done = nb_core::running::output(&mut self.command(&script), Duration::from_secs(60)).await;
        let answer = done.as_ref().map(|done| serde_json::from_slice(&done.stdout).unwrap_or_default()).unwrap_or_default();
        self.heard(done.map(|done| (done.status, done.stderr)))?;
        Ok(answer)
    }

    /// Does `job` there. It reads what it is about from `input`, and what comes out is written to `output`.
    pub async fn call(&self, job: &str, input: File, output: File, limit: Duration) -> Result<()> {
        let mut command = self.command(&self.helper(job, None));
        command.stdin(input).stdout(output).stderr(Stdio::piped());
        let done = nb_core::running::start(&mut command)?.output(None, limit).await;
        self.heard(done.map(|done| (done.status, done.stderr)))
    }

    fn heard(&self, done: std::io::Result<(std::process::ExitStatus, Vec<u8>)>) -> Result<()> {
        let (status, said) = match done {
            Ok(done) => done,
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => bail!("{} doesn't answer: {error}", self.label),
            Err(error) => bail!("{} could not be reached: {error}", self.label),
        };
        if status.success() {
            return Ok(());
        }
        let reason = &last_line(&said);
        if status.code() == Some(NOT_REACHED) {
            bail!("{} could not be reached: {reason}", self.label)
        } else {
            bail!("{}: {reason}", self.label)
        }
    }

    /// The command that starts there what `local` would start here, in the same folder. `config` is where Claude Code keeps
    /// its things here. A rented machine has nothing of its own, so it gets them. Anywhere else the agent has its own sign-in.
    pub(crate) fn run_there(&self, local: &Command, config: Option<&Path>) -> Command {
        let local = local.as_std();
        let args: Vec<_> = std::iter::once(local.get_program()).chain(local.get_args()).map(OsStr::to_string_lossy).collect();
        let named = |name: &OsStr| GO_ALONG.iter().find(|it| name == **it).copied();
        let mut env: BTreeMap<&str, String> =
            local.get_envs().filter_map(|(name, value)| Some((named(name)?, value?.to_string_lossy().into_owned()))).collect();
        let folder = local.get_current_dir().unwrap_or(Path::new("/"));
        if let AwayKind::Container { docker, run } = &self.kind {
            let mut command = Command::new(docker);
            command.args(["exec", "-i", "-w", &self.path_there(folder), "-e", &format!("{STARTED_BY}={run}")]);
            command.args(["-e", &format!("{AGENT_OF}={}", self.chat)]);
            for (name, value) in &env {
                command.args(["-e", &format!("{name}={value}")]);
            }
            // As a login does it, so that an agent installed for the person is found.
            command.args([&self.name, "sh", "-lc", r#"exec "$@""#, "sh"]).args(args.iter().map(|arg| &**arg)).kill_on_drop(true);
            return command;
        }
        if let (AwayKind::Rented, Some(config)) = (&self.kind, config) {
            env.insert("CLAUDE_CONFIG_DIR", config.to_string_lossy().into_owned());
        }
        let about = json!({ "name": self.chat, "folder": folder, "args": args, "env": env });
        self.command(&as_the_person(&self.helper("run", Some(&about))))
    }

    fn helper(&self, job: &str, about: Option<&Value>) -> String {
        let about = about.map(|about| STANDARD.encode(about.to_string())).unwrap_or_default();
        let root = match &self.kind {
            AwayKind::Own { root } => format!(r#"env NB_AWAY_ROOT="{root}" "#),
            _ => String::new(),
        };
        format!(r#"exec {root}python3 "{}" {job} {about}"#, *HELPER_FILE)
    }
}

/// Why a program says that it failed. What Git quotes can be a key, which only all of it shows for certain.
pub fn last_line(said: &[u8]) -> String {
    let said = nb_core::redact_text(&String::from_utf8_lossy(said));
    nb_core::clip(said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("it gave no reason"), 400)
}

/// Ends what a command left behind in its container when nobody waits for it any more.
struct Leftovers(Option<Away>);

impl Drop for Leftovers {
    fn drop(&mut self) {
        if let (Some(away), Ok(runtime)) = (self.0.take().filter(Away::is_container), tokio::runtime::Handle::try_current()) {
            runtime.spawn(async move { away.end_run().await });
        }
    }
}

/// The files in a folder of this computer.
#[derive(Deserialize)]
pub struct Snapshot {
    /// All of them as a Git tree, apart from the ones that stay here.
    pub tree: String,
    /// Those that both computers had and Git is told to ignore by now. From then on they are the person's own.
    pub own: BTreeSet<String>,
}

/// Puts the files into `index`, by the same rules as there. `kept` is the index of the last time. Files in `apart` don't
/// count, nor what is in a folder in there, which ends with a slash.
pub async fn snapshot(folder: &Path, kept: &Path, index: &Path, apart: &BTreeSet<String>) -> Result<Snapshot> {
    // Beside the other one, because that is all it gets to from the sandbox.
    let last = index.with_file_name("last");
    if kept.exists() {
        std::fs::copy(kept, &last)?;
        // Git only compares the content of files that are as new as the index.
        std::fs::File::options().write(true).open(&last)?.set_modified(std::fs::metadata(kept)?.modified()?)?;
    }
    let about = json!({ "folder": folder, "kept": last, "index": index, "apart": apart });
    let mut python = std::process::Command::new("python3");
    python.args(["-I", "-c", HELPER, "snapshot"]).current_dir(folder);
    let mut command = nb_core::git::guard_inside(python, index.parent().unwrap_or(index), folder).await?;
    // The names can be too many for an argument.
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let started = nb_core::running::start(&mut command).context("Python could not be started")?;
    let done = started.output(Some(about.to_string().as_bytes()), Duration::from_secs(60 * 60)).await?;
    if !done.status.success() {
        bail!("the files could not be read: {}", nb_core::redact_text(String::from_utf8_lossy(&done.stderr).trim()));
    }
    Ok(serde_json::from_slice(&done.stdout)?)
}

/// With what a login sets up there, such as the way to the models. The script has no single quotes.
fn as_the_person(script: &str) -> String {
    format!("exec bash -lc '{script}'")
}

/// Where Claude Code keeps its conversations and the person's instructions on this computer.
pub fn claude_home(provider: &ProviderInstanceConfig) -> Option<std::path::PathBuf> {
    let own = provider.home_path.as_deref().map(std::path::PathBuf::from);
    own.or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from))
        .or_else(|| std::env::home_dir().map(|home| home.join(".claude")))
}

#[cfg(all(test, unix))]
mod tests {
    use super::HELPER;

    /// What `away.py` says about `asks`. Only Windows runs these parts of it for real, but they decide the same anywhere.
    fn python(asks: &str) -> String {
        let code = format!("__name__ = 'away'\n{HELPER}\n{asks}");
        let done = std::process::Command::new("python3").args(["-I", "-c", &code]).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        String::from_utf8_lossy(&done.stdout).trim().to_string()
    }

    #[test]
    fn only_what_an_ended_shell_left_behind_is_ended_on_windows() {
        // 10 is a shell at work, 30 to 32 are what a shell that was ended left, 40 was told to stay and 50 is another chat's.
        let asks = "
parents = {10: 1, 20: 10, 21: 20, 30: 99, 31: 99, 32: 31, 40: 1, 50: 98}
print(sorted(left_behind(parents, {10, 20, 21, 30, 31, 32, 40})))";
        assert_eq!(python(asks), "[30, 31, 32]");
    }

    #[test]
    fn a_number_that_another_program_has_by_now_is_not_ended_on_windows() {
        let asks = "
class Seen(Job):
    def __init__(self): self.now, self.ended = {}, []
    def look(self): return {30: 99, 31: 99}, self.now
    def below(self, programs): return []
    def terminate(self, windows, born=None): self.ended.append((windows, born))

job = Seen()
job.now = {30: (300, 1), 31: (310, 1)}
seen = job.sweep({})
job.now = {30: (300, 1), 31: (310, 2)}
job.sweep(seen)
print(job.ended)";
        assert_eq!(python(asks), "[(300, 1)]");
    }

    #[test]
    fn all_of_a_job_is_ended_even_after_an_error_on_windows() {
        let asks = "
class Broken(Job):
    def __init__(self): self.there, self.ended = [{1, 2}, {3}], []
    def look(self): raise ValueError
    def members(self): return self.there.pop(0) if self.there else set()
    def terminate(self, windows, born=None): self.ended.append(windows)

note_failure = lambda: None
job = Broken()
job.end(0)
print(sorted(job.ended))";
        assert_eq!(python(asks), "[1, 2, 3]");
    }

    #[test]
    fn only_a_closed_pipe_counts_as_a_lost_connection_on_windows() {
        // Stands in for the two Windows libraries: the state is 3 while connected and 4 once the other end is closed.
        let asks = "
state, status, noted = 3, 0, []
class Library:
    def __init__(self, name):
        def handle(fd):
            return 100 + fd
        def query(handle, done, about, size, what):
            assert (handle, size, what) == (101, 40, 24)
            about[8] = state
            return status
        self._get_osfhandle, self.NtQueryInformationFile = handle, query
def missing(name):
    raise OSError(name)
note_failure = lambda: noted.append(1)
ctypes.CDLL = Library
said = [has_hung_up()]
state = 4
said.append(has_hung_up())
status = -1073741790
said.append(has_hung_up())
ctypes.CDLL = missing
said.append(has_hung_up())
print(said, len(noted))";
        assert_eq!(python(asks), "[False, True, False, False] 2");
    }

    #[test]
    fn a_job_that_windows_will_not_list_does_not_count_as_empty() {
        let asks = "
import types
def job(*answers):
    answers = list(answers)
    def query(job, what, found, size, back):
        told, numbers = answers.pop(0) if len(answers) > 1 else answers[0]
        found._obj.listed = len(numbers)
        found._obj.numbers[:len(numbers)] = numbers
        return told
    made = Job.__new__(Job)
    made.job, made.ended = None, []
    made.windows = types.SimpleNamespace(QueryInformationJobObject=query, GetCurrentProcessId=lambda: 7)
    made.terminate = made.ended.append
    made.look = lambda: 1 / 0
    return made

note_failure = lambda: None
print(job((1, [])).members(), job((1, [7, 9])).members(), job((0, [9])).members())
try:
    job((0, [])).members()
except Problem:
    print('unknown')
again = job((0, []), (1, [5]), (1, []))
again.end(0)
print(again.ended)
time.time = iter(range(0, 999, 3)).__next__
try:
    job((0, [])).end(0)
except Problem:
    print('gave up')";
        assert_eq!(python(asks), "set() {9} {9}\nunknown\n[5]\ngave up");
    }

    #[test]
    fn the_connection_is_not_asked_about_while_windows_output_is_being_written() {
        let asks = "
asked = []
has_hung_up = lambda: asked.append(1) or True
data = bytes(range(256)) * 4096
source, feed = os.pipe()
read, write = os.pipe()
out = os.dup(1)
os.dup2(write, 1)
output = Output()
copying = threading.Thread(target=output.copy, args=(os.fdopen(source, 'rb'),))
copying.start()
def send():
    rest = memoryview(data)
    while rest:
        rest = rest[os.write(feed, rest):]
    os.close(feed)
threading.Thread(target=send).start()
# Nobody reads yet: the pipe fills, and the next write waits.
while select.select([], [write], [], 0)[1]:
    time.sleep(0.01)
time.sleep(0.2)
said = [output.is_unheard()]
came = b''
while len(came) < len(data):
    came += os.read(read, 65536)
copying.join()
said.append(output.is_unheard())
os.dup2(out, 1)
print(said, came == data, len(asked))";
        assert_eq!(python(asks), "[False, True] True 1");
    }

    #[test]
    fn what_stays_behind_on_windows_gets_its_output_through_and_outlives_the_connection() {
        use std::io::Read;
        use std::time::{Duration, Instant};
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-away-run"));
        let _removed = nb_core::files::Temporary::at(folder.clone());
        std::fs::create_dir_all(folder.join("work")).unwrap();
        // Stands in for Windows. The watching thread learns of a lost connection before the main one does.
        let stand_ins = r#"
sys.platform = "cygwin"
seen = []
class Job:
    def sweep(self, seen):
        if threading.current_thread() is threading.main_thread():
            write(ROOT + "/winding-down", "")
        return {}
    def end(self, agent):
        os.kill(number_in(ROOT + "/work/stays"), signal.SIGKILL)
        write(ROOT + "/ended", "")
def has_hung_up():
    gone = select.poll()
    # macOS tells nothing to who asks for nothing.
    gone.register(1, select.POLLIN)
    if not gone.poll(0):
        return False
    if threading.current_thread() is threading.main_thread():
        return bool(seen) and time.time() - seen[0] > 0.5
    seen.append(time.time())
    return True
"#;
        // Leaves a program behind that holds its output.
        let agent = "yes 0123456789 | head -c 3000000; sleep 60 2>/dev/null & echo $! > stays; exit 7";
        let job = serde_json::json!({ "name": "chat", "folder": "/work", "args": ["sh", "-c", agent], "env": {} });
        let code = format!("__name__ = 'away'\n{HELPER}\n{stand_ins}\nrun(json.loads(sys.argv[1]))");
        let mut helper = std::process::Command::new("python3")
            .args(["-I", "-c", &code, &job.to_string()])
            .env("HOME", &folder)
            .env("NB_AWAY_ROOT", &folder)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = helper.stdout.take().unwrap();
        let (came, comes) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut bytes = vec![0; 3_000_000];
            came.send(output.read_exact(&mut bytes).map(|()| (bytes, output))).ok();
        });
        let came = comes.recv_timeout(Duration::from_secs(30));
        let until = Instant::now() + Duration::from_secs(30);
        while came.is_ok() && !folder.join("winding-down").exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let wound_down = folder.join("winding-down").exists();
        let (whole, output) = match came {
            Ok(Ok((bytes, output))) => (bytes.iter().eq(b"0123456789\n".iter().cycle().take(3_000_000)), Some(output)),
            _ => (false, None),
        };
        // The connection is lost.
        drop(output);
        let mut status = None;
        let until = Instant::now() + Duration::from_secs(30);
        while status.is_none() && Instant::now() < until {
            status = helper.try_wait().unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        let stays = std::fs::read_to_string(folder.join("work/stays")).unwrap_or_default();
        let alive = std::process::Command::new("kill").args(["-0", stays.trim()]).status().unwrap().success();
        std::process::Command::new("kill").arg(stays.trim()).status().ok();
        helper.kill().ok();
        helper.wait().ok();
        assert!(whole, "output is missing, or changed on the way");
        assert!(wound_down, "the helper didn't get there");
        assert_eq!(status.expect("the helper stayed").code(), Some(7));
        assert!(alive && !folder.join("ended").exists(), "what was told to stay was ended");
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_that_says_nothing_ends_with_the_connection() {
        use std::time::{Duration, Instant};
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-away-lost"));
        let _removed = nb_core::files::Temporary::at(folder.clone());
        std::fs::create_dir_all(folder.join("work")).unwrap();
        // The shell stays, so that there is something below the agent too.
        let agent = "echo $$ > agent; sleep 300 & echo $! > below; wait";
        let job = serde_json::json!({ "name": "chat", "folder": "/work", "args": ["sh", "-c", agent], "env": {} });
        let code = format!("__name__ = 'away'\n{HELPER}\nrun(json.loads(sys.argv[1]))");
        let mut helper = std::process::Command::new("python3")
            .args(["-I", "-c", &code, &job.to_string()])
            .env("HOME", &folder)
            .env("NB_AWAY_ROOT", &folder)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let output = helper.stdout.take().unwrap();
        let pid_in = |name: &str| std::fs::read_to_string(folder.join("work").join(name)).unwrap_or_default().trim().to_string();
        let until = Instant::now() + Duration::from_secs(30);
        while pid_in("below").is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let pids = [pid_in("agent"), pid_in("below")];
        std::thread::sleep(Duration::from_millis(1500));
        let stayed = helper.try_wait().unwrap().is_none();
        drop(output);
        let mut status = None;
        let until = Instant::now() + Duration::from_secs(30);
        while status.is_none() && Instant::now() < until {
            status = helper.try_wait().unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        helper.kill().ok();
        helper.wait().ok();
        let left: Vec<_> = pids
            .iter()
            .filter(|pid| !pid.is_empty() && std::process::Command::new("kill").args(["-9", pid]).status().unwrap().success())
            .collect();
        assert!(pids.iter().all(|pid| !pid.is_empty()), "the agent didn't start");
        assert!(stayed, "it ended while it was still heard");
        assert!(status.is_some(), "the helper stayed");
        assert!(left.is_empty(), "still there: {left:?}");
    }

    #[test]
    fn only_a_broken_pipe_ends_the_copy_on_windows_without_a_note() {
        let asks = "
noted = []
note_failure = lambda: noted.append(1)
def copy(data, into):
    source, feed = os.pipe()
    os.write(feed, data)
    os.close(feed)
    out = os.dup(1)
    os.dup2(into, 1)
    Output().copy(os.fdopen(source, 'rb'))
    os.dup2(out, 1)
read, write = os.pipe()
os.set_blocking(write, False)
filled = 0
with contextlib.suppress(BlockingIOError):
    while True:
        filled += os.write(write, b'-' * 4096)
came = []
def take():
    time.sleep(0.2)
    while sum(map(len, came)) < filled + 5:
        came.append(os.read(read, 65536))
taking = threading.Thread(target=take)
taking.start()
copy(b'words', write)
taking.join(10)
said = [b''.join(came)[filled:], len(noted)]
os.close(read)
copy(b'words', write)
said.append(len(noted))
copy(b'words', os.open(os.devnull, os.O_RDONLY))
said.append(len(noted))
print(said)";
        assert_eq!(python(asks), "[b'words', 0, 0, 1]");
    }
}
