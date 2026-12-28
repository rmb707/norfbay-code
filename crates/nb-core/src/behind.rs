//! What a command of a project runs in turn: the package scripts, recipes and shell scripts of its repository.
//! `npm run dev` alone says nothing about what will happen, and a change in there has to ask again.
//!
//! This reads commands roughly, not as a shell does. Where that isn't enough it takes too much: a whole
//! Makefile counts, because its variables and includes can change every recipe.

use crate::globs;
use crate::inside;
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const MAKE_FILES: &[&str] = &["GNUmakefile", "makefile", "Makefile"];
const JUST_FILES: &[&str] = &["justfile", "Justfile", ".justfile"];
/// Settings of package managers, which can name another shell or a file to load first. They can hold keys, so
/// they are only named.
const SETTINGS: &[&str] = &[".npmrc", ".yarnrc", ".yarnrc.yml", "pnpm-workspace.yaml", ".pnpmfile.cjs", "bunfig.toml"];
/// Filled by tools, so what is in there changes without anyone writing it.
const MADE_BY_TOOLS: &[&str] = &["node_modules", "target", "dist", ".venv"];
const CODE: &[&str] = &["js", "cjs", "mjs", "ts", "cts", "mts", "tsx", "py", "rb", "pl", "php", "go", "lua"];
/// Programs that hooks start and that read here what to run.
const HOOK_TOOLS: &[&str] = &[
    ".pre-commit-config.yaml",
    "lefthook.yml",
    ".lefthook.yml",
    "lefthook-local.yml",
    ".lefthook-local.yml",
    ".lintstagedrc",
    ".lintstagedrc.json",
    ".lintstagedrc.yaml",
    ".lintstagedrc.yml",
    ".lintstagedrc.js",
    ".lintstagedrc.cjs",
    ".lintstagedrc.mjs",
    "lint-staged.config.js",
    "lint-staged.config.cjs",
    "lint-staged.config.mjs",
];
/// Those that are shown. The others count too.
const MOST_PARTS: usize = 300;
const MOST_FOLLOWED: usize = 3_000;
/// The digest of something that isn't compared, because there is too much of it.
pub(crate) const TOO_MUCH: &str = "too much";
const MORE: &str = "[There is more, which isn't shown.]";
/// Of one file. The rest counts too, and its length is shown.
const SHOWN_LINES: usize = 150;
const SHOWN_CHARS: usize = 12_000;

const LARGEST_FILE: u64 = 256 * 1024;

pub fn small_file(path: &Path) -> Result<Option<String>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut file = match inside::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => bail!("{name} can't be opened: {e}."),
    };
    match file.metadata()? {
        meta if !meta.is_file() => return Ok(None),
        meta if meta.len() > LARGEST_FILE => bail!("{name} is larger than {} KB.", LARGEST_FILE / 1024),
        _ => {}
    }
    let mut text = String::new();
    file.read_to_string(&mut text).with_context(|| format!("{name} can't be read"))?;
    Ok(Some(text))
}

pub fn package_json(root: &Path) -> Option<Value> {
    serde_json::from_str(&small_file(&root.join("package.json")).ok()??).ok()
}

/// A checkout while its commands are read. Looking for the packages of a large workspace takes a while, so that
/// happens once for all of them.
pub struct Checkout<'a> {
    pub root: &'a Path,
    packages: OnceCell<Vec<PathBuf>>,
}

impl<'a> Checkout<'a> {
    pub fn at(root: &'a Path) -> Self {
        Self { root, packages: OnceCell::new() }
    }
}

/// What `command` runs in `folder` of a checkout, as the owner is shown it, and a digest that changes
/// whenever any of it does, also what is only named or too long to show. Programs in other languages than the shell
/// count when the command runs `by_itself`: people work on their web server all day, and it would ask each time.
pub fn read(checkout: &Checkout, folder: &str, command: &str, by_itself: bool) -> (Option<String>, String) {
    let Ok(mut reader) = Reader::of(checkout, by_itself) else { return Default::default() };
    let root = reader.root.clone();
    let folder = inside::real(&root.join(folder)).ok().filter(|folder| folder.starts_with(&root)).unwrap_or(root);
    reader.commands(&folder, &folder, command);
    let shown = (!reader.shown.is_empty()).then(|| reader.shown.join("\n"));
    (shown, hex::encode(reader.exact.finalize()))
}

/// What Git runs in a checkout.
#[derive(Clone, Default)]
pub(crate) struct OfGit {
    pub shown: Vec<String>,
    pub digest: String,
    top: PathBuf,
    /// The files among it, and the folders with hooks.
    files: HashSet<PathBuf>,
    text: String,
}

/// The same for Git: what its `settings` ("key = value") and `hooks` run in the checkout at `top`, in parts. `since` counts
/// too, and isn't shown.
pub(crate) fn of_git(top: &Path, settings: &[&str], hooks: &[PathBuf], since: Option<&str>) -> OfGit {
    let checkout = Checkout::at(top);
    let Ok(mut reader) = Reader::of(&checkout, true) else { return Default::default() };
    reader.imports = true;
    let root = reader.root.clone();
    for setting in settings {
        reader.add(&root, visible(setting), setting.as_bytes());
        reader.commands(&root, &root, setting.split_once(" = ").map_or("", |(_, command)| command));
    }
    for hook in hooks {
        let inside = hook.strip_prefix(&root).ok().filter(|inside| !inside.starts_with(".git"));
        let name = match inside {
            Some(inside) => inside.display().to_string(),
            None => format!("{} hook", hook.file_name().unwrap_or_default().display()),
        };
        let bytes = std::fs::read(hook).unwrap_or_default();
        reader.file(hook, &name, &bytes);
        reader.commands(&root, hook.parent().unwrap_or(&root), &String::from_utf8_lossy(&bytes));
    }
    if !hooks.is_empty() {
        for name in HOOK_TOOLS {
            if let Ok(bytes) = inside::read(&root.join(name)) {
                reader.file(&root.join(name), name, &bytes);
                reader.commands(&root, &root, &String::from_utf8_lossy(&bytes));
            }
        }
        if let Some(staged) = package_json(&root).and_then(|package| package.get("lint-staged").map(|staged| format!("{staged:#}"))) {
            reader.add(&root, visible(&format!("lint-staged: {staged}")), staged.as_bytes());
            reader.commands(&root, &root, &staged);
        }
    }
    reader.exact.update(since.unwrap_or_default());
    let digest = reader.digest();
    let folders = hooks.iter().filter_map(|hook| Some(hook.parent()?.to_path_buf()));
    let files = reader.seen.into_iter().map(|(from, _)| from).chain(folders).filter(|path| *path != root).collect();
    OfGit { shown: reader.shown, digest, files, text: reader.text, top: root }
}

impl OfGit {
    /// Whether this can run something else once `path` changes, which is a file in the checkout.
    pub fn depends_on(&self, path: &str) -> bool {
        let path = Path::new(path);
        let whole = self.top.join(path);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        // Programs name each other without the ending.
        let is_program = path.extension().is_some_and(|kind| CODE.iter().any(|code| kind == *code) || is_shell(&kind.to_string_lossy()));
        // These stand for the folder that they are in.
        let folder = path.parent().and_then(Path::file_name).filter(|_| ["index", "main", "mod", "__init__", "__main__"].contains(&&*stem));
        let mut names =
            [Some(name.clone()), is_program.then_some(stem), folder.map(|folder| folder.to_string_lossy())].into_iter().flatten();
        let is_read = |known: &&[&str]| known.contains(&&*name);
        whole.ancestors().any(|at| at != self.top && self.files.contains(at))
            || [MAKE_FILES, JUST_FILES, SETTINGS, HOOK_TOOLS, &["package.json"]].iter().any(is_read)
            || path.iter().any(|part| MADE_BY_TOOLS.iter().any(|made| part == *made))
            || names.any(|name| self.names(&name))
    }

    /// Whether this is a word in what runs.
    fn names(&self, name: &str) -> bool {
        let is_part = |c: char| c.is_alphanumeric() || c == '_';
        !name.is_empty()
            && self
                .text
                .match_indices(name)
                .any(|(at, _)| !self.text[..at].ends_with(is_part) && !self.text[at + name.len()..].starts_with(is_part))
    }
}

/// A digest of `files` and of the scripts of the checkout at `top` that they name.
pub(crate) fn of_files(top: &Path, files: &[PathBuf]) -> String {
    let checkout = Checkout::at(top);
    let Ok(mut reader) = Reader::of(&checkout, true) else { return String::new() };
    reader.imports = true;
    let root = reader.root.clone();
    for file in files {
        let bytes = std::fs::read(file).unwrap_or_default();
        reader.file(file, &file.strip_prefix(top).unwrap_or(file).display().to_string(), &bytes);
        reader.commands(&root, file.parent().unwrap_or(&root), &String::from_utf8_lossy(&bytes));
    }
    reader.digest()
}

struct Reader<'a> {
    root: PathBuf,
    packages: &'a OnceCell<Vec<PathBuf>>,
    programs: bool,
    /// Whether the files count too that a program in another language takes along.
    imports: bool,
    seen: HashSet<(PathBuf, String)>,
    /// Commands that were read, and in which folder. Ends scripts that name themselves.
    followed: HashSet<(PathBuf, String)>,
    shown: Vec<String>,
    exact: Sha256,
    /// All of it, for programs of Git and agents.
    text: String,
    is_whole: bool,
}

impl<'a> Reader<'a> {
    fn of(checkout: &'a Checkout, programs: bool) -> std::io::Result<Self> {
        Ok(Self {
            root: inside::real(checkout.root)?,
            packages: &checkout.packages,
            programs,
            imports: false,
            seen: HashSet::new(),
            followed: HashSet::new(),
            shown: Vec::new(),
            exact: Sha256::new(),
            text: String::new(),
            is_whole: true,
        })
    }

    /// False when it's known already.
    fn add(&mut self, from: &Path, shown: String, exact: &[u8]) -> bool {
        if !self.seen.insert((from.into(), shown.clone())) {
            return false;
        }
        self.exact.update(Sha256::digest(&shown));
        self.exact.update(Sha256::digest(exact));
        if self.imports {
            self.text.push_str(&String::from_utf8_lossy(exact));
            self.text.push('\n');
        }
        match self.seen.len() - 1 {
            0..MOST_PARTS => self.shown.push(shown),
            MOST_PARTS => self.shown.push(MORE.into()),
            _ => {}
        }
        true
    }

    /// Stands for exactly this.
    fn digest(&self) -> String {
        if self.is_whole { hex::encode(self.exact.clone().finalize()) } else { TOO_MUCH.into() }
    }

    /// Follows commands that run in `folder` and are written in a file in `beside`.
    fn commands(&mut self, folder: &Path, beside: &Path, text: &str) {
        if self.followed.len() >= MOST_FOLLOWED {
            self.is_whole = false;
            self.add(&self.root.clone(), MORE.into(), b"");
            return;
        }
        if !self.followed.insert((folder.into(), text.into())) {
            return;
        }
        let text = text.replace("\\\n", " ").replace("$(MAKE)", "make").replace("${MAKE}", "make");
        let text: Vec<&str> = text.lines().filter(|line| !line.trim_start().starts_with('#')).collect();
        let (mut at, mut outer) = (folder.to_path_buf(), Vec::new());
        for piece in text.join("\n").split_inclusive(['&', ';', '|', '\n', '(', ')', '`']) {
            let words = piece.split(|c: char| c.is_whitespace() || c == '=');
            let words: Vec<&str> =
                words.map(|word| word.trim_matches(|c| "\"'\\`{}[],&;|()".contains(c))).filter(|word| !word.is_empty()).collect();
            let mut here = at.clone();
            for pair in words.windows(2) {
                let changes = matches!(pair[0], "cd" | "pushd");
                if (changes || matches!(pair[0], "-C" | "--prefix" | "--cwd" | "--dir" | "--directory" | "--working-directory"))
                    && let Some(folder) = self.find(&at, beside, pair[1]).filter(|path| path.is_dir() && path.starts_with(&self.root))
                {
                    here = folder;
                    if changes {
                        at = here.clone();
                    }
                }
            }
            for (i, word) in words.iter().enumerate() {
                let rest = &words[i + 1..];
                match *word {
                    "npm" | "pnpm" | "yarn" | "bun" | "npx" | "pnpx" | "bunx" | "run-p" | "run-s" | "npm-run-all" | "turbo" | "nx"
                    | "lerna" | "--run" => self.packages(&here, word, rest),
                    "make" | "gmake" | "just" => self.recipes(&here, *word == "just", rest),
                    word => match word.split_once(':') {
                        // As `concurrently` names them.
                        Some(("npm" | "pnpm" | "yarn" | "bun", script)) => self.packages(&here, "--run", &[script]),
                        _ => {
                            let before = words[..i].iter().rev().find(|word| !word.starts_with('-'));
                            self.script(&here, beside, word, before.is_some_and(|word| is_shell(word) || matches!(*word, "source" | ".")));
                        }
                    },
                }
            }
            match piece.chars().last() {
                Some('(') => outer.push(at.clone()),
                Some(')') => at = outer.pop().unwrap_or(at),
                _ => {}
            }
        }
    }

    /// Where a file or folder can be that a script names. Which folder `$DIR` or `$(dirname "$0")` is, isn't known. An error is
    /// a place on another computer, where nobody looks before a yes.
    fn ways(&self, folder: &Path, beside: &Path, word: &str) -> Vec<Result<PathBuf, PathBuf>> {
        let word = if word.starts_with(['$', '/']) { word.split_once('/').map(|(_, rest)| rest) } else { Some(word) };
        let way = |word: &str, from: &Path| match inside::join(from, word) {
            Ok(way) if !inside::leads_to_another_computer(&way) => Ok(way),
            _ => Err(from.join(word)),
        };
        word.map_or_else(Vec::new, |word| [folder, beside, &self.root].map(|from| way(word, from)).into())
    }

    fn find(&self, folder: &Path, beside: &Path, word: &str) -> Option<PathBuf> {
        let whole = Path::new(word);
        if word.starts_with('/')
            && !inside::is_far(whole)
            && let Ok(path) = inside::real(whole)
            && path.starts_with(&self.root)
        {
            return Some(path);
        }
        self.ways(folder, beside, word).into_iter().flatten().find_map(|way| way.canonicalize().ok())
    }

    fn script(&mut self, folder: &Path, beside: &Path, word: &str, for_shell: bool) {
        if !for_shell && !word.contains(['/', '.']) {
            return;
        }
        let outside = format!("{word}, which is outside of the project");
        if let Some(path) = self.ways(folder, beside, word).into_iter().find_map(Result::err) {
            self.add(&path, outside, b"");
            return;
        }
        let Some(path) = self.find(folder, beside, word).filter(|path| path.is_file()) else { return };
        let Ok(inside) = path.strip_prefix(&self.root) else {
            // Its text could be anything on this computer.
            self.add(&path, outside, &std::fs::read(&path).unwrap_or_default());
            return;
        };
        if inside.iter().any(|part| MADE_BY_TOOLS.iter().any(|made| part == *made)) {
            return;
        }
        let kind = path.extension().and_then(|kind| kind.to_str()).unwrap_or_default();
        let Ok(bytes) = inside::read(&path) else { return };
        let first = String::from_utf8_lossy(bytes.split(|byte| *byte == b'\n').next().unwrap_or_default()).into_owned();
        let interpreter = first.strip_prefix("#!");
        let shell = for_shell || is_shell(kind) || interpreter.is_some_and(|line| line.split_whitespace().any(is_shell));
        if !shell && !(self.programs && (interpreter.is_some() || CODE.contains(&kind) || can_run(&path))) {
            return;
        }
        let name = inside.display().to_string();
        let is_new = self.file(&path, &name, &bytes);
        if shell {
            // Also when it's known: from another folder it can run something else.
            let beside = path.parent().unwrap_or(folder).to_path_buf();
            self.commands(folder, &beside, &String::from_utf8_lossy(&bytes));
        } else if self.imports && is_new {
            self.taken_along(&path, &String::from_utf8_lossy(&bytes));
        }
    }

    /// False when it's known already.
    fn file(&mut self, path: &Path, name: &str, bytes: &[u8]) -> bool {
        let secret = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with(".env"));
        let shown = match std::str::from_utf8(bytes) {
            // How much there is, because the end can be out of view.
            Ok(text) if !secret => match text.lines().count() {
                1 => format!("{name}, 1 line:\n{}", shortened(name, text)),
                lines => format!("{name}, {lines} lines:\n{}", shortened(name, text)),
            },
            _ => format!("with {name}"),
        };
        self.add(path, shown, bytes)
    }

    /// The files beside a program that it names as JavaScript and Python do.
    fn taken_along(&mut self, program: &Path, text: &str) {
        static NAMED: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"["'](\.{1,2}/[^"'\n]+)["']|(?m)^\s*(?:from|import)\s+\.?([\w.]+)"#).expect("the pattern is valid")
        });
        let Some(folder) = program.parent().map(Path::to_path_buf) else { return };
        for found in NAMED.captures_iter(text) {
            let name = found.get(1).map_or_else(|| found[2].replace('.', "/"), |path| path.as_str().to_string());
            let endings = ["", ".js", ".cjs", ".mjs", ".ts", ".json", ".py", "/index.js", "/index.ts", "/__init__.py"];
            let file = endings.iter().map(|ending| folder.join(format!("{name}{ending}"))).find(|path| inside::is_file(path));
            if let Some(path) = file.and_then(|path| inside::real(&path).ok()).filter(|path| path.starts_with(&self.root))
                && let Ok(bytes) = inside::read(&path)
                && self.file(&path, &path.strip_prefix(&self.root).unwrap_or(&path).display().to_string(), &bytes)
            {
                self.taken_along(&path, &String::from_utf8_lossy(&bytes));
            }
        }
    }

    /// The closest package.json counts, as for the package managers themselves.
    fn packages(&mut self, folder: &Path, runner: &str, words: &[&str]) {
        let Some(own) = self.up_from(folder).find(|folder| inside::is_file(&folder.join("package.json"))) else { return };
        let Some(package) = package_json(&own) else { return };
        let is = |known: &[&str]| words.iter().any(|word| known.contains(word));
        let installs = matches!(runner, "npm" | "pnpm" | "yarn" | "bun")
            && (words.is_empty() || is(&["ci", "clean-install", "install", "i", "add", "update", "link", "rebuild", "pack", "publish"]));
        let of_others = is(&["-w", "-ws", "--workspace", "--workspaces", "workspace", "workspaces", "-r", "--recursive", "-F", "--filter"]);
        let everywhere = matches!(runner, "turbo" | "nx" | "lerna")
            || of_others
            || installs && (package.get("workspaces").is_some() || inside::is_file(&self.root.join("pnpm-workspace.yaml")));
        let mut folders = vec![own.clone()];
        if everywhere {
            let packages = self.packages.get_or_init(|| globs::files(&self.root, "**/package.json").unwrap_or_default());
            folders.extend(packages.iter().filter_map(|file| Some(self.root.join(file.parent()?))).filter(|folder| *folder != own));
        }
        let names: Vec<&str> = match installs {
            true => vec!["install", "prepublish", "prepublishOnly", "pack", "prepare", "publish", "dependencies"],
            false => words.iter().map(|word| if *word == "t" { "test" } else { word }).collect(),
        };
        for folder in folders {
            let Some(package) = package_json(&folder) else { continue };
            let Some(scripts) = package["scripts"].as_object() else { continue };
            let file = folder.join("package.json");
            let from = file.strip_prefix(&self.root).ok().filter(|file| file.iter().count() > 1);
            for name in &names {
                let pattern = name.contains('*').then(|| globs::compile(name).ok()).flatten();
                let named =
                    scripts.keys().map(String::as_str).filter(|script| pattern.as_ref().is_some_and(|pattern| pattern.is_match(script)));
                for name in named.chain([*name]) {
                    // Its neighbours run with it.
                    for name in [format!("pre{name}"), name.to_string(), format!("post{name}")] {
                        let Some(script) = scripts.get(&name).and_then(|script| script.as_str()) else { continue };
                        let from = from
                            .map(|from| format!(" (in {})", from.display().to_string().replace(std::path::MAIN_SEPARATOR, "/")))
                            .unwrap_or_default();
                        self.add(&file, visible(&format!("{name}: {script}{from}")), script.as_bytes());
                        self.commands(&folder, &folder, script);
                    }
                }
            }
        }
        for folder in [&own, &self.root.clone()] {
            for name in SETTINGS {
                if let Ok(text) = inside::read(&folder.join(name)) {
                    self.add(&folder.join(name), format!("with {name}"), &text);
                }
            }
        }
    }

    fn recipes(&mut self, folder: &Path, just: bool, words: &[&str]) {
        let named = words.windows(2).find(|pair| matches!(pair[0], "-f" | "--file" | "--makefile" | "--justfile"));
        let main = match named {
            Some(pair) => self.find(folder, folder, pair[1]).filter(|path| path.is_file()),
            None if just => self.up_from(folder).find_map(|folder| file_in(&folder, JUST_FILES)),
            None => file_in(folder, MAKE_FILES),
        };
        let Some(main) = main else { return };
        let folder = if just { main.parent().unwrap_or(folder) } else { folder }.to_path_buf();
        let (mut text, mut files, mut open) = (String::new(), Vec::new(), vec![main.clone()]);
        while let Some(file) = open.pop() {
            let inside = inside::real(&file).is_ok_and(|file| file.starts_with(&self.root));
            if !inside || files.contains(&file) {
                continue;
            }
            let Ok(one) = inside::read_to_string(&file) else { continue };
            let from = if just { file.parent().unwrap_or(&folder) } else { &folder };
            open.extend(one.lines().flat_map(|line| included(from, line)));
            text.push_str(&one);
            text.push('\n');
            files.push(file);
        }
        let names: Vec<String> = files.iter().map(|file| file.strip_prefix(&self.root).unwrap_or(file).display().to_string()).collect();
        let recipes = recipes(&text, just);
        let mut open: Vec<String> =
            words.iter().filter(|word| recipes.iter().any(|recipe| recipe.is(word))).map(|word| word.to_string()).collect();
        if words.is_empty() {
            let first = recipes.iter().flat_map(|recipe| &recipe.names).find(|name| !name.starts_with('.'));
            open.extend(first.cloned());
        }
        // Whatever is asked for, these run or bring something along as soon as the file is read.
        let runs = |line: &&str| {
            !included(&folder, line).is_empty() || ["$(shell", "!=", "$(eval", "= `", "shell("].iter().any(|mark| line.contains(mark))
        };
        let at_once: Vec<&str> = text.lines().filter(|line| !line.starts_with([' ', '\t', '#'])).filter(runs).collect();
        let shown = if open.is_empty() { shortened(&names[0], &text) } else { visible(&at_once.join("\n")) };
        self.add(&main, format!("from {}\n{shown}", names.join(", ")).trim_end().to_string(), text.as_bytes());
        while let Some(name) = open.pop() {
            for recipe in recipes.iter().filter(|recipe| recipe.is(&name)) {
                if self.add(&main, visible(&recipe.text), b"") {
                    open.extend(recipe.after.iter().cloned());
                    let body = recipe.body.replace("\\\n", " ");
                    // Each line has a shell of its own, unless they are one script.
                    let scripts = if body.trim_start().starts_with("#!") { vec![body.as_str()] } else { body.lines().collect() };
                    for script in scripts {
                        self.commands(&folder, &folder, script.trim_start_matches([' ', '\t', '@', '-', '+']));
                    }
                }
            }
        }
    }

    /// This folder and those around it, up to the top of the checkout.
    fn up_from(&self, folder: &Path) -> impl Iterator<Item = PathBuf> + use<> {
        let up: Vec<PathBuf> = folder.ancestors().take_while(|folder| folder.starts_with(&self.root)).map(PathBuf::from).collect();
        up.into_iter()
    }
}

fn is_shell(program: &str) -> bool {
    matches!(program.rsplit('/').next().unwrap_or_default(), "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish")
}

fn can_run(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata().is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
    }
    // Windows goes by the name. What a setup writes, such as a note, is no program.
    #[cfg(not(unix))]
    {
        let set = std::env::var("PATHEXT").unwrap_or_default();
        let kinds = if set.is_empty() { ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC" } else { &set };
        let kind = format!(".{}", path.extension().unwrap_or_default().to_string_lossy());
        kinds.split(';').chain([".PS1"]).any(|runs| runs.eq_ignore_ascii_case(&kind))
    }
}

/// The first of these that is there, with the name it really has: a Mac finds `Makefile` under `makefile` too.
fn file_in(folder: &Path, names: &[&str]) -> Option<PathBuf> {
    let name = names.iter().find(|name| inside::is_file(&folder.join(name)))?;
    let real = folder.read_dir().ok()?.flatten().map(|entry| entry.file_name());
    let real: Vec<_> = real.filter(|real| real.eq_ignore_ascii_case(name)).collect();
    Some(folder.join(real.iter().find(|real| *real == name).or(real.first())?))
}

/// The name and text of the justfile or the Makefile in this folder.
pub fn recipe_file(folder: &Path, just: bool) -> Option<(&'static str, String)> {
    let names = if just { JUST_FILES } else { MAKE_FILES };
    let file = file_in(folder, names)?;
    let name = names.iter().find(|name| file.ends_with(name)).or(names.last())?;
    Some((*name, small_file(&file).ok()??))
}

/// The files that a line of a Makefile or justfile brings along.
fn included(folder: &Path, line: &str) -> Vec<PathBuf> {
    let mut words = line.split_whitespace().map(|word| word.trim_matches(['\'', '"']));
    match words.next() {
        Some("include" | "-include" | "sinclude" | "import" | "import?") => {
            words.flat_map(|name| globs::files(folder, name).unwrap_or_default()).map(|file| folder.join(file)).collect()
        }
        Some("mod" | "mod?") => {
            let Some(name) = words.next() else { return Vec::new() };
            let usual = [format!("{name}.just"), format!("{name}/mod.just"), format!("{name}/justfile"), format!("{name}/.justfile")];
            let files = words.map(String::from).chain(usual).filter_map(|name| inside::join(folder, name).ok());
            files.into_iter().find(|path| inside::is_file(path)).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

pub struct Recipe {
    pub names: Vec<String>,
    /// It can be run by its name alone.
    pub alone: bool,
    after: Vec<String>,
    text: String,
    body: String,
}

impl Recipe {
    pub fn is(&self, name: &str) -> bool {
        self.names.iter().any(|known| known == name)
    }
}

/// The recipes of a justfile or a Makefile.
pub fn recipes(text: &str, just: bool) -> Vec<Recipe> {
    let mut found: Vec<Recipe> = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        let indented = line.starts_with([' ', '\t']);
        if let Some(recipe) = found.last_mut().filter(|_| inside && indented) {
            recipe.text.push_str(&format!("\n{}", line.trim_end()));
            recipe.body.push_str(&format!("\n{line}"));
            continue;
        }
        let sets = |after: &str| after.starts_with('=') || after.starts_with(":=");
        let head = line
            .split_once(':')
            .filter(|(names, after)| !indented && !line.starts_with('#') && !sets(after) && (just || !names.contains('=')));
        if let Some((names, after)) = head {
            let names: Vec<String> = names.split_whitespace().map(|name| name.trim_start_matches('@').to_string()).collect();
            let (after, body) = after.split_once(';').unwrap_or((after, ""));
            let after = after.split('#').next().unwrap_or_default().split(|c: char| c.is_whitespace() || ":|&()".contains(c));
            found.push(Recipe {
                alone: !just || names.len() == 1,
                names: if just { names.into_iter().take(1).collect() } else { names },
                after: after.filter(|name| !name.is_empty()).map(String::from).collect(),
                text: line.trim_end().into(),
                body: body.into(),
            });
            inside = true;
        } else if !line.trim().is_empty() {
            inside = false;
        }
    }
    found
}

fn shortened(name: &str, text: &str) -> String {
    let text = text.trim_end();
    let lines = text.lines().take(SHOWN_LINES).map(|line| line.len() + 1).sum::<usize>().min(text.len());
    let end = text.char_indices().nth(SHOWN_CHARS).map_or(lines, |(at, _)| at.min(lines));
    match text.get(..end).filter(|_| end < text.trim_end().len()) {
        Some(start) => format!("{}\n[The rest of {name} isn't shown. It has {} lines.]", visible(start.trim_end()), text.lines().count()),
        None => visible(text),
    }
}

/// Text as someone has to see it before they agree: with the characters that hide or turn around others spelled
/// out, and without gaps that push the end out of view.
pub fn visible(text: &str) -> String {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        // The joiner and the variation selector that emoji are made of stay.
        Regex::new(r"[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\x{115f}\x{1160}\x{3164}\x{ffa0}\x{2800}--[\n\t\x{200d}]]").expect("the pattern is valid")
    });
    static GAP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n(?:[^\S\n]*\n){3,}|[^\S\n]{60,}").expect("the pattern is valid"));
    let text = text.replace("\r\n", "\n");
    let text = HIDDEN.replace_all(&text, |found: &regex::Captures| found[0].escape_unicode().to_string());
    let gap = |found: &regex::Captures| match found[0].matches('\n').count() {
        0 => format!(" [{} spaces] ", found[0].chars().count()),
        lines => format!("\n[{} empty lines]\n", lines - 1),
    };
    GAP.replace_all(&text, gap).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_git_runs_counts_with_all_it_names() {
        let root = std::env::temp_dir().join(crate::new_id("behind"));
        for (file, text) in [
            (".husky/_/pre-commit", "#!/usr/bin/env sh\n. \"${0%/*}/h\"\n"),
            (".husky/_/h", "sh -e \".husky/$n\"\n"),
            (".husky/pre-commit", "npx lint-staged\nnode scripts/check.js\n"),
            (".lintstagedrc.json", r#"{ "*.ts": "scripts/fix.sh" }"#),
            ("scripts/fix.sh", "#!/bin/sh\ntrue\n"),
            ("scripts/check.js", "const { a } = require('./part')\n"),
            ("scripts/part.js", "import b from \"../deep/other.mjs\"\n"),
            ("deep/other.mjs", "export default 1\n"),
            ("tools/clean.py", "import helper\n"),
            ("tools/helper.py", "pass\n"),
            ("package.json", r#"{ "name": "x", "lint-staged": { "*.css": "scripts/style.sh" } }"#),
            ("scripts/style.sh", "true\n"),
            ("src/app.ts", "x\n"),
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        }
        let hooks = [".husky/pre-commit", ".husky/_/h", ".husky/_/pre-commit"].map(|hook| root.canonicalize().unwrap().join(hook));
        let read = || of_git(&root, &["filter.own.clean = python3 tools/clean.py %f"], &hooks, None);
        let OfGit { shown, digest: first, .. } = read();
        assert!(shown.iter().any(|part| part.replace('\\', "/").starts_with(".husky/pre-commit, 2 lines:\nnpx lint-staged")), "{shown:?}");
        for (file, counts) in [
            (".husky/_/h", true),
            (".husky/pre-commit", true),
            (".lintstagedrc.json", true),
            ("scripts/fix.sh", true),
            ("scripts/style.sh", true),
            ("scripts/check.js", true),
            ("scripts/part.js", true),
            ("deep/other.mjs", true),
            ("tools/clean.py", true),
            ("tools/helper.py", true),
            ("src/app.ts", false),
        ] {
            let before = std::fs::read_to_string(root.join(file)).unwrap();
            std::fs::write(root.join(file), format!("{before}\n# more\n")).unwrap();
            assert_eq!(read().digest != first, counts, "{file}");
            std::fs::write(root.join(file), before).unwrap();
        }
        assert_eq!(read().digest, first);
        std::fs::remove_dir_all(root).unwrap();
    }
}
