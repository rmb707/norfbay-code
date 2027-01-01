//! Which folder, chat and helper the programs belong to that NB Code starts. An agent's work can go on in a program that
//! lost its parent, and macOS tells nobody what its own programs were started with. So NB Code writes it into their
//! environment and also remembers it.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::{Child, Command};

/// The folder a program was started in, wherever it goes from there.
pub const FOLDER: &str = "NB_CODE_STARTED_IN";
/// The chat a command belongs to. Unlike `THREAD` it gives NB Code's tools nobody to act for.
pub const CHAT: &str = "NB_CODE_STARTED_FOR";
pub const THREAD: &str = "NB_CODE_THREAD_ID";
pub const LANE: &str = "NB_CODE_LANE_ID";
/// An agent works in this program, even where nothing else says so: one program can work for many chats at once, and what
/// it runs then knows none of them. Without this, its commands would be taken for the person's.
pub const AGENT: &str = "NB_CODE_BY_AGENT";

/// For whom a program works, as far as that is known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Started {
    pub thread: Option<String>,
    pub lane: Option<String>,
    pub folder: Option<PathBuf>,
}

impl Started {
    /// Reads one of the variables above, and leaves out any other.
    pub fn read(&mut self, name: &str, value: &str) {
        match name {
            THREAD | CHAT => self.thread = Some(value.into()),
            LANE => self.lane = Some(value.into()),
            FOLDER => self.folder = Some(value.into()),
            _ => {}
        }
    }

    pub fn is_unknown(&self) -> bool {
        *self == Self::default()
    }
}

struct Remembered {
    started: Started,
    /// Because the system uses numbers again.
    at: SystemTime,
    #[cfg(windows)]
    job: Option<job::Job>,
}

/// By the number of the program, which is also that of its group when it has one of its own.
static PROGRAMS: Mutex<BTreeMap<u32, Remembered>> = Mutex::new(BTreeMap::new());

fn programs() -> MutexGuard<'static, BTreeMap<u32, Remembered>> {
    PROGRAMS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a program and remembers for whom. The one that `command` names in `FOLDER` counts before the folder it runs in.
pub fn start(command: &mut Command) -> std::io::Result<Child> {
    let mut started = Started { folder: command.as_std().get_current_dir().map(Into::into), ..Started::default() };
    for (name, value) in command.as_std().get_envs() {
        if let (Some(name), Some(value)) = (name.to_str(), value.and_then(OsStr::to_str)) {
            started.read(name, value);
        }
    }
    if let Some(folder) = &started.folder {
        command.env(FOLDER, folder);
    }
    let child = spawn(command)?;
    child.id().into_iter().for_each(|id| remember(id, started.clone()));
    Ok(child)
}

#[cfg(not(target_os = "linux"))]
fn spawn(command: &mut Command) -> std::io::Result<Child> {
    command.spawn()
}

/// A program can ask Linux to end it together with its parent, as Grok does. Linux takes the thread that started it for the
/// parent, and the runtime ends its threads when they have nothing to do. Grok was told to end in the middle of its work every few
/// minutes that way. So programs are started by threads that stay as long as NB Code itself.
#[cfg(target_os = "linux")]
fn spawn(command: &mut Command) -> std::io::Result<Child> {
    use std::sync::mpsc::{Sender, channel};
    type Start = Box<dyn FnOnce() + Send>;
    /// Those with nothing to do. There are only as many as programs were ever started at the same moment, so one that waits
    /// for a slow disk holds up no other.
    static STARTERS: Mutex<Vec<Sender<Start>>> = Mutex::new(Vec::new());
    let starters = || STARTERS.lock().unwrap_or_else(PoisonError::into_inner);

    let idle = starters().pop();
    let starter = match idle {
        Some(starter) => starter,
        None => {
            let (starter, work) = channel::<Start>();
            let all = move || work.into_iter().for_each(|start| start());
            std::thread::Builder::new().name("nb-starter".into()).spawn(all)?;
            starter
        }
    };
    let (say, said) = channel();
    let runtime = tokio::runtime::Handle::current();
    let mut given = std::mem::replace(command, Command::new(""));
    let start = move || {
        let _inside = runtime.enter();
        let child = given.spawn();
        let _ = say.send((given, child));
    };
    let gone = || std::io::Error::other("the thread that starts programs is gone");
    starter.send(Box::new(start)).map_err(|_| gone())?;
    let (given, child) = said.recv().map_err(|_| gone())?;
    *command = given;
    starters().push(starter);
    child
}

/// Dead PID sweeps are expensive under high concurrency (`O(P)` `kill(0)` syscalls under the global
/// mutex), so sweep at most once every 30s unless the table grows unexpectedly large.
static LAST_SWEEP_MS: AtomicU64 = AtomicU64::new(0);
const SWEEP_INTERVAL_MS: u64 = 30_000;
const SWEEP_LEN_THRESHOLD: usize = 4096;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn remember(program: u32, started: Started) {
    let new = Remembered {
        started,
        at: SystemTime::now(),
        #[cfg(windows)]
        job: job::Job::around(program),
    };
    let mut programs = programs();
    let now = now_ms();
    let last = LAST_SWEEP_MS.load(Ordering::Relaxed);
    if (programs.len() >= SWEEP_LEN_THRESHOLD || now.saturating_sub(last) >= SWEEP_INTERVAL_MS)
        && LAST_SWEEP_MS.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        #[cfg(unix)]
        programs.retain(|&pid, _| is_there(pid));
        #[cfg(windows)]
        programs.retain(|_, one| one.job.as_ref().is_some_and(|job| !job.is_empty()));
    }
    programs.insert(program, new);
}

/// Removes a finished process from the map immediately so the table stays small without O(P) sweeps.
pub fn forget(program: u32) {
    programs().remove(&program);
}

/// For whom NB Code started this program, or the one that leads its group.
#[cfg(unix)]
pub fn known(program: i32) -> Option<Started> {
    let programs = programs();
    let find = |id: i32| programs.get(&u32::try_from(id).ok()?).map(|one| one.started.clone());
    find(program).or_else(|| find(group_of(program)?))
}

/// For whom NB Code started this program, or the one that it comes from. The number alone says nothing: Windows soon gives it to
/// another program.
#[cfg(windows)]
pub fn known(program: i32) -> Option<Started> {
    let program = job::open(program as u32, windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION)?;
    programs().values().find(|one| one.job.as_ref().is_some_and(|job| job.has(&program))).map(|one| one.started.clone())
}

/// For whom NB Code started the program that had this number, and when. One that began later is another program.
pub fn known_since(program: u32) -> Option<(Started, SystemTime)> {
    programs().get(&program).map(|one| (one.started.clone(), one.at))
}

#[cfg(unix)]
fn group_of(program: i32) -> Option<i32> {
    // SAFETY: only reads a number.
    Some(unsafe { libc::getpgid(program) }).filter(|group| *group > 0)
}

/// The folder a program works in at this moment. Nothing for those of other users.
#[cfg(target_os = "macos")]
pub fn works_in(program: i32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: zeros are a valid value, `size` is its length, and the system ends the path with a zero.
    let path = unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        let size = size_of::<libc::proc_vnodepathinfo>() as i32;
        if libc::proc_pidinfo(program, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) != size {
            return None;
        }
        std::ffi::CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()).to_bytes().to_vec()
    };
    Some(PathBuf::from(OsStr::from_bytes(&path)))
}

#[cfg(target_os = "linux")]
pub fn works_in(program: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{program}/cwd")).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn works_in(_: i32) -> Option<PathBuf> {
    None
}

/// The file a program was started from. Nothing for those of other users.
#[cfg(target_os = "macos")]
pub fn program_of(program: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut path = vec![0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: it writes no more than the length that it is given.
    let length = unsafe { libc::proc_pidpath(program as i32, path.as_mut_ptr().cast(), path.len() as u32) };
    let length = usize::try_from(length).ok().filter(|length| *length > 0)?;
    Some(PathBuf::from(OsStr::from_bytes(&path[..length])))
}

#[cfg(target_os = "linux")]
pub fn program_of(program: u32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{program}/exe")).ok()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn program_of(_: u32) -> Option<PathBuf> {
    None
}

/// The terminal a program was started from: the number of the shell there, also when that is gone.
#[cfg(unix)]
pub fn session_of(program: i32) -> Option<i32> {
    // SAFETY: only reads a number.
    Some(unsafe { libc::getsid(program) }).filter(|session| *session > 0)
}

#[cfg(not(unix))]
pub fn session_of(_: i32) -> Option<i32> {
    None
}

/// Whether the program or something in its group is still there.
#[cfg(unix)]
fn is_there(program: u32) -> bool {
    let id = program as i32;
    // SAFETY: signal 0 only asks whether there is anybody.
    unsafe { libc::kill(id, 0) == 0 || libc::kill(-id, 0) == 0 }
}

/// Windows has no process groups, and who started a program can't be told once that one is gone. What is in a job stays there,
/// with everything it starts.
#[cfg(windows)]
mod job {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
        JobObjectBasicAccountingInformation, QueryInformationJobObject,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    /// With the first program in it. While that is open, Windows gives its number to no other, also when it has ended.
    pub struct Job {
        job: OwnedHandle,
        _program: OwnedHandle,
    }

    pub fn open(program: u32, rights: u32) -> Option<OwnedHandle> {
        // SAFETY: a handle that isn't null is open, and nobody else closes it.
        unsafe {
            let handle = OpenProcess(rights, 0, program);
            (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))
        }
    }

    impl Job {
        /// It only marks them: nothing ends with it.
        pub fn around(program: u32) -> Option<Self> {
            let program = open(program, PROCESS_SET_QUOTA | PROCESS_TERMINATE)?;
            // SAFETY: as in `open`. Without a name and without rights of its own it needs no more.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                let job = (!job.is_null()).then(|| OwnedHandle::from_raw_handle(job))?;
                (AssignProcessToJobObject(job.as_raw_handle(), program.as_raw_handle()) != 0).then_some(Self { job, _program: program })
            }
        }

        pub fn has(&self, program: &OwnedHandle) -> bool {
            let mut is_in = 0;
            // SAFETY: both are open.
            unsafe { IsProcessInJob(program.as_raw_handle(), self.job.as_raw_handle(), &mut is_in) != 0 && is_in != 0 }
        }

        /// Not when Windows doesn't say it.
        pub fn is_empty(&self) -> bool {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            let size = size_of_val(&info) as u32;
            // SAFETY: the job is open, and `size` is that of `info`.
            let told = unsafe {
                let info = (&raw mut info).cast();
                QueryInformationJobObject(self.job.as_raw_handle(), JobObjectBasicAccountingInformation, info, size, std::ptr::null_mut())
            };
            told != 0 && info.ActiveProcesses == 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not a test: the program that the next one starts.
    #[cfg(windows)]
    #[test]
    #[ignore = "waits on purpose"]
    fn stays() {
        std::fs::write(std::env::var_os("SAYS_ITS_NUMBER_IN").unwrap(), std::process::id().to_string()).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(30));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn what_lost_its_parent_is_still_known_and_a_number_alone_is_not() {
        let folder = std::env::temp_dir().join(crate::new_id("nb-started"));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("left");
        let mut shell = Command::new("cmd.exe");
        let test = std::env::current_exe().unwrap();
        shell.raw_arg(format!("/d /c start \"\" /b \"{}\" started::tests::stays --exact --ignored", test.display()));
        shell.current_dir(&folder).env(CHAT, "thr_1").env("SAYS_ITS_NUMBER_IN", &file).stdout(std::process::Stdio::null());
        let mut shell = start(&mut shell).unwrap();
        let number = shell.id().unwrap();
        shell.wait().await.unwrap();
        let left = async || {
            loop {
                match std::fs::read_to_string(&file).unwrap_or_default().parse::<i32>() {
                    Ok(left) => return left,
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
                }
            }
        };
        let left = tokio::time::timeout(std::time::Duration::from_secs(60), left()).await.unwrap();
        let started = Started { thread: Some("thr_1".into()), lane: None, folder: Some(folder.clone()) };
        assert_eq!(known(left), Some(started.clone()));
        assert!(!programs()[&number].job.as_ref().unwrap().is_empty(), "or it would be forgotten");
        // Another program that got the number of the one that is gone, as this one.
        let me = std::process::id();
        programs().insert(me, Remembered { started, at: SystemTime::now(), job: None });
        assert_eq!(known(me as i32), None);
        forget(me);
        let ended = std::process::Command::new("taskkill").args(["/F", "/PID", &left.to_string()]).output().unwrap();
        assert!(ended.status.success());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Not a test: a program that wants to end with its parent, as Grok does.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "waits on purpose"]
    fn ends_with_its_parent() {
        // SAFETY: only sets what happens to this program.
        unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) };
        std::fs::write(std::env::var_os("SAYS_IT_IS_READY_IN").unwrap(), "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(60));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_program_outlives_the_thread_that_asked_for_it() {
        let ready = std::env::temp_dir().join(crate::new_id("nb-started"));
        let (runtime, file) = (tokio::runtime::Handle::current(), ready.clone());
        let asks = move || {
            let _inside = runtime.enter();
            let mut program = Command::new(std::env::current_exe().unwrap());
            program.args(["started::tests::ends_with_its_parent", "--exact", "--ignored"]).env("SAYS_IT_IS_READY_IN", &file);
            let child = start(program.stdout(std::process::Stdio::null()).kill_on_drop(true)).unwrap();
            assert_eq!(program.as_std().get_args().count(), 3, "it can be started again");
            while !file.exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            child
        };
        let mut child = std::thread::spawn(asks).join().unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(1), child.wait()).await;
        assert!(ended.is_err(), "it ended with that thread: {ended:?}");
        child.kill().await.unwrap();
        std::fs::remove_file(ready).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_leaves_its_parent_is_still_known_by_its_group() {
        let folder = std::env::temp_dir().canonicalize().unwrap().join(crate::new_id("nb-started"));
        std::fs::create_dir_all(&folder).unwrap();
        let mut shell = Command::new("/bin/sh");
        shell.args(["-c", "echo \"$NB_CODE_STARTED_IN\" > folder; env -i sleep 30 & echo $! > left"]).current_dir(&folder);
        start(shell.env(CHAT, "thr_1").process_group(0)).unwrap().wait().await.unwrap();
        let said = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap().trim().to_string();
        assert_eq!(said("folder"), folder.to_string_lossy());
        let left: i32 = said("left").parse().unwrap();
        let started = Started { thread: Some("thr_1".into()), lane: None, folder: Some(folder.clone()) };
        assert_eq!(known(left), Some(started));
        // SAFETY: only sends a signal to the program above.
        unsafe { libc::kill(left, libc::SIGKILL) };
        assert_eq!(known(std::process::id() as i32), None);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
