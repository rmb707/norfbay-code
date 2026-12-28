//! An index of a project's symbols, of the places that use them and of how its files depend on each other. It reads
//! source text line by line, without a compiler, so it answers at once and also for code that doesn't build.

use nb_core::inside;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

const MAX_WORKSPACES: usize = 24;
/// Reading a project keeps a disk and a core busy, so only so many are read at the same time.
const MAX_READ_AT_ONCE: usize = 2;
const MAX_INDEXED_FILES: usize = 12_000;
/// Folders outside Git can be anything, also somebody's whole disk.
const MAX_WALKED: usize = 100_000;
const MAX_FILE_BYTES: u64 = 512 * 1024;
const MAX_SYMBOLS_PER_FILE: usize = 500;
/// Names and paths that are longer were not written by a person. Each is copied and split many times.
const MAX_NAME: usize = 200;
/// How many braces of a `use` are read inside each other.
const MAX_USE_DEPTH: usize = 16;
const MAX_GROUPS_LISTED: usize = 16;
/// Without a focus, a project with more files than this is shown by its folders.
const MAX_FILES_AT_ONCE: usize = 60;
const MAX_FOLDERS_AT_ONCE: usize = 40;
/// The files are looked at again when the last look is older.
const FRESH: Duration = Duration::from_secs(2);

/// They say what a project uses, so language servers hear about them like about code.
const MANIFESTS: [&str; 10] = [
    "Cargo.toml",
    "Cargo.lock",
    "go.mod",
    "go.sum",
    "go.work",
    "package.json",
    "jsconfig.json",
    "pyproject.toml",
    "pyrightconfig.json",
    "setup.cfg",
];

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".next",
    ".turbo",
    ".cache",
    "__pycache__",
    ".venv",
    "venv",
    "vendor",
    ".svelte-kit",
    ".nuxt",
    "coverage",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LspDiagnostic {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub end_line: Option<usize>,
    pub end_column: Option<usize>,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub code: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LspServerStatus {
    pub language: String,
    pub server: String,
    pub state: ServerState,
    /// Why, when it isn't ready.
    pub detail: Option<String>,
}

/// Only `Ready` means that no problems listed is good news.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ServerState {
    Ready,
    /// It has not finished looking.
    Working,
    /// Not installed.
    Unavailable,
    /// It would run the project's own programs, which the user has not allowed.
    Blocked,
    Failed,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileDiagnosticCounts {
    pub errors: usize,
    pub warnings: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiagnosticsSnapshot {
    pub root: String,
    pub error_count: usize,
    pub warning_count: usize,
    pub diagnostics: Vec<LspDiagnostic>,
    /// How many files the servers were asked about. Others may have problems nobody has looked for.
    pub checked_files: usize,
    pub servers: Vec<LspServerStatus>,
    pub file_counts: BTreeMap<String, FileDiagnosticCounts>,
    /// When a server waits for a yes: the settings for agents that the yes is about as well, and what stands for them.
    #[serde(default)]
    pub left_out: Vec<String>,
    #[serde(default)]
    pub settings: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    Method,
    Struct,
    Class,
    Trait,
    Interface,
    Enum,
    TypeAlias,
    Component,
    Module,
    Const,
    Export,
}

impl SymbolKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Struct => "struct",
            Self::Class => "class",
            Self::Trait => "trait",
            Self::Interface => "interface",
            Self::Enum => "enum",
            Self::TypeAlias => "type_alias",
            Self::Component => "component",
            Self::Module => "module",
            Self::Const => "const",
            Self::Export => "export",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodeSymbol {
    pub name: String,
    pub kind: SymbolKind,
    pub file: String,
    pub line: usize,
    pub signature: String,
    pub exported: bool,
    pub language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SymbolReference {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub snippet: String,
    pub is_definition: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodemapNode {
    /// The path of a file or, when `is_folder`, of a folder. The project's own folder is `.`.
    pub id: String,
    pub is_folder: bool,
    pub label: String,
    pub module: String,
    pub language: String,
    pub symbol_count: usize,
    pub key_symbols: Vec<String>,
    pub file_count: usize,
    pub incoming_count: usize,
    pub outgoing_count: usize,
    pub error_count: usize,
    pub warning_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodemapEdge {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub weight: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CodemapGraph {
    pub root: String,
    pub focus: Option<String>,
    pub depth: usize,
    pub total_files: usize,
    pub total_symbols: usize,
    pub cycle_count: usize,
    /// The first of them, each from a file back to itself.
    pub cycles: Vec<Vec<String>>,
    pub nodes: Vec<CodemapNode>,
    pub edges: Vec<CodemapEdge>,
    pub truncated: bool,
}

impl CodemapGraph {
    /// Adds what language servers found. A folder shows what is in the files it stands for.
    pub fn add_problems(&mut self, counts: &BTreeMap<String, FileDiagnosticCounts>) {
        let places: HashMap<String, usize> = self.nodes.iter().enumerate().map(|(at, node)| (node.id.clone(), at)).collect();
        for (file, found) in counts {
            let at = places.get(file).or_else(|| folders_above(file).find_map(|folder| places.get(folder)));
            if let Some(node) = at.map(|&at| &mut self.nodes[at]) {
                node.error_count += found.errors;
                node.warning_count += found.warnings;
            }
        }
    }
}

/// Changes when the file does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl FileStamp {
    fn from_meta(meta: &std::fs::Metadata) -> Self {
        Self { modified: meta.modified().ok(), len: meta.len() }
    }

    pub fn is_since(&self, time: SystemTime) -> bool {
        self.modified.is_some_and(|modified| modified >= time)
    }

    pub fn of(path: &Path) -> Option<Self> {
        inside::metadata(path).ok().map(|meta| Self::from_meta(&meta))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RawImport {
    specifier: String,
    kind: &'static str,
}

#[derive(Debug, Clone)]
struct IndexedFile {
    language: &'static str,
    stamp: FileStamp,
    symbols: Vec<CodeSymbol>,
    imports: Vec<RawImport>,
    /// Hashes of the names in the file, sorted. They say which files are worth reading for a name.
    names: Vec<u32>,
}

struct WorkspaceIndex {
    root: PathBuf,
    files: BTreeMap<String, IndexedFile>,
    manifests: BTreeMap<String, FileStamp>,
    too_large: usize,
    too_many: usize,
    unreadable: usize,
    looked: Option<Instant>,
    reparse_count: usize,
}

impl WorkspaceIndex {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            files: BTreeMap::new(),
            manifests: BTreeMap::new(),
            too_large: 0,
            too_many: 0,
            unreadable: 0,
            looked: None,
            reparse_count: 0,
        }
    }

    fn ensure_fresh(&mut self) {
        if self.looked.is_some_and(|at| at.elapsed() < FRESH) {
            return;
        }
        let _turn = Turn::take();
        let mut before = std::mem::take(&mut self.files);
        let mut listed = list_files(&self.root);
        listed.retain(|path| !path.split('/').any(|part| matches!(part, "node_modules" | "vendor" | ".venv" | "__pycache__")));
        let is_manifest = |path: &&String| {
            let name = path.rsplit('/').next().unwrap_or(path);
            MANIFESTS.contains(&name) || (name.starts_with("tsconfig") && name.ends_with(".json")) || path.ends_with(".cargo/config.toml")
        };
        let stamp = |path: &String| Some((path.clone(), FileStamp::of(&self.root.join(path))?));
        self.manifests = listed.iter().filter(is_manifest).filter_map(stamp).collect();
        listed.retain(|path| detect_language(path).is_some());
        self.too_many = listed.len().saturating_sub(MAX_INDEXED_FILES);
        listed.truncate(MAX_INDEXED_FILES);
        (self.too_large, self.unreadable) = (0, 0);
        for rel in listed {
            let Ok(meta) = inside::metadata(&self.root.join(&rel)) else { continue };
            if !meta.is_file() {
                continue;
            }
            if meta.len() > MAX_FILE_BYTES {
                self.too_large += 1;
                continue;
            }
            let stamp = FileStamp::from_meta(&meta);
            let known = before.remove(&rel).filter(|known| known.stamp == stamp);
            let file = known.or_else(|| {
                self.reparse_count += 1;
                // A file that a parser can't take must not cost the project all the others.
                std::panic::catch_unwind(|| index_single_file(&self.root, &rel, stamp)).ok().flatten()
            });
            match file {
                Some(file) => drop(self.files.insert(rel, file)),
                None => self.unreadable += 1,
            }
        }
        self.looked = Some(Instant::now());
    }
}

/// One of the places for reading a project, free again when this is dropped.
struct Turn;

static READING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

impl Turn {
    fn take() -> Self {
        let reading = READING.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut reading = READING.1.wait_while(reading, |reading| *reading >= MAX_READ_AT_ONCE).unwrap_or_else(PoisonError::into_inner);
        *reading += 1;
        Self
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        *READING.0.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        READING.1.notify_one();
    }
}

struct Workspace {
    index: Arc<Mutex<WorkspaceIndex>>,
    /// Kept out here, so that saving a file never waits for a project that is being read.
    changed: bool,
    used: Instant,
}

/// The indexes of the projects that were asked about last.
pub struct CodeIndexManager {
    workspaces: Mutex<HashMap<PathBuf, Workspace>>,
}

/// The one that the app and its agents share.
pub fn shared_code_index() -> &'static CodeIndexManager {
    static SHARED: LazyLock<CodeIndexManager> = LazyLock::new(CodeIndexManager::new);
    &SHARED
}

impl CodeIndexManager {
    fn new() -> Self {
        Self { workspaces: Mutex::new(HashMap::new()) }
    }

    /// The index, and whether a file was written since it was last asked for.
    fn workspace(&self, root: &Path) -> (Arc<Mutex<WorkspaceIndex>>, bool) {
        let key = inside::real(root).unwrap_or_else(|_| root.to_path_buf());
        let mut all = self.workspaces.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MAX_WORKSPACES
            && !all.contains_key(&key)
            && let Some(oldest) = all.iter().min_by_key(|(_, workspace)| workspace.used).map(|(key, _)| key.clone())
        {
            all.remove(&oldest);
        }
        let new = || Workspace { index: Arc::new(Mutex::new(WorkspaceIndex::new(key.clone()))), changed: false, used: Instant::now() };
        let workspace = all.entry(key.clone()).or_insert_with(new);
        workspace.used = Instant::now();
        (workspace.index.clone(), std::mem::take(&mut workspace.changed))
    }

    fn with_workspace<T>(&self, root: &Path, f: impl FnOnce(&WorkspaceIndex) -> T) -> T {
        let (workspace, changed) = self.workspace(root);
        let mut index = workspace.lock().unwrap_or_else(PoisonError::into_inner);
        if changed {
            index.looked = None;
        }
        index.ensure_fresh();
        f(&index)
    }

    /// Something in the project was just written, so the next question looks at its files again.
    pub fn changed(&self, root: &Path) {
        let key = inside::real(root).unwrap_or_else(|_| root.to_path_buf());
        if let Some(workspace) = self.workspaces.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&key) {
            workspace.changed = true;
        }
    }

    /// The files with one of these extensions and how they are now, the last changed first.
    pub fn files(&self, root: &Path, extensions: &[String]) -> Vec<(String, FileStamp)> {
        self.with_workspace(root, |ws| {
            let fitting = ws.files.iter().filter(|(path, _)| has_extension(path, extensions));
            let mut files: Vec<_> = fitting.map(|(path, file)| (path.clone(), file.stamp)).collect();
            files.sort_by(|a, b| b.1.modified.cmp(&a.1.modified).then_with(|| a.0.cmp(&b.0)));
            files
        })
    }

    /// The files that say what the project uses, such as each `Cargo.toml`, and how they are now.
    pub fn manifests(&self, root: &Path) -> BTreeMap<String, FileStamp> {
        self.with_workspace(root, |ws| ws.manifests.clone())
    }

    /// What a search didn't look at. Nothing found is only an answer together with this.
    pub fn not_read(&self, root: &Path) -> String {
        self.with_workspace(root, |ws| {
            let left_out = [
                (ws.too_large, format!("over {} KB", MAX_FILE_BYTES / 1024)),
                (ws.too_many, format!("past the first {MAX_INDEXED_FILES}")),
                (ws.unreadable, "that can't be read".into()),
            ];
            let left_out: Vec<String> =
                left_out.into_iter().filter(|(count, _)| *count > 0).map(|(count, why)| format!("{count} {why}")).collect();
            let mut said = String::from("Only Rust, TypeScript, JavaScript, Python, Go, C and C++ are read.");
            if !left_out.is_empty() {
                said.push_str(&format!(" Files left out: {}.", left_out.join(", ")));
            }
            said
        })
    }

    pub fn workspace_symbols(&self, root: &Path, query: &str, kind: Option<&str>, language: Option<&str>, limit: usize) -> Vec<CodeSymbol> {
        let found = self.symbols_named(root, query, kind, language, limit);
        match last_part(query) {
            Some(name) if found.is_empty() => self.symbols_named(root, name, kind, language, limit),
            _ => found,
        }
    }

    fn symbols_named(&self, root: &Path, query: &str, kind: Option<&str>, language: Option<&str>, limit: usize) -> Vec<CodeSymbol> {
        let cap = limit.clamp(1, 300);
        let q = query.trim().to_ascii_lowercase();
        let kind_filter = kind.map(|k| k.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
        let lang_filter = language.map(|l| l.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());

        self.with_workspace(root, |ws| {
            let mut scored: Vec<(i32, &CodeSymbol)> = Vec::new();
            for file in ws.files.values() {
                if let Some(ref lf) = lang_filter
                    && !language_matches(file.language, lf)
                {
                    continue;
                }
                for sym in &file.symbols {
                    if let Some(ref kf) = kind_filter
                        && sym.kind.as_str() != kf.as_str()
                    {
                        continue;
                    }
                    let Some(score) = score_symbol(sym, &q) else {
                        continue;
                    };
                    scored.push((score, sym));
                }
            }
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.name.len().cmp(&b.1.name.len()))
                    .then_with(|| a.1.file.cmp(&b.1.file))
                    .then_with(|| a.1.line.cmp(&b.1.line))
            });
            scored.into_iter().take(cap).map(|(_, s)| s.clone()).collect()
        })
    }

    /// Where a name is defined and used, the definitions first. It goes by the name alone: two things with the same name
    /// are found together.
    pub fn find_references(&self, root: &Path, symbol: &str, file_scope: Option<&str>, limit: usize) -> Vec<SymbolReference> {
        let sym = last_part(symbol).unwrap_or(symbol.trim());
        if sym.is_empty() {
            return Vec::new();
        }
        let cap = limit.clamp(1, 300);
        let scope = file_scope.map(normalize_rel_path).filter(|s| !s.is_empty());
        let hash = name_hash(sym);
        // Which files, and the lines that define it there. Reading them needs no lock.
        let (root, mut files) = self.with_workspace(root, |ws| {
            let named = ws
                .files
                .iter()
                .filter(|(path, file)| scope.as_ref().is_none_or(|wanted| wanted == *path) && file.names.binary_search(&hash).is_ok());
            let files: Vec<(String, Vec<usize>)> =
                named.map(|(path, file)| (path.clone(), file.symbols.iter().filter(|s| s.name == sym).map(|s| s.line).collect())).collect();
            (ws.root.clone(), files)
        });
        files.sort_by_key(|(_, defined)| defined.is_empty());

        let (mut defs, mut uses) = (Vec::new(), Vec::new());
        for (path, defined) in files {
            if defined.is_empty() && defs.len() + uses.len() >= cap {
                break;
            }
            let Some(text) = read_inside(&root, &path) else { continue };
            // One line out of a key says nothing about it.
            let clean = nb_core::redact_private_keys(&text);
            for (at, (line, clean)) in text.lines().zip(clean.lines()).enumerate() {
                for column in find_identifier_columns(line, sym) {
                    let is_definition = defined.contains(&(at + 1));
                    let to = if is_definition { &mut defs } else { &mut uses };
                    if to.len() < cap {
                        let snippet = truncate_chars(clean.trim(), 160);
                        to.push(SymbolReference { file: path.clone(), line: at + 1, column, snippet, is_definition });
                    }
                }
            }
        }
        defs.extend(uses);
        defs.truncate(cap);
        defs
    }

    /// How the files depend on each other: around `focus`, which is a file or a folder, or else the whole project. A
    /// large project is shown by its folders then.
    pub fn codemap(&self, root: &Path, focus: Option<&str>, depth: usize, max_nodes: usize) -> CodemapGraph {
        let depth = depth.clamp(1, 6);
        let max_nodes = max_nodes.clamp(1, 300);
        // `.` is the folder of the files at the top.
        let focus = focus.map(|focus| if focus == "." { focus.into() } else { normalize_rel_path(focus) }).filter(|s| !s.is_empty());

        self.with_workspace(root, |ws| {
            let links = Links::of(&ws.files);
            let mut cycles = groups_that_need_each_other(&links.for_cycles);
            let mut graph = CodemapGraph {
                root: ws.root.display().to_string(),
                focus: focus.clone(),
                depth,
                total_files: ws.files.len(),
                total_symbols: ws.files.values().map(|f| f.symbols.len()).sum(),
                cycle_count: cycles.len(),
                cycles: Vec::new(),
                nodes: Vec::new(),
                edges: Vec::new(),
                truncated: false,
            };
            cycles.truncate(MAX_GROUPS_LISTED);
            graph.cycles = cycles;

            if focus.is_none() && ws.files.len() > MAX_FILES_AT_ONCE {
                by_folder(&mut graph, &ws.files, &links, max_nodes.min(MAX_FOLDERS_AT_ONCE));
                return graph;
            }
            let selected = match &focus {
                Some(focus) => select_focused_neighborhood(&ws.files, &links, focus, depth),
                None => {
                    let mut all: Vec<&str> = ws.files.keys().map(String::as_str).collect();
                    all.sort_by_key(|path| std::cmp::Reverse(links.degree(path)));
                    all
                }
            };
            graph.truncated = selected.len() > max_nodes;
            let kept: BTreeSet<&str> = selected.into_iter().take(max_nodes).collect();
            graph.nodes = kept.iter().map(|path| file_node(path, &ws.files[*path], &links)).collect();
            for (&(from, to), &(kind, weight)) in &links.weights {
                if kept.contains(from) && kept.contains(to) {
                    graph.edges.push(CodemapEdge { from: from.into(), to: to.into(), kind: kind.into(), weight });
                }
            }
            graph
        })
    }
}

/// Which files use which.
struct Links<'a> {
    weights: BTreeMap<(&'a str, &'a str), (&'static str, usize)>,
    uses: BTreeMap<&'a str, BTreeSet<&'a str>>,
    used_by: BTreeMap<&'a str, BTreeSet<&'a str>>,
    /// Without Rust's `mod`: a module and the one that declares it nearly always name each other.
    for_cycles: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> Links<'a> {
    fn of(files: &'a BTreeMap<String, IndexedFile>) -> Self {
        let resolver = Resolver::new(files);
        let mut links = Self { weights: BTreeMap::new(), uses: BTreeMap::new(), used_by: BTreeMap::new(), for_cycles: BTreeMap::new() };
        for (from, file) in files {
            let from = from.as_str();
            for import in &file.imports {
                let Some(to) = resolver.resolve(from, file.language, &import.specifier) else { continue };
                links.weights.entry((from, to)).or_insert((import.kind, 0)).1 += 1;
                links.uses.entry(from).or_default().insert(to);
                links.used_by.entry(to).or_default().insert(from);
                if import.kind != "mod" {
                    links.for_cycles.entry(from).or_default().insert(to);
                }
            }
        }
        links
    }

    fn incoming(&self, path: &str) -> usize {
        self.used_by.get(path).map_or(0, BTreeSet::len)
    }

    fn outgoing(&self, path: &str) -> usize {
        self.uses.get(path).map_or(0, BTreeSet::len)
    }

    fn degree(&self, path: &str) -> usize {
        self.incoming(path) + self.outgoing(path)
    }
}

fn file_node(path: &str, file: &IndexedFile, links: &Links) -> CodemapNode {
    CodemapNode {
        id: path.to_string(),
        is_folder: false,
        label: short_label(path).to_string(),
        module: folder_of(path).to_string(),
        language: file.language.to_string(),
        symbol_count: file.symbols.len(),
        key_symbols: key_symbols(file, 6),
        file_count: 1,
        incoming_count: links.incoming(path),
        outgoing_count: links.outgoing(path),
        error_count: 0,
        warning_count: 0,
    }
}

fn key_symbols(file: &IndexedFile, most: usize) -> Vec<String> {
    let (public, own): (Vec<_>, Vec<_>) = file.symbols.iter().partition(|s| s.exported);
    let mut names: Vec<String> = Vec::new();
    for symbol in public.into_iter().chain(own) {
        if names.len() == most {
            break;
        }
        if !names.contains(&symbol.name) {
            names.push(symbol.name.clone());
        }
    }
    names
}

/// Folders deep down are counted with the one above when there would be too many.
fn by_folder(graph: &mut CodemapGraph, files: &BTreeMap<String, IndexedFile>, links: &Links, most: usize) {
    let shortened = |path: &str, levels: usize| folder_of(path).split('/').take(levels).collect::<Vec<_>>().join("/");
    let deepest = files.keys().map(|path| path.matches('/').count()).max().unwrap_or(0).max(1);
    let fits = |levels: &usize| files.keys().map(|path| shortened(path, *levels)).collect::<BTreeSet<_>>().len() <= most;
    let levels = (1..=deepest).rev().find(fits).unwrap_or(1);

    let mut folders: BTreeMap<String, Vec<(&str, &IndexedFile)>> = BTreeMap::new();
    for (path, file) in files {
        folders.entry(shortened(path, levels)).or_default().push((path, file));
    }
    let mut weights: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (&(from, to), &(_, weight)) in &links.weights {
        let (from, to) = (shortened(from, levels), shortened(to, levels));
        if from != to {
            *weights.entry((from, to)).or_default() += weight;
        }
    }
    let mut nodes: Vec<CodemapNode> = folders
        .into_iter()
        .map(|(folder, mut inside)| {
            let mut languages: BTreeMap<&str, usize> = BTreeMap::new();
            for (_, file) in &inside {
                *languages.entry(file.language).or_default() += 1;
            }
            let language = languages.into_iter().max_by_key(|&(_, count)| count).map_or("", |(language, _)| language);
            let (file_count, symbol_count) = (inside.len(), inside.iter().map(|(_, file)| file.symbols.len()).sum());
            inside.sort_by_key(|(path, _)| std::cmp::Reverse(links.incoming(path)));
            CodemapNode {
                is_folder: true,
                label: folder.clone(),
                module: folder_of(&folder).to_string(),
                language: language.to_string(),
                symbol_count,
                key_symbols: inside.iter().take(3).flat_map(|(_, file)| key_symbols(file, 2)).collect(),
                file_count,
                incoming_count: weights.keys().filter(|(_, to)| *to == folder).count(),
                outgoing_count: weights.keys().filter(|(from, _)| *from == folder).count(),
                error_count: 0,
                warning_count: 0,
                id: folder,
            }
        })
        .collect();
    nodes.sort_by(|a, b| b.file_count.cmp(&a.file_count).then_with(|| a.id.cmp(&b.id)));
    graph.truncated = nodes.len() > most;
    nodes.truncate(most);
    let kept: HashSet<&str> = nodes.iter().map(|node| node.id.as_str()).collect();
    weights.retain(|(from, to), _| kept.contains(from.as_str()) && kept.contains(to.as_str()));
    graph.edges = weights.into_iter().map(|((from, to), weight)| CodemapEdge { from, to, kind: "import".into(), weight }).collect();
    graph.nodes = nodes;
}

/// `path` from the project's folder. Empty when it leads out of it.
pub fn normalize_rel_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/");
    normalize_lexical_rel(Path::new(&path)).unwrap_or_default()
}

pub fn has_extension(path: &str, extensions: &[String]) -> bool {
    let own = Path::new(path).extension().and_then(|own| own.to_str());
    own.is_some_and(|own| extensions.iter().any(|wanted| wanted.eq_ignore_ascii_case(own)))
}

/// The files of a project, as Git knows them. In a folder outside Git, those that are there.
pub fn list_files(root: &Path) -> Vec<String> {
    let mut found = git_list_files(root).unwrap_or_else(|| walk(root));
    found.sort();
    found.dedup(); // A conflicted file is listed once per side.
    found
}

/// The files of a folder outside Git, without what its own `.gitignore` leaves out.
fn walk(root: &Path) -> Vec<String> {
    let rules = load_simple_gitignore(root);
    let (mut files, mut folders, mut walked) = (Vec::new(), vec![String::new()], 0);
    while let Some(folder) = folders.pop() {
        for entry in inside::entries(&root.join(&folder)).unwrap_or_default() {
            walked += 1;
            if walked > MAX_WALKED {
                return files;
            }
            let name = entry.name.to_string_lossy();
            let path = format!("{folder}{name}");
            let is_skipped = entry.is_dir && (IGNORED_DIRS.contains(&name.as_ref()) || (name.starts_with('.') && name != ".github"));
            if is_skipped || is_gitignored(&path, entry.is_dir, &rules) {
                continue;
            }
            if entry.is_dir {
                folders.push(path + "/");
            } else if entry.is_file {
                files.push(path);
            }
        }
    }
    files
}

/// What Git tracks or would track. Tools that fill folders are often in a repository by mistake, so those stay out.
fn git_list_files(root: &Path) -> Option<Vec<String>> {
    let args = ["ls-files", "-z", "--cached", "--others", "--exclude-standard"];
    let output = nb_core::git::blocking_command(root, &args).ok()?.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let listed = String::from_utf8_lossy(&output.stdout);
    let files: Vec<String> = listed.split('\0').filter(|path| !path.is_empty()).map(String::from).collect();
    // A folder that a repository around it ignores has none, and is read like one outside Git.
    (output.status.success() && !files.is_empty()).then_some(files)
}

#[derive(Debug, Clone)]
struct IgnoreRule {
    pattern: String,
    dir_only: bool,
    anchored: bool,
}

fn load_simple_gitignore(root: &Path) -> Vec<IgnoreRule> {
    let Ok(text) = inside::read_to_string(&root.join(".gitignore")) else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
            continue;
        }
        let dir_only = line.ends_with('/');
        let anchored = line.starts_with('/');
        let cleaned = line.trim_matches('/').to_string();
        if !cleaned.is_empty() {
            rules.push(IgnoreRule { pattern: cleaned, dir_only, anchored });
        }
    }
    rules
}

fn is_gitignored(rel_path: &str, is_dir: bool, rules: &[IgnoreRule]) -> bool {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    for rule in rules {
        if rule.dir_only && !is_dir {
            // Also ignore files inside an ignored directory prefix.
            if rel_path == rule.pattern || rel_path.starts_with(&format!("{}/", rule.pattern)) {
                return true;
            }
            if !rule.anchored && rel_path.split('/').any(|seg| seg == rule.pattern) {
                return true;
            }
            continue;
        }
        if rule.anchored || rule.pattern.contains('/') {
            if glob_match(&rule.pattern, rel_path) {
                return true;
            }
        } else if glob_match(&rule.pattern, file_name) || rel_path.split('/').any(|seg| glob_match(&rule.pattern, seg)) {
            return true;
        }
    }
    false
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None::<usize>, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn detect_language(rel_path: &str) -> Option<&'static str> {
    let ext = Path::new(rel_path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some("rust"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "py" | "pyi" => Some("python"),
        "go" => Some("go"),
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" => Some("cpp"),
        _ => None,
    }
}

fn language_matches(actual: &str, filter: &str) -> bool {
    if actual == filter {
        return true;
    }
    match filter {
        "rs" => actual == "rust",
        "ts" | "tsx" => actual == "typescript",
        "js" | "jsx" => actual == "javascript",
        "py" => actual == "python",
        "c" | "c++" | "cxx" => actual == "cpp",
        _ => false,
    }
}

/// A link in the project can lead to a file outside it, which is nobody's to read.
fn read_inside(root: &Path, rel_path: &str) -> Option<String> {
    let path = root.join(rel_path);
    let real = inside::real(&path).ok()?;
    // In a copy from outside a link could lead elsewhere by now, so there it is followed again while it is read.
    real.starts_with(root).then(|| inside::read_to_string(&path).ok())?
}

fn index_single_file(root: &Path, rel_path: &str, stamp: FileStamp) -> Option<IndexedFile> {
    let language = detect_language(rel_path)?;
    let text = read_inside(root, rel_path)?;
    // What is kept of a line is too short to say that it is of a private key.
    let clean = nb_core::redact_private_keys(&text);
    let lines: Vec<&str> = clean.lines().collect();
    let is_jsx = rel_path.ends_with(".tsx") || rel_path.ends_with(".jsx");
    let (symbols, mut imports) = match language {
        "rust" => parse_rust(rel_path, &lines),
        "python" => parse_python(rel_path, &lines),
        "go" => parse_go(rel_path, &lines),
        "cpp" => parse_cpp(rel_path, &lines),
        _ => parse_ts_js(rel_path, language, is_jsx, &lines),
    };
    let mut seen = HashSet::new();
    imports.retain(|import| import.specifier.len() <= MAX_NAME && seen.insert(import.clone()));
    Some(IndexedFile { language, stamp, symbols, imports, names: names_in(&text) })
}

fn push_symbol(
    out: &mut Vec<CodeSymbol>,
    name: String,
    kind: SymbolKind,
    file: &str,
    line: usize,
    raw_line: &str,
    exported: bool,
    language: &str,
) {
    if name.is_empty() || name.len() > MAX_NAME || out.len() >= MAX_SYMBOLS_PER_FILE {
        return;
    }
    out.push(CodeSymbol {
        name,
        kind,
        file: file.to_string(),
        line,
        signature: truncate_chars(raw_line.trim(), 140),
        exported,
        language: language.to_string(),
    });
}

fn parse_rust(file: &str, lines: &[&str]) -> (Vec<CodeSymbol>, Vec<RawImport>) {
    let mut symbols = Vec::new();
    let mut imports = Vec::new();
    // A `use` that goes on over several lines, and whether it is inside another module of the same file.
    let mut unfinished: Option<(String, bool)> = None;

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('#') {
            continue;
        }
        let (exported, rest) = strip_rust_vis(trimmed);

        let started = unfinished.take();
        if started.is_some() || rest.starts_with("use ") {
            let (mut spec, nested) = started.unwrap_or_else(|| (String::new(), raw.starts_with([' ', '\t'])));
            spec.push_str(rest.strip_prefix("use ").unwrap_or(rest).split("//").next().unwrap_or_default().trim());
            if !spec.ends_with(';') && spec.len() < 4_000 {
                unfinished = Some((spec, nested));
                continue;
            }
            let mut paths = Vec::new();
            expand_use(spec.trim_end_matches(';'), "", 0, &mut paths);
            imports.extend(paths.into_iter().map(|path| {
                // In a module inside the file, such as its tests, `super` is the file itself.
                let path = path.strip_prefix("super::").filter(|_| nested).map(|path| format!("self::{path}")).unwrap_or(path);
                RawImport { specifier: path, kind: "import" }
            }));
            continue;
        }
        imports.extend(paths_in_rust(trimmed).map(|specifier| RawImport { specifier, kind: "import" }));

        if let Some(after_mod) = rest.strip_prefix("mod ") {
            if let Some(name) = take_ident(after_mod) {
                if after_mod.trim_end().ends_with(';') {
                    imports.push(RawImport { specifier: name.clone(), kind: "mod" });
                }
                push_symbol(&mut symbols, name, SymbolKind::Module, file, line_no, trimmed, exported, "rust");
            }
            continue;
        }

        if let Some(after) = after_fn(rest) {
            if let Some(name) = take_ident(after) {
                let kind = if raw.starts_with(' ') || raw.starts_with('\t') { SymbolKind::Method } else { SymbolKind::Function };
                push_symbol(&mut symbols, name, kind, file, line_no, trimmed, exported, "rust");
            }
        } else if let Some(after) = rest.strip_prefix("struct ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Struct, file, line_no, trimmed, exported, "rust");
            }
        } else if let Some(after) = rest.strip_prefix("enum ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Enum, file, line_no, trimmed, exported, "rust");
            }
        } else if let Some(after) = rest.strip_prefix("trait ").or_else(|| rest.strip_prefix("unsafe trait ")) {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Trait, file, line_no, trimmed, exported, "rust");
            }
        } else if let Some(after) = rest.strip_prefix("type ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::TypeAlias, file, line_no, trimmed, exported, "rust");
            }
        } else if let Some(after) = rest.strip_prefix("const ").or_else(|| rest.strip_prefix("static ")) {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Const, file, line_no, trimmed, exported, "rust");
            }
        } else if let Some(after) = rest.strip_prefix("macro_rules! ")
            && let Some(name) = take_ident(after)
        {
            push_symbol(&mut symbols, name, SymbolKind::Function, file, line_no, trimmed, exported, "rust");
        }
    }

    (symbols, imports)
}

/// What follows `fn`, whatever is said about the function before it.
fn after_fn(mut rest: &str) -> Option<&str> {
    loop {
        if let Some(after) = rest.strip_prefix("fn ") {
            return Some(after);
        }
        rest = ["const ", "async ", "unsafe ", "default ", "extern \"C\" "].iter().find_map(|word| rest.strip_prefix(word))?;
    }
}

/// `a::{b, c::{d, e}}` as `a::b`, `a::c::d` and `a::c::e`.
fn expand_use(tree: &str, before: &str, depth: usize, found: &mut Vec<String>) {
    let tree = tree.trim();
    if found.len() >= 200 || depth > MAX_USE_DEPTH || before.len() > MAX_NAME {
        return;
    }
    let Some(open) = tree.find('{') else {
        let path = tree.split(" as ").next().unwrap_or(tree).trim();
        if !path.is_empty() {
            found.push(format!("{before}{path}"));
        }
        return;
    };
    let before = format!("{before}{}", tree[..open].trim());
    let inside = tree[open + 1..].trim_end().strip_suffix('}').unwrap_or(&tree[open + 1..]);
    let (mut open, mut start) = (0usize, 0);
    for (at, c) in inside.char_indices() {
        match c {
            '{' => open += 1,
            '}' => open = open.saturating_sub(1),
            ',' if open == 0 => {
                expand_use(&inside[start..at], &before, depth + 1, found);
                start = at + 1;
            }
            _ => {}
        }
    }
    expand_use(&inside[start..], &before, depth + 1, found);
}

/// Paths written out where they are used, such as `crate::store::open`.
fn paths_in_rust(line: &str) -> impl Iterator<Item = String> {
    let code = line.split(" //").next().unwrap_or(line);
    code.split(|c: char| !is_ident_char(c) && c != ':').filter_map(|word| {
        let word = word.trim_matches(':');
        let (first, rest) = word.split_once("::")?;
        let is_module =
            first.starts_with(|c: char| c.is_ascii_lowercase()) && !matches!(first, "std" | "core" | "alloc" | "self" | "super");
        (is_module && !rest.is_empty()).then(|| word.to_string())
    })
}

fn strip_rust_vis(s: &str) -> (bool, &str) {
    if let Some(rest) = s.strip_prefix("pub(")
        && let Some(end) = rest.find(')')
    {
        return (true, rest[end + 1..].trim_start());
    }
    if let Some(rest) = s.strip_prefix("pub ") {
        return (true, rest.trim_start());
    }
    (false, s)
}

fn parse_ts_js(file: &str, language: &str, is_jsx: bool, lines: &[&str]) -> (Vec<CodeSymbol>, Vec<RawImport>) {
    let mut symbols = Vec::new();
    let mut imports = Vec::new();

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
            continue;
        }

        // An import over several lines ends with `} from "…"`.
        let specifier = if trimmed.starts_with("import ") || trimmed.starts_with("export ") || trimmed.starts_with('}') {
            let alone = || trimmed.strip_prefix("import ").filter(|rest| rest.starts_with(['"', '\'']));
            extract_quoted_after_from(trimmed).or_else(|| alone().and_then(extract_first_quoted))
        } else {
            None
        };
        let called = ["require(", "import("].iter().filter_map(|call| {
            let after = &trimmed[trimmed.find(call)? + call.len()..];
            after.starts_with(['"', '\'']).then(|| extract_first_quoted(after))?
        });
        imports.extend(specifier.into_iter().chain(called).map(|specifier| RawImport { specifier, kind: "import" }));

        let (exported, after_export) = if let Some(rest) = trimmed.strip_prefix("export default ") {
            (true, rest.trim_start())
        } else if let Some(rest) = trimmed.strip_prefix("export ") {
            (true, rest.trim_start())
        } else {
            (false, trimmed)
        };

        let after_export = after_export.strip_prefix("declare ").unwrap_or(after_export);
        let after_async = after_export.strip_prefix("async ").unwrap_or(after_export);

        if let Some(after) = after_async.strip_prefix("function ").or_else(|| after_async.strip_prefix("function* ")) {
            if let Some(name) = take_ident(after) {
                let kind = if is_jsx && is_pascal_case(&name) { SymbolKind::Component } else { SymbolKind::Function };
                push_symbol(&mut symbols, name, kind, file, line_no, trimmed, exported, language);
            }
        } else if let Some(after) = after_export.strip_prefix("class ").or_else(|| after_export.strip_prefix("abstract class ")) {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Class, file, line_no, trimmed, exported, language);
            }
        } else if let Some(after) = after_export.strip_prefix("interface ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Interface, file, line_no, trimmed, exported, language);
            }
        } else if let Some(after) = after_export.strip_prefix("type ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::TypeAlias, file, line_no, trimmed, exported, language);
            }
        } else if let Some(after) = after_export.strip_prefix("enum ").or_else(|| after_export.strip_prefix("const enum ")) {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Enum, file, line_no, trimmed, exported, language);
            }
        } else if let Some(after) =
            after_export.strip_prefix("const ").or_else(|| after_export.strip_prefix("let ")).or_else(|| after_export.strip_prefix("var "))
            && let Some(name) = take_ident(after)
        {
            let looks_arrow_or_fn = after.contains("=>") || after.contains("function");
            let looks_component = is_pascal_case(&name) && (is_jsx || looks_arrow_or_fn);
            if exported || looks_component || (looks_arrow_or_fn && !raw.starts_with(' ') && !raw.starts_with('\t')) {
                let kind = if looks_component {
                    SymbolKind::Component
                } else if looks_arrow_or_fn {
                    SymbolKind::Function
                } else {
                    SymbolKind::Export
                };
                push_symbol(&mut symbols, name, kind, file, line_no, trimmed, exported, language);
            }
        }
    }

    (symbols, imports)
}

fn parse_python(file: &str, lines: &[&str]) -> (Vec<CodeSymbol>, Vec<RawImport>) {
    let mut symbols = Vec::new();
    let mut imports = Vec::new();

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(after) = trimmed.strip_prefix("from ")
            && let Some((module, names)) = after.split_once(" import ")
        {
            let module = module.trim();
            if module.len() > MAX_NAME {
                continue;
            }
            imports.push(RawImport { specifier: module.to_string(), kind: "import" });
            // Each name can be a file in that folder.
            for name in names.split(',').filter_map(|name| take_ident(name.trim_matches(['(', ')', ' ']))) {
                let dot = if module.ends_with('.') { "" } else { "." };
                imports.push(RawImport { specifier: format!("{module}{dot}{name}"), kind: "import" });
            }
            continue;
        }
        if let Some(after) = trimmed.strip_prefix("import ") {
            for part in after.split(',') {
                let spec = part.split_whitespace().next().unwrap_or("");
                if !spec.is_empty() {
                    imports.push(RawImport { specifier: spec.to_string(), kind: "import" });
                }
            }
            continue;
        }

        let indented = raw.starts_with(' ') || raw.starts_with('\t');
        let after_async = trimmed.strip_prefix("async ").unwrap_or(trimmed);
        if let Some(after) = after_async.strip_prefix("def ") {
            if let Some(name) = take_ident(after) {
                let exported = !name.starts_with('_');
                let kind = if indented { SymbolKind::Method } else { SymbolKind::Function };
                push_symbol(&mut symbols, name, kind, file, line_no, trimmed, exported, "python");
            }
        } else if let Some(after) = trimmed.strip_prefix("class ")
            && let Some(name) = take_ident(after)
        {
            let exported = !name.starts_with('_');
            push_symbol(&mut symbols, name, SymbolKind::Class, file, line_no, trimmed, exported, "python");
        }
    }

    (symbols, imports)
}

fn parse_go(file: &str, lines: &[&str]) -> (Vec<CodeSymbol>, Vec<RawImport>) {
    let mut symbols = Vec::new();
    let mut imports = Vec::new();
    let mut in_import_block = false;

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }

        if in_import_block {
            if trimmed.starts_with(')') {
                in_import_block = false;
                continue;
            }
            if let Some(spec) = extract_first_quoted(trimmed) {
                imports.push(RawImport { specifier: spec, kind: "import" });
            }
            continue;
        }
        if trimmed.starts_with("import (") || trimmed == "import(" {
            in_import_block = true;
            continue;
        }
        if trimmed.starts_with("import ") {
            if let Some(spec) = extract_first_quoted(trimmed) {
                imports.push(RawImport { specifier: spec, kind: "import" });
            }
            continue;
        }

        if let Some(after) = trimmed.strip_prefix("func ") {
            let (is_method, name_part) = if let Some(stripped) = after.strip_prefix('(') {
                match stripped.find(')') {
                    Some(end) => (true, stripped[end + 1..].trim_start()),
                    None => (false, after),
                }
            } else {
                (false, after)
            };
            if let Some(name) = take_ident(name_part) {
                let exported = name.chars().next().is_some_and(char::is_uppercase);
                let kind = if is_method { SymbolKind::Method } else { SymbolKind::Function };
                push_symbol(&mut symbols, name, kind, file, line_no, trimmed, exported, "go");
            }
        } else if let Some(after) = trimmed.strip_prefix("type ").map(str::trim_start)
            && let Some(name) = take_ident(after)
        {
            let exported = name.chars().next().is_some_and(char::is_uppercase);
            let rest = after[name.len()..].trim_start();
            let kind = if rest.starts_with("struct") {
                SymbolKind::Struct
            } else if rest.starts_with("interface") {
                SymbolKind::Interface
            } else {
                SymbolKind::TypeAlias
            };
            push_symbol(&mut symbols, name, kind, file, line_no, trimmed, exported, "go");
        }
    }

    (symbols, imports)
}

fn parse_cpp(file: &str, lines: &[&str]) -> (Vec<CodeSymbol>, Vec<RawImport>) {
    let mut symbols = Vec::new();
    let mut imports = Vec::new();

    for (idx, raw) in lines.iter().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/*") {
            continue;
        }
        if let Some(after) = trimmed.strip_prefix("#include ") {
            if let Some(spec) = extract_double_quoted(after) {
                imports.push(RawImport { specifier: spec, kind: "include" });
            }
            continue;
        }
        if let Some(after) = trimmed.strip_prefix("class ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Class, file, line_no, trimmed, true, "cpp");
            }
        } else if let Some(after) = trimmed.strip_prefix("struct ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Struct, file, line_no, trimmed, true, "cpp");
            }
        } else if let Some(after) = trimmed.strip_prefix("enum class ").or_else(|| trimmed.strip_prefix("enum ")) {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Enum, file, line_no, trimmed, true, "cpp");
            }
        } else if let Some(after) = trimmed.strip_prefix("namespace ") {
            if let Some(name) = take_ident(after) {
                push_symbol(&mut symbols, name, SymbolKind::Module, file, line_no, trimmed, true, "cpp");
            }
        } else if !raw.starts_with(' ')
            && !raw.starts_with('\t')
            && !trimmed.starts_with('#')
            && let Some(name) = parse_cpp_function_name(trimmed)
        {
            push_symbol(&mut symbols, name, SymbolKind::Function, file, line_no, trimmed, true, "cpp");
        }
    }

    (symbols, imports)
}

fn parse_cpp_function_name(trimmed: &str) -> Option<String> {
    let open = trimmed.find('(')?;
    if open == 0 {
        return None;
    }
    let before = trimmed[..open].trim_end();
    if before.ends_with('=') || before.contains(';') {
        return None;
    }
    // Reject control-flow keywords
    let name_start = before.trim_end_matches(is_ident_char).len();
    let name = &before[name_start..];
    if name.is_empty()
        || matches!(name, "if" | "for" | "while" | "switch" | "catch" | "return" | "sizeof" | "typedef")
        || !before[..name_start].trim().is_empty() && !trimmed.contains('{') && !trimmed.ends_with(';')
    {
        return None;
    }
    if before[..name_start].trim().is_empty() {
        return None;
    }
    Some(name.to_string())
}

/// Finds the file that an import means.
struct Resolver<'a> {
    files: &'a BTreeMap<String, IndexedFile>,
    /// Rust crates of the project: the name that others use, and the folder with the source.
    crates: HashMap<String, &'a str>,
    /// Go imports a folder. Its first file stands for it.
    go_folders: HashMap<&'a str, &'a str>,
}

impl<'a> Resolver<'a> {
    fn new(files: &'a BTreeMap<String, IndexedFile>) -> Self {
        let (mut crates, mut go_folders) = (HashMap::new(), HashMap::new());
        for path in files.keys() {
            if let Some(source) = path.strip_suffix("/lib.rs")
                && let Some((folder, "src")) = source.rsplit_once('/')
            {
                crates.insert(short_label(folder).replace('-', "_"), source);
            } else if path.ends_with(".go") {
                go_folders.entry(folder_of(path)).or_insert(path.as_str());
            }
        }
        Self { files, crates, go_folders }
    }

    fn resolve(&self, from: &str, language: &str, specifier: &str) -> Option<&'a str> {
        match language {
            "rust" => self.rust(from, specifier).filter(|to| *to != from),
            "python" => self.python(from, specifier),
            "go" => self.go(specifier),
            "cpp" => self.above(from, |folder| self.first([join(folder, specifier), join(&join(folder, "include"), specifier)])),
            _ => self.script(from, specifier),
        }
    }

    fn first(&self, paths: impl IntoIterator<Item = String>) -> Option<&'a str> {
        paths.into_iter().find_map(|path| self.files.get_key_value(&path).map(|(path, _)| path.as_str()))
    }

    /// Asks for the folder of `from` and each one above it, down to the project's own.
    fn above(&self, from: &str, find: impl Fn(&str) -> Option<&'a str>) -> Option<&'a str> {
        Path::new(from).ancestors().skip(1).find_map(|folder| find(folder.to_str()?))
    }

    fn script(&self, from: &str, specifier: &str) -> Option<&'a str> {
        if specifier.starts_with('.') {
            return self.script_file(&join(Path::new(from).parent()?.to_str()?, specifier));
        }
        // The usual names for a project's own source folder.
        let inside = specifier.strip_prefix("@/").or_else(|| specifier.strip_prefix("~/"))?;
        self.above(from, |folder| self.script_file(&join(&join(folder, "src"), inside)).or_else(|| self.script_file(&join(folder, inside))))
    }

    fn script_file(&self, path: &str) -> Option<&'a str> {
        const ENDINGS: [&str; 11] =
            ["", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", "/index.ts", "/index.tsx", "/index.js", "/index.jsx"];
        // TypeScript names the file that will be built from its source.
        let source = path.strip_suffix(".js").or_else(|| path.strip_suffix(".jsx"));
        let source = source.into_iter().flat_map(|stem| [format!("{stem}.ts"), format!("{stem}.tsx")]);
        self.first(ENDINGS.iter().map(|ending| format!("{path}{ending}")).chain(source))
    }

    fn rust(&self, from: &str, specifier: &str) -> Option<&'a str> {
        // Files right in one of these begin a crate of their own, or are the whole of it.
        let roots =
            |folder: &&Path| folder.file_name().is_some_and(|name| ["src", "tests", "benches", "examples"].iter().any(|r| name == *r));
        let source = Path::new(from).ancestors().skip(1).find(roots).or_else(|| Path::new(from).parent())?;
        let own = Path::new(from).strip_prefix(source).ok()?.with_extension("");
        let mut here: Vec<&str> = own.iter().filter_map(|part| part.to_str()).collect();
        let is_root = here.len() == 1 && (matches!(here[0], "lib" | "main") || !source.ends_with("src"));
        if is_root || here.last() == Some(&"mod") {
            here.pop();
        }
        let source = source.to_str()?;

        let mut parts: Vec<&str> = specifier.split("::").map(str::trim).filter(|part| !matches!(*part, "" | "*")).collect();
        let first = *parts.first()?;
        if parts.len() == 1 && !specifier.contains("::") {
            // `mod name;`
            here.push(first);
            let path = join(source, &here.join("/"));
            return self.first([format!("{path}.rs"), format!("{path}/mod.rs")]);
        }
        let (source, mut path) = match first {
            "crate" => (source, Vec::new()),
            "self" | "super" => (source, here),
            other => (*self.crates.get(other)?, Vec::new()),
        };
        while let Some("super" | "self" | "crate") = parts.first().copied() {
            if parts.remove(0) == "super" {
                path.pop();
            }
        }
        if !matches!(first, "crate" | "self" | "super") {
            parts.remove(0);
        }
        let given = path.len();
        path.extend(parts);
        // The last names are what the file defines. Without a module in the path that is the crate's first file.
        let modules = (given.max(1)..=path.len()).rev().map(|taken| join(source, &path[..taken].join("/")));
        self.first(modules.flat_map(|module| [format!("{module}.rs"), format!("{module}/mod.rs")]))
            .or_else(|| if given == 0 { self.first([join(source, "lib.rs"), join(source, "main.rs")]) } else { None })
    }

    fn python(&self, from: &str, specifier: &str) -> Option<&'a str> {
        let name = specifier.trim_start_matches('.');
        let inside = name.replace('.', "/");
        let find = |folder: &str| {
            let path = join(folder, &inside);
            let folder_itself = join(&path, "__init__.py");
            if name.is_empty() { self.first([folder_itself]) } else { self.first([format!("{path}.py"), folder_itself]) }
        };
        match specifier.len() - name.len() {
            0 => self.above(from, find),
            dots => find(Path::new(from).ancestors().nth(dots)?.to_str()?),
        }
    }

    fn go(&self, specifier: &str) -> Option<&'a str> {
        // The first parts are the module's name, which only its `go.mod` says.
        let mut rest = specifier;
        while let Some((_, inside)) = rest.split_once('/') {
            if let Some(file) = self.go_folders.get(inside) {
                return Some(file);
            }
            rest = inside;
        }
        None
    }
}

fn join(folder: &str, path: &str) -> String {
    normalize_lexical_rel(&Path::new(folder).join(path)).unwrap_or_default()
}

/// Without `.` and `..`, or `None` when it leads out of the folder it starts in.
fn normalize_lexical_rel(path: &Path) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(parts.pop()?),
            Component::Normal(name) => parts.push(name.to_str()?),
            _ => {}
        }
    }
    Some(parts.join("/"))
}

/// Files from each of which a way leads to all the others, the largest group first. It keeps its own stack (this is
/// Tarjan's algorithm), so a long chain of files doesn't use up the thread's.
fn groups_that_need_each_other(uses: &BTreeMap<&str, BTreeSet<&str>>) -> Vec<Vec<String>> {
    let nothing = BTreeSet::new();
    let used_by = |file: &str| uses.get(file).unwrap_or(&nothing).iter();
    // When each file was reached, and the earliest one that a way leads back to from there.
    let mut reached: HashMap<&str, (usize, usize)> = HashMap::new();
    let mut open: Vec<&str> = Vec::new();
    let mut is_open: HashSet<&str> = HashSet::new();
    let mut groups: Vec<Vec<String>> = Vec::new();
    for &start in uses.keys() {
        if reached.contains_key(start) {
            continue;
        }
        let mut way = vec![(start, used_by(start))];
        reached.insert(start, (reached.len(), reached.len()));
        open.push(start);
        is_open.insert(start);
        while let Some((file, next)) = way.last_mut() {
            let file = *file;
            if let Some(&to) = next.next() {
                if !reached.contains_key(to) {
                    reached.insert(to, (reached.len(), reached.len()));
                    open.push(to);
                    is_open.insert(to);
                    way.push((to, used_by(to)));
                } else if is_open.contains(to) {
                    let back = reached[to].0;
                    reached.entry(file).and_modify(|(_, earliest)| *earliest = back.min(*earliest));
                }
                continue;
            }
            way.pop();
            let (at, earliest) = reached[file];
            if let Some((above, _)) = way.last() {
                reached.entry(above).and_modify(|(_, known)| *known = earliest.min(*known));
            }
            if at == earliest {
                let from = open.iter().rposition(|one| *one == file).unwrap_or_default();
                let mut group = open.split_off(from);
                for one in &group {
                    is_open.remove(one);
                }
                group.sort_unstable();
                if group.len() > 1 {
                    groups.push(group.into_iter().map(String::from).collect());
                }
            }
        }
    }
    groups.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    groups
}

/// The files in `focus`, then those that use them or are used by them, up to `depth` steps away.
fn select_focused_neighborhood<'a>(files: &'a BTreeMap<String, IndexedFile>, links: &Links<'a>, focus: &str, depth: usize) -> Vec<&'a str> {
    let folder = format!("{focus}/");
    let tail = format!("/{focus}");
    let named = |fits: &dyn Fn(&str) -> bool| files.keys().map(String::as_str).filter(|path| fits(path)).collect::<Vec<_>>();
    let ways: [&dyn Fn(&str) -> bool; 4] = [
        &|path| path == focus || (focus == "." && !path.contains('/')),
        &|path| path.starts_with(&folder),
        &|path| path.ends_with(&tail),
        &|path| path.contains(focus),
    ];
    let mut ordered = ways.iter().map(|way| named(way)).find(|found| !found.is_empty()).unwrap_or_default();
    ordered.sort_by_key(|path| std::cmp::Reverse(links.degree(path)));
    let mut seen: HashSet<&str> = ordered.iter().copied().collect();
    let mut queue: VecDeque<(&str, usize)> = ordered.iter().map(|path| (*path, 0)).collect();
    while let Some((path, steps)) = queue.pop_front() {
        if steps == depth {
            continue;
        }
        for &next in [&links.uses, &links.used_by].into_iter().filter_map(|all| all.get(path)).flatten() {
            if seen.insert(next) {
                ordered.push(next);
                queue.push_back((next, steps + 1));
            }
        }
    }
    ordered
}

fn short_label(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `.` for what is right in the project's folder.
fn folder_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(folder, _)| folder)
}

fn folders_above(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(folder_of(path)), |folder| (*folder != ".").then(|| folder_of(folder)))
}

fn score_symbol(sym: &CodeSymbol, query_lower: &str) -> Option<i32> {
    if query_lower.is_empty() {
        return Some(if sym.exported { 50 } else { 20 });
    }
    let name_lower = sym.name.to_ascii_lowercase();
    let export_bonus = if sym.exported { 15 } else { 0 };
    if name_lower == query_lower {
        return Some(1000 + export_bonus);
    }
    if name_lower.starts_with(query_lower) {
        return Some(800 + export_bonus);
    }
    if name_lower.contains(query_lower) {
        return Some(600 + export_bonus);
    }
    let file_lower = sym.file.to_ascii_lowercase();
    if file_lower.contains(query_lower) {
        return Some(300 + export_bonus);
    }
    if is_subsequence(&name_lower, query_lower) {
        return Some(200 + export_bonus);
    }
    None
}

fn is_subsequence(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut target) = chars.next() else {
        return true;
    };
    for c in haystack.chars() {
        if c == target {
            match chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || c == '$'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$'
}

/// `open` for `Store::open`, `store.open()` and `Store#open`: the index knows names without what they belong to.
fn last_part(name: &str) -> Option<&str> {
    let name = name.trim();
    let last = name.trim_end_matches("()").rsplit(|c| !is_ident_char(c)).next()?;
    (!last.is_empty() && last != name && !name.contains('/')).then_some(last)
}

fn take_ident(s: &str) -> Option<String> {
    let s = s.trim_start();
    let mut chars = s.chars();
    let first = chars.next()?;
    if !is_ident_start(first) {
        return None;
    }
    let mut out = String::new();
    out.push(first);
    for c in chars {
        if is_ident_char(c) {
            out.push(c);
        } else {
            break;
        }
    }
    Some(out)
}

fn is_pascal_case(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_uppercase() && chars.any(|c| c.is_ascii_lowercase())
}

fn name_hash(name: &str) -> u32 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish() as u32
}

fn names_in(text: &str) -> Vec<u32> {
    let words = text.split(|c: char| !is_ident_char(c)).filter(|word| word.len() <= 100 && word.starts_with(is_ident_start));
    let mut names: Vec<u32> = words.map(name_hash).collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn find_identifier_columns(line: &str, ident: &str) -> Vec<usize> {
    let is_name = |byte: Option<&u8>| byte.is_some_and(|byte| is_ident_char(*byte as char));
    let bytes = line.as_bytes();
    let (mut columns, mut column, mut counted) = (Vec::new(), 1, 0);
    for (at, _) in line.match_indices(ident) {
        column += line[counted..at].chars().count();
        counted = at;
        if !is_name(at.checked_sub(1).and_then(|before| bytes.get(before))) && !is_name(bytes.get(at + ident.len())) {
            columns.push(column);
        }
    }
    columns
}

fn extract_quoted_after_from(line: &str) -> Option<String> {
    let idx = line.find(" from ")?;
    extract_first_quoted(&line[idx + 6..])
}

fn extract_first_quoted(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut quote = None;
    let mut start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        if quote.is_none() && (b == b'\'' || b == b'"') {
            quote = Some(b);
            start = i + 1;
        } else if quote == Some(b) {
            return Some(s[start..i].to_string());
        }
    }
    None
}

fn extract_double_quoted(s: &str) -> Option<String> {
    let start = s.find('"')? + 1;
    let end = s[start..].find('"')?;
    Some(s[start..start + end].to_string())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    s.chars().take(max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(1);

    fn temp_workspace(tag: &str) -> PathBuf {
        let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("nb-code-index-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Whoever sends a pull request chooses what these read. A stack that runs over ends the whole app.
    #[test]
    fn a_long_line_takes_little_time_memory_and_stack() {
        const LONG: usize = 500_000;
        let fill =
            |start: &str, part: &str, end: &str| format!("{start}{}{end}", part.repeat((LONG - start.len() - end.len()) / part.len()));
        let name = "m".repeat(LONG / 2);
        let cases = [
            ("rs", format!("use {}", "{".repeat(200_000))),
            ("rs", fill("use ", "a::{", "")),
            ("rs", fill("use ", "a::{b, ", "")),
            ("rs", fill("use ", "super::", "x;")),
            ("rs", fill("use crate::", "a::", "b;")),
            ("rs", fill("let x = crate::", "a::", "b;")),
            ("rs", fill(&format!("use {name}::{{"), "a,", "};")),
            ("rs", fill("fn ", "a ", "")),
            ("rs", fill("", "const ", "")),
            ("py", fill(&format!("from {name} import "), "a,", "")),
            ("py", fill("import ", "a.", "b")),
            ("py", fill("from ", ".", " import a")),
            ("go", fill("import \"", "a/", "\"")),
            ("go", fill("func (", "a ", ")")),
            ("ts", fill("import a from \"./", "../", "\"")),
            ("ts", fill("import a from \"@/", "a/", "\"")),
            ("ts", fill("", "const a=()=>{require('a')};", "")),
            ("cpp", fill("#include \"", "a/", "\"")),
            ("cpp", fill("int ", "a(", "{")),
        ];
        for (ending, line) in cases {
            let shown = format!("{ending}: {}… {}", &line[..20], line.len());
            let read = move || {
                let root = temp_workspace("long-line");
                std::fs::create_dir_all(root.join("src")).unwrap();
                std::fs::write(root.join(format!("src/lib.{ending}")), line).unwrap();
                let started = Instant::now();
                let index = CodeIndexManager::new();
                assert_eq!(index.codemap(&root, None, 1, 80).total_files, 1);
                index.find_references(&root, "a", None, 300);
                let longest = index.workspace_symbols(&root, "", None, None, 300).iter().map(|symbol| symbol.name.len()).max();
                let kept = index.with_workspace(&root, |ws| {
                    ws.files.values().flat_map(|file| &file.imports).map(|import| import.specifier.len()).sum::<usize>()
                });
                let _ = std::fs::remove_dir_all(&root);
                (started.elapsed(), longest.unwrap_or(0), kept)
            };
            let (took, longest, kept) = std::thread::Builder::new().stack_size(256 << 10).spawn(read).unwrap().join().unwrap();
            println!("{took:?} {longest} {kept} {shown}");
            // Windows takes about three times as long.
            assert!(took < Duration::from_secs(if cfg!(windows) { 30 } else { 5 }), "{shown} took {took:?}");
            assert!(longest <= 200 && kept <= LONG, "{shown}: a name of {longest}, {kept} kept");
        }
    }

    #[test]
    fn a_search_that_finds_nothing_says_what_it_did_not_read() {
        let root = temp_workspace("not-read");
        std::fs::write(root.join("store.rs"), "impl Store {\n    pub fn open() {}\n}\nfn main() { Store::open() }\n").unwrap();
        std::fs::write(root.join("large.rs"), "// \n".repeat(200_000)).unwrap();
        std::fs::write(root.join("bytes.rs"), [0xff, 0xfe, 0x00]).unwrap();
        let index = CodeIndexManager::new();
        for name in ["Store::open", "store.open()", "Store#open"] {
            assert_eq!(index.find_references(&root, name, None, 9).len(), 2, "{name}");
            assert_eq!(index.workspace_symbols(&root, name, None, None, 9)[0].name, "open", "{name}");
        }
        assert!(index.not_read(&root).ends_with("Files left out: 1 over 512 KB, 1 that can't be read."), "{}", index.not_read(&root));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// They read whatever is in a project.
    #[test]
    fn no_line_makes_a_parser_panic() {
        let words = [
            "type",
            "func",
            "fn",
            "use",
            "import",
            "from",
            "class",
            "def",
            "struct",
            "enum",
            "const",
            "export",
            "pub",
            "namespace",
            "#include",
            "require(",
            "import(",
            "crate",
            "super",
            "self",
            "mod",
            "impl",
            "macro_rules!",
            "extern \"C\"",
            "async",
            "default",
            "let",
            "static",
            "é",
            "日本",
            "𝒳",
            "\u{301}",
            "_",
            "a",
            "{",
            "}",
            "(",
            ")",
            "\"",
            "'",
            "`",
            "::",
            ":",
            ";",
            ",",
            ".",
            "..",
            "/",
            "\\",
            "@/",
            "=",
            "=>",
            "<",
            ">",
            "*",
            "&",
            "//",
            "/*",
            "#",
            " ",
            "  ",
            "\t",
            "\u{a0}",
            "\u{2028}",
        ];
        let mut seed = 7u64;
        let mut next = |most: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % most as u64) as usize
        };
        let mut lines: Vec<String> = (0..60_000).map(|_| (0..=next(9)).map(|_| words[next(words.len())]).collect()).collect();
        lines.push("type   日本 struct".into());
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        for part in lines.chunks(200) {
            parse_rust("a.rs", part);
            parse_python("a.py", part);
            parse_go("a.go", part);
            parse_cpp("a.cpp", part);
            parse_ts_js("a.tsx", "typescript", true, part);
            for line in part {
                find_identifier_columns(line, "日本");
                find_identifier_columns(line, "a");
            }
        }
    }

    #[test]
    fn files_that_need_each_other_are_counted_as_groups() {
        let root = temp_workspace("groups");
        let uses = |names: &[&str]| names.iter().map(|name| format!("import './{name}';\n")).collect::<String>();
        for (file, names) in [("a", &["b", "c"][..]), ("b", &["c"]), ("c", &["a"]), ("d", &["e", "a"]), ("e", &["d"]), ("f", &["a"])] {
            std::fs::write(root.join(format!("{file}.ts")), uses(names)).unwrap();
        }
        let graph = CodeIndexManager::new().codemap(&root, None, 1, 80);
        assert_eq!(graph.cycle_count, 2, "{:?}", graph.cycles);
        assert_eq!(graph.cycles, [vec!["a.ts", "b.ts", "c.ts"], vec!["d.ts", "e.ts"]], "the largest first");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn odd_files_neither_crash_it_nor_lead_out_of_the_project() {
        let root = temp_workspace("odd");
        let outside = temp_workspace("outside");
        std::fs::write(outside.join("private.ts"), "export const secretName = 1;\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("private.ts"), root.join("link.ts")).unwrap();
        std::fs::write(root.join("deep.rs"), format!("use {}a;\npub fn after() {{}}\n", "{".repeat(100_000))).unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/in.rs"), "fn inner() {}\n").unwrap();
        let index = CodeIndexManager::new();
        assert_eq!(index.workspace_symbols(&root, "after", None, None, 5).len(), 1);
        assert!(index.workspace_symbols(&root, "secretName", None, None, 5).is_empty());
        assert!(index.find_references(&root, "secretName", None, 5).is_empty());
        let top = index.codemap(&root, Some("."), 1, 80);
        assert_eq!(top.nodes.iter().map(|node| node.id.as_str()).collect::<Vec<_>>(), ["deep.rs"], "only the files at the top");
        let _ = (std::fs::remove_dir_all(&root), std::fs::remove_dir_all(&outside));
    }

    /// A container can put anything into its copy, also while this reads it.
    #[cfg(unix)]
    #[test]
    fn a_copy_from_outside_leads_it_nowhere_else() {
        let (root, outside) = (temp_workspace("copy").canonicalize().unwrap(), temp_workspace("private"));
        std::fs::write(outside.join("private.ts"), "export const secretName = 1;\n").unwrap();
        std::fs::write(root.join("fine.ts"), "export const fineName = 1;\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("folder")).unwrap();
        std::os::unix::fs::symlink(outside.join("private.ts"), root.join("link.ts")).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(root.join("pipe.ts")).status().unwrap().success());
        let demo = serde_json::json!({
            "id": "demo", "title": "Demo", "workspace_root": root, "default_provider": "", "default_model": "", "default_effort": "",
            "autonomy_policy": nb_core::AutonomyPolicy::default(), "master_enabled": false, "pinned": false, "sweep_interval_secs": 0,
            "imported_from_t3": false, "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z",
        });
        let store = nb_core::Store::open_in_memory().unwrap();
        store.upsert_project(&serde_json::from_value(demo).unwrap()).unwrap();
        store.mark_outside_copy("demo", &root.to_string_lossy()).unwrap();
        let index = CodeIndexManager::new();
        assert_eq!(index.workspace_symbols(&root, "fineName", None, None, 5).len(), 1);
        assert!(index.workspace_symbols(&root, "secretName", None, None, 5).is_empty());
        for named in ["folder/private.ts", "link.ts", "pipe.ts"] {
            let found = format!("{:?}", index.codemap(&root, Some(named), 1, 80));
            assert!(!found.contains("secretName"), "{named}: {found}");
        }
        let _ = (std::fs::remove_dir_all(&root), std::fs::remove_dir_all(&outside));
    }

    #[test]
    fn extracts_symbols_across_rust_ts_tsx_python_go_and_cpp() {
        let root = temp_workspace("multilang");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/engine.rs"), "pub struct EngineState {}\npub trait Runner {}\npub async fn start_engine() {}\n")
            .unwrap();
        std::fs::write(
            root.join("src/Widget.tsx"),
            "export interface WidgetProps { id: string }\nexport function StatusCard(props: WidgetProps) { return <div>{props.id}</div>; }\nexport const MiniBadge = () => <span />;\n",
        )
        .unwrap();
        std::fs::write(root.join("src/worker.py"), "class QueueWorker:\n    def process_job(self):\n        pass\n").unwrap();
        std::fs::write(
            root.join("src/server.go"),
            "package server\ntype Router struct{}\nfunc (r *Router) ServeHTTP() {}\nfunc StartServer() {}\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/math.cpp"),
            "namespace calc {\nclass Matrix {};\nint multiply_fast(int a, int b) { return a * b; }\n}\n",
        )
        .unwrap();

        let mgr = CodeIndexManager::new();
        let all = mgr.workspace_symbols(&root, "", None, None, 100);
        let names: HashSet<&str> = all.iter().map(|s| s.name.as_str()).collect();
        for expected in [
            "EngineState",
            "Runner",
            "start_engine",
            "WidgetProps",
            "StatusCard",
            "MiniBadge",
            "QueueWorker",
            "process_job",
            "Router",
            "ServeHTTP",
            "StartServer",
            "Matrix",
            "multiply_fast",
        ] {
            assert!(names.contains(expected), "missing symbol {expected} in {names:?}");
        }

        let card = all.iter().find(|s| s.name == "StatusCard").unwrap();
        assert_eq!(card.kind, SymbolKind::Component);
        let badge = all.iter().find(|s| s.name == "MiniBadge").unwrap();
        assert_eq!(badge.kind, SymbolKind::Component);

        let rust_only = mgr.workspace_symbols(&root, "engine", None, Some("rust"), 20);
        assert!(rust_only.iter().all(|s| s.language == "rust") && rust_only.len() >= 2);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn respects_gitignore_with_and_without_git_repo() {
        let root = temp_workspace("gitignore");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("generated")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        std::fs::write(root.join(".gitignore"), "generated/\n*.gen.ts\n").unwrap();
        std::fs::write(root.join("src/live.ts"), "export function liveFunc() {}\n").unwrap();
        std::fs::write(root.join("src/ignored.gen.ts"), "export function genSecret() {}\n").unwrap();
        std::fs::write(root.join("generated/auto.ts"), "export function autoGen() {}\n").unwrap();
        std::fs::write(root.join("node_modules/pkg/index.js"), "export function depFunc() {}\n").unwrap();

        let mgr = CodeIndexManager::new();
        let syms_no_git = mgr.workspace_symbols(&root, "", None, None, 50);
        assert!(syms_no_git.iter().any(|s| s.name == "liveFunc"));
        assert!(!syms_no_git.iter().any(|s| s.name == "genSecret" || s.name == "autoGen" || s.name == "depFunc"));

        // Now initialize a real git repository and verify git ls-files path respects .gitignore too.
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
        mgr.changed(&root);
        let syms_git = mgr.workspace_symbols(&root, "", None, None, 50);
        assert!(syms_git.iter().any(|s| s.name == "liveFunc"));
        assert!(!syms_git.iter().any(|s| s.name == "genSecret" || s.name == "autoGen" || s.name == "depFunc"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn updates_incrementally_on_file_change_without_reparsing_unchanged_files() {
        let root = temp_workspace("incremental");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.ts"), "export function oldAlpha() {}\n").unwrap();
        std::fs::write(root.join("src/b.ts"), "export function stableBeta() {}\n").unwrap();

        let mgr = CodeIndexManager::new();
        let before = mgr.workspace_symbols(&root, "oldAlpha", None, None, 10);
        assert_eq!(before.len(), 1);
        let initial_reparses = mgr.with_workspace(&root, |ws| ws.reparse_count);
        assert_eq!(initial_reparses, 2);

        std::fs::write(root.join("src/a.ts"), "export function freshAlpha() { return 1; }\n").unwrap();
        mgr.changed(&root);

        let after_old = mgr.workspace_symbols(&root, "oldAlpha", None, None, 10);
        assert!(after_old.is_empty(), "removed symbol should be dropped");
        let after_new = mgr.workspace_symbols(&root, "freshAlpha", None, None, 10);
        assert_eq!(after_new.len(), 1);
        let after_reparses = mgr.with_workspace(&root, |ws| ws.reparse_count);
        assert_eq!(after_reparses, 3, "only the changed file should be reparsed");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_references_matches_whole_identifiers_across_files() {
        let root = temp_workspace("refs");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/def.ts"), "export function computeTax(x: number) { return x * 0.1; }\n").unwrap();
        std::fs::write(
            root.join("src/use.ts"),
            "import { computeTax } from './def';\nconst computeTaxExtra = 1;\nexport const total = computeTax(10) + computeTaxExtra;\n",
        )
        .unwrap();

        let mgr = CodeIndexManager::new();
        let refs = mgr.find_references(&root, "computeTax", None, 50);
        assert_eq!(refs.len(), 3, "expected 1 def + 2 exact uses, got {refs:?}");
        assert!(refs[0].is_definition && refs[0].file == "src/def.ts");
        assert!(!refs.iter().any(|r| r.snippet.contains("const computeTaxExtra")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codemap_handles_direct_three_way_and_self_cycles_safely() {
        let root = temp_workspace("cycles");
        std::fs::create_dir_all(root.join("src")).unwrap();
        // Direct 2-cycle: a <-> b
        std::fs::write(root.join("src/a.ts"), "import { bFn } from './b';\nexport function aFn() { return bFn(); }\n").unwrap();
        std::fs::write(root.join("src/b.ts"), "import { aFn } from './a';\nexport function bFn() { return aFn(); }\n").unwrap();
        // 3-way cycle: c -> d -> e -> c
        std::fs::write(root.join("src/c.ts"), "import { dFn } from './d';\nexport function cFn() { return dFn(); }\n").unwrap();
        std::fs::write(root.join("src/d.ts"), "import { eFn } from './e';\nexport function dFn() { return eFn(); }\n").unwrap();
        std::fs::write(root.join("src/e.ts"), "import { cFn } from './c';\nexport function eFn() { return cFn(); }\n").unwrap();
        // Self-loop: self -> self
        std::fs::write(root.join("src/self.ts"), "import { selfFn } from './self';\nexport function selfFn() { return selfFn; }\n")
            .unwrap();

        let mgr = CodeIndexManager::new();
        let graph = mgr.codemap(&root, None, 2, 50);
        assert_eq!(graph.total_files, 6);
        assert_eq!(graph.cycle_count, 2, "a file that names itself needs no other: {:?}", graph.cycles);

        // Focused BFS inside a cycle must terminate cleanly with exact neighborhood
        let focused = mgr.codemap(&root, Some("src/c.ts"), 4, 50);
        let focused_ids: HashSet<&str> = focused.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(focused_ids, HashSet::from(["src/c.ts", "src/d.ts", "src/e.ts"]));
        assert_eq!(focused.edges.len(), 3);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn warm_lookup_is_fast_on_medium_workspace() {
        let root = temp_workspace("perf");
        std::fs::create_dir_all(root.join("src")).unwrap();
        for i in 0..200 {
            let next = (i + 1) % 200;
            std::fs::write(
                root.join(format!("src/mod_{i}.ts")),
                format!("import {{ fn_{next} }} from './mod_{next}';\nexport function fn_{i}(v: number) {{ return fn_{next}(v); }}\n"),
            )
            .unwrap();
        }

        let mgr = CodeIndexManager::new();
        // Warm the index once
        assert_eq!(mgr.with_workspace(&root, |ws| ws.files.len()), 200);

        // The best of some tries: other tests run at the same time.
        let quickest = (0..5).map(|_| {
            let started = Instant::now();
            let hits = mgr.workspace_symbols(&root, "fn_199", None, None, 20);
            assert_eq!(hits.first().map(|s| s.name.as_str()), Some("fn_199"));
            started.elapsed()
        });
        let quickest = quickest.min().unwrap();
        assert!(quickest < Duration::from_millis(25), "a lookup took {quickest:?}");

        let _ = std::fs::remove_dir_all(&root);
    }

    fn project(tag: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = temp_workspace(tag);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        root
    }

    fn edges(root: &Path) -> Vec<(String, String)> {
        CodeIndexManager::new().codemap(root, None, 1, 300).edges.into_iter().map(|edge| (edge.from, edge.to)).collect()
    }

    #[test]
    fn imports_lead_to_the_files_they_mean() {
        let root = project(
            "imports",
            &[
                (
                    "crates/app-core/src/lib.rs",
                    "pub mod store;\nmod net;\npub const fn limit() -> u8 { 1 }\n#[cfg(test)]\nmod tests {\n    use super::limit;\n}\n",
                ),
                ("crates/app-core/src/store.rs", "use crate::{\n    net::{self, wire::Frame},\n    limit,\n};\npub struct Store;\n"),
                ("crates/app-core/src/net/mod.rs", "pub mod wire;\n"),
                ("crates/app-core/src/net/wire.rs", "use super::super::store::Store;\npub struct Frame;\n"),
                ("crates/app/src/main.rs", "fn main() { let _ = app_core::store::Store; std::process::exit(0) }\n"),
                ("web/src/lib/time.ts", "export const now = 1;\n"),
                ("web/src/pages/home.tsx", "import {\n  now,\n} from \"@/lib/time\";\nconst Chart = lazy(() => import('./chart'));\n"),
                ("web/src/pages/chart.tsx", "import { now } from '../lib/time.js';\n"),
                ("py/pkg/__init__.py", ""),
                ("py/pkg/jobs.py", "from . import tools\nfrom .tools import run\n"),
                ("py/pkg/tools.py", "def run(): pass\n"),
                ("go/cmd/main.go", "import (\n  \"fmt\"\n  \"example.com/app/go/store\"\n)\n"),
                ("go/store/store.go", "package store\n"),
            ],
        );
        let found = edges(&root);
        for (from, to) in [
            ("crates/app-core/src/lib.rs", "crates/app-core/src/store.rs"),
            ("crates/app-core/src/lib.rs", "crates/app-core/src/net/mod.rs"),
            ("crates/app-core/src/store.rs", "crates/app-core/src/net/mod.rs"),
            ("crates/app-core/src/store.rs", "crates/app-core/src/net/wire.rs"),
            ("crates/app-core/src/store.rs", "crates/app-core/src/lib.rs"),
            ("crates/app-core/src/net/mod.rs", "crates/app-core/src/net/wire.rs"),
            ("crates/app-core/src/net/wire.rs", "crates/app-core/src/store.rs"),
            ("crates/app/src/main.rs", "crates/app-core/src/store.rs"),
            ("web/src/pages/home.tsx", "web/src/lib/time.ts"),
            ("web/src/pages/home.tsx", "web/src/pages/chart.tsx"),
            ("web/src/pages/chart.tsx", "web/src/lib/time.ts"),
            ("py/pkg/jobs.py", "py/pkg/__init__.py"),
            ("py/pkg/jobs.py", "py/pkg/tools.py"),
            ("go/cmd/main.go", "go/store/store.go"),
        ] {
            assert!(found.contains(&(from.into(), to.into())), "{from} -> {to} is missing in {found:#?}");
        }
        assert_eq!(found.len(), 14, "{found:#?}");
        let limit = CodeIndexManager::new().workspace_symbols(&root, "limit", Some("function"), None, 5);
        assert_eq!(limit.len(), 1, "{limit:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_large_project_is_shown_by_its_folders_until_one_is_chosen() {
        let names: Vec<(String, String)> = (0..70)
            .map(|i| {
                let folder = ["app/pages", "app/parts/small", "lib"][i % 3];
                (
                    format!("{folder}/file{i}.ts"),
                    format!("import {{ x }} from '../lib/file2';\nimport '../../lib/file5';\nexport const v{i} = 1;\n"),
                )
            })
            .chain([("start.ts".to_string(), "import './app/pages/file0';\n".to_string())])
            .collect();
        let files: Vec<(&str, &str)> = names.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
        let root = project("folders", &files);
        let index = CodeIndexManager::new();

        let mut graph = index.codemap(&root, None, 1, 200);
        let ids: Vec<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, ["app/pages", "app/parts/small", "lib", "."], "{ids:?}");
        assert!(graph.nodes.iter().all(|node| node.is_folder) && graph.total_files == 71);
        assert_eq!(graph.nodes.iter().map(|node| node.file_count).sum::<usize>(), 71);
        assert!(graph.edges.iter().any(|edge| edge.from == "." && edge.to == "app/pages"), "{:?}", graph.edges);
        assert!(graph.edges.iter().any(|edge| edge.from == "app/pages" && edge.to == "lib"), "{:?}", graph.edges);

        let two = FileDiagnosticCounts { errors: 2, warnings: 1 };
        graph.add_problems(&BTreeMap::from([
            ("lib/file2.ts".into(), two.clone()),
            ("lib/deeper/made.d.ts".into(), two.clone()),
            ("start.ts".into(), two),
        ]));
        let errors = |id: &str| graph.nodes.iter().find(|node| node.id == id).unwrap().error_count;
        assert_eq!((errors("lib"), errors("."), errors("app/pages")), (4, 2, 0));

        let lib = index.codemap(&root, Some("lib"), 1, 200);
        assert!(lib.nodes.iter().all(|node| !node.is_folder) && lib.nodes.iter().any(|node| node.id == "lib/file5.ts"));
        let few = index.codemap(&root, Some("lib"), 1, 5);
        assert!(few.truncated && few.nodes.len() == 5 && few.nodes.iter().all(|node| node.module == "lib"), "{:?}", few.nodes);
        assert!(index.codemap(&root, Some("not/there"), 1, 200).nodes.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn paths_stay_inside_the_project() {
        assert_eq!(normalize_rel_path("./src\\a/../b.rs"), "src/b.rs");
        assert_eq!(normalize_rel_path("../secret.rs"), "");
        assert_eq!(normalize_rel_path("src/../../secret.rs"), "");
    }

    #[test]
    fn the_files_changed_last_come_first() {
        let root = project("recent", &[("a.ts", ""), ("b.ts", ""), ("c.rs", "")]);
        let old = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options().write(true).open(root.join("a.ts")).unwrap().set_modified(old).unwrap();
        let recent = CodeIndexManager::new().files(&root, &["ts".into(), "tsx".into()]);
        let recent: Vec<_> = recent.into_iter().map(|(path, _)| path).collect();
        assert_eq!(recent, ["b.ts", "a.ts"]);
        let _ = std::fs::remove_dir_all(&root);
    }
}
