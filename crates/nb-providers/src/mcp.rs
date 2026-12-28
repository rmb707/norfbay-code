use crate::mcp_client::{HttpSession, NeedsSignIn, SessionGone, StdioServer, initialize_message};
use crate::mcp_shared::{Launch, Sharing};
use crate::types::ToolDef;
use anyhow::{Context, Result, bail};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nb_core::files::Temporary;
use nb_core::{McpServerConfig, discover_ecosystem_mcps, discover_mcps_beside_t3, expand_env, load_saved_mcps, new_id, outside, save_mcps};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Listing tools is quick once a server runs.
const LIST_LIMIT: Duration = Duration::from_secs(30);
/// Some tools make a video or wait for a person.
const CALL_LIMIT: Duration = Duration::from_secs(300);
/// A program unused for this long is stopped the next time any server is needed.
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
/// Hard cap on simultaneously pooled stdio MCP child processes across all projects/chats.
const MAX_STDIO_POOL: usize = 16;

/// Where the browser returns after a sign-in. Always this daemon: others may run on this computer too.
pub fn oauth_callback_url() -> String {
    let daemon = std::env::var("NB_CODE_INTERNAL_URL").unwrap_or_else(|_| "http://127.0.0.1:7337".into());
    format!("{}/api/mcps/oauth/callback", daemon.trim_end_matches('/').replace("//0.0.0.0", "//127.0.0.1"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpProbeResult {
    pub name: String,
    pub transport: String,
    pub ok: bool,
    pub needs_auth: bool,
    pub tool_count: usize,
    pub tools: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpOAuthStartResult {
    pub ok: bool,
    /// "oauth2_dcr" | "oauth2_cimd" | "open_connected" | "api_key_required" | "cimd_required"
    pub mode: String,
    pub authorization_url: Option<String>,
    pub key_portal_url: Option<String>,
    pub probe: Option<McpProbeResult>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpConnectorCard {
    /// The name as it is compared: two spellings of one name are one server.
    pub id: String,
    pub name: String,
    pub display_name: String,
    pub category: String,
    pub description: String,
    pub sources: Vec<String>,
    pub enabled: bool,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub auth_mode: String,
    pub auth_note: String,
    /// Official protocol compliance tag: "stdio_local" | "open_mcp" | "oauth2_dcr" | "oauth2_cimd" | "api_key"
    pub auth_standard: String,
    pub key_portal_url: Option<String>,
    pub keychain_connected: bool,
    /// "connected" | "native_ready" | "needs_auth" | "unavailable" | "unknown" | "disabled"
    pub status: String,
    /// What went wrong the last time NB Code tried to connect.
    pub problem: Option<String>,
    pub cached_tool_count: usize,
    pub cached_tools: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SaveMcpReq {
    pub name: String,
    pub transport: String,
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub url: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Optional Bearer / API token saved strictly in Mac Keychain (`dev.nbcode.mcp.<key>`)
    pub bearer_token: Option<String>,
    /// Environment variables for a server on this computer. Saved like the token, because most hold a key.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredOAuthCredential {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    token_endpoint: Option<String>,
    #[serde(default)]
    client_id: Option<String>,
    #[serde(default)]
    expires_at: Option<u64>,
    /// The server the token is for. Some sign-in services want it again with every refresh.
    #[serde(default)]
    resource: Option<String>,
}

#[derive(Debug, Clone)]
struct PendingOAuthSession {
    server_name: String,
    token_endpoint: String,
    client_id: String,
    redirect_uri: String,
    code_verifier: String,
    resource: Option<String>,
    created_at: Instant,
}

fn default_true() -> bool {
    true
}

/// The connectors each project leaves out, by the project's id.
fn left_out_file() -> PathBuf {
    nb_core::nb_home_dir().join("project-connectors.json")
}

fn normalize_key(name: &str) -> String {
    let k = name.trim().to_lowercase().replace('_', "-");
    match k.as_str() {
        "hf-mcp-server" | "huggingface" => "hugging-face".into(),
        _ => k,
    }
}

fn known_auth_standard(name: &str, transport: &str, url: Option<&str>) -> (&'static str, Option<&'static str>) {
    if transport == "stdio" {
        return match normalize_key(name).as_str() {
            "elevenlabs" => ("stdio_local", Some("https://elevenlabs.io/app/settings/api-keys")),
            _ => ("stdio_local", None),
        };
    }
    let key = normalize_key(name);
    let u = url.unwrap_or("").to_lowercase();
    if key == "shopify" || u.contains("setup.shopify.com/mcp") {
        return ("open_mcp", None);
    }
    if key == "elevenlabs" || u.contains("elevenlabs.io") {
        return ("oauth2_cimd", Some("https://elevenlabs.io/app/settings/api-keys"));
    }
    if key == "github" || u.contains("api.githubcopilot.com/mcp") {
        return ("api_key", Some("https://github.com/settings/tokens"));
    }
    if let Some(listed) = url.and_then(crate::mcp_catalog::at_address) {
        return (&listed.auth_standard, None);
    }
    ("oauth2_dcr", None)
}

fn stdio_keychain_env_name(name: &str) -> Option<&'static str> {
    match normalize_key(name).as_str() {
        "elevenlabs" => Some("ELEVENLABS_API_KEY"),
        "github" => Some("GITHUB_PERSONAL_ACCESS_TOKEN"),
        "stripe" => Some("STRIPE_SECRET_KEY"),
        "linear" => Some("LINEAR_API_KEY"),
        "notion" => Some("NOTION_API_KEY"),
        "sentry" => Some("SENTRY_AUTH_TOKEN"),
        "cloudflare" => Some("CLOUDFLARE_API_TOKEN"),
        _ => None,
    }
}

/// Whether NB Code itself may hold a key for this server, instead of the app it was imported from.
fn keeps_key(cfg: &McpServerConfig) -> bool {
    cfg.transport == "http" || stdio_keychain_env_name(&cfg.name).is_some() || has_own_env(cfg)
}

/// Takes over a server that came from T3 Code, with its keys. Other apps keep theirs, which are read when it starts.
/// When a key can't be saved, it stays as it is and the next start tries again.
fn keep_without_t3(mut cfg: McpServerConfig) -> McpServerConfig {
    if !cfg.sources.iter().any(|source| source == "t3") {
        return cfg;
    }
    let mut secrets = nb_core::mcp_secrets(&cfg);
    let mut others = cfg.clone();
    others.sources.retain(|source| source != "t3");
    // Another app can have the same server without its keys.
    let elsewhere = nb_core::mcp_secrets(&others);
    let only_here =
        !(secrets.env.is_empty() && secrets.headers.is_empty()) && (&secrets.env, &secrets.headers) != (&elsewhere.env, &elsewhere.headers);
    if others.sources.is_empty() || only_here {
        // A key that was entered here goes before the one in T3 Code, and has the same place.
        if let Some(variable) = stdio_keychain_env_name(&cfg.name)
            && cfg.transport != "http"
            // Not what an earlier start saved here before it was interrupted.
            && let Some(entered) = read_keychain_raw(&cfg.name).filter(|saved| !saved.starts_with('{'))
        {
            secrets.env.retain(|(name, _)| name != variable);
            secrets.env.push((variable.into(), entered));
        }
        let own = |service: String, values: Vec<(String, String)>, as_map: bool| -> Result<Vec<String>> {
            if !values.is_empty() {
                let text = if as_map {
                    serde_json::to_string(&values.iter().cloned().collect::<BTreeMap<_, _>>())?
                } else {
                    serde_json::to_string(&values)?
                };
                nb_core::keychain::write(&service, &cfg.name, &text)?;
            }
            Ok(values.into_iter().map(|(name, _)| name).collect())
        };
        let kept = own(format!("dev.nbcode.mcp.{}", normalize_key(&cfg.name)), secrets.env, true)
            .and_then(|env| Ok((env, own(nb_core::mcp_headers_service(&cfg.name), secrets.headers, false)?)));
        match kept {
            Ok((env, headers)) => (cfg.env_keys, cfg.header_keys) = (env, headers),
            Err(e) => {
                tracing::warn!("the keys of connector {} could not be taken over from T3 Code: {e:#}", cfg.name);
                return cfg;
            }
        }
        cfg.sources.push("nb-code".into());
    }
    cfg.sources.retain(|source| source != "t3");
    cfg
}

fn has_own_env(cfg: &McpServerConfig) -> bool {
    !cfg.env_keys.is_empty() && cfg.sources.iter().any(|source| source == "nb-code")
}

fn own_env(cfg: &McpServerConfig, saved: Option<String>) -> Result<BTreeMap<String, String>> {
    saved
        .and_then(|saved| serde_json::from_str(&saved).ok())
        .with_context(|| format!("the saved {} is gone. Delete the connector and add it again", cfg.env_keys.join(", ")))
}

fn connector_metadata(name: &str, transport: &str) -> (String, &'static str, &'static str) {
    match normalize_key(name).as_str() {
        "paper" => ("Paper".into(), "Design", "Design on a canvas and turn it into code"),
        "kling" => ("Kling AI".into(), "Design", "Make pictures and videos"),
        "canva" => ("Canva".into(), "Design", "Brand templates, graphics and campaigns"),
        "elevenlabs" => ("ElevenLabs".into(), "Design", "Voices and other audio"),
        "higgsfield" => ("Higgsfield".into(), "Design", "Make videos"),
        "fleet-harness" => ("Fleet Harness".into(), "Local", "Local models, shared notes and recipes"),
        "repowise" => ("Repowise".into(), "Local", "Search code by meaning and see what uses what"),
        "node-repl" => ("Node REPL".into(), "Local", "Run JavaScript in a session that stays open"),
        "roblox-studio" => ("Roblox Studio".into(), "Developer", "Run Luau, read the scene and take pictures"),
        "github" => ("GitHub".into(), "Developer", "Repositories, pull requests, issues and code search"),
        "gitlab" => ("GitLab".into(), "Developer", "Repositories, merge requests and pipelines"),
        "cloudflare" => ("Cloudflare".into(), "Developer", "Workers, databases, storage and access rules"),
        "sentry" => ("Sentry".into(), "Developer", "Errors, stack traces and releases"),
        "clickhouse" => ("ClickHouse".into(), "Developer", "Query large tables"),
        "grafana-cloud" => ("Grafana".into(), "Developer", "Dashboards, alerts and metrics"),
        "hugging-face" | "hf-mcp-server" => ("Hugging Face".into(), "Developer", "Find models, datasets, papers and Spaces"),
        "hostinger" => ("Hostinger".into(), "Developer", "Servers, domains and hosting"),
        "linear" => ("Linear".into(), "Work", "Issues, cycles and roadmaps"),
        "notion" => ("Notion".into(), "Work", "Pages, wikis and databases"),
        "granola" => ("Granola".into(), "Work", "Meeting notes and to-dos"),
        "stripe" => ("Stripe".into(), "Work", "Payments, subscriptions and invoices"),
        "shopify" => ("Shopify".into(), "Work", "Products, orders and themes"),
        "paddle" => ("Paddle".into(), "Work", "Billing, checkouts and subscriptions"),
        "wix" => ("Wix".into(), "Work", "Manage a site and its shop"),
        _ => {
            let pretty = name
                .split(['-', '_'])
                .filter(|s| !s.is_empty())
                .map(|w| {
                    // Short words without a vowel are abbreviations.
                    if w.len() <= 4 && !w.contains(['a', 'e', 'i', 'o', 'u', 'y']) {
                        return w.to_uppercase();
                    }
                    let mut chars = w.chars();
                    match chars.next() {
                        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                        None => String::new(),
                    }
                })
                .collect::<Vec<_>>()
                .join(" ");
            let cat = if transport == "stdio" { "Local" } else { "Custom" };
            (
                if pretty.is_empty() { name.to_string() } else { pretty },
                cat,
                if transport == "stdio" { "Runs on this computer" } else { "Runs on the web" },
            )
        }
    }
}

fn has_keychain_mcp_token(name: &str) -> bool {
    let svc = format!("dev.nbcode.mcp.{}", normalize_key(name));
    matches!(nb_core::keychain::account(&svc), Ok(Some(_)))
}

fn read_keychain_raw(name: &str) -> Option<String> {
    let svc = format!("dev.nbcode.mcp.{}", normalize_key(name));
    let saved = nb_core::keychain::read(&svc, None).ok()??;
    let token = saved.trim();
    (!token.is_empty()).then(|| token.to_string())
}

/// Reads a saved MCP bearer token or OAuth access token directly from the Keychain.
/// Used by native integrations (Linear, GitLab) so one sign-in powers both built-in features and agent tools.
pub fn saved_bearer_token(server_name: &str) -> Option<String> {
    let raw = read_keychain_raw(server_name)?;
    if let Ok(cred) = serde_json::from_str::<StoredOAuthCredential>(&raw) {
        let token = cred.access_token.trim();
        return (!token.is_empty()).then(|| token.to_string());
    }
    Some(raw)
}

fn now_epoch_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn random_urlsafe_token(num_bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; num_bytes];
    let mut f = std::fs::File::open("/dev/urandom").context("failed reading /dev/urandom")?;
    f.read_exact(&mut buf).context("failed reading random bytes")?;
    Ok(URL_SAFE_NO_PAD.encode(buf))
}

pub(crate) fn pkce_s256_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub(crate) fn extract_resource_metadata_url(www_auth: &str) -> Option<String> {
    let lower = www_auth.to_ascii_lowercase();
    let idx = lower.find("resource_metadata=")?;
    let rest = &www_auth[idx + "resource_metadata=".len()..];
    if let Some(quoted) = rest.strip_prefix('"') {
        let end = quoted.find('"')?;
        Some(quoted[..end].to_string())
    } else {
        let end = rest.find([',', ' ']).unwrap_or(rest.len());
        let val = rest[..end].trim();
        (!val.is_empty()).then(|| val.to_string())
    }
}

fn split_origin_and_path(url: &str) -> Option<(String, String)> {
    let scheme_end = url.find("://")?;
    let after_scheme = &url[scheme_end + 3..];
    let path_start = after_scheme.find('/').unwrap_or(after_scheme.len());
    let origin = &url[..scheme_end + 3 + path_start];
    let rest = &after_scheme[path_start..];
    let path_only = rest.split('?').next().unwrap_or("").trim_end_matches('/');
    Some((origin.to_string(), path_only.to_string()))
}

fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Keeps the MCP servers: which there are, their sign-ins (OAuth 2.1 with PKCE, RFC 9728, 8414 and
/// 7591), and the running connections.
pub struct McpManager {
    servers: RwLock<Vec<McpServerConfig>>,
    tool_cache: RwLock<HashMap<String, Vec<ToolDef>>>,
    /// The names of each server's tools when it last answered, also before this start.
    known_tools: Mutex<BTreeMap<String, Vec<String>>>,
    known_tools_file: PathBuf,
    /// Why each server that failed last time did, and whether a sign-in would help.
    problems: RwLock<HashMap<String, (bool, String)>>,
    keychain_cache: RwLock<HashMap<String, bool>>,
    pending_oauth: RwLock<HashMap<String, PendingOAuthSession>>,
    /// Running programs by server and folder: many work on the folder they are started in.
    stdio_pool: Mutex<HashMap<(String, String, bool), Arc<StdioServer>>>,
    http_sessions: Mutex<HashMap<String, Arc<HttpSession>>>,
    /// Refresh tokens often work only once, so two requests must not use the same one.
    refreshing: tokio::sync::Mutex<()>,
    http: Client,
}

impl Default for McpManager {
    fn default() -> Self {
        Self::new()
    }
}

impl McpManager {
    pub fn new() -> Self {
        let saved = load_saved_mcps();
        // Those of T3 Code are in the list only after an import, or since a version that read their keys there.
        let found = if saved.is_empty() { discover_mcps_beside_t3() } else { saved.clone() };
        let initial: Vec<_> = found.into_iter().map(keep_without_t3).collect();
        if initial != saved {
            let _ = save_mcps(&initial);
        }
        Self::with_servers(initial, nb_core::nb_home_dir().join("mcp-tools.json"))
    }

    pub(crate) fn with_servers(servers: Vec<McpServerConfig>, known_tools_file: PathBuf) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(concat!("NB-Code/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_default();
        Self {
            servers: RwLock::new(servers),
            tool_cache: RwLock::new(HashMap::new()),
            known_tools: Mutex::new(nb_core::files::read(&known_tools_file)),
            known_tools_file,
            problems: RwLock::new(HashMap::new()),
            keychain_cache: RwLock::new(HashMap::new()),
            pending_oauth: RwLock::new(HashMap::new()),
            stdio_pool: Mutex::new(HashMap::new()),
            http_sessions: Mutex::new(HashMap::new()),
            refreshing: Default::default(),
            http,
        }
    }

    fn keychain_connected_cached(&self, name: &str) -> bool {
        let key = normalize_key(name);
        if let Some(&v) = self.keychain_cache.read().expect("keychain_cache lock").get(&key) {
            return v;
        }
        let present = has_keychain_mcp_token(name);
        self.keychain_cache.write().expect("keychain_cache lock").insert(key, present);
        present
    }

    pub fn warm_keychain_cache(&self) {
        let servers = self.list();
        for s in servers {
            if keeps_key(&s) {
                let _ = self.keychain_connected_cached(&s.name);
            }
        }
    }

    pub fn list(&self) -> Vec<McpServerConfig> {
        self.servers.read().expect("mcp lock").clone()
    }

    pub fn list_connectors(&self) -> Vec<McpConnectorCard> {
        let servers = self.list();
        let cache = self.tool_cache.read().expect("tool_cache lock");
        let problems = self.problems.read().expect("mcp problems lock");
        let known = self.known_tools.lock().expect("mcp known tools lock");
        let mut by_key: Vec<(String, McpConnectorCard)> = Vec::new();

        for s in servers {
            let key = normalize_key(&s.name);
            let (display_name, category, description) = connector_metadata(&s.name, &s.transport);
            let (auth_standard, key_portal_url) = known_auth_standard(&s.name, &s.transport, s.url.as_deref());
            let cached_tools = known.get(&key).cloned().unwrap_or_default();
            let cached_tool_count = cached_tools.len();
            let kc = keeps_key(&s) && self.keychain_connected_cached(&s.name);
            let problem = problems.get(&key);
            let status = if !s.enabled {
                "disabled"
            } else if cache.get(&key).is_some_and(|tools| !tools.is_empty()) {
                "connected"
            } else if let Some((needs_auth, _)) = problem {
                if *needs_auth { "needs_auth" } else { "unavailable" }
            } else if auth_standard == "open_mcp" || s.transport == "stdio" || kc || !s.header_keys.is_empty() {
                "native_ready"
            } else {
                "unknown"
            };

            let card = McpConnectorCard {
                id: key.clone(),
                name: s.name,
                display_name,
                category: category.into(),
                description: description.into(),
                sources: s.sources,
                enabled: s.enabled,
                transport: s.transport,
                command: s.command,
                args: s.args,
                url: s.url,
                auth_mode: if kc { "keychain_saved".into() } else { s.auth_mode },
                auth_note: match auth_standard {
                    _ if kc => "Your key or sign-in is saved on this computer.".into(),
                    "open_mcp" => "Needs no sign-in.".into(),
                    "oauth2_dcr" if s.header_keys.is_empty() => "Sign in with your browser to connect.".into(),
                    "oauth2_cimd" => "Needs an API key, or the version that runs on this computer.".into(),
                    "api_key" if s.header_keys.is_empty() => "Needs an access token from the service.".into(),
                    _ => s.auth_note,
                },
                auth_standard: auth_standard.into(),
                key_portal_url: key_portal_url.map(String::from),
                keychain_connected: kc,
                status: status.into(),
                problem: problem.map(|(_, why)| why.clone()),
                cached_tool_count,
                cached_tools,
            };

            if let Some((_, existing)) = by_key.iter_mut().find(|(k, _)| k == &key) {
                for src in &card.sources {
                    if !existing.sources.contains(src) {
                        existing.sources.push(src.clone());
                    }
                }
                if card.enabled && !existing.enabled {
                    let merged_sources = existing.sources.clone();
                    *existing = card;
                    existing.sources = merged_sources;
                }
            } else {
                by_key.push((key, card));
            }
        }

        by_key.into_iter().map(|(_, c)| c).collect()
    }

    pub fn sync_from_ecosystem(&self) -> Result<Vec<McpServerConfig>> {
        let mut discovered = discover_ecosystem_mcps(None);
        let current = self.list();
        // A server set up here wins over one with the same name in another app, and keeps its keys.
        let own: Vec<_> = current.iter().filter(|c| c.sources.iter().any(|s| s == "nb-code")).cloned().collect();
        discovered.retain(|other| !own.iter().any(|own| normalize_key(&own.name) == normalize_key(&other.name)));
        let discovered: Vec<_> = discovered.into_iter().map(keep_without_t3).chain(own).collect();
        for old in &current {
            let same = |new: &McpServerConfig| {
                normalize_key(&new.name) == normalize_key(&old.name)
                    && (&new.command, &new.args, &new.url) == (&old.command, &old.args, &old.url)
            };
            if !discovered.iter().any(same) {
                self.evict(&normalize_key(&old.name));
            }
        }
        save_mcps(&discovered)?;
        *self.servers.write().expect("mcp lock") = discovered.clone();
        Ok(discovered)
    }

    pub fn save_custom(&self, req: SaveMcpReq) -> Result<McpServerConfig> {
        let name = req.name.trim().to_string();
        if name.is_empty() {
            bail!("Enter a name for the connector.");
        }
        let transport = if req.transport.eq_ignore_ascii_case("http") { "http".to_string() } else { "stdio".to_string() };
        if transport == "stdio" && req.command.as_deref().unwrap_or("").trim().is_empty() {
            bail!("Enter the command that starts the server.");
        }
        if transport == "http" && !req.url.as_deref().is_some_and(is_web_address) {
            bail!("Enter the server's address, starting with https:// or http://.");
        }

        if let Some(tok) = req.bearer_token.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            self.set_keychain_token(&name, tok)?;
        }
        if let Some(wrong) = req.env.keys().find(|key| key.is_empty() || key.contains(['=', '\0'])) {
            bail!("“{wrong}” can't be the name of an environment variable.");
        }
        if transport == "stdio" && !req.env.is_empty() {
            self.set_keychain_token(&name, &serde_json::to_string(&req.env)?)?;
        }

        let kc = has_keychain_mcp_token(&name);
        let cfg = McpServerConfig {
            name: name.clone(),
            sources: vec!["nb-code".into()],
            enabled: req.enabled,
            transport: transport.clone(),
            command: if transport == "stdio" { req.command.map(|s| s.trim().to_string()) } else { None },
            args: if transport == "stdio" { req.args } else { vec![] },
            url: if transport == "http" { req.url.map(|s| s.trim().to_string()) } else { None },
            env_keys: if transport == "stdio" { req.env.into_keys().collect() } else { vec![] },
            header_keys: vec![],
            auth_mode: if kc {
                "keychain_saved".into()
            } else if transport == "stdio" {
                "native_store".into()
            } else {
                "oauth_or_browser".into()
            },
            auth_note: String::new(),
        };

        let key = normalize_key(&name);
        let mut list = self.servers.write().expect("mcp lock");
        list.retain(|s| normalize_key(&s.name) != key);
        list.insert(0, cfg.clone());
        save_mcps(&list)?;
        self.evict(&key);
        Ok(cfg)
    }

    pub fn remove_server(&self, name: &str) -> Result<bool> {
        let key = normalize_key(name);
        let mut list = self.servers.write().expect("mcp lock");
        let Some(at) = list.iter().position(|s| normalize_key(&s.name) == key) else {
            return Ok(false);
        };
        if has_own_env(&list[at]) {
            self.clear_keychain_token(name)?;
        }
        if !list[at].header_keys.is_empty() {
            nb_core::keychain::delete(&nb_core::mcp_headers_service(name), None)?;
        }
        list.retain(|s| normalize_key(&s.name) != key);
        save_mcps(&list)?;
        self.evict(&key);
        Ok(true)
    }

    /// Keeps the names of a server's tools, or forgets them.
    fn remember_tools(&self, key: &str, names: Option<Vec<String>>) {
        let mut known = self.known_tools.lock().expect("mcp known tools lock");
        let before = match &names {
            Some(names) => known.insert(key.into(), names.clone()),
            None => known.remove(key),
        };
        if before != names
            && let Err(error) = nb_core::files::write(&self.known_tools_file, &*known)
        {
            tracing::warn!("could not keep the list of MCP tools: {error:#}");
        }
    }

    /// Drops everything that came from a server's old settings.
    fn evict(&self, key: &str) {
        self.remember_tools(key, None);
        self.stdio_pool.lock().expect("mcp pool lock").retain(|(name, ..), _| name != key);
        self.http_sessions.lock().expect("mcp session lock").remove(key);
        self.tool_cache.write().expect("tool_cache lock").remove(key);
        self.problems.write().expect("mcp problems lock").remove(key);
    }

    pub fn set_keychain_token(&self, name: &str, token: &str) -> Result<()> {
        let svc = format!("dev.nbcode.mcp.{}", normalize_key(name));
        nb_core::keychain::write(&svc, name, token)?;
        let key = normalize_key(name);
        self.evict(&key);
        self.keychain_cache.write().expect("keychain_cache lock").insert(key, true);
        Ok(())
    }

    pub fn clear_keychain_token(&self, name: &str) -> Result<()> {
        let key = normalize_key(name);
        let svc = format!("dev.nbcode.mcp.{key}");
        nb_core::keychain::delete(&svc, None)?;
        self.evict(&key);
        self.keychain_cache.write().expect("keychain_cache lock").insert(key, false);
        Ok(())
    }

    pub fn set_enabled(&self, name: &str, enabled: bool) -> Result<McpServerConfig> {
        let mut list = self.servers.write().expect("mcp lock");
        let target_key = normalize_key(name);
        let found = list
            .iter_mut()
            .find(|s| normalize_key(&s.name) == target_key)
            .ok_or_else(|| anyhow::anyhow!("MCP server `{name}` not found"))?;
        found.enabled = enabled;
        let updated = found.clone();
        save_mcps(&list)?;
        if !enabled {
            self.evict(&target_key);
        }
        Ok(updated)
    }

    /// The connectors that a project leaves out, though they are on.
    pub fn left_out_of(&self, project_id: &str) -> BTreeSet<String> {
        let mut all: BTreeMap<String, BTreeSet<String>> = nb_core::files::read(&left_out_file());
        all.remove(project_id).unwrap_or_default()
    }

    pub fn use_in_project(&self, project_id: &str, name: &str, on: bool) -> Result<BTreeSet<String>> {
        static TURN: Mutex<()> = Mutex::new(());
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        let cfg = self.find(name).with_context(|| format!("There is no connector named “{name}”."))?;
        let mut all: BTreeMap<String, BTreeSet<String>> = nb_core::files::read(&left_out_file());
        let mut left_out = all.remove(project_id).unwrap_or_default();
        let key = normalize_key(&cfg.name);
        if on {
            left_out.remove(&key)
        } else {
            left_out.insert(key)
        };
        if !left_out.is_empty() {
            all.insert(project_id.into(), left_out.clone());
        }
        nb_core::files::write(&left_out_file(), &all)?;
        Ok(left_out)
    }

    /// Fails for a connector that the project leaves out.
    pub fn check_project(&self, project_id: &str, name: &str) -> Result<()> {
        if self.left_out_of(project_id).contains(&normalize_key(name)) {
            bail!("“{name}” is switched off in this project. Only the user can switch it on, in Settings → Integrations");
        }
        Ok(())
    }

    pub fn find(&self, name: &str) -> Option<McpServerConfig> {
        let target_key = normalize_key(name);
        self.servers.read().expect("mcp lock").iter().find(|s| normalize_key(&s.name) == target_key).cloned()
    }

    /// Finds out how a server wants people to sign in and prepares the address to open in the browser
    /// (RFC 9728, 8414 and 7591, with PKCE).
    pub async fn start_oauth_flow(&self, name: &str, cwd: &str) -> Result<McpOAuthStartResult> {
        let Some(cfg) = self.find(name) else {
            bail!("Connector `{name}` not found");
        };
        let Some(url) = cfg.url.as_deref().filter(|u| u.starts_with("http://") || u.starts_with("https://")) else {
            bail!("“{name}” runs on this computer, so there is nothing to sign in to.");
        };
        let (display_name, _, _) = connector_metadata(&cfg.name, &cfg.transport);
        let (_, key_portal) = known_auth_standard(&cfg.name, &cfg.transport, Some(url));

        // 1. Some servers need no sign-in at all.
        let init_resp = self
            .http
            .post(url)
            .header("Accept", "application/json, text/event-stream")
            .json(&initialize_message())
            .send()
            .await
            .with_context(|| format!("Nothing answers at {url}"))?;

        if init_resp.status().is_success() {
            let probe = self.probe_server(&cfg.name, cwd).await;
            return Ok(McpOAuthStartResult {
                ok: probe.ok,
                mode: "open_connected".into(),
                authorization_url: None,
                key_portal_url: None,
                message: if probe.ok { format!("{display_name} needs no sign-in. {}", probe.message) } else { probe.message.clone() },
                probe: Some(probe),
            });
        }

        let www_auth = init_resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();

        // 2. RFC 9728 Protected Resource Metadata discovery
        let (origin, path) = split_origin_and_path(url).context("invalid MCP URL")?;
        let mut prm_candidates: Vec<String> = Vec::new();
        if let Some(rm) = extract_resource_metadata_url(&www_auth) {
            prm_candidates.push(rm);
        }
        if !path.is_empty() {
            prm_candidates.push(format!("{origin}/.well-known/oauth-protected-resource{path}"));
        }
        prm_candidates.push(format!("{origin}/.well-known/oauth-protected-resource"));

        let mut auth_servers: Vec<String> = Vec::new();
        let mut resource_uri: Option<String> = None;
        let mut resource_scopes: Vec<String> = Vec::new();
        for cand in prm_candidates {
            if let Ok(r) = self.http.get(&cand).header("Accept", "application/json").send().await
                && r.status().is_success()
                && let Ok(v) = r.json::<Value>().await
            {
                if let Some(arr) = v.get("authorization_servers").and_then(|a| a.as_array()) {
                    auth_servers = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                }
                resource_uri = v.get("resource").and_then(|x| x.as_str()).map(String::from);
                if let Some(arr) = v.get("scopes_supported").and_then(|a| a.as_array()) {
                    resource_scopes = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
                }
                break;
            }
        }
        if auth_servers.is_empty() {
            auth_servers.push(origin.clone());
        }

        // 3. RFC 8414 Authorization Server Metadata discovery
        let mut asm: Option<Value> = None;
        for as_base in &auth_servers {
            let Some((as_origin, as_path)) = split_origin_and_path(as_base) else {
                continue;
            };
            let mut wk_urls = Vec::new();
            if !as_path.is_empty() {
                wk_urls.push(format!("{as_origin}/.well-known/oauth-authorization-server{as_path}"));
            }
            wk_urls.push(format!("{as_origin}/.well-known/oauth-authorization-server"));
            wk_urls.push(format!("{as_origin}/.well-known/openid-configuration"));
            for wk in wk_urls {
                if let Ok(r) = self.http.get(&wk).header("Accept", "application/json").send().await
                    && r.status().is_success()
                    && let Ok(v) = r.json::<Value>().await
                    && v.get("authorization_endpoint").is_some()
                {
                    asm = Some(v);
                    break;
                }
            }
            if asm.is_some() {
                break;
            }
        }

        let Some(asm) = asm else {
            return Ok(McpOAuthStartResult {
                ok: true,
                mode: "api_key_required".into(),
                authorization_url: None,
                key_portal_url: key_portal.map(String::from),
                probe: None,
                message: format!(
                    "{display_name} can't sign you in through the browser. Create an API key or token on its website and paste it here."
                ),
            });
        };

        let auth_ep = asm
            .get("authorization_endpoint")
            .and_then(|v| v.as_str())
            .context("OAuth metadata missing authorization_endpoint")?
            .to_string();
        let token_ep = asm.get("token_endpoint").and_then(|v| v.as_str()).context("OAuth metadata missing token_endpoint")?.to_string();
        // These come from the server and are opened on this computer, so only web addresses will do.
        if !is_web_address(&auth_ep) || !is_web_address(&token_ep) {
            bail!("{display_name} gave a sign-in address that is not a web page. NB Code did not open it.");
        }
        let reg_ep = asm.get("registration_endpoint").and_then(|v| v.as_str()).map(String::from);
        let cimd_supported = asm.get("client_id_metadata_document_supported").and_then(|v| v.as_bool()).unwrap_or(false);

        // 4. Obtain client_id via RFC 7591 Dynamic Client Registration OR MCP CIMD (2025-11-25)
        let callback = oauth_callback_url();
        let (client_id, mode) = if let Some(reg_url) = reg_ep {
            let reg_resp = self
                .http
                .post(&reg_url)
                .header("Accept", "application/json")
                .json(&json!({
                    "client_name": "NB Code",
                    "redirect_uris": [callback],
                    "grant_types": ["authorization_code", "refresh_token"],
                    "response_types": ["code"],
                    "token_endpoint_auth_method": "none"
                }))
                .send()
                .await
                .with_context(|| format!("Nothing answers at {reg_url}"))?;
            let status = reg_resp.status();
            let reg_txt = reg_resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Ok(McpOAuthStartResult {
                    ok: true,
                    mode: "api_key_required".into(),
                    authorization_url: None,
                    key_portal_url: key_portal.map(String::from),
                    probe: None,
                    message: format!(
                        "{display_name} did not let NB Code sign you in (HTTP {status}). Create an API key or token on its website and paste it here."
                    ),
                });
            }
            let reg_json: Value = serde_json::from_str(&reg_txt).context("invalid DCR JSON")?;
            let cid = reg_json
                .get("client_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .context("DCR response missing client_id")?
                .to_string();
            (cid, "oauth2_dcr".to_string())
        } else if cimd_supported {
            if let Ok(cimd_url) = std::env::var("NB_MCP_CLIENT_METADATA_URL")
                && cimd_url.starts_with("https://")
            {
                (cimd_url, "oauth2_cimd".to_string())
            } else {
                return Ok(McpOAuthStartResult {
                    ok: true,
                    mode: "cimd_required".into(),
                    authorization_url: None,
                    key_portal_url: key_portal.map(String::from),
                    probe: None,
                    message: format!(
                        "{display_name} only signs in apps it knows, and NB Code is not one of them yet. Use an API key, or its version that runs on this computer."
                    ),
                });
            }
        } else {
            return Ok(McpOAuthStartResult {
                ok: true,
                mode: "api_key_required".into(),
                authorization_url: None,
                key_portal_url: key_portal.map(String::from),
                probe: None,
                message: format!(
                    "{display_name} can't sign you in through the browser. Create an access token on its website and paste it here."
                ),
            });
        };

        // 5. Generate PKCE S256 verifier + challenge + cryptographic state
        let state = random_urlsafe_token(24)?;
        let code_verifier = random_urlsafe_token(32)?;
        let code_challenge = pkce_s256_challenge(&code_verifier);
        let effective_resource = resource_uri.or_else(|| Some(url.to_string()));

        // Clean expired sessions (>10 min) and store pending PKCE session
        {
            let mut map = self.pending_oauth.write().expect("pending_oauth lock");
            map.retain(|_, s| s.created_at.elapsed() < Duration::from_secs(600));
            map.insert(
                state.clone(),
                PendingOAuthSession {
                    server_name: cfg.name.clone(),
                    token_endpoint: token_ep,
                    client_id: client_id.clone(),
                    redirect_uri: callback.clone(),
                    code_verifier,
                    resource: effective_resource.clone(),
                    created_at: Instant::now(),
                },
            );
        }

        let sep = if auth_ep.contains('?') { '&' } else { '?' };
        let mut auth_url = format!(
            "{auth_ep}{sep}response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}",
            url_encode_component(&client_id),
            url_encode_component(&callback),
            url_encode_component(&code_challenge),
            url_encode_component(&state),
        );
        if let Some(res) = &effective_resource {
            auth_url.push_str(&format!("&resource={}", url_encode_component(res)));
        }
        if !resource_scopes.is_empty() && resource_scopes.len() <= 8 {
            auth_url.push_str(&format!("&scope={}", url_encode_component(&resource_scopes.join(" "))));
        }

        Ok(McpOAuthStartResult {
            ok: true,
            mode,
            authorization_url: Some(auth_url),
            key_portal_url: None,
            probe: None,
            message: format!("Approve the sign-in to {display_name} in your browser. NB Code connects by itself after that."),
        })
    }

    /// Finishes a sign-in: trades the code for a token, saves it in the Keychain and checks the server.
    pub async fn complete_oauth_callback(&self, state: &str, code: &str, cwd: &str) -> Result<(String, McpProbeResult)> {
        let session = {
            let mut map = self.pending_oauth.write().expect("pending_oauth lock");
            map.remove(state)
        }
        .context("This sign-in is no longer valid. Start it again in Settings → Integrations.")?;

        if session.created_at.elapsed() > Duration::from_secs(600) {
            bail!("This sign-in took longer than 10 minutes. Start it again in Settings → Integrations.");
        }

        let mut form = vec![
            ("grant_type", "authorization_code".to_string()),
            ("code", code.to_string()),
            ("redirect_uri", session.redirect_uri.clone()),
            ("client_id", session.client_id.clone()),
            ("code_verifier", session.code_verifier.clone()),
        ];
        if let Some(res) = &session.resource {
            form.push(("resource", res.clone()));
        }

        let resp = self
            .http
            .post(&session.token_endpoint)
            .header("Accept", "application/json")
            .form(&form)
            .send()
            .await
            .with_context(|| format!("Nothing answers at {}", session.token_endpoint))?;

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("The service refused the sign-in (HTTP {}): {}", status.as_u16(), crate::http::error_detail(&body));
        }

        let token_json: Value = serde_json::from_str(&body).context("invalid OAuth token JSON")?;
        let access_token = token_json
            .get("access_token")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .context("OAuth token response missing access_token")?
            .to_string();
        let refresh_token = token_json.get("refresh_token").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
        let expires_at = token_json.get("expires_in").and_then(|v| v.as_u64()).map(|sec| now_epoch_secs().saturating_add(sec));

        let stored = StoredOAuthCredential {
            access_token,
            refresh_token,
            token_endpoint: Some(session.token_endpoint),
            client_id: Some(session.client_id),
            expires_at,
            resource: session.resource,
        };
        let encoded = serde_json::to_string(&stored)?;
        self.set_keychain_token(&session.server_name, &encoded)?;
        let _ = self.set_enabled(&session.server_name, true);
        let probe = self.probe_server(&session.server_name, cwd).await;
        let (display_name, _, _) = connector_metadata(&session.server_name, "http");
        Ok((display_name, probe))
    }

    /// Returns whether a token or OAuth credential is saved in the Keychain for this server.
    pub fn has_saved_token(&self, server_name: &str) -> bool {
        self.keychain_connected_cached(server_name)
    }

    /// Returns a valid bearer token for `server_name`, refreshing expired OAuth credentials automatically.
    pub async fn bearer_token_for(&self, server_name: &str) -> Option<String> {
        self.resolve_bearer_token(server_name, None).await
    }

    /// The saved key or sign-in for a server, renewed when it has run out. `refused` is a token the
    /// server no longer takes.
    async fn resolve_bearer_token(&self, server_name: &str, refused: Option<&str>) -> Option<String> {
        let _one_at_a_time = self.refreshing.lock().await;
        let sname = server_name.to_string();
        let raw = tokio::task::spawn_blocking(move || read_keychain_raw(&sname)).await.ok()??;
        let Ok(mut cred) = serde_json::from_str::<StoredOAuthCredential>(&raw) else {
            return Some(raw);
        };
        let force_refresh = refused == Some(cred.access_token.as_str());
        let expired = cred.expires_at.is_some_and(|exp| now_epoch_secs().saturating_add(60) >= exp);
        if (force_refresh || expired)
            && let (Some(rt), Some(token_ep), Some(cid)) = (cred.refresh_token.clone(), cred.token_endpoint.clone(), cred.client_id.clone())
            && let Ok(resp) = self
                .http
                .post(&token_ep)
                .header("Accept", "application/json")
                .form(
                    &[("grant_type", "refresh_token"), ("refresh_token", rt.as_str()), ("client_id", cid.as_str())]
                        .into_iter()
                        .chain(cred.resource.as_deref().map(|resource| ("resource", resource)))
                        .collect::<Vec<_>>(),
                )
                .send()
                .await
            && resp.status().is_success()
            && let Ok(val) = resp.json::<Value>().await
            && let Some(new_at) = val.get("access_token").and_then(|v| v.as_str())
        {
            cred.access_token = new_at.to_string();
            if let Some(new_rt) = val.get("refresh_token").and_then(|v| v.as_str()) {
                cred.refresh_token = Some(new_rt.to_string());
            }
            if let Some(sec) = val.get("expires_in").and_then(|v| v.as_u64()) {
                cred.expires_at = Some(now_epoch_secs().saturating_add(sec));
            }
            if let Ok(encoded) = serde_json::to_string(&cred) {
                let _ = self.set_keychain_token(server_name, &encoded);
            }
        }
        Some(cred.access_token)
    }

    /// Connects to a server and lists its tools.
    pub async fn probe_server(&self, name: &str, cwd: &str) -> McpProbeResult {
        let mut result = McpProbeResult {
            name: name.to_string(),
            transport: "unknown".into(),
            ok: false,
            needs_auth: false,
            tool_count: 0,
            tools: vec![],
            message: format!("There is no connector named “{name}”."),
        };
        let Some(cfg) = self.find(name) else {
            return result;
        };
        let key = normalize_key(&cfg.name);
        match self.load_tools(&cfg, cwd).await {
            Ok(tools) => {
                result.ok = true;
                result.tool_count = tools.len();
                result.tools = tools.iter().map(|tool| tool.name.clone()).collect();
                result.message = format!("Connected. {} tools are ready.", tools.len());
                self.problems.write().expect("mcp problems lock").remove(&key);
            }
            Err(error) => {
                result.needs_auth = error.is::<NeedsSignIn>();
                result.message = if result.needs_auth { error.to_string() } else { format!("Could not connect: {error:#}.") };
                self.tool_cache.write().expect("tool_cache lock").remove(&key);
                self.remember_tools(&key, None);
                self.problems.write().expect("mcp problems lock").insert(key, (result.needs_auth, result.message.clone()));
            }
        }
        result.name = cfg.name;
        result.transport = cfg.transport;
        result
    }

    async fn load_tools(&self, cfg: &McpServerConfig, cwd: &str) -> Result<Vec<ToolDef>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.as_ref().map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
            let page = self.request(cfg, cwd, "tools/list", params, LIST_LIMIT).await?;
            for tool in page["tools"].as_array().into_iter().flatten() {
                let Some(name) = tool["name"].as_str() else {
                    continue;
                };
                tools.push(ToolDef {
                    name: name.into(),
                    description: tool["description"].as_str().unwrap_or_default().into(),
                    parameters: tool.get("inputSchema").cloned().unwrap_or_else(|| json!({ "type": "object" })),
                });
            }
            let next = page["nextCursor"].as_str().filter(|next| !next.is_empty()).map(String::from);
            if next.is_none() || next == cursor {
                break;
            }
            cursor = next;
        }
        let key = normalize_key(&cfg.name);
        self.remember_tools(&key, Some(tools.iter().map(|tool| tool.name.clone()).collect()));
        self.tool_cache.write().expect("tool_cache lock").insert(key, tools.clone());
        Ok(tools)
    }

    /// What an agent needs to use a server's tools: what each does and which arguments it takes.
    /// Servers with many tools get short entries, and `only` asks for one tool in full.
    pub async fn describe_tools(&self, name: &str, cwd: &str, only: Option<&str>) -> Result<String> {
        const FULL_LIST_CHARS: usize = 16_000;
        let tools = self.load_tools(&self.enabled(name)?, cwd).await?;
        let full = |tool: &ToolDef| format!("{}\n{}\nArguments: {}", tool.name, tool.description, tool.parameters);
        if let Some(only) = only {
            let tool = tools.iter().find(|tool| tool.name == only).with_context(|| format!("“{name}” has no tool named “{only}”"))?;
            return Ok(full(tool));
        }
        let all = tools.iter().map(full).collect::<Vec<_>>().join("\n\n");
        if all.len() <= FULL_LIST_CHARS {
            return Ok(all);
        }
        let short = |tool: &ToolDef| {
            let about: String = tool.description.lines().next().unwrap_or_default().chars().take(140).collect();
            format!("{}: {about}", tool.name)
        };
        Ok(format!(
            "{} tools. To see a tool's arguments, list again with arguments {{\"name\": \"<tool>\"}}.\n\n{}",
            tools.len(),
            tools.iter().map(short).collect::<Vec<_>>().join("\n")
        ))
    }

    /// Runs a tool and returns the server's result.
    pub async fn call_tool(&self, server_name: &str, tool_name: &str, arguments: Value, cwd: &str) -> Result<Value> {
        let cfg = self.enabled(server_name)?;
        self.request(&cfg, cwd, "tools/call", json!({ "name": tool_name, "arguments": arguments }), CALL_LIMIT).await
    }

    fn enabled(&self, name: &str) -> Result<McpServerConfig> {
        let cfg = self.find(name).with_context(|| format!("there is no MCP server named “{name}”"))?;
        if !cfg.enabled {
            bail!("“{}” is switched off. Switch it on in Settings → Integrations first", cfg.name);
        }
        Ok(cfg)
    }

    async fn request(&self, cfg: &McpServerConfig, cwd: &str, method: &str, params: Value, limit: Duration) -> Result<Value> {
        if cfg.transport == "stdio" {
            return self.stdio_server(cfg, cwd).await?.request(method, params, limit).await;
        }
        let key = normalize_key(&cfg.name);
        let mut token = self.resolve_bearer_token(&cfg.name, None).await;
        let (mut renewed, mut reopened) = (false, false);
        loop {
            let error = match self.http_session(cfg, &key, token.as_deref()).await {
                Ok(session) => match session.request(&self.http, token.as_deref(), method, params.clone(), limit).await {
                    Err(error) => error,
                    done => return done,
                },
                Err(error) => error,
            };
            // The server refused these before running anything. After any other error the tool may have
            // run, and running it twice could send a message or pay for something twice.
            if error.is::<NeedsSignIn>() && token.is_some() && !renewed {
                renewed = true;
                token = self.resolve_bearer_token(&cfg.name, token.as_deref()).await;
            } else if error.is::<SessionGone>() && !reopened {
                reopened = true;
            } else {
                return Err(error);
            }
            self.http_sessions.lock().expect("mcp session lock").remove(&key);
        }
    }

    async fn http_session(&self, cfg: &McpServerConfig, key: &str, token: Option<&str>) -> Result<Arc<HttpSession>> {
        if let Some(session) = self.http_sessions.lock().expect("mcp session lock").get(key) {
            return Ok(session.clone());
        }
        let url = expand_env(cfg.url.as_deref().context("this connector has no address")?);
        let session = Arc::new(HttpSession::open(&self.http, &url, &nb_core::mcp_secrets(cfg).headers, token).await?);
        self.http_sessions.lock().expect("mcp session lock").insert(key.into(), session.clone());
        Ok(session)
    }

    /// Proactively evicts idle stdio MCP child processes when host memory/CPU pressure rises.
    /// Returns the number of processes evicted.
    pub async fn evict_idle_stdio(&self, aggressive: bool) -> usize {
        let idle_cutoff = if aggressive { Duration::from_secs(15) } else { Duration::from_secs(120) };
        let mut evicted = Vec::new();
        {
            let mut pool = self.stdio_pool.lock().expect("mcp pool lock");
            let mut drop_keys = Vec::new();
            for (k, server) in pool.iter() {
                if !server.is_running() || server.idle() >= idle_cutoff {
                    drop_keys.push(k.clone());
                }
            }
            for k in drop_keys {
                if let Some(server) = pool.remove(&k) {
                    evicted.push(server);
                }
            }
            // Under aggressive pressure, also trim the pool down to at most 4 warmest servers.
            let target = if aggressive { 4 } else { MAX_STDIO_POOL };
            while pool.len() > target {
                let oldest = pool.iter().max_by_key(|(_, server)| server.idle()).map(|(k, _)| k.clone());
                let Some(k) = oldest else { break };
                if let Some(server) = pool.remove(&k) {
                    evicted.push(server);
                }
            }
        }
        let count = evicted.len();
        drop(evicted);
        count + crate::mcp_shared::end_idle(aggressive)
    }

    async fn stdio_server(&self, cfg: &McpServerConfig, cwd: &str) -> Result<Arc<StdioServer>> {
        // In a copy from outside it would take a stranger's program for one of its own, also when their files may run. One that
        // already ran there before they came isn't the same.
        let is_apart = outside::is_apart(Path::new(cwd));
        let key = (normalize_key(&cfg.name), cwd.to_string(), is_apart);
        {
            let mut pool = self.stdio_pool.lock().expect("mcp pool lock");
            pool.retain(|_, server| server.is_running() && server.idle() < IDLE_LIMIT);
            if let Some(server) = pool.get(&key) {
                return Ok(server.clone());
            }
        }
        let (command, args, env) = self.stdio_launch(cfg).await?;
        let empty = is_apart.then(|| outside::empty_folder(&new_id("mcp"))).transpose().context("there is no empty folder for it")?;
        let start_in = empty.as_ref().map_or(cwd.into(), |empty| empty.to_string_lossy().into_owned());
        let server = Arc::new(StdioServer::start(&command, &args, &start_in, env, empty.map(Temporary::made)).await?);
        let mut evicted = Vec::new();
        let entry = {
            let mut pool = self.stdio_pool.lock().expect("mcp pool lock");
            while pool.len() >= MAX_STDIO_POOL {
                let oldest = pool.iter().max_by_key(|(_, s)| s.idle()).map(|(k, _)| k.clone());
                let Some(k) = oldest else { break };
                if let Some(old) = pool.remove(&k) {
                    evicted.push(old);
                }
            }
            pool.entry(key).or_insert(server).clone()
        };
        drop(evicted);
        Ok(entry)
    }

    /// What a local connector is started with, keys included.
    async fn stdio_launch(&self, cfg: &McpServerConfig) -> Result<(String, Vec<String>, Vec<(String, String)>)> {
        let command = expand_env(cfg.command.as_deref().context("this connector has no command")?);
        let args = cfg.args.iter().map(|arg| expand_env(arg)).collect();
        let mut env = nb_core::mcp_secrets(cfg).env;
        if has_own_env(cfg) {
            let name = cfg.name.clone();
            env.extend(own_env(cfg, tokio::task::spawn_blocking(move || read_keychain_raw(&name)).await?)?);
        } else if let Some(variable) = stdio_keychain_env_name(&cfg.name)
            && let Some(token) = self.resolve_bearer_token(&cfg.name, None).await
        {
            env.push((variable.into(), token));
        }
        Ok((command, args, env))
    }

    /// The user's connectors for an agent that runs them itself, as the agent protocol describes them.
    /// One that isn't ready is left out: it must not keep the agent from starting.
    /// Those that run once are taken over by `sharing`.
    pub(crate) async fn for_agent(&self, project_id: &str, takes_http: bool, mut sharing: Option<&mut Sharing>) -> Vec<Value> {
        let left_out = self.left_out_of(project_id);
        let mut servers = Vec::new();
        let mut shared = Vec::new();
        for cfg in self.list().into_iter().filter(|cfg| cfg.enabled && normalize_key(&cfg.name) != "nb-code") {
            if (cfg.transport == "http" && !takes_http) || left_out.contains(&normalize_key(&cfg.name)) {
                continue;
            }
            if cfg.transport != "http"
                && let Some(sharing) = sharing.as_deref_mut()
                && let Ok(Ok((command, args, env))) = tokio::time::timeout(Duration::from_secs(5), self.stdio_launch(&cfg)).await
                && let Some(url) = sharing.offer(Launch { command, args, env: env.into_iter().collect() })
            {
                shared.push((cfg.name, url));
                continue;
            }
            match tokio::time::timeout(std::time::Duration::from_secs(5), self.server_for_agent(&cfg)).await {
                Ok(Ok(server)) => servers.push(server),
                Ok(Err(error)) => tracing::warn!("connector {} was left out for an agent: {error:#}", cfg.name),
                Err(_) => tracing::warn!("connector {} was left out for an agent: its key took too long", cfg.name),
            }
        }
        if let Some(sharing) = sharing {
            servers.extend(shared.iter().map(|(name, url)| sharing.acp_server(name, url)));
        }
        servers
    }

    async fn server_for_agent(&self, cfg: &McpServerConfig) -> Result<Value> {
        let pairs = |pairs: Vec<(String, String)>| -> Vec<Value> {
            pairs.into_iter().map(|(name, value)| json!({ "name": name, "value": value })).collect()
        };
        if cfg.transport == "http" {
            let url = expand_env(cfg.url.as_deref().context("this connector has no address")?);
            let mut headers = nb_core::mcp_secrets(cfg).headers;
            if let Some(token) = self.resolve_bearer_token(&cfg.name, None).await {
                headers.retain(|(name, _)| !name.eq_ignore_ascii_case("authorization"));
                headers.push(("Authorization".into(), format!("Bearer {token}")));
            }
            return Ok(json!({ "type": "http", "name": cfg.name, "url": url, "headers": pairs(headers) }));
        }
        let (command, args, env) = self.stdio_launch(cfg).await?;
        // The protocol wants a full path, because the agent may look for commands elsewhere.
        let command = if command.contains(std::path::is_separator) {
            command
        } else {
            nb_core::find_cli(&command).with_context(|| format!("{command} is not installed"))?.display().to_string()
        };
        Ok(json!({ "name": cfg.name, "command": command, "args": args, "env": pairs(env) }))
    }
}

fn is_web_address(url: &str) -> bool {
    reqwest::Url::parse(url.trim()).is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::http::fake::{answer, server};

    pub(crate) fn connector(details: Value) -> McpServerConfig {
        let mut cfg = json!({
            "name": "Fake", "sources": ["nb-code"], "enabled": true, "transport": "http", "command": null, "args": [], "url": null,
            "env_keys": [], "header_keys": [], "auth_mode": "native_store", "auth_note": "",
        });
        cfg.as_object_mut().unwrap().extend(details.as_object().unwrap().clone());
        serde_json::from_value(cfg).unwrap()
    }

    /// Answers `initialize` and the notification after it, then gives these answers.
    async fn remote(answers: Vec<String>) -> (McpManager, tokio::task::JoinHandle<Vec<(String, Value)>>) {
        let hello = [
            answer(200, "Mcp-Session-Id: s1\r\n", &json!({ "id": 0, "result": { "protocolVersion": "2025-06-18" } }).to_string()),
            answer(202, "", ""),
        ];
        let (url, asked) = server(hello.into_iter().chain(answers).collect()).await;
        (McpManager::with_servers(vec![connector(json!({ "url": url }))], forgotten()), asked)
    }

    /// A file of its own for each test's servers, which all have the same name.
    pub(crate) fn forgotten() -> PathBuf {
        nb_core::nb_home_dir().join(nb_core::new_id("mcp-tools"))
    }

    fn methods(asked: Vec<(String, Value)>) -> Vec<String> {
        asked.iter().map(|(_, body)| body["method"].as_str().unwrap().into()).collect()
    }

    fn tools(names: &[&str], next: Option<&str>) -> Value {
        let schema = json!({ "type": "object", "properties": { "city": { "type": "string" } } });
        let tools: Vec<Value> =
            names.iter().map(|name| json!({ "name": name, "description": format!("Does {name}"), "inputSchema": schema })).collect();
        json!({ "tools": tools, "nextCursor": next })
    }

    fn reply(id: u64, result: Value) -> String {
        answer(200, "", &json!({ "id": id, "result": result }).to_string())
    }

    #[tokio::test]
    async fn a_project_can_leave_a_connector_out() {
        let server = connector(json!({ "name": "Hugging_Face", "transport": "stdio", "command": "/bin/cat" }));
        let manager = McpManager::with_servers(vec![server], forgotten());
        let (here, elsewhere) = (nb_core::new_id("proj"), nb_core::new_id("proj"));
        assert_eq!(manager.use_in_project(&here, "huggingface", false).unwrap().into_iter().collect::<Vec<_>>(), ["hugging-face"]);
        assert!(manager.check_project(&here, "hugging_face").unwrap_err().to_string().contains("switched off in this project"));
        assert!(manager.for_agent(&here, true, None).await.is_empty());
        assert!(manager.check_project(&elsewhere, "hugging_face").is_ok());
        assert_eq!(manager.for_agent(&elsewhere, true, None).await.len(), 1);
        assert!(manager.use_in_project(&here, "Hugging_Face", true).unwrap().is_empty());
        assert_eq!(manager.for_agent(&here, true, None).await.len(), 1);
        assert!(manager.use_in_project(&here, "nobody", false).is_err());
    }

    #[tokio::test]
    async fn an_agent_sees_every_tool_and_its_arguments() {
        let pages = vec![reply(1, tools(&["weather"], Some("p2"))), reply(2, tools(&["tides"], None))];
        let (manager, asked) = remote(pages).await;
        let listed = manager.describe_tools("fake", "/tmp", None).await.unwrap();
        assert!(listed.contains("weather\nDoes weather\nArguments: {") && listed.contains("tides") && listed.contains("city"), "{listed}");
        let asked = asked.await.unwrap();
        assert_eq!(asked[3].1["params"]["cursor"], "p2");
    }

    #[tokio::test]
    async fn the_number_of_tools_is_known_after_a_restart() {
        let file = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("nb-mcp-tools")));
        let (manager, _asked) = remote(vec![reply(1, tools(&["weather", "tides"], None))]).await;
        let manager = McpManager { known_tools_file: file.to_path_buf(), ..manager };
        assert_eq!(manager.probe_server("Fake", "/tmp").await.tool_count, 2);
        let started_again = McpManager::with_servers(manager.list(), file.to_path_buf());
        let card = &started_again.list_connectors()[0];
        assert_eq!((card.id.as_str(), card.cached_tool_count, &card.cached_tools[1]), ("fake", 2, &"tides".to_string()));
        assert_ne!(card.status, "connected", "nobody has asked it since");
        started_again.evict("fake");
        assert_eq!(McpManager::with_servers(manager.list(), file.to_path_buf()).list_connectors()[0].cached_tool_count, 0);
    }

    #[tokio::test]
    async fn a_failed_call_is_not_sent_twice() {
        let (manager, asked) = remote(vec![answer(502, "", "bad gateway")]).await;
        let error = manager.call_tool("Fake", "pay", json!({}), "/tmp").await.unwrap_err();
        assert!(format!("{error:#}").contains("HTTP 502"), "{error:#}");
        assert_eq!(methods(asked.await.unwrap()), ["initialize", "notifications/initialized", "tools/call"]);
    }

    #[tokio::test]
    async fn a_forgotten_session_is_opened_again() {
        let again = json!({ "id": 0, "result": { "protocolVersion": "2025-06-18" } }).to_string();
        let answers = vec![answer(404, "", ""), answer(200, "", &again), answer(202, "", ""), reply(1, json!({ "content": [] }))];
        let (manager, asked) = remote(answers).await;
        assert_eq!(manager.call_tool("Fake", "ping", json!({}), "/tmp").await.unwrap(), json!({ "content": [] }));
        assert_eq!(methods(asked.await.unwrap())[2..], ["tools/call", "initialize", "notifications/initialized", "tools/call"]);
    }

    #[tokio::test]
    async fn a_missing_login_is_told_apart_from_a_broken_server() {
        let (url, _asked) = server(vec![answer(401, "", "")]).await;
        let probe = McpManager::with_servers(vec![connector(json!({ "url": url }))], forgotten()).probe_server("Fake", "/tmp").await;
        assert!(probe.needs_auth && !probe.ok, "{}", probe.message);

        let broken = connector(
            json!({ "transport": "stdio", "command": crate::shell::bash(), "args": ["-c", "echo 'Error: API_KEY is not set' >&2; exit 1"] }),
        );
        let manager = McpManager::with_servers(vec![broken], forgotten());
        let probe = manager.probe_server("Fake", &std::env::temp_dir().to_string_lossy()).await;
        assert!(!probe.needs_auth && probe.message.contains("API_KEY is not set"), "{}", probe.message);
        let card = &manager.list_connectors()[0];
        assert_eq!((card.status.as_str(), card.problem.as_deref()), ("unavailable", Some(probe.message.as_str())));
    }

    #[test]
    fn a_connector_gets_the_keys_saved_for_it() {
        let own = connector(json!({ "transport": "stdio", "env_keys": ["API_KEY"] }));
        assert!(keeps_key(&own));
        assert_eq!(own_env(&own, Some(r#"{"API_KEY":"a=b \"c\""}"#.into())).unwrap()["API_KEY"], "a=b \"c\"");
        let gone = own_env(&own, None).unwrap_err().to_string();
        assert!(gone.contains("API_KEY is gone"), "{gone}");
        // An imported server's keys stay in the app it came from.
        assert!(!keeps_key(&connector(json!({ "transport": "stdio", "sources": ["claude"], "env_keys": ["API_KEY"] }))));

        let request = json!({ "name": "Fake", "transport": "stdio", "command": "npx", "env": { "A=B": "c" } });
        let refused = McpManager::with_servers(vec![], forgotten()).save_custom(serde_json::from_value(request).unwrap()).unwrap_err();
        assert!(refused.to_string().contains("“A=B”"), "{refused}");
    }

    #[test]
    fn a_connector_needs_a_real_web_address() {
        assert!(is_web_address("https://mcp.example.com/mcp"));
        assert!(!is_web_address("javascript:alert(1)") && !is_web_address("mcp.example.com") && !is_web_address("file:///etc/passwd"));
    }

    #[test]
    fn pkce_s256_matches_rfc7636_vector() {
        // RFC 7636 Appendix B test vector
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(pkce_s256_challenge(verifier), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn parses_rfc9728_www_authenticate_resource_metadata() {
        let h = r#"Bearer realm="OAuth", resource_metadata="https://api.us.elevenlabs.io/.well-known/oauth-protected-resource", error="invalid_token""#;
        assert_eq!(extract_resource_metadata_url(h).as_deref(), Some("https://api.us.elevenlabs.io/.well-known/oauth-protected-resource"));
    }
}
