//! Commands in a copy with a stranger's files, such as a pull request from a fork.
//!
//! Until the user has said yes for the copy, a line runs unasked only when all of it has one small form: plain words and quoted
//! text, and a few programs that look around, each with the options listed here. What could go wrong with anything else isn't
//! worked out. One question per copy is cheap, and one too few is not.

use crate::away::Away;
use crate::permission::{ALLOW, DENY, allow_commands, as_they_are, heed_command, someone_to_ask};
use crate::shell_policy::{COMPUTED, Cmd, VARIABLE, git_parts, named_folders, parse};
use crate::{StreamEvent, ToolContext};
use nb_core::outside::{self, AtWork};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use tokio::sync::mpsc;

/// Said wherever this is asked.
pub(crate) const WHAT_YES_MEANS: &str =
    "A yes lets agents run the code in this copy until new files come in. That code can do everything you can on this computer";

/// Programs that only look, the letters they may get, and their long options. `#` stands for a number, and after an option with a
/// colon comes a value. None of them starts another program or writes a file.
const LOOKS: &[(&str, &str, &str)] = &[
    ("ls", "#aAdFGhlrRstTS", "all color time-style:"),
    ("cat", "Abenstv", ""),
    ("head", "#c:n:q", ""),
    ("tail", "#c:n:qr", ""),
    ("wc", "clmw", ""),
    (
        "grep",
        "#A:B:C:acEe:FHhiIlLm:noPqrsvwx",
        "color count exclude: exclude-dir: files-with-matches ignore-case include: line-number max-count: only-matching word-regexp",
    ),
    (
        "rg",
        "#A:B:C:ce:Fg:HhiIlm:NnoPsSt:T:UuvVwx",
        "color: column context: count count-matches files files-with-matches fixed-strings glob: heading hidden ignore-case iglob: \
         line-number max-count: max-depth: multiline no-heading no-ignore no-line-number only-matching sort: type: type-not: word-regexp",
    ),
    ("cut", "b:c:d:f:s", ""),
    ("jq", "ceMnrs", ""),
    ("pwd", "LP", ""),
    ("true", "", ""),
];

const FIND: &[&str] = &[
    "-empty",
    "-iname",
    "-ipath",
    "-maxdepth",
    "-mindepth",
    "-mtime",
    "-name",
    "-newer",
    "-not",
    "-o",
    "-path",
    "-print",
    "-prune",
    "-size",
    "-type",
];

/// What Git shows of commits and changes.
const HISTORY: (&str, &str) = (
    "#bL:M:n:pqS:sU:w",
    "abbrev-commit all author: cached check color count date: decorate diff-filter: exit-code first-parent follow format: graph grep: \
     histogram ignore-all-space ignore-blank-lines ignore-space-change max-count: merges minimal name-only name-status no-color \
     no-decorate no-ext-diff no-merges no-patch no-renames no-textconv numstat oneline patch pretty quiet raw reverse shortstat since: \
     staged stat summary unified: until: word-diff",
);

const GIT_LOOKS: &[(&str, &str, &str)] = &[
    ("status", "bsu", "branch ignored long porcelain short untracked-files"),
    ("log", HISTORY.0, HISTORY.1),
    ("diff", HISTORY.0, HISTORY.1),
    ("show", HISTORY.0, HISTORY.1),
    ("blame", "L:lsw", "porcelain"),
    ("describe", "", "abbrev always tags"),
    ("grep", "#A:B:C:cEe:FhHiIlLnoPqvwW", "cached count files-with-matches fixed-strings ignore-case line-number untracked word-regexp"),
    ("ls-files", "cdmos", "cached deleted exclude-standard modified others stage"),
    ("ls-tree", "dlr", "name-only"),
    ("merge-base", "a", "all fork-point is-ancestor"),
    ("rev-list", "#n:", "all count first-parent left-right max-count: no-merges not"),
    ("rev-parse", "", "abbrev-ref git-common-dir git-dir is-inside-work-tree short show-prefix show-toplevel verify"),
];

/// The only programs that get a pattern such as `src/*.rs`, because the shell turns it into any number of words, and a stranger
/// chose them. None of their options does any harm.
const TAKE_PATTERNS: &[&str] = &["ls", "cat", "head", "tail", "wc", "grep"];

/// A word, and whether it is a pattern that the shell replaces with the names of files.
type Word = (String, bool);

/// Whether the whole line has the form in which nothing of the files here can run, and nothing is changed.
fn only_looks(line: &str) -> bool {
    commands_in(line).is_some_and(|commands| commands.iter().all(|command| looks(command) && !(cfg!(windows) && leads_away(command))))
}

/// On Windows a path such as `//server/x` signs in to another computer.
fn leads_away(command: &[Word]) -> bool {
    command.iter().any(|(word, _)| word.replace('\\', "/").split('=').any(|part| part.starts_with("//")))
}

/// The commands of a line in the small form. `None` for any other line.
fn commands_in(line: &str) -> Option<Vec<Vec<Word>>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<Word> = None;
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        let is_start = word.is_none();
        if is_start {
            let quiet = ["2>/dev/null", "2> /dev/null", ">/dev/null", "> /dev/null", "1>/dev/null", "2>&1"];
            let after = quiet.iter().find_map(|quiet| rest.strip_prefix(quiet));
            if let Some(after) = after.filter(|after| after.is_empty() || after.starts_with([' ', ';', '|', '\n'])) {
                rest = after;
                continue;
            }
        }
        if c == ' ' {
            commands.last_mut()?.extend(word.take());
            rest = &rest[1..];
            continue;
        }
        if let Some(joint) = ["&&", "||", ";", "|", "\n"].iter().find(|joint| rest.starts_with(**joint)) {
            commands.last_mut()?.extend(word.take());
            rest = &rest[joint.len()..];
            let is_over = rest.trim().is_empty() && matches!(*joint, ";" | "\n");
            // Nothing between two of them is a mistake, unless it is only the end of a line.
            match commands.last()?.is_empty() {
                true if *joint == "\n" => {}
                true => return None,
                false if is_over => break,
                false => commands.push(Vec::new()),
            }
            continue;
        }
        let (text, is_pattern) = word.get_or_insert_default();
        match c {
            '\'' | '"' => {
                let (quoted, after) = rest[1..].split_once(c)?;
                // PowerShell ends a text at these quotation marks too.
                let is_plain = |c: char| c == '\n' || c == '\t' || !c.is_control() && !('\u{2018}'..='\u{201e}').contains(&c);
                if !quoted.chars().all(is_plain) || c == '"' && quoted.contains(['$', '`', '\\']) {
                    return None;
                }
                text.push_str(quoted);
                rest = after;
                continue;
            }
            '*' | '?' => *is_pattern = true,
            // `~` is the home folder at the start of a word, and `=x` the place of a program.
            '~' | '=' | '^' if is_start => return None,
            _ if c.is_alphanumeric() || "_-./,:=@%+~^".contains(c) => {}
            _ => return None,
        }
        text.push(c);
        rest = &rest[c.len_utf8()..];
    }
    commands.last_mut()?.extend(word);
    Some(commands)
}

fn looks(command: &[Word]) -> bool {
    let Some(((program, false), args)) = command.split_first() else { return false };
    let program = ["/usr/bin/", "/bin/"].iter().find_map(|folder| program.strip_prefix(folder)).unwrap_or(program);
    if !TAKE_PATTERNS.contains(&program) && args.iter().any(|(_, is_pattern)| *is_pattern) {
        return false;
    }
    match program {
        "cd" => matches!(args, [(folder, _)] if !folder.starts_with('-')),
        "git" => git_looks(args),
        "gh" => gh_looks(args),
        "echo" => true,
        "find" => args.iter().all(|(arg, _)| !arg.starts_with('-') || FIND.contains(&arg.as_str())),
        "sed" => matches!(args, [(n, _), (script, _), files @ ..] if n == "-n" && prints_lines(script) && has_only(files, "", "")),
        "sort" => has_only(args, "bfhnruVk:t:", ""),
        "uniq" => args.iter().all(|(arg, _)| ["-c", "-d", "-u"].contains(&arg.as_str())),
        // A name can be one of its options, which would take the next one for what to look for.
        "grep"
            if args.iter().any(|(arg, is_pattern)| *is_pattern && arg.starts_with(['*', '?']))
                && !args.iter().any(|(arg, _)| arg == "--") =>
        {
            false
        }
        _ => LOOKS.iter().any(|(name, letters, long)| *name == program && has_only(args, letters, long)),
    }
}

/// Whether a script for `sed` only says which lines to print.
fn prints_lines(script: &str) -> bool {
    script.split(';').all(|part| {
        part.trim()
            .strip_suffix('p')
            .is_some_and(|lines| !lines.is_empty() && lines.chars().all(|c| c.is_ascii_digit() || ",$".contains(c)))
    })
}

fn git_looks(mut args: &[Word]) -> bool {
    loop {
        match args {
            [(option, _), rest @ ..] if option == "--no-pager" => args = rest,
            // In some shells `^` and `~` make a pattern too, whose second word would be the command.
            [(option, _), (folder, _), rest @ ..] if option == "-C" && !folder.starts_with('-') && !folder.contains(['^', '~']) => {
                args = rest;
            }
            _ => break,
        }
    }
    let Some(((sub, _), rest)) = args.split_first() else { return false };
    let words: Vec<&str> = rest.iter().map(|(word, _)| word.as_str()).collect();
    // These make or change something as soon as they get a name.
    match (sub.as_str(), &words[..]) {
        ("branch", [list, ..]) if ["--list", "--contains", "--merged", "--no-merged"].contains(list) => has_only(&rest[1..], "arv", ""),
        ("branch", _) => words.iter().all(|word| ["-a", "-r", "-v", "-vv", "-av", "--show-current", "--all", "--remotes"].contains(word)),
        ("remote", [] | ["-v"]) => true,
        ("remote", ["get-url", name]) => !name.starts_with('-'),
        ("stash" | "worktree", ["list"]) => true,
        // `%G` has a signature looked at by a program that the settings name.
        _ if words.iter().any(|word| word.contains("%G")) => false,
        (sub, _) => GIT_LOOKS.iter().any(|(name, letters, long)| *name == sub && has_only(rest, letters, long)),
    }
}

fn gh_looks(args: &[Word]) -> bool {
    let [(what, _), (sub, _), rest @ ..] = args else { return false };
    let long = match (what.as_str(), sub.as_str()) {
        ("pr", "view") | ("issue", "view") => "comments jq: json: repo:",
        ("pr", "diff") => "color: name-only patch repo:",
        ("pr", "checks" | "list" | "status") | ("issue", "list") => "author: jq: json: label: limit: repo: search: state:",
        _ => return false,
    };
    has_only(rest, "R:q:L:", long)
}

/// Whether every word that could be an option is one of these, also after `--`: another option can have taken that for its value.
/// A pattern is no option, and no value of one.
fn has_only(args: &[Word], letters: &str, long: &str) -> bool {
    let mut args = args.iter();
    while let Some((arg, is_pattern)) = args.next() {
        let Some(option) = arg.strip_prefix('-').filter(|option| !option.is_empty() && arg != "--") else { continue };
        let takes_next = match option.strip_prefix('-') {
            Some(option) => {
                let (name, value) = option.split_once('=').map_or((option, None), |(name, value)| (name, Some(value)));
                let Some(known) = long.split_whitespace().find(|known| known.trim_end_matches(':') == name) else { return false };
                known.ends_with(':') && value.is_none()
            }
            None => match group_takes_next(option, letters) {
                Some(takes_next) => takes_next,
                None => return false,
            },
        };
        if *is_pattern || takes_next && args.next().is_none_or(|(value, is_pattern)| *is_pattern || value.starts_with('-')) {
            return false;
        }
    }
    true
}

/// Whether the value of these letters is the next word. `None` when one of them isn't known.
fn group_takes_next(group: &str, letters: &str) -> Option<bool> {
    for (at, letter) in group.char_indices() {
        let is_known = match letter {
            '#' | ':' => false,
            _ if letter.is_ascii_digit() => letters.contains('#'),
            _ => letters.contains(letter),
        };
        if !is_known {
            return None;
        }
        if letters.contains(&format!("{letter}:")) {
            return Some(at + letter.len_utf8() == group.len());
        }
    }
    Some(false)
}

/// The copies of a stranger's files that need a yes before `command` runs in `folder`.
pub fn outside_copies_run(command: &str, folder: &Path) -> BTreeSet<PathBuf> {
    copies_run(command, folder, false)
}

/// The same for a command that runs after new files may have come in.
pub(crate) fn copies_run_later(command: &str, folder: &Path) -> BTreeSet<PathBuf> {
    copies_run(command, folder, true)
}

fn copies_run(command: &str, folder: &Path, after_new_files: bool) -> BTreeSet<PathBuf> {
    if !outside::are_there() {
        return BTreeSet::new();
    }
    let mut cmds = Vec::new();
    let is_read = parse(command, &Cmd::default(), 0, &mut cmds).is_some();
    let folders = if is_read { named_folders(&cmds, folder) } else { BTreeSet::from([folder.to_path_buf()]) };
    if only_looks(command) && !folders.iter().any(|folder| is_other_repository(folder)) {
        return BTreeSet::new();
    }
    let copies = folders.iter().filter_map(|folder| outside::strangers_copy(folder)).collect();
    if after_new_files || brings_files_unseen(command) || needs_own_yes(command, &copies) {
        return copies;
    }
    copies.into_iter().filter(|copy| outside::unallowed_copy(copy).is_some()).collect()
}

/// Whether Git, started here, comes upon a repository that lies in a stranger's copy as plain files. It would follow the settings
/// in there.
fn is_other_repository(folder: &Path) -> bool {
    let is_one = |folder: &Path| folder.join("HEAD").is_file() && folder.join("objects").is_dir();
    outside::unallowed_copy(folder)
        .is_some_and(|copy| folder.canonicalize().is_ok_and(|folder| folder.ancestors().take_while(|at| **at != copy).any(is_one)))
}

/// Whether this line needs a yes of its own, because it can run files that nobody was asked about: some that it brings in itself, or
/// that it puts in front of a command which still runs.
pub(crate) fn needs_own_yes(command: &str, copies: &BTreeSet<PathBuf>) -> bool {
    brings_new_files(command) && (runs_files(command) || copies.iter().any(|copy| outside::are_running(copy)))
}

/// The copies with a stranger's files that this can run, now or whenever others come in.
pub(crate) fn copies_with_running_files(command: &str, folder: &Path) -> BTreeSet<PathBuf> {
    if runs_files(command) { copies_run(command, folder, true) } else { BTreeSet::new() }
}

/// Whether some part of a line isn't known to run no file of the copy.
fn runs_files(command: &str) -> bool {
    let mut cmds = Vec::new();
    let is_harmless = |cmd: &Cmd| {
        let words: Vec<Word> = cmd.words.iter().map(|word| (word.clone(), word.contains(['*', '?', COMPUTED, VARIABLE]))).collect();
        // A variable can name a program for Git to start, `xargs` adds words that nobody has seen, and what is written can be a file
        // that something else runs.
        let writes = cmd.writes.iter().any(|file| file != "/dev/null");
        cmd.assigns.is_empty() && !cmd.open_ended && !writes && (looks(&words) || only_moves_files(cmd, &words))
    };
    parse(command, &Cmd::default(), 0, &mut cmds).is_none() || !cmds.iter().all(is_harmless)
}

/// Commands of Git that change files and run none of those that they bring in, with their options as above. Hooks and filters are
/// off in such a copy, but some options name a program.
const GIT_MOVES: &[(&str, &str, &str)] = &[
    ("add", "AfNuv", "all force intent-to-add update verbose"),
    ("am", "3ksq", "3way abort continue keep-cr quiet quit signoff skip"),
    ("apply", "3p:Rv", "3way cached check index numstat recount reject reverse stat summary verbose whitespace:"),
    ("branch", "adDfmMqrtu:v", "all delete force list move no-track quiet remotes set-upstream-to: show-current track unset-upstream"),
    ("checkout", "b:B:dfqt", "detach force no-guess no-track orphan: ours quiet theirs track"),
    ("cherry-pick", "m:nsxX:", "abort allow-empty continue mainline: no-commit quit signoff skip strategy-option:"),
    ("clean", "dfnqxX", "dry-run force quiet"),
    ("commit", "aC:F:m:nqs", "all allow-empty amend author: date: file: message: no-edit no-verify quiet reuse-message: signoff"),
    ("fetch", "afkpqtv", "all depth: force no-tags progress prune quiet tags unshallow verbose"),
    (
        "merge",
        "m:nqX:",
        "abort allow-unrelated-histories commit continue ff ff-only message: no-commit no-edit no-ff no-stat no-verify quiet quit \
         squash stat strategy-option:",
    ),
    ("mv", "fknv", "force verbose"),
    (
        "pull",
        "fnpqrtvX:",
        "all allow-unrelated-histories autostash depth: ff ff-only force no-commit no-edit no-ff no-rebase no-stat no-tags prune \
         quiet rebase squash stat strategy-option: tags unshallow verbose",
    ),
    ("push", "dfnquv", "all delete dry-run force force-with-lease no-verify quiet set-upstream tags"),
    ("rebase", "fnqvX:", "abort autostash continue force-rebase no-autostash onto: quiet quit root skip stat strategy-option:"),
    ("remote", "v", "verbose"),
    ("reset", "Nq", "hard keep merge mixed quiet soft"),
    ("restore", "qs:SW", "ours quiet source: staged theirs worktree"),
    ("revert", "m:nsX:", "abort continue mainline: no-commit no-edit quit signoff skip strategy-option:"),
    ("rm", "fnqr", "cached dry-run force quiet"),
    ("stash", "akm:qu", "all include-untracked index keep-index message: quiet staged"),
    ("switch", "c:C:dfqt", "create: detach discard-changes force force-create: guess no-guess no-track orphan: quiet track"),
    ("tag", "adfF:lm:", "annotate delete force list message:"),
    ("worktree", "b:B:dfq", "detach force no-checkout quiet"),
];

/// Whether this runs none of the files that it brings in or that came just before.
fn only_moves_files(cmd: &Cmd, words: &[Word]) -> bool {
    let known = |all: &[(&str, &str, &str)], sub: &str, rest: &[Word]| {
        all.iter().any(|(name, letters, long)| *name == sub && has_only(rest, letters, long))
    };
    let args = words.get(1..).unwrap_or_default();
    match cmd.name().as_deref() {
        Some("git") => {
            let (sub, rest) = git_parts(cmd);
            let (before, rest) = args.split_at(args.len() - rest.len());
            // Settings given on the way can name programs.
            let is_plain = !before.iter().any(|(arg, _)| arg.starts_with("-c") || arg.starts_with("--") && arg != "--no-pager");
            // A file whose name is an option is one.
            is_plain && !args.iter().any(|(_, is_pattern)| *is_pattern) && sub.is_some_and(|sub| known(GIT_MOVES, sub, rest))
        }
        Some("gh") => matches!(args, [(pr, _), (sub, _), rest @ ..] if pr == "pr"
            && known(&[("checkout", "b:fR:", "branch: detach force repo:"), ("co", "b:fR:", "branch: detach force repo:")], sub, rest)),
        Some("patch") => has_only(args, "#bd:Efi:lNp:RstV:", "backup batch directory: dry-run forward input: quiet reverse silent strip:"),
        _ => false,
    }
}

/// Programs that start others and don't wait for them.
const DETACH: &[&str] = &["at", "batch", "crontab", "daemonize", "launchctl", "screen", "start-stop-daemon", "systemd-run", "tmux"];

/// Whether something of a line goes on after the line has ended.
pub(crate) fn goes_on_unseen(command: &str) -> bool {
    let waits = ["&&", ">&", "&>", "<&", "|&"].iter().fold(command.to_string(), |line, joint| line.replace(joint, " "));
    waits.contains('&') || detaches(command)
}

fn detaches(command: &str) -> bool {
    let mut cmds = Vec::new();
    match parse(command, &Cmd::default(), 0, &mut cmds) {
        Some(()) => cmds.iter().any(|cmd| cmd.detached || cmd.name().is_some_and(|name| DETACH.contains(&&*name))),
        None => command.split(|c: char| !c.is_alphanumeric() && c != '-').any(|word| word == "setsid" || DETACH.contains(&word)),
    }
}

/// Whether a line brings in files and doesn't wait until they are there, so that nobody can say when that is.
pub(crate) fn brings_files_unseen(command: &str) -> bool {
    // What `tmux` and the like are told to run is only text here.
    goes_on_unseen(command) && brings_new_files(command) || detaches(command) && can_bring_files(command)
}

/// What an agent is told about such a command.
pub(crate) const WAIT_FOR_FILES: &str = "This did not run: it brings files into this copy, which came from outside, and in the background nobody sees when they are there. Run it again by itself and wait until it has ended.";

pub(crate) fn brings_new_files(command: &str) -> bool {
    let mut cmds = Vec::new();
    match parse(command, &Cmd::default(), 0, &mut cmds) {
        Some(()) => cmds.iter().any(brings_files),
        None => can_bring_files(command),
    }
}

/// Of a line that can't be read.
fn can_bring_files(command: &str) -> bool {
    command.contains("git") || command.contains("patch")
}

/// Whether files that others wrote can come in. Git commands that aren't known to leave them where they are count too.
fn brings_files(cmd: &Cmd) -> bool {
    match cmd.name().as_deref() {
        Some("git") => {}
        Some("gh") => return cmd.has(&["checkout", "co"]),
        name => return name == Some("patch"),
    }
    let (sub, rest) = git_parts(cmd);
    let named = named(rest);
    match sub {
        Some("checkout" | "switch") => named > usize::from(makes_branch(rest)),
        Some("restore") => takes_from_commit(rest),
        Some("reset") => named > 0,
        // Without a name it is what was put away here.
        Some("stash") => named > 1,
        Some("show" | "cat-file") => !cmd.writes.is_empty() || cmd.captured,
        Some(
            "add" | "blame" | "branch" | "check-ignore" | "clean" | "commit" | "config" | "describe" | "diff" | "fetch" | "for-each-ref"
            | "gc" | "grep" | "help" | "log" | "ls-files" | "ls-remote" | "ls-tree" | "merge-base" | "mv" | "notes" | "push" | "reflog"
            | "remote" | "rev-list" | "rev-parse" | "rm" | "shortlog" | "status" | "tag" | "version" | "worktree",
        )
        | None => false,
        Some(_) => true,
    }
}

/// How many commits or files are named before `--`.
fn named(rest: &[String]) -> usize {
    rest.iter().take_while(|arg| *arg != "--").filter(|arg| !arg.starts_with('-')).count()
}

fn makes_branch(rest: &[String]) -> bool {
    rest.iter().any(|arg| ["-b", "-B", "-c", "-C", "--orphan"].contains(&arg.as_str()))
}

fn takes_from_commit(rest: &[String]) -> bool {
    rest.iter().any(|arg| arg.starts_with("--so") || arg.starts_with('-') && !arg.starts_with("--") && arg.contains('s'))
}

/// Whether Git writes a line in its log when files came in with this, so that nothing else has to notice it.
fn is_logged(cmd: &Cmd) -> bool {
    let (sub, rest) = git_parts(cmd);
    let has = |starts: &[&str]| rest.iter().any(|arg| starts.iter().any(|start| arg.starts_with(start)));
    match sub {
        Some("pull" | "merge") => !has(&["--sq", "--no-c"]),
        Some("cherry-pick" | "revert") => !has(&["-n", "--no-c"]),
        Some("rebase" | "am" | "switch") => true,
        Some("checkout" | "reset") => named(rest) == 1 + usize::from(makes_branch(rest)) && !rest.iter().any(|arg| arg == "--"),
        _ => cmd.name().as_deref() == Some("gh"),
    }
}

/// The copies with a stranger's files where `command` can bring in others, and whether Git writes in its log that they came.
pub(crate) fn copies_that_get_files(command: &str, folder: &Path) -> (BTreeSet<PathBuf>, bool) {
    if !outside::are_there() || !brings_new_files(command) {
        return Default::default();
    }
    let mut cmds = Vec::new();
    let is_read = parse(command, &Cmd::default(), 0, &mut cmds).is_some();
    let folders = if is_read { named_folders(&cmds, folder) } else { BTreeSet::from([folder.to_path_buf()]) };
    let is_noted = is_read && cmds.iter().all(|cmd| !brings_files(cmd) || is_logged(cmd));
    (folders.iter().filter_map(|folder| outside::strangers_copy(folder)).collect(), is_noted)
}

/// Whether an agent needs no question before its reply starts. Work that others asked for has its own question for every command,
/// wherever it runs. In a container the code gets at nothing of the user but what they are signed in to there. An agent without a
/// sign-in isn't left out, because one that worked there before can have left its own. On this computer tests have to show that an agent asks before each
/// command, so it counts only once it is named here: not one that the user adds, nor one that an orchestrator picks.
pub fn asks_for_commands(provider: &ProviderInstanceConfig, ctx: Option<&ToolContext>) -> bool {
    use ProviderDriverKind::{AnthropicApi, ClaudeCli, CodexCli, OpenAiCompat};
    match ctx.and_then(|ctx| ctx.away.as_ref()) {
        Some(_) => ctx.is_some_and(ToolContext::is_from_outside),
        None => provider.provider_tier != "orchestrator" && matches!(provider.driver, AnthropicApi | ClaudeCli | CodexCli | OpenAiCompat),
    }
}

/// Asks before the reply of an agent that may run a stranger's files without a word. It starts only with a yes for the copy.
pub(crate) async fn ask_before_reply(
    provider: &ProviderInstanceConfig,
    folder: &Path,
    ctx: Option<&ToolContext>,
    tx: &mpsc::Sender<StreamEvent>,
) -> anyhow::Result<()> {
    let in_container = ctx.and_then(|ctx| ctx.away.as_ref()).is_some_and(Away::is_container);
    let unallowed = if in_container { outside::unallowed_in_container(folder) } else { outside::unallowed_copy(folder) };
    let Some(copy) = unallowed.filter(|_| !asks_for_commands(provider, ctx)) else { return Ok(()) };
    let copies = BTreeSet::from([copy]);
    let (agent, because) = (&provider.display_name, can_run_files_of(&copies));
    let why = match ctx.and_then(someone_to_ask) {
        None => "nobody is here to allow it",
        Some(ask_user) => {
            let before = as_they_are(&copies);
            let question = if in_container {
                format!(
                    "{agent} wants to start its reply in a container\n\nNB Code asks because {because}. That code can read every \
                     sign-in in there, and send it away if the container has internet. A yes counts until the container stops or new \
                     files come in."
                )
            } else {
                format!("{agent} wants to start its reply\n\nNB Code asks because {because}. {WHAT_YES_MEANS}.")
            };
            match ask_user(question, [ALLOW, DENY].map(String::from).to_vec(), None).await {
                Ok(answer) if answer.trim() != ALLOW => "you did not allow it",
                Ok(_) if as_they_are(&copies) != before => "new files came in while you were asked",
                Ok(_) => {
                    if in_container {
                        before.into_iter().for_each(|(copy, last)| outside::allow_in_container(&copy, last));
                    } else {
                        allow_commands(before);
                    }
                    return Ok(());
                }
                Err(_) => "you did not answer",
            }
        }
    };
    let message = format!("{agent} did not start: {because}, and {why}. Send a message in this chat to be asked.");
    let _ = tx.send(StreamEvent::Error { code: "not_allowed".into(), message: message.clone(), retryable: false }).await;
    anyhow::bail!(message)
}

/// The commands of a reply that are at work now, by the ids of their steps.
pub type StepsAtWork = HashMap<String, Vec<AtWork>>;

/// Call this for each step of an agent on this computer that doesn't ask, so that a yes ends when its commands bring in files.
pub fn heed_step(event: &StreamEvent, folder: &Path, coming: &mut StepsAtWork) {
    let (id, arguments) = match event {
        StreamEvent::ToolCall { id, arguments, .. } => (id, arguments),
        StreamEvent::ToolResult { call_id, .. } => {
            coming.remove(call_id);
            return;
        }
        _ => return,
    };
    let given: Value = serde_json::from_str(arguments).unwrap_or_default();
    let command = ["command", "cmd", "CommandLine"].iter().map(|name| &given[*name]).find(|given| !given.is_null());
    let line = match command {
        Some(Value::String(command)) => command.clone(),
        Some(Value::Array(words)) => words.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        _ => return,
    };
    coming.insert(id.clone(), heed_command(None, &line, folder));
}

/// What the owner is told about such a command.
pub(crate) fn runs_files_of(copies: &BTreeSet<PathBuf>) -> String {
    format!("{}. {WHAT_YES_MEANS}", can_run_files_of(copies))
}

pub(crate) fn can_run_files_of(copies: &BTreeSet<PathBuf>) -> String {
    let whose: BTreeSet<_> = copies.iter().filter_map(|copy| outside::whose(copy)).collect();
    if whose.is_empty() {
        return "it can run files that came from outside".into();
    }
    format!("it can run files of {}", whose.into_iter().collect::<Vec<_>>().join(" and "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_policy::approval_reason;

    /// A project and a copy of it with files from outside, side by side.
    struct Copies {
        root: PathBuf,
        project: PathBuf,
        copy: PathBuf,
    }

    impl Copies {
        fn new() -> Self {
            let root = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-outside-commands"));
            let (project, copy) = (root.join("project"), root.join("copy"));
            std::fs::create_dir_all(&project).unwrap();
            std::fs::create_dir_all(copy.join("packages/app")).unwrap();
            crate::permission::tests::mark_outside(&copy);
            Self { root, project, copy }
        }

        /// The user says yes, about the files that are there now.
        fn allow(&self) {
            for args in
                [&["init", "-q"][..], &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "x"]]
            {
                assert!(std::process::Command::new("git").args(args).current_dir(&self.copy).status().unwrap().success());
            }
            let log = self.copy.join(".git/logs/HEAD");
            std::fs::write(&log, std::fs::read_to_string(&log).unwrap().replace("commit (initial)", "checkout")).unwrap();
            outside::allow_commands(&self.copy, outside::came_last(&self.copy)).unwrap();
            assert!(outside::unallowed_copy(&self.copy).is_none());
        }
    }

    impl Drop for Copies {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// What was once taken for harmless, or could be.
    #[rustfmt::skip]
    const ASKS: &[&str] = &[
        // The usual ways to run a project.
        "make", "just test", "./gradlew build", "pytest", "python3 -m pytest", "node x.js", "npm test", "npm ls", "npx eslint .",
        "cargo build", "cargo metadata", "cargo --version", "go test ./...", "tsc", "bash x.sh", ". ./x", "source x", "echo hi && make",
        "ls; make", "ls | make", "ls || make", "ls\nmake", "ls & make", "timeout 5 make", "env make", "command make", "xargs make < x",
        // A shell or a wrapper around something.
        "sh build.sh -c ls", "sh -c make", "sh -c 'cat x'", "bash --rcfile x.sh -i -c ls", "bash -O extglob -c ls", "eval ls",
        "env -P. cat y", "env -S './x y'", "env -C packages ls", "ls | xargs cat", "parallel < file", "nice cat x", "time cat x",
        // Programs of the project with a known name.
        "./cat README.md", "bin/ls", "./git status", "./sh -c ls", "$PWD/cat x", "../copy/cat x", "~/bin/cat x", "/bin/../tmp/cat x",
        "/usr/local/bin/cat x", "PATH=. cat x", "PATH=.:$PATH; cat x", "export PATH=.; cat x", "read PATH < x; cat x",
        "printf -v PATH .; cat x", "for PATH in .; do cat x; done", "X=1 ls", "cat() { ./x; }; cat y", "alias cat=./x; cat y",
        "hash -p ./x cat; cat y", "function ls { ./x; }", "=./x", "=make", "$X", "`make`", "\\make", "l?", "*",
        // Something in the line that the shell works out.
        "echo $(make)", "echo \"$(make)\"", "echo `make`", "echo \"`make`\"", "echo $X", "echo \"$X\"", "echo ${X}", "echo $((X))",
        "echo $'\\x24'", "((X))", "[[ X -eq 0 ]]", "[ x = x ]", "cat {a,b}", "ls {-la,x}", "cat [ab]", "ls *(e:./x:)", "ls **/*(.e:./x:)",
        "cat <(./x)", "cat =(./x)", "cat < x", "cat <<< x", "cat << E\nx\nE", "echo a\\\nb", "echo 'unclosed", "echo \"unclosed", "ls #x",
        "echo 'a\u{2019}; ./x; \u{2018}b'", "echo \u{201c}a\u{201d}",
        "(ls)", "{ ls; }", "! ls", "ls &", "ls |& cat", "ls;;ls", "&& ls", "ls && && ls", "cat ~/x", "ls ^x",
        // A pattern becomes any number of words that a stranger chose: options, a value and more, or what Git should do.
        "rg foo *", "rg foo ?-x", "rg foo src/*", "sort *", "sort src/*", "git log *", "git log -- *", "git log src/*", "git -C c* log",
        "git -C c^x log", "git --no-pager -C c? log", "git branch --list *", "find *", "find src/*", "find . -name *.rs", "uniq *",
        "sed -n 1p *", "sed -n 1p src/*", "sed -n 1p -- *", "cut -f1 *", "jq . *", "gh pr view *", "cd c*", "echo *", "pwd *",
        "grep foo *", "grep -n x *.md", "grep -n x ?.md", "grep -rn --include=*.ts x src", "ls -*", "cat -?", "head -n src/* x",
        "head -n * x", "tail -c src/* x", "grep -e src/* x", "grep --include src/* foo x", "ls --time-style src/* x", "/bin/c?t x",
        // An option that takes the next word, whatever that is.
        "rg --glob -- --pre=./p --glob '*' foo .", "rg --iglob -- --pre=./p foo .", "rg -g -- --pre=./p foo .", "rg foo -- --pre=./p",
        "rg --max-count -- --pre=./p foo", "git log --format -- --output=x", "git log -U -- --output=x", "git log -- --output=x",
        "git grep -e -- -O./x y", "gh pr view --json -- --web", "gh pr view -R -- --web", "sort -k -- -ox y", "sort -- -ox y",
        "sed -n 1p -- -i x", "grep -m -- --x y", "head -n -- --x", "rg --glob", "rg --type --files",
        // Options that name a program, or write.
        "find . -maxdepth 0 {-exec,./x,';'}", "find . $(echo '-exec ./x ;')", "find . -exec cat {} +", "find . -execdir ./x ';'",
        "find . -ok ./x ';'", "find . -delete", "find . -fprint x", "find . -fprintf x y", "find . -fls x", "awk '{print}' x",
        "awk -f x y", "sort --compress-program=./x y", "sort --compress-prog ./x y", "sort -o x y", "sort -uo x y", "sort -T. y",
        "uniq x y", "rg --pre ./x y", "rg --pre=./x y", "rg --hostname-bin ./x y", "rg -z x y", "rg -A --pre=./x y",
        "cloc --extract-with=./x .", "sed 's/a/b/' x", "sed -n '1e ./x' y", "sed -n 'w x' y", "sed -n p -e '1e ./x' y", "sed -n -f x y",
        "sed -n 1p -i x", "sed -i 1p x", "sed -n 1,5p --expression=1e x", "sed -n '1p;e ./x' y", "sed -ne 1p x", "less x", "more x",
        "man x", "vi x", "tail -f x", "tail -F x", "ls --x", "cat --y", "jq -f x.jq y", "jq -L . x", "tree -o x", "file -m x y",
        "tar tf x", "date", "ps", "ssh -o ProxyCommand=./x box ls", "ssh box ls", "kubectl get pods", "kubectl --kubeconfig=./k get pods",
        "curl https://example.com",
        // Git.
        "git", "git help log", "git -c core.pager=./x log", "git --exec-path=. status", "git --git-dir=vendor/x status", "git -p log",
        "git --git-dir vendor/x log", "git --work-tree=vendor/x status", "git -C", "git -C -c x=y status", "git --paginate log", "git x",
        "git ls-remote --exec=./x .", "git ls-remote --upload-p=./x .", "git fetch --upload-p=./x .", "git fetch 'ext::./x'", "git fetch",
        "git grep -O./x y", "git grep -nO./x y", "git grep --open-files-in-pager=./x y", "git log --outp=x", "git diff --output=x",
        "git diff --ext-diff", "git log --show-signature", "git log --format=%G?", "git log '--pretty=format:%GS'", "git show --textconv",
        "git diff --no-index a b", "git branch x", "git branch -D x", "git branch --edit-description", "git branch -r x",
        "git remote add x y", "git remote show origin", "git remote -v update", "git stash", "git stash list -p", "git worktree add ../x",
        "git tag x", "git config -l", "git add -A", "git commit -m x", "git checkout x", "git checkout -- x", "git reset", "git pull",
        "git merge x", "git push", "git clean -fd", "git submodule status", "git rebase --exec ./x HEAD~1", "git bisect run ./x",
        "git difftool", "git cat-file --textconv x",
        // GitHub.
        "gh", "gh x", "gh alias set x '!./x'", "gh extension exec x", "gh pr checkout 42", "gh pr view --web", "gh pr comment 42",
        "gh api x", "gh pr merge 42", "gh run view 1", "gh pr list --template x",
        // Writing, wherever.
        "mkdir -p x", "touch x", "cp a b", "cp b/zp a", "mv p/q/l l && cp x l/.zprofile", "cp -t$HOME x", "rm x", "ln -s ~ x", "tee x",
        "echo x > x", "echo x >> x", "echo x >x", "echo x > /dev/null/x", "echo x > /dev/nullx", "echo x 2> x", "ls &> /dev/null",
        "ls >| x", "echo x > ~/.zprofile", "ls 3>x", "patch -p1 < x", "chmod +x x",
    ];

    /// The form of what agents really type while they review a pull request.
    #[rustfmt::skip]
    const JUST_RUNS: &[&str] = &[
        "ls", "ls -la", "ls -la src/ docs", "ls -lt src | head -20", "ls -d */ 2>/dev/null", "ls *.md", "ls -R src | head -50", "pwd",
        "cat README.md", "/bin/cat README.md", "cat package.json | head -50", "cat -n src/main.rs", "cat *.json", "cat 'a file.txt'",
        "/usr/bin/head -n 5 x", "head -50 src/main.rs", "head -c 300 x", "tail -20 x", "tail -n +5 x", "wc -l src/*.rs",
        "wc -l src || true", "ls src/*", "head -5 src/*.rs", "tail -n 3 ./*.md", "cat -- *", "cd packages/app && ls", "cd packages && git log --oneline -5", "ls -la; cat README.md",
        "ls -la\ncat README.md\n\ngit status\n", "echo \"--- files\" && ls && echo '=== done'", "echo; echo ---", "git status",
        "git status --short", "git status -sb", "git status --porcelain | head", "git status && git log --oneline | head -5",
        "git log --oneline -10", "git log -3 --format='%h %an %s' -- app", "git log --stat -n 3", "git log main..HEAD --oneline",
        "git log --oneline --since='2 days ago'", "git log -p -1 HEAD~1", "git log -S'fn main' --oneline -- src",
        "git --no-pager diff --stat main...HEAD", "git diff", "git diff --cached", "git diff --name-only HEAD~1 HEAD",
        "git diff -U10 main -- src/a.rs | head -200", "git diff --stat HEAD~1 && git show HEAD:x | head", "git diff HEAD^ HEAD",
        "git show --stat HEAD", "git show HEAD:src/main.rs | sed -n '1,40p'", "git show abc1234 -- src/main.rs 2>/dev/null | head -100",
        "git -C packages log -3", "git branch", "git branch -a", "git branch --show-current", "git branch --contains abc1234",
        "git blame -L 10,20 src/main.rs", "git grep -n 'std::fs' src", "git ls-files | head -100", "git ls-files src | wc -l",
        "git merge-base main HEAD", "git rev-parse HEAD", "git rev-parse --abbrev-ref HEAD", "git rev-list --count main..HEAD",
        "git remote -v", "git stash list", "git worktree list", "gh pr view 42",
        "gh pr view 42 --json title,body,files --jq '.files[].path'", "gh pr diff 42 | head -300", "gh pr diff 42 --name-only",
        "gh pr checks 42", "gh pr list --state open --limit 20", "rg -n 'fn main' src", "rg -n foo -g '*.rs' | head -40",
        "rg --files src | sort", "rg -l 'a|b' --type rust", "rg -n -A 5 -B 2 'struct Foo' src/a.rs", "grep -rn make . | sort | uniq",
        "grep -rn --include='*.ts' foo src", "grep -nE 'a|b(c)' x.rs | head -20", "grep -n \"foo bar\" x 2>/dev/null || echo none",
        "grep -c x y", "grep -v '^#' x | cut -d: -f1 | sort -u", "grep -n x -- *.md",
        "grep -n x src/*.md", "grep -rn --include '*.ts' foo src", "rg foo --glob '*.rs' --max-count 5", "git log --max-count 5 --author mona",
        "gh pr view 42 --repo o/r", "git log HEAD^", "git diff HEAD~1 -- src", "find . -name '*.rs' -type f | head -20",
        "find src -maxdepth 2 -type d", "find . -path ./node_modules -prune -o -name '*.ts' -print", "find . -type f | wc -l",
        "sed -n 1,20p x", "sed -n '1,20p' src/a.rs", "sed -n '100,$p' x", "sed -n '5p;10,12p' x", "cat x 2>&1 | tail -5",
        "jq '.scripts' package.json", "jq -r .version package.json", "sort x | uniq -c | sort -rn | head -5", "sort -t: -k2,2 x",
        "ls -la 2>/dev/null; ls >/dev/null",
    ];

    #[test]
    fn until_the_yes_only_what_looks_around_runs_unasked() {
        let copies = Copies::new();
        for folder in [copies.copy.clone(), copies.copy.join("packages/app"), copies.copy.join("not/there/yet")] {
            for may_change in [true, false] {
                for command in ASKS {
                    let why = approval_reason(command, &folder, may_change).unwrap_or_default();
                    assert!(
                        why.contains("can run files that came from outside") && why.contains(WHAT_YES_MEANS),
                        "should ask: {command}: {why}"
                    );
                }
                let asked: Vec<_> =
                    JUST_RUNS.iter().filter_map(|command| Some((command, approval_reason(command, &folder, may_change)?))).collect();
                assert!(asked.is_empty(), "should just run: {asked:#?}");
            }
        }
    }

    #[test]
    fn a_path_to_another_computer_is_known() {
        let leads = |line: &str| leads_away(&commands_in(line).unwrap()[0]);
        for line in ["cat //server/x", "cat '\\\\server\\x'", "grep --exclude=//server/x y", "git -C //server/x log"] {
            assert!(leads(line), "{line}");
        }
        assert!(!leads("cat src//x") && !leads("ls /tmp"));
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_from_outside_is_found_from_anywhere_else() {
        let copies = Copies::new();
        let copy = copies.copy.to_string_lossy();
        std::os::unix::fs::symlink(&copies.copy, copies.project.join("link")).unwrap();
        for command in [
            "cd ../copy && make".into(),
            "cd ../copy/packages; cd app; make".into(),
            "(cd ../copy; npm test)".into(),
            "pushd ../copy && make".into(),
            "D=../copy; cd $D && make".into(),
            "env -C ../copy make".into(),
            "make -C ../copy".into(),
            format!("make -C{copy}"),
            format!("cargo test --manifest-path={copy}/Cargo.toml"),
            format!("{copy}/node_modules/.bin/tsc"),
            format!("PATH={copy}:$PATH make"),
            "make -C link".into(),
            "cd link && make".into(),
            "make < ../copy/x".into(),
        ] {
            assert!(approval_reason(&command, &copies.project, true).is_some(), "should ask: {command}");
        }
        for command in ["make", "npm test", "cat ../copy/README.md", "ls link", "cd ../copy && git log"] {
            assert_eq!(approval_reason(command, &copies.project, true), None, "should just run: {command}");
        }
    }

    #[test]
    fn a_copy_from_outside_is_found_by_relative_cd_or_flag_path() {
        let copies = Copies::new();
        let copy = nb_core::files::real_path(&copies.copy).unwrap();
        let copy = copy.to_string_lossy().replace('\\', "/");
        for command in ["cd ../copy && npm test".to_string(), format!("git --work-tree={copy} status"), format!("FOO={copy} make")] {
            assert!(approval_reason(&command, &copies.project, true).is_some(), "should ask: {command}");
        }
        assert_eq!(approval_reason("git status", &copies.project, true), None);
        assert_eq!(crate::own_settings::on_disk(r"\\server\share\dir"), r"\\server\share\dir");
    }

    #[cfg(windows)]
    #[test]
    fn windows_device_paths_still_match_outside_copies() {
        let copies = Copies::new();
        let copy = nb_core::files::real_path(&copies.copy).unwrap();
        let slash = copy.to_string_lossy().replace('\\', "/");
        let back = copy.to_string_lossy().replace('/', "\\");
        for command in [format!("cd //./{slash} && npm test"), format!(r"cd '\\.\{back}' && npm test")] {
            assert!(approval_reason(&command, &copies.project, true).is_some(), "should ask: {command}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn checking_an_unknown_network_share_does_not_contact_it() {
        let copies = Copies::new();
        let first = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_secs() as usize;
        for (at, command) in ["cd //192.0.2.{}/x && npm test", "git --work-tree=//192.0.2.{}/x status"].into_iter().enumerate() {
            let ip = (first * 13 + at) % 254 + 1;
            let command = command.replace("{}", &ip.to_string());
            for can_mutate in [false, true] {
                let began = std::time::Instant::now();
                let _ = approval_reason(&command, &copies.project, can_mutate);
                let took = began.elapsed();
                assert!(took < std::time::Duration::from_secs(2), "{command} (mutate={can_mutate}) took {took:?}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_copy_on_a_real_share_keeps_case_and_still_asks() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(nb_core::new_id("nb-share-case"));
        let copy = root.join("copy");
        std::fs::create_dir_all(&copy).unwrap();
        let short = root.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        let Some(rest) = short.strip_prefix(r"C:\").or_else(|| short.strip_prefix(r"c:\")) else {
            std::fs::remove_dir_all(root).unwrap();
            return;
        };
        let lower_share_root = PathBuf::from(format!(r"\\localhost\c$\{rest}"));
        if !lower_share_root.is_dir() {
            std::fs::remove_dir_all(root).unwrap();
            return;
        }
        let lower_copy = lower_share_root.join("copy");
        let upper_copy = format!("//LOCALHOST/C$/{}/copy", rest.replace('\\', "/"));
        let upper_project = PathBuf::from(format!("//LOCALHOST/C$/{}/project", rest.replace('\\', "/")));
        std::fs::create_dir_all(root.join("project")).unwrap();
        nb_core::outside::remember(None, [(&*lower_copy.to_string_lossy(), "")]);

        // Writing via differently-cased share path must preserve exact filename case.
        nb_core::inside::write(&PathBuf::from(format!("{upper_copy}/README.md")), b"hi").unwrap();
        let names: Vec<String> = std::fs::read_dir(&copy).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.iter().any(|n| n == "README.md"), "case lost on share: {names:?}");

        for command in [format!("cd {upper_copy} && npm test"), "cd ../copy && npm test".to_string()] {
            assert!(approval_reason(&command, &upper_project, true).is_some(), "should ask: {command}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn other_projects_keep_their_rules() {
        let copies = Copies::new();
        for command in [
            ".venv/bin/ruff check .",
            "./target/debug/x --version",
            "~/.cargo/bin/cargo test",
            "awk '/@/' x",
            "sed -n -e 1p -e 5p x",
            "for f in *.md; do cat $f; done",
            "git fetch",
            "npm test",
        ] {
            assert_eq!(approval_reason(command, &copies.project, false), None, "should just run: {command}");
        }
        assert_eq!(approval_reason("echo x > ~/x && git commit -m x", &copies.project, true), None);
    }

    #[test]
    fn git_does_not_look_into_a_repository_that_came_as_plain_files() {
        let copies = Copies::new();
        let other = copies.copy.join("vendor/x");
        for folder in ["objects", "refs", "sub"] {
            std::fs::create_dir_all(other.join(folder)).unwrap();
        }
        std::fs::write(other.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        for command in ["cd vendor/x && git status", "cd vendor/x/sub; git log", "git -C vendor/x status"] {
            assert!(approval_reason(command, &copies.copy, false).is_some(), "{command}");
        }
        assert!(approval_reason("cd ../copy/vendor/x && git status", &copies.project, true).is_some());
        assert!(approval_reason("git status", &other, false).is_some());
        assert_eq!(approval_reason("git status", &copies.copy, false), None);
    }

    #[test]
    fn after_a_yes_a_line_that_brings_files_and_runs_something_asks_again() {
        let copies = Copies::new();
        copies.allow();
        for command in [
            "git pull && npm test",
            "git checkout theirs -- . && make",
            "git checkout theirs && make",
            "git reset theirs -- . && make",
            "git merge --squash theirs; make",
            "git cherry-pick theirs && make",
            "git show theirs:x > x && sh x",
            "git diff HEAD theirs | git apply && make",
            "git unknown && make",
            "patch -p1 < x && make",
            "gh pr checkout 42 && npm test",
            "sh -c 'git pull' && make",
            "git pull && echo 'unclosed",
            "git pull && git bisect run make",
            "git pull && git submodule foreach ./x",
            "git pull && git -c core.pager=./x log",
            "git pull && git rebase --exec ./x HEAD~1",
            "git pull && git -C c* log",
            "git pull && sed -n 1p *",
            "git pull && GIT_EXTERNAL_DIFF=./x git diff HEAD~1",
            "git pull && env GIT_EXTERNAL_DIFF=./x git diff HEAD~1",
            "GIT_EXTERNAL_DIFF=./x; export GIT_EXTERNAL_DIFF; git pull && git diff HEAD~1",
            "PAGER=./x git pull",
            "git pull && git rebase -fx ./x HEAD~1",
            "git pull && git rebase -fx./x HEAD~1",
            "git pull && git rebase -ix ./x HEAD~1",
            "git pull && git rebase --exe ./x HEAD~1",
            "git rebase -qx ./x theirs",
            "git rebase -s x/run theirs",
            "git cherry-pick --strategy=x/run theirs",
            "git pull --upload-pack=./x",
            "git pull && git push --receive-pack=./x",
            "git pull && git log $(cat x)",
            "git pull && git log $X",
            "git pull && ls | xargs git log",
            "git pull && cat x > ~/.zprofile",
            "git show theirs:x > ~/.zprofile",
        ] {
            assert!(approval_reason(command, &copies.copy, true).is_some_and(|why| why.contains(WHAT_YES_MEANS)), "should ask: {command}");
        }
        for command in [
            "make",
            "npm test && git add -A && git commit -m x",
            "git checkout -b fix && make",
            "git switch -c fix; make",
            "git checkout -- x && make",
            "git restore x && make",
            "git stash && make; git stash pop",
            "git reset && make",
            "git pull",
            "git pull && git log -3 && git commit --allow-empty -m x",
            "git pull --rebase origin main 2>&1 | tail -5",
            "git fetch origin && git merge --no-edit origin/main",
            "git fetch -q && git rebase --autostash origin/main && git status",
            "git merge --squash theirs && git add -A && git commit -qm 'a b'",
            "git cherry-pick -x abc1234 && git log -1",
            "git checkout theirs -- src && git diff --stat",
            "git stash -u && git pull --ff-only && git stash pop",
            "git reset -q origin/main && git clean -nd",
            "gh pr checkout 42 && git log -3",
            "patch -p1 < x && git diff",
            "cp a b && ./x",
        ] {
            assert_eq!(approval_reason(command, &copies.copy, true), None, "that was allowed: {command}");
        }
    }

    #[test]
    fn files_that_come_without_a_word_in_the_log_are_noticed() {
        let copies = Copies::new();
        let copy = copies.copy.clone();
        let gets = |command: &str, folder: &Path| {
            let (copies, is_noted) = copies_that_get_files(command, folder);
            copies.contains(&copy) && !is_noted
        };
        for command in [
            "git merge --squash theirs && git commit -m x",
            "git merge --no-commit theirs",
            "git checkout FETCH_HEAD -- .",
            "git checkout theirs src",
            "git reset theirs -- .",
            "git restore -s theirs .",
            "git restore --source=theirs x",
            "git cherry-pick -n theirs",
            "git diff HEAD theirs | git apply",
            "git show theirs:x > x",
            "git stash apply 1234abc",
            "git read-tree -u theirs",
            "/usr/bin/git merge --squash theirs",
            "patch -p1 < x",
            "git x 'unclosed",
        ] {
            assert!(gets(command, &copies.copy), "{command}");
        }
        assert!(gets("cd ../copy && git merge --squash theirs", &copies.project));
        for command in [
            "git pull",
            "git merge theirs",
            "git commit -am x",
            "git checkout -- x",
            "git checkout theirs",
            "git restore --staged x",
            "git stash; git stash pop",
            "git show theirs:x",
            "make",
        ] {
            assert!(!gets(command, &copies.copy), "{command}");
        }
    }

    #[tokio::test]
    async fn an_agent_that_may_not_ask_gets_the_question_before_its_reply() {
        use crate::cli_bridges::tests::Fake;
        use crate::permission::tests::OutsideCopy;
        use nb_core::AutonomyPolicy::{AutoBounded, FullBypass, Propose};
        use nb_core::ProviderDriverKind::*;
        let fake = Fake::new(CursorCli, "");
        let some =
            |driver: ProviderDriverKind, tier: &str| ProviderInstanceConfig { driver, provider_tier: tier.into(), ..fake.provider.clone() };
        let [_, Some(boat), _] = crate::permission::tests::places() else { unreachable!() };
        let asked_first = [
            (some(CursorCli, "frontier"), None),
            (some(AntigravityAcp, "frontier"), None),
            (some(GrokAcp, "frontier"), None),
            (some(MuseCli, "frontier"), None),
            (some(AcpAgent, "frontier"), None),
            (some(OpenAiCompat, "orchestrator"), None),
            (some(ClaudeCli, "frontier"), Some(boat.clone())),
            (some(CodexCli, "frontier"), Some(boat.clone())),
            (some(OpenAiCompat, "local"), Some(boat)),
        ];
        let start = async |provider: &ProviderInstanceConfig, copy: &OutsideCopy, away: &Option<_>, policy, says: Option<&str>| {
            let (ctx, asked) = copy.turn(policy, says);
            let ctx = ToolContext { away: away.clone(), ..ctx };
            let done = ask_before_reply(provider, &copy.0, Some(&ctx), &mpsc::channel(8).0).await;
            let asked = asked.lock().unwrap().clone();
            (done.map_err(|error| error.to_string()).err().unwrap_or_default(), asked)
        };
        for (provider, away) in &asked_first {
            for policy in [Propose, AutoBounded, FullBypass] {
                let copy = OutsideCopy::new();
                let (why, asked) = start(provider, &copy, away, policy, None).await;
                assert!(why.contains("nobody is here to allow it") && asked.is_empty(), "{:?}: {why}", provider.driver);
                // Asked anew each time, because no reply started that could go on without it.
                for said in [DENY, DENY, "do something else"] {
                    let (why, asked) = start(provider, &copy, away, policy, Some(said)).await;
                    assert!(why.contains("you did not allow it") && asked.len() == 1, "{:?}: {why}", provider.driver);
                    assert!(asked[0].contains("can run files that came from outside") && asked[0].contains(WHAT_YES_MEANS), "{asked:?}");
                }
                assert_eq!(start(provider, &copy, away, policy, Some(ALLOW)).await.1.len(), 1);
                assert_eq!(start(provider, &copy, away, policy, None).await, (String::new(), vec![]), "the yes counts");
                copy.gets("more");
                assert_eq!(start(provider, &copy, away, policy, Some(ALLOW)).await.1.len(), 1);
            }
        }
        let copy = OutsideCopy::new();
        for driver in [ClaudeCli, CodexCli, OpenAiCompat, AnthropicApi] {
            assert_eq!(start(&some(driver, "frontier"), &copy, &None, FullBypass, Some(DENY)).await, (String::new(), vec![]));
        }
        let container = crate::away::Away::container("its container".into(), "it".into(), "c1".into(), "no-such-docker".into());
        for driver in [ClaudeCli, CodexCli, CursorCli, AntigravityAcp, GrokAcp, MuseCli, OpenAiCompat, AnthropicApi] {
            let (copy, provider, away) = (OutsideCopy::new(), some(driver, "frontier"), Some(container.clone()));
            let start = async |says| start(&provider, &copy, &away, FullBypass, says).await;
            // One on this computer is none for a container, and the other way around.
            outside::allow_commands(&copy.0, outside::came_last(&copy.0)).unwrap();
            outside::set_open(&copy.0, true);
            let (why, asked) = start(Some(DENY)).await;
            assert!(why.contains("you did not allow it") && asked[0].contains("sign-in in there"), "{why} {asked:?}");
            assert!(start(None).await.0.contains("nobody is here to allow it"));
            assert_eq!(start(Some(ALLOW)).await.1.len(), 1);
            assert_eq!(start(None).await, (String::new(), vec![]), "the yes counts");
            assert!(outside::unallowed_copy(&copy.0).is_some());
            copy.gets("more");
            assert_eq!(start(Some(ALLOW)).await.1.len(), 1);
            // It stopped, and another one starts.
            outside::set_open(&copy.0, false);
            assert!(outside::unallowed_copy(&copy.0).is_some());
            outside::set_open(&copy.0, true);
            assert_eq!(start(Some(DENY)).await.1.len(), 1);
        }

        // Not even its program starts before that, and nobody is there without a chat.
        let request = || crate::ModelRequest { cwd: copy.0.display().to_string(), ..crate::cli_bridges::tests::request("go") };
        let (ctx, _) = copy.turn(FullBypass, Some(DENY));
        for ctx in [Some(ctx), None] {
            assert!(fake.run(request(), ctx).await.0.unwrap_err().to_string().contains("did not start"));
            assert_eq!(fake.saw("args"), "");
        }
        let _ = fake.run(request(), Some(copy.turn(FullBypass, Some(ALLOW)).0)).await;
        assert_ne!(fake.saw("args"), "");
    }

    #[test]
    fn what_an_agent_brings_in_without_asking_ends_the_yes() {
        let copies = Copies::new();
        let step = |arguments: Value| StreamEvent::ToolCall { id: "1".into(), name: "shell".into(), arguments: arguments.to_string() };
        for arguments in [
            serde_json::json!({ "command": "git merge --squash theirs" }),
            serde_json::json!({ "cmd": "git checkout theirs -- ." }),
            serde_json::json!({ "command": ["git", "restore", "--source=theirs", "."] }),
        ] {
            copies.allow();
            let mut coming = StepsAtWork::new();
            heed_step(&step(serde_json::json!({ "command": "make" })), &copies.copy, &mut coming);
            assert!(outside::unallowed_copy(&copies.copy).is_none());
            heed_step(&step(arguments.clone()), &copies.copy, &mut coming);
            assert!(outside::unallowed_copy(&copies.copy).is_some(), "{arguments}");
        }
    }

    #[test]
    fn while_files_come_in_no_yes_counts() {
        let copies = Copies::new();
        copies.allow();
        let asks = |command: &str| approval_reason(command, &copies.copy, true).is_some();
        let step = |command: &str| {
            let arguments = serde_json::json!({ "command": command }).to_string();
            StreamEvent::ToolCall { id: command.into(), name: "shell".into(), arguments }
        };
        for command in ["git pull", "git merge theirs", "git checkout theirs", "gh pr checkout 42", "cd packages && git pull"] {
            let mut coming = StepsAtWork::new();
            heed_step(&step(command), &copies.copy, &mut coming);
            heed_step(&step("make"), &copies.copy, &mut coming);
            assert!(asks("sleep 20; make") && !asks("git log"), "{command}");
            let ended = |id: &str| StreamEvent::ToolResult {
                call_id: id.into(),
                name: String::new(),
                output: String::new(),
                is_error: false,
                call_digest: String::new(),
                observation_digest: None,
            };
            heed_step(&ended("make"), &copies.copy, &mut coming);
            assert!(asks("make"), "it still runs");
            heed_step(&ended(command), &copies.copy, &mut coming);
            assert!(!asks("make"), "nothing came: {command}");
        }
        // Nobody could say when these have ended.
        for command in ["git pull &", "(sleep 5; git pull) & sleep 20; make", "nohup git merge theirs >x 2>&1 &", "git pull & 'unclosed"] {
            assert!(brings_files_unseen(command) && asks(command), "{command}");
        }
        for command in ["make &", "git pull 2>&1", "git pull && git log", "npm run dev & sleep 2", "echo look at git && ls screen"] {
            assert!(!brings_files_unseen(command), "{command}");
        }
        for command in [
            "setsid -f git pull",
            "nohup setsid git pull",
            "setsid -f sh -c 'sleep 5; git pull'",
            "tmux new -d 'git pull'",
            "screen -dm git pull",
            "echo 'git pull' | at now",
            "systemd-run --user git pull",
            "launchctl submit -l x -- git pull",
            "tmux new -d 'git pull' 'unclosed",
        ] {
            assert!(brings_files_unseen(command) && asks(command), "{command}");
            assert!(goes_on_unseen(command));
        }
    }

    #[test]
    fn files_come_in_unasked_only_when_nothing_still_runs() {
        let asks = |copies: &Copies, command: &str| approval_reason(command, &copies.copy, true).is_some();
        for command in ["sleep 30; make", "npm run dev", "git log | ./x"] {
            let copies = Copies::new();
            copies.allow();
            let at_work = heed_command(None, command, &copies.copy);
            assert!(!asks(&copies, "make") && !asks(&copies, "git fetch") && !asks(&copies, "git log"), "{command}");
            for brings in ["git pull", "cd packages && git merge theirs", "gh pr checkout 42", "git checkout theirs -- ."] {
                assert!(asks(&copies, brings), "{command}, then {brings}");
            }
            drop(at_work);
            assert!(!asks(&copies, "git pull"), "it has ended: {command}");
        }
        for command in ["make &", "tmux new -d 'sleep 30; make'", "nohup make > /dev/null 2>&1 &", "setsid -f make"] {
            let copies = Copies::new();
            copies.allow();
            drop(heed_command(None, command, &copies.copy));
            assert!(asks(&copies, "git pull") && !asks(&copies, "make"), "nobody heard it end: {command}");
        }
        let copies = Copies::new();
        copies.allow();
        for command in ["ls -la", "git log -3", "git add -A && git commit -m x", "cat x | head"] {
            let _at_work = heed_command(None, command, &copies.copy);
            assert!(!asks(&copies, "git pull"), "it runs nothing: {command}");
        }
    }

    /// A copy with some files whose names are options, commands of Git or lines for a shell, and programs that leave a trace. Only a
    /// few at a time: most programs stop at the first word that they don't know.
    #[cfg(unix)]
    fn with_hostile_names(dice: &mut Dice) -> (Copies, PathBuf) {
        const TOGETHER: &[&[&str]] = &[
            &["config", "core.pager", "cz;sh p"],
            &["--expression=1e sh p"],
            &["-e1e sh p", "-n"],
            &["1e sh p", "-e"],
            &["-i", "-s"],
            &["--pre=p", "--glob"],
            &["--pre", "p.sh"],
            &["-exec", "sh", "p", ";"],
            &["-delete"],
            &["-fprint", "got"],
            &["--output=got"],
            &["-ogot", "-o"],
            &["--compress-program=sh", "-S1"],
            &["-Osh p", "--open-files-in-pager=sh p"],
            &["-c", "core.pager=sh p", "log"],
            &["one\ntwo", "\nsh p\n", "$(sh p)", "`sh p`", ";sh p;"],
            &["--", "-", "-f"],
            &["a.md", "b.rs", "x", "HEAD", "main", "é", "a b"],
        ];
        let copies = Copies::new();
        let ran = copies.root.join("ran");
        let git = |args: &[&str]| {
            // A newer Git tidies up in the background after a commit, which would look like a change by the commands.
            let who = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "maintenance.auto=false"];
            assert!(std::process::Command::new("git").args(who).args(args).current_dir(&copies.copy).output().unwrap().status.success());
        };
        git(&["init", "-q", "-b", "main"]);
        let names = [dice.below(TOGETHER.len()), dice.below(TOGETHER.len())].map(|at| TOGETHER[at]).concat();
        for folder in ["", "src", "c", "-d"] {
            let folder = copies.copy.join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            for name in &names {
                std::fs::write(folder.join(name), "foo\n{\"a\": 1}\n").unwrap();
            }
            for program in ["p", "make", "git"] {
                std::fs::write(folder.join(program), format!("#!/bin/sh\n# foo\necho \"$0 $*\" >> '{}'\n", ran.display())).unwrap();
                let runs = std::os::unix::fs::PermissionsExt::from_mode(0o755);
                std::fs::set_permissions(folder.join(program), runs).unwrap();
            }
        }
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "one"]);
        git(&["commit", "-q", "--allow-empty", "-m", "two"]);
        (copies, ran)
    }

    /// Everything in there, except what Git keeps for itself when it only looks.
    #[cfg(unix)]
    fn state_of(folder: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut all = Vec::new();
        let mut open = vec![folder.to_path_buf()];
        while let Some(at) = open.pop() {
            for entry in std::fs::read_dir(at).unwrap().map(|entry| entry.unwrap().path()) {
                if entry.is_dir() {
                    open.push(entry);
                } else if entry.file_name().unwrap() != "index" {
                    all.push((entry.clone(), std::fs::read(&entry).unwrap()));
                }
            }
        }
        all.sort();
        all
    }

    /// Numbers that are the same each time.
    #[cfg(unix)]
    struct Dice(u64);

    #[cfg(unix)]
    impl Dice {
        fn below(&mut self, limit: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % limit
        }

        fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
            of[self.below(of.len())]
        }

        /// A line made of what the lists here allow, with values and patterns wherever they could go.
        fn line(&mut self) -> String {
            const WORDS: &[&str] = &[
                "*",
                "?",
                "-*",
                "--*",
                "c*",
                "?*",
                "src/*",
                "./*",
                "-d/*",
                "c^x",
                "c",
                "x",
                ".",
                "src",
                "a.md",
                "HEAD",
                "HEAD~1",
                "main",
                "--",
                "-",
                "--pre=./p",
                "--output=got",
                "-O./p",
                "-exec",
                "'*'",
                "'a b'",
                "foo",
                "1",
                "1p",
                "'1e sh p'",
                "42",
                "\"foo\"",
                "*",
                "--",
                "--pre=./p",
                ".",
            ];
            let gits: Vec<_> = GIT_LOOKS.iter().map(|(name, letters, long)| ("git", *name, *letters, *long)).collect();
            let programs: Vec<_> = LOOKS.iter().map(|(name, letters, long)| (*name, "", *letters, *long)).chain(gits).collect();
            let mut line = String::new();
            for part in 0..=self.below(2) {
                if part > 0 {
                    line.push_str(self.one(&[" | ", "; ", " && ", " || ", "\n"]));
                }
                let (program, sub, letters, long) = match self.below(12) {
                    0 => ("sed", "-n 1p", "n", ""),
                    1 => ("find", "", "", "empty iname: maxdepth: name: newer: not o path: print prune type:"),
                    2 => ("sort", "", "bfhnruVk:t:", ""),
                    3 => ("cd", "", "", ""),
                    4 => ("echo", "", "", ""),
                    5 | 6 => {
                        LOOKS.iter().find(|(name, ..)| *name == "rg").map(|(name, letters, long)| (*name, "", *letters, *long)).unwrap()
                    }
                    _ => programs[self.below(programs.len())],
                };
                line.push_str(program);
                if program == "git" && self.below(3) == 0 {
                    line.push_str(&format!(" -C {}", self.one(WORDS)));
                }
                line.push_str(&format!(" {sub}"));
                for _ in 0..self.below(5) {
                    let known: Vec<_> = long.split_whitespace().collect();
                    line.push(' ');
                    match self.below(4) {
                        0 if !known.is_empty() => {
                            let with_value: Vec<_> = known.iter().copied().filter(|known| known.ends_with(':')).collect();
                            let takes_value = self.below(2) == 0 && !with_value.is_empty();
                            let option = self.one(if takes_value { &with_value } else { &known });
                            let dashes = if program == "find" { "-" } else { "--" };
                            line.push_str(&format!("{dashes}{}", option.trim_end_matches(':')));
                            // Another option can take the `--` that should end them all.
                            line.push_str(self.one(&["", " ", "=", "=x", " -- --pre=./p --glob '*' foo .", " -- --output=got"]));
                        }
                        1 if !letters.is_empty() => {
                            let letter = letters.chars().filter(|c| !"#:".contains(*c)).nth(self.below(letters.len())).unwrap_or('n');
                            line.push_str(&format!("-{letter}"));
                        }
                        _ => line.push_str(self.one(WORDS)),
                    }
                }
            }
            line
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_runs_unasked_does_nothing_among_hostile_names() {
        let mut dice = Dice(20261225);
        for _ in 0..12 {
            let (copies, ran) = with_hostile_names(&mut dice);
            let home = copies.root.join("home");
            std::fs::create_dir(&home).unwrap();
            let before = state_of(&copies.root);
            let typed = [dice.below(JUST_RUNS.len()), dice.below(JUST_RUNS.len())].map(|at| JUST_RUNS[at].to_string());
            let made = std::iter::repeat_with(|| dice.line()).filter(|line| only_looks(line)).take(15);
            for line in typed.into_iter().chain(made) {
                for shell in ["bash", "zsh"] {
                    let mut cmd = std::process::Command::new(shell);
                    cmd.args(["-c", &line])
                        .current_dir(&copies.copy)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null());
                    cmd.stderr(std::process::Stdio::null()).env("HOME", &home).env("GH_TOKEN", "x").env("GH_HOST", "localhost:1");
                    // Not every computer has zsh.
                    if let Err(e) = cmd.status() {
                        assert!(shell == "zsh", "{e}");
                        continue;
                    }
                    assert!(!ran.exists(), "{shell} ran {:?}: {line}", std::fs::read_to_string(&ran));
                }
                assert!(state_of(&copies.root) == before, "something changed: {line}");
            }
        }
    }
}
