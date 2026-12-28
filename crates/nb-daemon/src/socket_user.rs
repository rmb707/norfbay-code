//! Which user of this computer opened a connection, and which of the owner's programs. Loopback is open to every account on
//! it, and the daemon runs commands as its owner.

use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub use system::is_other;

/// Who is at the calling end of a connection.
#[derive(Debug, PartialEq)]
pub enum Opener {
    Program(i32),
    /// It has hung up, or it is a program of someone else.
    Gone,
    /// This system doesn't say it of any connection.
    Untold,
}

/// The program that opened the connection between two ports.
pub fn opener(from: u16, to: u16) -> Opener {
    static IS_TOLD: AtomicBool = AtomicBool::new(false);
    match program_of(from, to) {
        Some(program) => Opener::Program(program),
        None if is_told(&IS_TOLD, names_our_own) => Opener::Gone,
        None => Opener::Untold,
    }
}

fn program_of(from: u16, to: u16) -> Option<i32> {
    [0, 10, 40].into_iter().find_map(|pause| {
        // The list can miss one while connections come and go.
        std::thread::sleep(Duration::from_millis(pause));
        system::program_of(from, to)
    })
}

/// Whether this system says it at all, which a connection of our own shows. Only a yes is kept: a list that missed ours once would
/// let through whoever can't be found until NB Code starts again.
fn is_told(known: &AtomicBool, names_our_own: impl FnOnce() -> bool) -> bool {
    static WARNING: Once = Once::new();
    let is_told = known.load(Ordering::Relaxed) || names_our_own();
    known.store(is_told, Ordering::Relaxed);
    if !is_told {
        WARNING.call_once(|| {
            tracing::warn!("this system doesn't say which program opens a connection, so an agent's own commands can't be told from yours");
        });
    }
    is_told
}

fn names_our_own() -> bool {
    let program = || {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let to = listener.local_addr().ok()?.port();
        let client = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).ok()?;
        program_of(client.local_addr().ok()?.port(), to)
    };
    program() == Some(std::process::id() as i32)
}

/// NB Code before all others: a program that it starts holds a copy of its connections for a moment, but didn't open them.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn own_first(programs: impl IntoIterator<Item = i32>) -> impl Iterator<Item = i32> {
    std::iter::once(std::process::id() as i32).chain(programs)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::fd::AsRawFd;
    use std::process::Command;

    #[test]
    fn a_list_that_missed_our_own_connection_once_is_asked_again() {
        let known = AtomicBool::new(false);
        let looks = [false, true].map(|found| is_told(&known, || found));
        assert_eq!(looks, [false, true]);
        assert!(is_told(&known, || panic!("it is known by now")));
    }

    #[cfg(unix)]
    #[test]
    fn a_connection_of_nb_code_stays_its_own_while_a_program_it_started_has_a_copy() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let to = listener.local_addr().unwrap().port();
        let client = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).unwrap();
        let from = client.local_addr().unwrap().port();
        // SAFETY: only lets the next programs keep this one open.
        assert_eq!(unsafe { libc::fcntl(client.as_raw_fd(), libc::F_SETFD, 0) }, 0);
        let mut program = Command::new("sleep").arg("60").spawn().unwrap();
        let me = std::process::id() as i32;
        let while_both = opener(from, to);
        drop(client);
        let after = opener(from, to);
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(while_both, Opener::Program(me));
        // Another test can have started one that has a copy, too.
        assert!(matches!(after, Opener::Program(other) if other != me), "{after:?}");
    }

    #[test]
    fn connections_of_nb_code_stay_its_own_while_many_programs_start() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let to = listener.local_addr().unwrap().port();
        let (me, done) = (std::process::id() as i32, AtomicBool::new(false));
        let wrong: Vec<_> = std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        let program: &[&str] = if cfg!(windows) { &["cmd.exe", "/c", "exit"] } else { &["true"] };
                        Command::new(program[0]).args(&program[1..]).status().unwrap();
                    }
                });
            }
            let look = |_| {
                let client = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).unwrap();
                let _accepted = listener.accept().unwrap();
                opener(client.local_addr().unwrap().port(), to)
            };
            let wrong = (0..300).map(look).filter(|opener| *opener != Opener::Program(me)).collect();
            done.store(true, Ordering::Relaxed);
            wrong
        });
        assert!(wrong.is_empty(), "{wrong:?}");
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::path::PathBuf;
    use std::sync::LazyLock;

    /// The owner's user ID, once a connection of our own has shown that this system names the right user.
    /// `None` turns the check off, so a system that lists sockets differently never locks the owner out.
    static OWNER: LazyLock<Option<u32>> = LazyLock::new(|| {
        let own = || {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
            let to = listener.local_addr().ok()?.port();
            let client = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).ok()?;
            let from = client.local_addr().ok()?.port();
            // SAFETY: always succeeds and touches no memory.
            let me = unsafe { libc::getuid() };
            (socket_users(from, to) == [me]).then_some(me)
        };
        let owner = own();
        if owner.is_none() {
            tracing::warn!("this system doesn't say who opens a connection, so other users of it can reach NB Code");
        }
        owner
    });

    /// Whether someone else opened the connection between two ports.
    pub fn is_other(from: u16, to: u16) -> bool {
        OWNER.is_some_and(|owner| !is_trusted(owner, || socket_users(from, to)))
    }

    /// Trusts the owner, and root because `tailscale serve` runs as root. A connection that is already closed
    /// has no user, and nobody left to answer. The list can miss a row while connections come and go, so an
    /// empty answer is asked for again. So is root's: anyone's connection says root for an instant while it closes.
    fn is_trusted(owner: u32, mut ask: impl FnMut() -> Vec<u32>) -> bool {
        let mut users = || (0..3).map(|_| ask()).find(|users| !users.is_empty()).unwrap_or_default();
        let first = users();
        let trusted = |users: &[u32]| !users.is_empty() && users.iter().all(|user| [owner, 0].contains(user));
        trusted(&first) && (!first.contains(&0) || trusted(&users()))
    }

    fn socket_users(from: u16, to: u16) -> Vec<u32> {
        sockets(from, to).into_iter().map(|(user, _)| user).collect()
    }

    /// Of both kinds: a program of someone else can open one over IPv6 with the ports of one that the owner has over IPv4.
    fn sockets(from: u16, to: u16) -> Vec<(u32, String)> {
        let tables = ["/proc/net/tcp", "/proc/net/tcp6"].into_iter().filter_map(|table| std::fs::read_to_string(table).ok());
        in_tables(tables, from, to)
    }

    fn in_tables(tables: impl Iterator<Item = String>, from: u16, to: u16) -> Vec<(u32, String)> {
        tables.flat_map(|table| sockets_in_proc(&table, from, to)).collect()
    }

    /// One of the owner's programs that has the calling end open.
    pub fn program_of(from: u16, to: u16) -> Option<i32> {
        let open: Vec<_> = sockets(from, to).into_iter().map(|(_, inode)| PathBuf::from(format!("socket:[{inode}]"))).collect();
        if open.is_empty() {
            return None;
        }
        let holds = |file: std::fs::DirEntry| std::fs::read_link(file.path()).is_ok_and(|to| open.contains(&to));
        let programs = std::fs::read_dir("/proc").ok()?.flatten().filter_map(|entry| entry.file_name().to_str()?.parse().ok());
        super::own_first(programs).find(|pid: &i32| std::fs::read_dir(format!("/proc/{pid}/fd")).into_iter().flatten().flatten().any(holds))
    }

    /// The user and inode of the calling end. Rows read `sl local remote state queues timer retransmits uid timeout inode`. A closed socket has
    /// inode 0, and says 0 for its user too.
    fn sockets_in_proc(table: &str, from: u16, to: u16) -> Vec<(u32, String)> {
        let port = |address: &str| u16::from_str_radix(address.rsplit(':').next()?, 16).ok();
        let mention = format!(":{from:04X} ");
        table
            .lines()
            .filter(|row| row.contains(&mention))
            .filter_map(|row| {
                let mut cols = row.split_whitespace();
                let (_sl, Some(local), Some(remote)) = (cols.next(), cols.next(), cols.next()) else { return None };
                if port(local) != Some(from) || port(remote) != Some(to) {
                    return None;
                }
                let user = cols.nth(4)?;
                let inode = cols.nth(1)?;
                if inode == "0" {
                    return None;
                }
                Some((user.parse().ok()?, inode.to_string()))
            })
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::Duration;

        #[test]
        fn only_the_owner_and_root_are_trusted() {
            let trusted = |answers: &[&[u32]]| {
                let mut answers = answers.iter();
                is_trusted(501, || answers.next().map_or(Vec::new(), |users| users.to_vec()))
            };
            assert!(trusted(&[&[501]]));
            assert!(trusted(&[&[], &[501]]), "the list missed it once");
            assert!(trusted(&[&[0], &[0]]), "tailscale serve");
            assert!(!trusted(&[&[502]]));
            assert!(!trusted(&[&[501, 502]]));
            assert!(!trusted(&[]), "a request sent by someone who hung up at once");
            assert!(!trusted(&[&[0]]), "and by someone hanging up during the look");
        }

        #[test]
        fn this_system_names_our_own_connections() {
            assert!(OWNER.is_some());
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let to = listener.local_addr().unwrap().port();
            let client = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).unwrap();
            let from = client.local_addr().unwrap().port();
            assert!(!is_other(from, to));
            drop(client);
            // A program another test is starting can hold on to the connection for a moment.
            let closed = (0..100).any(|_| {
                is_other(from, to) || {
                    std::thread::sleep(Duration::from_millis(20));
                    false
                }
            });
            assert!(closed, "closed before anyone could tell whose it was");
        }

        #[test]
        fn linux_lists_users_by_connection() {
            let table = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1CA9 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 11 1 0 100 0 0 10 0
   1: 0100007F:C350 0100007F:1CA9 01 00000000:00000000 00:00000000 00000000  1001        0 12 1 0 20 4 30 10 -1
   2: 0100007F:1CA9 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 13 1 0 20 4 30 10 -1
   3: 0100007F:C351 0100007F:1CA9 04 00000000:00000000 00:00000000 00000000     0        0 0 1 0 20 4 30 10 -1
";
            assert_eq!(sockets_in_proc(table, 50000, 7337), [(1001, "12".to_string())]);
            assert!(sockets_in_proc(table, 50001, 7337).is_empty(), "a closed socket says root");
        }

        #[test]
        fn someone_elses_connection_over_ipv6_does_not_hide_behind_the_owners_with_the_same_ports() {
            let row = |address: &str, user: u32, inode: u32| {
                format!(
                    "head\n 1: {address}:C350 {address}:1CA9 01 00000000:00000000 00:00000000 00000000 {user} 0 {inode} 1 0 20 4 30 10 -1\n"
                )
            };
            let tables = [row("0100007F", 501, 12), row("00000000000000000000000001000000", 502, 13)];
            let users: Vec<u32> = in_tables(tables.into_iter(), 50000, 7337).into_iter().map(|(user, _)| user).collect();
            assert_eq!(users, [501, 502]);
            assert!(!is_trusted(501, || users.clone()));
        }
    }
}

/// macOS shows a program only its own sockets in the list `netstat` reads. It does name the user of
/// every process, and the sockets of our own user's processes.
#[cfg(target_os = "macos")]
mod system {
    use std::mem::size_of;

    const EVERY_PROCESS: u32 = 1;
    const PROCESSES_OF_USER: u32 = 4;
    const FILES: i32 = 1;
    const SHORT_INFO: i32 = 13;
    const SOCKET_INFO: i32 = 3;
    const SOCKET: u32 = 2;

    /// Whether another person is signed in to this Mac and the connection between two ports isn't from
    /// one of the owner's programs. It could then be `tailscale serve`, whose sockets only root can see,
    /// or that person, so nobody gets the benefit of the doubt.
    pub fn is_other(from: u16, to: u16) -> bool {
        // SAFETY: always succeeds and touches no memory.
        let me = unsafe { libc::getuid() };
        someone_else_is_signed_in(me) && opened_by(me, from, to) == Some(false)
    }

    fn someone_else_is_signed_in(me: u32) -> bool {
        use std::sync::{LazyLock, Mutex};
        use std::time::{Duration, Instant};
        static CACHE: LazyLock<Mutex<Option<(u32, Instant, bool)>>> = LazyLock::new(Mutex::default);
        // Every request asks. Someone who has only just signed in must not get in because nobody was there a moment ago.
        const TTL: Duration = Duration::from_secs(1);
        {
            let guard = CACHE.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((uid, at, val)) = *guard
                && uid == me
                && at.elapsed() < TTL
            {
                return val;
            }
        }
        let val = processes(EVERY_PROCESS, 0).into_iter().filter_map(user_of).any(|user| user != me && is_person(user));
        *CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((me, Instant::now(), val));
        val
    }

    /// System services have lower numbers, and `nobody` is -2.
    fn is_person(user: u32) -> bool {
        (500..=i32::MAX as u32).contains(&user)
    }

    /// Whether one of a user's processes holds the connection. `None` when no other process could be
    /// looked into: a Mac that hides them all must not lock its owner out.
    fn opened_by(user: u32, from: u16, to: u16) -> Option<bool> {
        let mut looked = false;
        let opener = find_program(user, from, to, |process| looked |= process != std::process::id() as i32);
        if opener.is_some() { Some(true) } else { looked.then_some(false) }
    }

    /// One of the owner's programs that has the calling end open.
    pub fn program_of(from: u16, to: u16) -> Option<i32> {
        // SAFETY: always succeeds and touches no memory.
        find_program(unsafe { libc::getuid() }, from, to, |_| ())
    }

    /// `looked_into` hears of each process with a socket that isn't the one.
    fn find_program(user: u32, from: u16, to: u16, mut looked_into: impl FnMut(i32)) -> Option<i32> {
        for process in super::own_first(processes(PROCESSES_OF_USER, user)) {
            for file in files(process) {
                let Some(socket) = socket(process, file) else { continue };
                if connects(&socket, from, to) {
                    return Some(process);
                }
                looked_into(process);
            }
        }
        None
    }

    fn processes(kind: u32, user: u32) -> Vec<i32> {
        // SAFETY: `list` passes a buffer with its own length, or none to ask for the size.
        list(|buffer, size| unsafe { libc::proc_listpids(kind, user, buffer, size) })
    }

    /// `proc_bsdshortinfo` has the user at byte 36.
    fn user_of(process: i32) -> Option<u32> {
        let mut info = [0u32; 16];
        let size = size_of::<[u32; 16]>() as i32;
        // SAFETY: `size` is the length of `info`.
        let read = unsafe { libc::proc_pidinfo(process, SHORT_INFO, 0, info.as_mut_ptr().cast(), size) };
        (read == size).then_some(info[9])
    }

    /// The numbers of a process's open sockets.
    fn files(process: i32) -> Vec<i32> {
        // SAFETY: as in `processes`.
        let files: Vec<[u32; 2]> = list(|buffer, size| unsafe { libc::proc_pidinfo(process, FILES, 0, buffer, size) });
        files.into_iter().filter(|[_, kind]| *kind == SOCKET).map(|[file, _]| file as i32).collect()
    }

    /// A `socket_fdinfo`.
    fn socket(process: i32, file: i32) -> Option<[u32; 198]> {
        let mut info = [0u32; 198];
        let size = size_of::<[u32; 198]>() as i32;
        // SAFETY: `size` is the length of `info`.
        let read = unsafe { libc::proc_pidfdinfo(process, file, SOCKET_INFO, info.as_mut_ptr().cast(), size) };
        (read == size).then_some(info)
    }

    /// Whether a socket is the calling end of a loopback TCP connection between two ports. Its kind is at
    /// byte 256, the remote and local ports at 264 and 268, and the remote address at 296.
    fn connects(socket: &[u32; 198], from: u16, to: u16) -> bool {
        const TCP: u32 = 2;
        let port = |at: usize| u16::from_be(socket[at / 4] as u16);
        let remote = [74, 75, 76, 77].map(|word| u32::from_be(socket[word]));
        let loopback = remote[3] >> 24 == 127 || remote == [0, 0, 0, 1];
        socket[64] == TCP && (port(268), port(264)) == (from, to) && loopback
    }

    /// Fills a list whose size the system gives when asked without a buffer. More may be added in between.
    fn list<T: Default + Clone>(read: impl Fn(*mut libc::c_void, i32) -> i32) -> Vec<T> {
        let room = read(std::ptr::null_mut(), 0).max(0) as usize / size_of::<T>() + 64;
        let mut items = vec![T::default(); room];
        let filled = read(items.as_mut_ptr().cast(), (room * size_of::<T>()) as i32).max(0) as usize;
        items.truncate(filled / size_of::<T>());
        items
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::net::{Ipv4Addr, TcpListener};
        use std::process::{Command, Stdio};

        #[test]
        fn the_owners_other_programs_are_recognized() {
            let me = unsafe { libc::getuid() };
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let to = listener.local_addr().unwrap().port();
            let mut program = Command::new("/usr/bin/nc").args(["127.0.0.1", &to.to_string()]).stdin(Stdio::piped()).spawn().unwrap();
            let (_connection, peer) = listener.accept().unwrap();
            assert_eq!(opened_by(me, peer.port(), to), Some(true));
            assert!(!is_other(peer.port(), to));
            program.kill().unwrap();
            program.wait().unwrap();
            assert_eq!(opened_by(me, peer.port(), to), Some(false));
        }

        #[test]
        fn people_are_told_from_system_services() {
            assert_eq!(user_of(1), Some(0));
            assert_eq!(user_of(std::process::id() as i32), Some(unsafe { libc::getuid() }));
            assert!(is_person(501) && is_person(502));
            assert!(!is_person(0) && !is_person(89) && !is_person(-2i32 as u32));
        }
    }
}

/// Windows names the program at each end of a connection to anyone, but only an administrator hears whose the programs of others are.
#[cfg(windows)]
mod system {
    use crate::private_folder::{user, user_of};
    use crate::processes::windows_proc::{started, ticks_to_utc};
    use chrono::{DateTime, Duration, Utc};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::LazyLock;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_MODULE, MIB_TCPROW_OWNER_MODULE, TCP_TABLE_OWNER_MODULE_CONNECTIONS,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows_sys::Win32::System::Registry::{HKEY_USERS, RegEnumKeyW};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    /// `tailscale serve` runs in this account.
    const SYSTEM: &str = "S-1-5-18";
    /// The clocks of programs and connections needn't agree to the moment.
    const SAME_MOMENT: Duration = Duration::seconds(2);

    static OWNER: LazyLock<Option<String>> = LazyLock::new(|| {
        user().inspect_err(|e| tracing::warn!("Windows doesn't say who runs NB Code, so other users can reach it: {e:#}")).ok()
    });

    /// One end of a connection.
    #[derive(Debug, Clone, Copy)]
    struct End {
        own: (IpAddr, u16),
        other: (IpAddr, u16),
        program: u32,
        since: Option<DateTime<Utc>>,
    }

    impl End {
        /// Whether it is the calling end of a connection between two ports of this computer. Programs that reach other computers
        /// can have the same ports.
        fn calls(&self, from: u16, to: u16) -> bool {
            (self.own.1, self.other.1) == (from, to) && (self.other.0.is_loopback() || self.own.0 == self.other.0)
        }
    }

    /// Whether someone else opened the connection between two ports.
    pub fn is_other(from: u16, to: u16) -> bool {
        OWNER.as_ref().is_some_and(|owner| {
            let users: Vec<_> = openers(from, to).into_iter().map(|(_, user)| user).collect();
            !is_trusted(owner, &users, || is_someone_else_signed_in(owner, &signed_in()))
        })
    }

    /// Trusts the owner, and the system itself because of `tailscale serve`. Nobody says whose the programs of others are, so as
    /// on a Mac such a one is trusted only while no other person is signed in. So is one that has hung up.
    fn is_trusted(owner: &str, users: &[Option<String>], is_someone_else_there: impl FnOnce() -> bool) -> bool {
        if users.iter().flatten().any(|user| user != owner && user != SYSTEM) {
            return false;
        }
        let is_clear = !users.is_empty() && users.iter().all(Option::is_some);
        is_clear || !is_someone_else_there()
    }

    /// One of the owner's programs that has the calling end open.
    pub fn program_of(from: u16, to: u16) -> Option<i32> {
        let owner = OWNER.as_ref()?;
        openers(from, to).into_iter().find(|(_, user)| user.as_ref() == Some(owner)).map(|(program, _)| program as i32)
    }

    /// The programs at the calling end, each with its user where that is known.
    fn openers(from: u16, to: u16) -> Vec<(u32, Option<String>)> {
        let ends = ends().into_iter().filter(|end| end.calls(from, to));
        ends.map(|end| (end.program, user_at(&end))).collect()
    }

    fn user_at(end: &End) -> Option<String> {
        // SAFETY: the handle is only used while it is open.
        unsafe {
            let program = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, end.program);
            if program.is_null() {
                return None;
            }
            let user = started(program).filter(|began| is_same(*began, end.since, Utc::now())).and_then(|_| user_of(program).ok());
            CloseHandle(program);
            user
        }
    }

    /// Whether a program that began then can have opened the connection. When another one goes on with it, Windows still says the
    /// number of the first, which can belong to a third by now. One that begins later than now began before the clock was put back.
    fn is_same(began: DateTime<Utc>, opened: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
        began > now || opened.is_none_or(|opened| began <= opened + SAME_MOMENT)
    }

    /// Both ends of every connection. Of both kinds: a program of someone else can open one over IPv6 with the ports of one that
    /// the owner has over IPv4.
    fn ends() -> Vec<End> {
        let port = |port: u32| u16::from_be(port as u16);
        let four = |address: u32| IpAddr::from(Ipv4Addr::from(u32::from_be(address)));
        let six = |address: [u8; 16]| Ipv6Addr::from(address).to_canonical();
        let since = |ticks: i64| u64::try_from(ticks).ok().filter(|ticks| *ticks > 0).and_then(ticks_to_utc);
        let mut all = table(AF_INET.into(), |row: MIB_TCPROW_OWNER_MODULE| End {
            own: (four(row.dwLocalAddr), port(row.dwLocalPort)),
            other: (four(row.dwRemoteAddr), port(row.dwRemotePort)),
            program: row.dwOwningPid,
            since: since(row.liCreateTimestamp),
        });
        all.extend(table(AF_INET6.into(), |row: MIB_TCP6ROW_OWNER_MODULE| End {
            own: (six(row.ucLocalAddr), port(row.dwLocalPort)),
            other: (six(row.ucRemoteAddr), port(row.dwRemotePort)),
            program: row.dwOwningPid,
            since: since(row.liCreateTimestamp),
        }));
        // A connection that has been closed stays in the list for minutes, and belongs to nobody.
        all.retain(|end| end.program != 0);
        all
    }

    /// The rows of one list. It starts with their number, and `Row` is what this kind of address has there.
    fn table<Row: Copy>(kind: u32, read: impl Fn(Row) -> End) -> Vec<End> {
        let first = size_of::<u32>().next_multiple_of(align_of::<Row>());
        let mut bytes = 64 * 1024;
        // More can be added between two tries.
        for _ in 0..10 {
            let mut list = vec![0u64; (bytes as usize).div_ceil(size_of::<u64>())];
            bytes = size_of_val(&list[..]) as u32;
            // SAFETY: `bytes` is the length of `list`.
            let said = unsafe { GetExtendedTcpTable(list.as_mut_ptr().cast(), &mut bytes, 0, kind, TCP_TABLE_OWNER_MODULE_CONNECTIONS, 0) };
            match said {
                NO_ERROR => {
                    let room = (size_of_val(&list[..]) - first) / size_of::<Row>();
                    let start = list.as_ptr().cast::<u8>();
                    // SAFETY: the rows lie within `list`, which is aligned for them, and any bytes are a valid row.
                    return unsafe {
                        let count = (*start.cast::<u32>() as usize).min(room);
                        (0..count).map(|at| read(*start.add(first).cast::<Row>().add(at))).collect()
                    };
                }
                ERROR_INSUFFICIENT_BUFFER => bytes += 16 * 1024,
                _ => break,
            }
        }
        Vec::new()
    }

    /// The accounts whose settings Windows has loaded, which it does for everyone who is signed in or runs something.
    fn signed_in() -> Vec<String> {
        let name = |at: u32| {
            let mut name = [0u16; 256];
            // SAFETY: the length is that of `name`.
            let said = unsafe { RegEnumKeyW(HKEY_USERS, at, name.as_mut_ptr(), name.len() as u32) };
            (said == NO_ERROR).then(|| String::from_utf16_lossy(name.split(|letter| *letter == 0).next().unwrap_or_default()))
        };
        (0..).map_while(name).collect()
    }

    /// People have numbers that start like this, on this computer or in a company. Those of the system's services are shorter.
    fn is_someone_else_signed_in(owner: &str, accounts: &[String]) -> bool {
        let is_person = |account: &str| ["S-1-5-21-", "S-1-12-1-"].iter().any(|start| account.starts_with(start));
        accounts.iter().map(|account| account.trim_end_matches("_Classes")).any(|account| is_person(account) && account != owner)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::net::{TcpListener, TcpStream};
        use std::process::{Command, Stdio};

        const ME: &str = "S-1-5-21-1-2-3-1001";
        const RITA: &str = "S-1-5-21-1-2-3-1002";
        const SERVICE: &str = "S-1-5-20";

        #[test]
        fn another_account_is_told_from_the_owner_and_the_system() {
            let trusted = |users: &[Option<&str>], is_there: bool| {
                let users: Vec<_> = users.iter().map(|user| user.map(String::from)).collect();
                is_trusted(ME, &users, || is_there)
            };
            for is_there in [false, true] {
                assert!(trusted(&[Some(ME)], is_there));
                assert!(trusted(&[Some(SYSTEM)], is_there), "tailscale serve");
                assert!(!trusted(&[Some(RITA)], is_there) && !trusted(&[Some(SERVICE)], is_there));
                assert!(!trusted(&[Some(ME), Some(RITA)], is_there), "the same ports over IPv6");
                assert_eq!(trusted(&[None], is_there), !is_there, "Windows doesn't say whose it is");
                assert_eq!(trusted(&[Some(ME), None], is_there), !is_there);
                assert_eq!(trusted(&[], is_there), !is_there, "it has hung up");
            }
        }

        #[test]
        fn people_are_told_from_system_services() {
            let is_there = |accounts: &[&str]| is_someone_else_signed_in(ME, &accounts.iter().map(|it| it.to_string()).collect::<Vec<_>>());
            let own = format!("{ME}_Classes");
            assert!(!is_there(&[".DEFAULT", "S-1-5-18", "S-1-5-19", SERVICE, "S-1-5-80-1-2-3-4-5", ME, &own]));
            assert!(is_there(&[ME, RITA]));
            assert!(is_there(&["S-1-12-1-1-2-3-4"]), "an account of a company");
            let here = signed_in();
            assert!(here.iter().any(|account| account == SYSTEM), "{here:?}");
        }

        #[test]
        fn only_the_calling_end_on_this_computer_counts() {
            let end = |own: &str, other: &str| {
                let [own, other] = [own, other].map(|end| end.parse::<std::net::SocketAddr>().unwrap());
                End { own: (own.ip(), own.port()), other: (other.ip(), other.port()), program: 8, since: None }
            };
            let calls = |own: &str, other: &str| end(own, other).calls(50000, 7337);
            assert!(calls("127.0.0.1:50000", "127.0.0.1:7337") && calls("[::1]:50000", "[::1]:7337"));
            assert!(calls("100.64.0.9:50000", "100.64.0.9:7337"), "by its own address");
            assert!(!calls("127.0.0.1:7337", "127.0.0.1:50000"), "NB Code's own end");
            assert!(!calls("192.168.1.5:50000", "192.168.1.9:7337"), "an NB Code on another computer");
        }

        #[test]
        fn a_program_that_began_after_the_connection_did_not_open_it() {
            let at = |seconds: i64| DateTime::from_timestamp(1_000_000 + seconds, 0).unwrap();
            assert!(is_same(at(0), Some(at(5)), at(60)) && is_same(at(0), None, at(60)));
            assert!(!is_same(at(30), Some(at(5)), at(60)), "its number is that of another one by now");
            assert!(is_same(at(3600), Some(at(5)), at(60)), "the clock was put back");
        }

        #[test]
        fn the_owners_other_programs_are_recognized() {
            for address in ["127.0.0.1:0", "[::1]:0"] {
                let listener = TcpListener::bind(address).unwrap();
                let to = listener.local_addr().unwrap().port();
                let url = format!("telnet://{}", listener.local_addr().unwrap());
                let mut curl = Command::new(r"C:\Windows\System32\curl.exe");
                let mut program = curl.args(["-s", "-g", &url]).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
                let (connection, peer) = listener.accept().unwrap();
                assert_eq!(program_of(peer.port(), to), Some(program.id() as i32), "{address}");
                assert!(!is_other(peer.port(), to));
                program.kill().unwrap();
                program.wait().unwrap();
                drop(connection);
                assert_eq!(program_of(peer.port(), to), None, "{address}");
            }
        }

        /// The first program can hand its connection to another and end. Windows goes on naming the first.
        #[test]
        fn this_system_names_our_own_connections() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let to = listener.local_addr().unwrap().port();
            let client = TcpStream::connect(("127.0.0.1", to)).unwrap();
            let from = client.local_addr().unwrap().port();
            let end = ends().into_iter().find(|end| end.calls(from, to)).unwrap();
            assert_eq!(end.program, std::process::id());
            assert!(end.since.is_some_and(|since| (Utc::now() - since).abs() < Duration::minutes(1)), "{end:?}");
            assert_eq!(user_at(&end), *OWNER);
            assert_eq!(user_at(&End { since: Some(DateTime::UNIX_EPOCH), ..end }), None);
        }
    }
}
