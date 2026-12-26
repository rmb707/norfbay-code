//! The servers of other programs on this computer: databases, Docker, a browser that is being debugged. Most let in
//! whoever is on the same computer, so the sandbox closes their ports. What an agent starts itself comes later and stays
//! within reach, and so does what runs in the folder of its project.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

/// The ports that something listens on now, except the `open` ones and those of programs that run in `folder`.
pub(crate) fn of_others(folder: &Path, open: &BTreeSet<u16>) -> io::Result<BTreeSet<u16>> {
    let others = system::listening(folder)?.into_iter().filter(|(port, is_own)| !is_own && !open.contains(port));
    Ok(others.map(|(port, _)| port).collect())
}

/// The ports of this computer that a text names, such as the address of a model server in a settings file.
pub(crate) fn named_in(text: &str) -> impl Iterator<Item = u16> {
    ["localhost:", "127.0.0.1:", "[::1]:"].into_iter().flat_map(move |host| {
        text.match_indices(host).filter_map(move |(at, _)| {
            let rest = &text[at + host.len()..];
            rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
        })
    })
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    /// Each port something listens on, and whether that runs in `folder`.
    pub fn listening(folder: &Path) -> io::Result<Vec<(u16, bool)>> {
        // Only this one shows the services of the system. To a program without a developer's signature, and to whatever
        // that starts, it shows nothing and says that all went well.
        let connections = said_by("/usr/sbin/netstat", &["-anv", "-p", "tcp"])?;
        let own = said_by("/usr/sbin/lsof", &["-nP", "-w", "-iTCP", "-sTCP:LISTEN", "-Fpn"])?;
        let all = connections.lines().filter_map(in_line).chain(in_blocks(&own));
        Ok(all.map(|(port, program)| (port, program.is_some_and(|id| runs_in(id, folder)))).collect())
    }

    fn said_by(program: &str, args: &[&str]) -> io::Result<String> {
        let done = std::process::Command::new(program).args(args).output()?;
        // `lsof` also ends this way when nothing listens.
        if !done.status.success() && !done.stderr.is_empty() {
            return Err(io::Error::other("can't see which programs listen on this computer"));
        }
        Ok(String::from_utf8_lossy(&done.stdout).into_owned())
    }

    /// The ports and programs of lines such as `p71`, `f5`, `n127.0.0.1:5432`: a program and then what it has open.
    pub fn in_blocks(lines: &str) -> impl Iterator<Item = (u16, Option<i32>)> {
        let mut program = None;
        lines.lines().filter_map(move |line| {
            if let Some(id) = line.strip_prefix('p') {
                program = id.parse().ok();
            }
            Some((line.strip_prefix('n')?.rsplit(':').next()?.parse().ok()?, program))
        })
    }

    /// The port and the program of a line such as `tcp4 0 0 127.0.0.1.5432 *.* LISTEN 0 0 131072 131072 some name:123 …`.
    pub fn in_line(line: &str) -> Option<(u16, Option<i32>)> {
        let mut words = line.split_whitespace();
        let port = words.nth(3)?.rsplit('.').next()?.parse().ok()?;
        words.find(|word| *word == "LISTEN")?;
        Some((port, words.find_map(|word| word.rsplit_once(':')?.1.parse().ok())))
    }

    fn runs_in(program: i32, folder: &Path) -> bool {
        // SAFETY: zeros are a valid value, `size` is its length, and the system ends the path with a zero.
        let path = unsafe {
            let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
            let size = size_of::<libc::proc_vnodepathinfo>() as i32;
            if libc::proc_pidinfo(program, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size) != size {
                return false;
            }
            std::ffi::CStr::from_ptr(info.pvi_cdir.vip_path.as_ptr().cast()).to_bytes().to_vec()
        };
        Path::new(std::ffi::OsStr::from_bytes(&path)).starts_with(folder)
    }
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;
    use std::collections::HashSet;

    /// Each port something listens on, and whether that runs in `folder`.
    pub fn listening(folder: &Path) -> io::Result<Vec<(u16, bool)>> {
        let mut table = std::fs::read_to_string("/proc/net/tcp")?;
        // Missing where IPv6 is off.
        table.push_str(&std::fs::read_to_string("/proc/net/tcp6").unwrap_or_default());
        let own = sockets_in(folder);
        Ok(table.lines().filter_map(in_line).map(|(port, socket)| (port, own.contains(socket))).collect())
    }

    /// The port and the socket of a line such as `0: 0100007F:1538 00000000:0000 0A … 1000 0 31415 …`.
    pub fn in_line(line: &str) -> Option<(u16, &str)> {
        const LISTENS: &str = "0A";
        let words: Vec<&str> = line.split_whitespace().collect();
        let port = u16::from_str_radix(words.get(1)?.rsplit(':').next()?, 16).ok()?;
        (words.get(3) == Some(&LISTENS)).then_some((port, *words.get(9)?))
    }

    /// The sockets of the programs that run in `folder`.
    fn sockets_in(folder: &Path) -> HashSet<String> {
        let programs = std::fs::read_dir("/proc").into_iter().flatten().flatten().map(|program| program.path());
        let own = programs.filter(|program| std::fs::read_link(program.join("cwd")).is_ok_and(|cwd| cwd.starts_with(folder)));
        let files = own.filter_map(|program| std::fs::read_dir(program.join("fd")).ok()).flatten().flatten();
        let sockets = files
            .filter_map(|file| std::fs::read_link(file.path()).ok()?.to_str()?.strip_prefix("socket:[")?.strip_suffix(']').map(Into::into));
        sockets.collect()
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod system {
    use super::*;

    pub fn listening(_: &Path) -> io::Result<Vec<(u16, bool)>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_names_ports_of_this_computer() {
        let text = r#"{ "a": "http://localhost:8317/v1", "b": "postgres://me@127.0.0.1:5432", "c": "https://example.com:9000", "d": "[::1]:70000 localhost:x" }"#;
        assert_eq!(named_in(text).collect::<Vec<_>>(), [8317, 5432]);
    }

    #[test]
    fn a_line_says_who_listens() {
        #[cfg(target_os = "macos")]
        for (line, found) in [
            ("tcp4 0 0 127.0.0.1.5432 *.* LISTEN 0 0 131072 131072 postgres:71 00100 00000006 00", Some((5432, Some(71)))),
            ("tcp6 0 0 *.5000 *.* LISTEN 0 0 131072 131072 Some Long Name:2050 00100 00000006 00", Some((5000, Some(2050)))),
            ("tcp4 0 0 10.0.0.2.5432 10.0.0.3.443 ESTABLISHED 0 0 131072 131072 postgres:71 00102", None),
            ("Proto Recv-Q Send-Q  Local Address          Foreign Address        (state)", None),
        ] {
            assert_eq!(system::in_line(line), found, "{line}");
        }
        #[cfg(target_os = "macos")]
        assert_eq!(
            system::in_blocks("p71\nf5\nn127.0.0.1:5432\nf6\nn[::1]:5432\np2050\nf9\nn*:5000\n").collect::<Vec<_>>(),
            [(5432, Some(71)), (5432, Some(71)), (5000, Some(2050))]
        );
        #[cfg(target_os = "linux")]
        for (line, found) in [
            ("0: 0100007F:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 31415 1", Some((5432, "31415"))),
            ("1: 0100007F:1538 0100007F:9C40 01 00000000:00000000 00:00000000 00000000 1000 0 31416 1", None),
            ("sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode", None),
        ] {
            assert_eq!(system::in_line(line), found, "{line}");
        }
    }
}
