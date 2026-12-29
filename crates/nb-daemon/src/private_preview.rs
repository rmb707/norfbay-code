//! Shows a website that only a server of the owner can reach, beside a chat. The owner lists the sites of a project in
//! `private-previews.json` in the NB Code home, and nothing else can be opened:
//!
//! ```json
//! { "proj_1": [{ "id": "staging", "label": "Staging", "host": "studio", "port": 3000, "path": "/admin" }] }
//! ```
//!
//! `host` is a name from `~/.ssh/config`, and `port` is one on that server's own `localhost`. The way there has three parts,
//! and when one of them ends, all do:
//! - an SSH connection of its own ([`Tunnel`]) that forwards a socket file, in a folder only the owner can open, to that one port,
//! - an address on this computer ([`Door`]) that lets in one browser and nobody else,
//! - that browser ([`Chrome`]), which is new, knows nothing of the owner and reaches nothing but the door.
//!
//! It is not one of the browser sessions of `BrowserController`: agents share those, and what is on `localhost` there counts
//! as something they are building. Agents get neither this page nor its pictures. NB Code's own window gets only pictures.
//!
//! SSH on Windows can't share a connection or forward a socket file, so there are none there.

#[cfg(unix)]
pub use unix::routes;

#[cfg(windows)]
pub fn routes() -> axum::Router<std::sync::Arc<crate::orchestrator::AppState>> {
    let none = serde_json::json!({ "services": [], "problem": "Private previews don't work on Windows yet.", "file": "", "preview": null });
    axum::Router::new().route("/api/projects/{project_id}/threads/{thread_id}/preview", axum::routing::get(|| async { axum::Json(none) }))
}

#[cfg(unix)]
mod unix {
    use crate::access::{ByAgent, SOCKET_PROTOCOL};
    use crate::api::fail;
    use crate::orchestrator::AppState;
    use anyhow::{Context, Result, bail, ensure};
    use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
    use axum::extract::{Path as At, Query, State};
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Response};
    use axum::routing::get;
    use axum::{Json, Router};
    use base64::Engine as _;
    use nb_core::behind::{small_file, visible};
    use serde::{Deserialize, Serialize};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::net::Ipv4Addr;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock, Mutex};
    use std::time::Duration;
    use subtle::ConstantTimeEq;
    use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader, copy};
    use tokio::net::{TcpListener, TcpStream, UnixStream};
    use tokio::process::{Child, ChildStdin, ChildStdout, Command};
    use tokio::sync::{mpsc, oneshot, watch};
    use tokio::task::JoinSet;
    use tokio::time::{Instant, timeout};

    const FILE: &str = "private-previews.json";
    const MOST_SERVICES: usize = 20;
    /// To connect and sign in. A key can wait for a touch.
    const CONNECTS_WITHIN: Duration = Duration::from_secs(30);
    const ANSWERS_WITHIN: Duration = Duration::from_secs(30);
    /// How often an open preview is checked against the owner's list and its chat.
    const LOOKS_AGAIN: Duration = Duration::from_secs(2);
    /// A page that did not change for this long gets a sharp picture.
    const STILL: Duration = Duration::from_millis(200);
    /// How long someone who connected has until they say what they want.
    const SAYS_WITHIN: Duration = Duration::from_secs(10);
    const MOST_CONNECTIONS: usize = 256;
    const LONGEST_HEAD: usize = 64 * 1024;
    const ENTRY: &str = "/.nb-preview/";
    const PASS: &str = "nb_preview";
    const SIZE: (u32, u32) = (1280, 800);

    pub fn routes() -> Router<Arc<AppState>> {
        Router::new()
            .route("/api/projects/{project_id}/threads/{thread_id}/preview", get(look_api).post(open_api).delete(stop_api))
            .route("/api/projects/{project_id}/threads/{thread_id}/preview/live", get(live_api))
    }

    /// A site the owner allows.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Service {
        id: String,
        label: String,
        /// Its name in `~/.ssh/config`.
        host: String,
        port: u16,
        #[serde(default = "top")]
        path: String,
    }

    fn top() -> String {
        "/".into()
    }

    impl Service {
        fn check(&self) -> Result<()> {
            let of = |text: &str, others: &str| text.chars().all(|c| c.is_ascii_alphanumeric() || others.contains(c));
            let Self { id, label, host, port, path } = self;
            ensure!((1..=40).contains(&id.len()) && of(id, "-_"), "`{}` can't be an id. Use a short word such as `staging`.", visible(id));
            let named = !label.trim().is_empty() && label.chars().count() <= 60 && visible(label) == *label;
            ensure!(named, "`{id}` needs a label of up to 60 characters.");
            // SSH takes a name that begins with `-` for an option.
            let is_name = host.len() <= 128 && host.starts_with(|c: char| c.is_ascii_alphanumeric()) && of(host, ".-_");
            ensure!(is_name, "`{id}` needs as its host a name from ~/.ssh/config.");
            ensure!(*port != 0, "`{id}` needs a port.");
            let is_path =
                path.len() <= 500 && path.starts_with('/') && !path.starts_with("//") && path.chars().all(|c| c.is_ascii_graphic());
            ensure!(is_path && !path.contains(['\\', '#']), "`{id}` needs a path such as `/admin`.");
            Ok(())
        }
    }

    /// What the owner's list has for a project.
    fn listed(file: &Path, project_id: &str) -> Result<Vec<Service>> {
        let Some(text) = small_file(file)? else { return Ok(Vec::new()) };
        // Whoever can write to it decides which servers NB Code connects to.
        ensure!(std::fs::metadata(file)?.mode() & 0o022 == 0, "Other accounts can change {FILE}. Run chmod 600 on it.");
        let mut all: BTreeMap<String, Value> = serde_json::from_str(&text).with_context(|| format!("{FILE} has a mistake"))?;
        let Some(own) = all.remove(project_id) else { return Ok(Vec::new()) };
        let own: Vec<Service> = serde_json::from_value(own).with_context(|| format!("{FILE} has a mistake"))?;
        ensure!(own.len() <= MOST_SERVICES, "{FILE} has more than {MOST_SERVICES} sites for this project.");
        let mut seen = HashSet::new();
        for service in &own {
            service.check().with_context(|| format!("{FILE} has a mistake"))?;
            ensure!(seen.insert(&service.id), "{FILE} has two sites called `{}`.", service.id);
        }
        Ok(own)
    }

    type Refusal = (StatusCode, String);

    fn refused(refusal: Refusal) -> Response {
        fail(refusal.0, refusal.1)
    }

    /// The chat a preview belongs to.
    #[derive(Clone, Deserialize)]
    struct Place {
        project_id: String,
        thread_id: String,
    }

    impl Place {
        fn check(&self, state: &AppState) -> Result<(), Refusal> {
            let thread = state.store.get_thread(&self.thread_id).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
            let there = thread.is_some_and(|thread| thread.project_id == self.project_id && thread.status != "archived");
            there.then_some(()).ok_or((StatusCode::NOT_FOUND, "This project has no such chat.".into()))
        }

        fn approved(&self, state: &AppState, service: &str) -> Result<Service, Refusal> {
            self.check(state)?;
            let listed = listed(&file(), &self.project_id).map_err(|e| (StatusCode::FORBIDDEN, format!("{e:#}")))?;
            let found = listed.into_iter().find(|it| it.id == service);
            found.ok_or_else(|| (StatusCode::FORBIDDEN, format!("{FILE} doesn't allow this site for this project.")))
        }
    }

    fn file() -> PathBuf {
        nb_core::nb_home_dir().join(FILE)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Serialize)]
    #[serde(rename_all = "lowercase")]
    enum Status {
        Starting,
        Open,
        /// By itself. One that someone stops is forgotten.
        Ended,
    }

    #[derive(Debug, Clone, Serialize)]
    struct Preview {
        id: String,
        service: Service,
        status: Status,
        /// Why it ended.
        reason: Option<String>,
    }

    struct Kept {
        preview: Preview,
        /// While it is open.
        page: Option<Arc<Page>>,
        stop: watch::Sender<bool>,
    }

    /// The latest preview of each chat.
    static PREVIEWS: LazyLock<Mutex<HashMap<String, Kept>>> = LazyLock::new(Mutex::default);

    fn previews() -> std::sync::MutexGuard<'static, HashMap<String, Kept>> {
        PREVIEWS.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn look_api(State(state): State<Arc<AppState>>, ByAgent(by_agent): ByAgent, At(place): At<Place>) -> Response {
        if by_agent {
            return fail(StatusCode::FORBIDDEN, ONLY_PEOPLE);
        }
        if let Err(refusal) = place.check(&state) {
            return refused(refusal);
        }
        let (services, problem) = match listed(&file(), &place.project_id) {
            Ok(services) => (services, None),
            Err(e) => (Vec::new(), Some(format!("{e:#}"))),
        };
        let preview = previews().get(&place.thread_id).map(|kept| kept.preview.clone());
        Json(json!({ "services": services, "problem": problem, "file": file(), "preview": preview })).into_response()
    }

    const ONLY_PEOPLE: &str = "Only a person can use a private preview, in their own window.";
    const NOT_OPEN: &str = "This preview is not open any more.";

    #[derive(Deserialize)]
    struct OpenReq {
        service: String,
    }

    async fn open_api(
        State(state): State<Arc<AppState>>,
        ByAgent(by_agent): ByAgent,
        At(place): At<Place>,
        Json(req): Json<OpenReq>,
    ) -> Response {
        if by_agent {
            return fail(StatusCode::FORBIDDEN, ONLY_PEOPLE);
        }
        match open(&state, place, &req.service, "ssh".into()).await {
            Ok(preview) => Json(json!({ "preview": preview })).into_response(),
            Err(refusal) => refused(refusal),
        }
    }

    /// It goes on when whoever asked for it goes away.
    async fn open(state: &Arc<AppState>, place: Place, service: &str, ssh: PathBuf) -> Result<Preview, Refusal> {
        let service = place.approved(state, service)?;
        let (stop, stopped) = watch::channel(false);
        let preview = Preview { id: nb_core::new_id("prv"), service, status: Status::Starting, reason: None };
        {
            let mut previews = previews();
            if previews.get(&place.thread_id).is_some_and(|kept| kept.preview.status != Status::Ended) {
                return Err((StatusCode::CONFLICT, "This chat has a preview open already. Stop it first.".into()));
            }
            previews.insert(place.thread_id.clone(), Kept { preview: preview.clone(), page: None, stop });
        }
        let (opened, answer) = oneshot::channel();
        tokio::spawn(run(state.clone(), place, preview, ssh, stopped, opened));
        match answer.await {
            Ok(Ok(preview)) => Ok(preview),
            Ok(Err(why)) => Err((StatusCode::BAD_GATEWAY, why)),
            Err(_) => Err((StatusCode::CONFLICT, "The preview was stopped before it opened.".into())),
        }
    }

    #[derive(Deserialize)]
    struct Which {
        id: String,
    }

    /// Names the preview, so that a window that wasn't looked at for a while can't stop a newer one.
    async fn stop_api(
        State(state): State<Arc<AppState>>,
        ByAgent(by_agent): ByAgent,
        At(place): At<Place>,
        Query(which): Query<Which>,
    ) -> Response {
        if by_agent {
            return fail(StatusCode::FORBIDDEN, ONLY_PEOPLE);
        }
        match stop(&state, &place, &which.id).await {
            Ok(()) => Json(json!({ "ok": true })).into_response(),
            Err(refusal) => refused(refusal),
        }
    }

    async fn stop(state: &AppState, place: &Place, id: &str) -> Result<(), Refusal> {
        place.check(state)?;
        let stop = match previews().get(&place.thread_id) {
            Some(kept) if kept.preview.id == id => kept.stop.clone(),
            _ => return Err((StatusCode::CONFLICT, NOT_OPEN.into())),
        };
        let _ = stop.send(true);
        // Until its browser is gone, with everything it kept.
        stop.closed().await;
        forget(place, id);
        Ok(())
    }

    fn forget(place: &Place, id: &str) {
        let mut previews = previews();
        if previews.get(&place.thread_id).is_some_and(|kept| kept.preview.id == id) {
            previews.remove(&place.thread_id);
        }
    }

    /// From the first connection until everything is gone again. `stopped` is held for as long as that takes.
    async fn run(
        state: Arc<AppState>,
        place: Place,
        preview: Preview,
        ssh: PathBuf,
        mut stopped: watch::Receiver<bool>,
        opened: oneshot::Sender<Result<Preview, String>>,
    ) {
        let (mut chrome, mut opened) = (None, Some(opened));
        // Whichever way it ends, this drops the connection first, and with it everything the page could still reach.
        let ended = tokio::select! {
            ended = keep_open(&state, &place, &preview, &ssh, &mut chrome, &mut opened) => ended,
            _ = stopped.wait_for(|stopped| *stopped) => Ok(None),
        };
        if let Some(chrome) = chrome {
            chrome.end().await;
        }
        match ended {
            Ok(Some(reason)) => note(&place, |kept| {
                kept.page = None;
                (kept.preview.status, kept.preview.reason) = (Status::Ended, Some(reason));
            }),
            Ok(None) => forget(&place, &preview.id),
            // Only now can someone try again.
            Err(e) => {
                forget(&place, &preview.id);
                if let Some(opened) = opened {
                    let _ = opened.send(Err(format!("{e:#}")));
                }
            }
        }
    }

    /// While one runs, no other can take its place in the list.
    fn note(place: &Place, change: impl FnOnce(&mut Kept)) {
        if let Some(kept) = previews().get_mut(&place.thread_id) {
            change(kept);
        }
    }

    /// Returns why it ended, or `None` when there is nobody to tell. Fails when it did not open.
    async fn keep_open(
        state: &AppState,
        place: &Place,
        preview: &Preview,
        ssh: &Path,
        chrome: &mut Option<Chrome>,
        opened: &mut Option<oneshot::Sender<Result<Preview, String>>>,
    ) -> Result<Option<String>> {
        let service = &preview.service;
        let mut tunnel = Tunnel::open(ssh, service).await?;
        let (door, _serving) = Door::open(service, tunnel.socket()).await?;
        door.knock(service).await?;
        // Not NB Browser: it doesn't say when a page opens another, so a link to a new tab would do nothing here.
        let chrome = chrome.insert(Chrome::start(state.browser.chrome_path().context(NO_CHROME)?, &door)?);
        let page = chrome.page.clone();
        page.open(&door).await.with_context(|| format!("{} did not load", service.label))?;
        let open = Preview { status: Status::Open, ..preview.clone() };
        note(place, |kept| (kept.preview, kept.page) = (open.clone(), Some(page.clone())));
        if let Some(opened) = opened.take() {
            let _ = opened.send(Ok(open));
        }

        let mut look = tokio::time::interval(LOOKS_AGAIN);
        look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                said = tunnel.ended() => {
                    return Ok(Some(format!("The connection to {} was lost. {said}", service.host).trim().into()));
                }
                () = page.gone() => return Ok(Some("Its browser stopped.".into())),
                _ = look.tick() => {}
            }
            match place.approved(state, &service.id) {
                Ok(now) if now == *service => {}
                Ok(_) => return Ok(Some(format!("{FILE} says something else about this site now."))),
                Err((StatusCode::NOT_FOUND, _)) => return Ok(None),
                Err((_, why)) => return Ok(Some(why)),
            }
        }
    }

    /// Ends SSH as soon as nothing holds the other end of its input any more, so also when NB Code crashes. Only SSH speaks: when
    /// nobody listens any more, a word from the shell itself would end it before it has cleaned up.
    const WATCH: &str = r#"
ssh=$1 folder=$2
shift 2
exec 3<&0 4>&2 2>/dev/null
"$ssh" "$@" </dev/null 2>&4 3<&- 4>&- &
connection=$!
exec 4>&-
{ read -r _ <&3; kill "$connection"; } &
watch=$!
wait "$connection"
kill "$watch"
rm -rf -- "$folder"
"#;

    /// An SSH connection with nothing but one forward. It ends when this is dropped.
    struct Tunnel {
        folder: PathBuf,
        process: Child,
        _holds: ChildStdin,
    }

    impl Tunnel {
        async fn open(ssh: &Path, service: &Service) -> Result<Self> {
            // The usual folder for temporary files has a path too long for a socket on a Mac.
            let folder = PathBuf::from(format!("/tmp/nb-preview-{}", nb_core::new_id("").trim_start_matches('_')));
            std::fs::DirBuilder::new().mode(0o700).create(&folder)?;
            let control = folder.join("control");
            // No forward of `~/.ssh/config` comes along, and nothing there is shared with other connections.
            let options = [
                "ClearAllForwardings=yes",
                "ControlPersist=no",
                "ForwardAgent=no",
                "ForwardX11=no",
                "Tunnel=no",
                "PermitLocalCommand=no",
                "RemoteCommand=none",
                "BatchMode=yes",
                "StrictHostKeyChecking=yes",
                "ConnectTimeout=10",
                "ServerAliveInterval=5",
                "ServerAliveCountMax=3",
                "LogLevel=ERROR",
            ];
            let mut command = Command::new("/bin/sh");
            command.args(["-c", WATCH, "sh"]).arg(ssh).arg(&folder);
            command.args(["-M", "-N", "-T", "-S"]).arg(&control).args(options.iter().flat_map(|option| ["-o", option]));
            command.args(["--", &service.host]);
            command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
            let mut process = command.spawn().inspect_err(|_| {
                let _ = std::fs::remove_dir(&folder);
            })?;
            let holds = process.stdin.take().context("the connection has no input")?;
            let mut tunnel = Self { folder, process, _holds: holds };

            // The file is there once the server let us in.
            let connected = async {
                while !control.exists() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::select! {
                said = tunnel.ended() => bail!("Could not connect to {}. {said}", service.host),
                connected = timeout(CONNECTS_WITHIN, connected) => connected.map_err(|_| anyhow::anyhow!("{} took too long to answer.", service.host))?,
            }
            // A forward on the first command would be cleared with the others.
            let forward = format!("{}:localhost:{}", tunnel.socket().display(), service.port);
            let mut command = Command::new(ssh);
            command.args(["-F", "none", "-S"]).arg(&control).args(["-O", "forward", "-L", &forward, "--", &service.host]);
            let done = timeout(ANSWERS_WITHIN, command.stdin(Stdio::null()).kill_on_drop(true).output()).await;
            let done = done.context("SSH did not make the way to the site in time")??;
            if !done.status.success() {
                bail!("SSH could not make a way to the site. {}", last_line(&done.stderr));
            }
            Ok(tunnel)
        }

        fn socket(&self) -> PathBuf {
            self.folder.join("site")
        }

        /// Waits until the connection is gone. Returns what SSH said last.
        async fn ended(&mut self) -> String {
            let _ = self.process.wait().await;
            let mut said = Vec::new();
            if let Some(errors) = self.process.stderr.as_mut() {
                let _ = timeout(Duration::from_secs(1), errors.take(64 * 1024).read_to_end(&mut said)).await;
            }
            last_line(&said)
        }
    }

    fn last_line(said: &[u8]) -> String {
        let said = String::from_utf8_lossy(said);
        visible(said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default()).chars().take(300).collect()
    }

    /// The address of a preview on this computer, and the proxy of its browser. The browser asks here for whatever a page wants,
    /// and gets the site and nothing else, wherever a link, a redirect or a script leads. Every account and every website open
    /// here can knock too, so the browser has to bring a key, which works once, and after that the cookie it got for it.
    struct Door {
        host: String,
        key: String,
        is_key_used: Mutex<bool>,
        pass: String,
        path: String,
        label: String,
        socket: PathBuf,
    }

    /// What to do with a request.
    enum Verdict {
        Answer(String),
        Forward(Vec<u8>),
        /// It wants a connection to the site, as Chrome does for a web socket, and says there what it asks for.
        Connect,
    }

    impl Door {
        /// It closes, with every connection through it, when the set is dropped.
        async fn open(service: &Service, socket: PathBuf) -> Result<(Arc<Self>, JoinSet<()>)> {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
            let name = nb_core::new_id("").trim_start_matches('_').to_string();
            let door = Arc::new(Self {
                host: format!("preview-{name}.localhost:{}", listener.local_addr()?.port()),
                key: nb_core::new_id("key"),
                is_key_used: Mutex::new(false),
                pass: nb_core::new_id("pass"),
                path: service.path.clone(),
                label: service.label.clone(),
                socket,
            });
            let mut serving = JoinSet::new();
            serving.spawn(door.clone().serve(listener));
            Ok((door, serving))
        }

        /// Whether the site answers, before a browser opens for it.
        async fn knock(&self, service: &Service) -> Result<()> {
            let asked = async {
                let mut site = UnixStream::connect(&self.socket).await?;
                let head = format!("HEAD {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", self.path, self.host);
                site.write_all(head.as_bytes()).await?;
                Head::read(&mut site).await
            };
            let answered = timeout(ANSWERS_WITHIN, asked).await.is_ok_and(|answer| matches!(answer, Ok(Some(_))));
            ensure!(answered, "Nothing answers on port {} of {}. Is the site running there?", service.port, service.host);
            Ok(())
        }

        async fn serve(self: Arc<Self>, listener: TcpListener) {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept(), if connections.len() < MOST_CONNECTIONS => match accepted {
                        Ok((browser, _)) => {
                            let door = self.clone();
                            connections.spawn(async move { door.pass_on(browser).await });
                        }
                        // Out of files, most likely.
                        Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    },
                    Some(_) = connections.join_next() => {}
                }
            }
        }

        /// Takes one request of a connection, so that none gets past the check behind another. Fails when either end leaves.
        async fn pass_on(&self, mut browser: TcpStream) -> Result<()> {
            let Some((head, mut body)) = timeout(SAYS_WITHIN, Head::read(&mut browser)).await?? else { return Ok(()) };
            let mut verdict = self.verdict(head, false);
            if matches!(verdict, Verdict::Connect) {
                ensure!(body.is_empty(), "it did not wait");
                browser.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?;
                let Some((head, more)) = timeout(SAYS_WITHIN, Head::read(&mut browser)).await?? else { return Ok(()) };
                (verdict, body) = (self.verdict(head, true), more);
            }
            let request = match verdict {
                Verdict::Connect => bail!("it is connected already"),
                Verdict::Forward(request) => request,
                Verdict::Answer(answer) => {
                    browser.write_all(answer.as_bytes()).await?;
                    return Ok(browser.shutdown().await?);
                }
            };
            let gone = || answer("502 Bad Gateway", "", &format!("{} doesn't answer. Is it still running?", self.label));
            let Ok(mut site) = UnixStream::connect(&self.socket).await else {
                return Ok(browser.write_all(gone().as_bytes()).await?);
            };
            let (mut from_site, mut to_site) = site.split();
            let (mut from_browser, mut to_browser) = browser.split();
            let up = async {
                to_site.write_all(&request).await?;
                to_site.write_all(&body).await?;
                copy(&mut from_browser, &mut to_site).await
            };
            let down = async {
                loop {
                    let Ok(Some((mut head, rest))) = Head::read(&mut from_site).await else {
                        to_browser.write_all(gone().as_bytes()).await?;
                        break;
                    };
                    let status = head.first.split(|byte| *byte == b' ').nth(1).unwrap_or_default().to_vec();
                    // Whatever the site prefers, the browser sends nothing more over this connection.
                    if status != b"101" {
                        head.close_after();
                    }
                    to_browser.write_all(&head.written()).await?;
                    // "Continue" and the like come before the answer.
                    if status.starts_with(b"1") && status != b"101" && rest.is_empty() {
                        continue;
                    }
                    to_browser.write_all(&rest).await?;
                    copy(&mut from_site, &mut to_browser).await?;
                    break;
                }
                to_browser.shutdown().await
            };
            tokio::select! {
                done = up => done.map(|_| ())?,
                done = down => done?,
            }
            Ok(())
        }

        /// `connected` is a request inside of a connection to the site.
        fn verdict(&self, mut head: Head, connected: bool) -> Verdict {
            let refuse = |why| Verdict::Answer(answer("403 Forbidden", "", why));
            let words: Vec<Vec<u8>> = head.first.split(|byte| *byte == b' ').map(<[u8]>::to_vec).collect();
            let [method, target, version] = &words[..] else { return refuse(NOT_FOR_YOU) };
            // Whoever comes without the proxy is not our browser.
            let own = format!("http://{}", self.host);
            let target = match connected {
                true => Some(target.as_slice()),
                false if method == b"CONNECT" && target == self.host.as_bytes() => return Verdict::Connect,
                false if target.starts_with(b"/") => return refuse(NOT_FOR_YOU),
                false => target.strip_prefix(own.as_bytes()),
            };
            let Some(target) = target.filter(|target| target.starts_with(b"/")) else { return refuse(OWN_SITE_ONLY) };
            if head.values("host").collect::<Vec<_>>() != [self.host.as_bytes()] {
                return refuse(NOT_FOR_YOU);
            }
            if let Some(key) = target.strip_prefix(ENTRY.as_bytes()) {
                let mut is_used = self.is_key_used.lock().unwrap_or_else(|e| e.into_inner());
                if method != b"GET" || *is_used || !same(key, &self.key) {
                    return refuse("This link was used already. Open the preview again in NB Code.");
                }
                *is_used = true;
                let more = format!("Location: {}\r\nSet-Cookie: {PASS}={}; Path=/; HttpOnly; SameSite=Strict\r\n", self.path, self.pass);
                return Verdict::Answer(answer("303 See Other", &more, ""));
            }
            if !head.take_pass(&self.pass) {
                return refuse(NOT_FOR_YOU);
            }
            head.first = [method.as_slice(), target, version].join(&b" "[..]);
            head.remove(&["proxy-connection", "proxy-authorization"]);
            let is_socket = head.values("upgrade").any(|value| value.eq_ignore_ascii_case(b"websocket"));
            if !is_socket {
                head.close_after();
            }
            Verdict::Forward(head.written())
        }
    }

    const NOT_FOR_YOU: &str = "This address is not for you.";
    const OWN_SITE_ONLY: &str = "A private preview opens only its own site.";

    fn same(given: &[u8], secret: &str) -> bool {
        given.ct_eq(secret.as_bytes()).into()
    }

    fn answer(status: &str, more: &str, text: &str) -> String {
        let length = text.len();
        format!(
            "HTTP/1.1 {status}\r\n{more}Content-Type: text/plain; charset=utf-8\r\nContent-Length: {length}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{text}"
        )
    }

    /// The first line and the fields of a request or an answer.
    struct Head {
        first: Vec<u8>,
        fields: Vec<(Vec<u8>, Vec<u8>)>,
    }

    impl Head {
        /// Also returns what came after it. `None` when nothing came at all.
        async fn read(from: &mut (impl AsyncRead + Unpin)) -> Result<Option<(Self, Vec<u8>)>> {
            let mut read = Vec::new();
            loop {
                let seen = read.len().saturating_sub(3);
                if from.read_buf(&mut read).await? == 0 {
                    ensure!(read.is_empty(), "it broke off");
                    return Ok(None);
                }
                if let Some(end) = read[seen..].windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                    let rest = read.split_off(seen + end + 4);
                    read.truncate(seen + end);
                    return Ok(Some((Self::parse(&read)?, rest)));
                }
                ensure!(read.len() < LONGEST_HEAD, "it is too long");
            }
        }

        /// Takes no lines that others could read in another way, such as ones that go on or that end differently.
        fn parse(head: &[u8]) -> Result<Self> {
            let text: Vec<&[u8]> = head.split(|byte| *byte == b'\n').collect();
            let last = text.len() - 1;
            let mut lines = text.into_iter().enumerate().map(|(at, line)| {
                let line = if at == last { Some(line) } else { line.strip_suffix(b"\r") };
                line.filter(|line| !line.contains(&b'\r') && !line.contains(&0)).context("a line ends in another way")
            });
            let first = lines.next().context("it is empty")??.to_vec();
            let mut fields = Vec::new();
            for line in lines {
                let line = line?;
                let colon = line.iter().position(|byte| *byte == b':').context("a field has no name")?;
                let (name, value) = (&line[..colon], &line[colon + 1..]);
                ensure!(!name.is_empty() && name.iter().all(|byte| byte.is_ascii_graphic()), "a field has no name");
                fields.push((name.to_vec(), value.trim_ascii().to_vec()));
            }
            Ok(Self { first, fields })
        }

        fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a [u8]> {
            self.fields.iter().filter(|(it, _)| it.eq_ignore_ascii_case(name.as_bytes())).map(|(_, value)| value.as_slice())
        }

        /// Says whether the pass is there and removes it. The site has no use for it.
        fn take_pass(&mut self, pass: &str) -> bool {
            let mut is_there = false;
            for (_, value) in self.fields.iter_mut().filter(|(name, _)| name.eq_ignore_ascii_case(b"cookie")) {
                let is_pass = |cookie: &&[u8]| cookie.strip_prefix(PASS.as_bytes()).is_some_and(|rest| rest.starts_with(b"="));
                let cookies = value.split(|byte| *byte == b';').map(<[u8]>::trim_ascii);
                let (passes, others): (Vec<_>, Vec<_>) = cookies.partition(is_pass);
                is_there |= passes.iter().any(|it| same(&it[PASS.len() + 1..], pass));
                *value = others.join(&b"; "[..]);
            }
            self.fields.retain(|(name, value)| !name.eq_ignore_ascii_case(b"cookie") || !value.is_empty());
            is_there
        }

        fn remove(&mut self, names: &[&str]) {
            self.fields.retain(|(name, _)| names.iter().all(|it| !name.eq_ignore_ascii_case(it.as_bytes())));
        }

        fn close_after(&mut self) {
            self.remove(&["connection", "keep-alive", "upgrade"]);
            self.fields.push((b"Connection".to_vec(), b"close".to_vec()));
        }

        fn written(&self) -> Vec<u8> {
            let fields = self.fields.iter().map(|(name, value)| [name, &b": "[..], value, b"\r\n"].concat());
            [self.first.clone(), b"\r\n".to_vec()].into_iter().chain(fields).chain([b"\r\n".to_vec()]).flatten().collect()
        }
    }

    const NO_CHROME: &str = "Private previews need Chrome or Chromium on this computer.";
    /// Chrome listens at 3, speaks at 4 and ends when they close, so also when NB Code crashes. What it kept goes with it. Its
    /// helpers can still write something for a moment.
    const PIPES: &str = r#"
folder=$1
shift
# Keep Chrome's own socket and temporary profile locks within the lifetime of this
# preview, even if Chrome exits without removing them after the daemon disappears.
# On a Mac it asks for a setting of its own and ignores TMPDIR.
temporary=$(mktemp -d /tmp/nb-preview.XXXXXXXX) || { rmdir -- "$folder"; exit 1; }
exec 3<&0 4>&1 </dev/null >/dev/null 2>&1
TMPDIR="$temporary" MAC_CHROMIUM_TMPDIR="$temporary" "$@" &
chrome=$!
exec 3<&- 4>&-
trap 'kill -KILL "$chrome"' TERM
wait "$chrome"
wait "$chrome"
for _ in 1 2 3 4 5 6 7 8 9 10; do
  rm -rf -- "$folder" "$temporary"
  if [ ! -e "$folder" ] && [ ! -e "$temporary" ]; then break; fi
  sleep 0.2
done
"#;

    /// A browser of its own for one preview. Nothing but this process can control it: it has no port for that.
    struct Chrome {
        folder: PathBuf,
        process: Child,
        page: Arc<Page>,
        talking: JoinSet<()>,
    }

    impl Chrome {
        fn start(program: &Path, door: &Door) -> Result<Self> {
            // What is still here after the computer crashed, NB Code deletes when it starts.
            let folder = nb_core::nb_home_dir().join("browser-sessions").join(nb_core::new_id("preview"));
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
            let port = door.host.rsplit(':').next().unwrap_or_default();
            let mut command = Command::new("/bin/sh");
            command.args(["-c", PIPES, "sh"]).arg(&folder).arg(program).args([
                "--headless=new",
                "--remote-debugging-pipe",
                &format!("--user-data-dir={}", folder.display()),
                &format!("--window-size={},{}", SIZE.0, SIZE.1),
                // Everything goes through the door, also what is on this computer, and nothing goes around it.
                &format!("--proxy-server=http://127.0.0.1:{port}"),
                "--proxy-bypass-list=<-loopback>",
                "--host-resolver-rules=MAP * ~NOTFOUND,EXCLUDE 127.0.0.1",
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
                "--webrtc-ip-handling-policy=disable_non_proxied_udp",
                // It has no business with the owner's keychain, account or devices.
                "--use-mock-keychain",
                "--password-store=basic",
                "--disable-sync",
                "--disable-extensions",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-default-apps",
                "--deny-permission-prompts",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "--mute-audio",
                "about:blank",
            ]);
            command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            let mut process = command.spawn().inspect_err(|_| {
                let _ = std::fs::remove_dir(&folder);
            })?;
            let (mut to, from) = process.stdin.take().zip(process.stdout.take()).context("Chrome has no input")?;
            let (say, mut said) = mpsc::unbounded_channel::<String>();
            let page = Arc::new(Page {
                origin: format!("http://{}", door.host),
                say,
                asked: AtomicU64::new(0),
                waiting: Mutex::default(),
                target: Mutex::default(),
                picture: watch::Sender::new(None),
                now: watch::Sender::new(Now::default()),
                is_gone: watch::Sender::new(false),
            });
            let mut talking = JoinSet::new();
            talking.spawn(async move {
                while let Some(said) = said.recv().await {
                    if to.write_all(said.as_bytes()).await.is_err() || to.write_all(&[0]).await.is_err() {
                        break;
                    }
                }
            });
            talking.spawn(page.clone().listen(from));
            Ok(Self { folder, process, page, talking })
        }

        async fn end(mut self) {
            self.page.is_gone.send_replace(true);
            self.talking.shutdown().await;
            // Without us it ends by itself, and then leaves nothing in the folder for temporary files either.
            let _ = timeout(Duration::from_secs(3), self.process.wait()).await;
            if let Some(pid) = self.process.id() {
                // SAFETY: it is our child, and its number stays its own until we have waited for it.
                unsafe { libc::kill(pid as i32, libc::SIGTERM) };
            }
            let ended = timeout(Duration::from_secs(20), self.process.wait()).await;
            if ended.is_err() || self.folder.exists() {
                tracing::warn!("what the browser of a private preview kept could not be deleted: {}", self.folder.display());
            }
        }
    }

    /// What the page is doing, for whoever watches it.
    #[derive(Debug, Clone, Default, PartialEq, Serialize)]
    struct Now {
        /// The page's size in its own pixels, and how many of the person's screen one of them fills.
        width: u32,
        height: u32,
        scale: f64,
        /// Without the name of the door.
        address: String,
        loading: bool,
        crashed: bool,
        question: Option<Question>,
    }

    /// A question that the page waits for.
    #[derive(Debug, Clone, PartialEq, Serialize)]
    struct Question {
        kind: String,
        message: String,
        text: String,
    }

    /// Chrome's name for the page, and for our connection to it.
    #[derive(Clone, Default)]
    struct Target {
        id: String,
        session: String,
    }

    /// The page of a preview, over the DevTools protocol.
    struct Page {
        origin: String,
        say: mpsc::UnboundedSender<String>,
        asked: AtomicU64,
        waiting: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
        target: Mutex<Target>,
        /// The newest picture, a JPEG.
        picture: watch::Sender<Option<Arc<Vec<u8>>>>,
        now: watch::Sender<Now>,
        is_gone: watch::Sender<bool>,
    }

    impl Page {
        fn target(&self) -> Target {
            self.target.lock().unwrap_or_else(|e| e.into_inner()).clone()
        }

        fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<Value>>> {
            self.waiting.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Says something without waiting for the answer. A page with an open question gives none.
        fn tell(&self, method: &str, params: Value) -> u64 {
            let id = self.asked.fetch_add(1, Ordering::Relaxed) + 1;
            let mut call = json!({ "id": id, "method": method, "params": params });
            let is_for_chrome = method.starts_with("Target.") || method.starts_with("Browser.");
            if !is_for_chrome {
                call["sessionId"] = json!(self.target().session);
            }
            let _ = self.say.send(call.to_string());
            id
        }

        async fn ask(&self, method: &str, params: Value) -> Result<Value> {
            let answer = {
                // Until this is in the list, no answer is looked up.
                let mut waiting = self.waiting();
                let (tell, answer) = oneshot::channel();
                waiting.insert(self.tell(method, params), tell);
                answer
            };
            let answer = timeout(ANSWERS_WITHIN, answer).await.context("Chrome takes too long")?.context("Chrome stopped")?;
            match answer["error"]["message"].as_str() {
                Some(error) => bail!("Chrome could not do this: {error}"),
                None => Ok(answer["result"].clone()),
            }
        }

        /// Opens the site in a new Chrome.
        async fn open(&self, door: &Door) -> Result<()> {
            let started = async {
                loop {
                    let open = self.ask("Target.getTargets", json!({})).await?;
                    let page = open["targetInfos"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|it| it["type"] == "page")
                        .map(|it| it["targetId"].clone());
                    if let Some(Value::String(id)) = page {
                        return anyhow::Ok(id);
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            let id = timeout(CONNECTS_WITHIN, started).await.context("Chrome did not start in time")??;
            let attached = self.ask("Target.attachToTarget", json!({ "targetId": id, "flatten": true })).await?;
            let session = attached["sessionId"].as_str().context("Chrome gave no page")?.to_string();
            *self.target.lock().unwrap_or_else(|e| e.into_inner()) = Target { id, session };
            self.ask("Browser.setDownloadBehavior", json!({ "behavior": "deny" })).await?;
            self.ask("Target.setDiscoverTargets", json!({ "discover": true })).await?;
            self.ask("Page.enable", json!({})).await?;
            self.ask("Inspector.enable", json!({})).await?;
            // Chrome draws nothing for a page that is not in front, and this one never is.
            self.ask("Emulation.setFocusEmulationEnabled", json!({ "enabled": true })).await?;
            self.resize(SIZE.0, SIZE.1, 1.0);
            let entry = format!("{}{ENTRY}{}", self.origin, door.key);
            let answer = self.ask("Page.navigate", json!({ "url": entry })).await?;
            if let Some(error) = answer["errorText"].as_str().filter(|error| !error.is_empty()) {
                bail!("Chrome says {error}");
            }
            // Another proxy, such as one that a company sets for all of its computers, would lead around the door.
            ensure!(*door.is_key_used.lock().unwrap_or_else(|e| e.into_inner()), "Chrome did not use its own way to the site");
            Ok(())
        }

        /// `scale` is how many pixels of the person's screen one of the page's own fills.
        fn resize(&self, width: u32, height: u32, scale: f64) {
            let (width, height) = (width.clamp(320, 3840), height.clamp(240, 2160));
            let scale = scale.clamp(1.0, 2.0);
            let size = json!({ "width": width, "height": height, "deviceScaleFactor": scale, "mobile": false });
            self.tell("Emulation.setDeviceMetricsOverride", size);
            self.now.send_modify(|now| (now.width, now.height, now.scale) = (width, height, scale));
        }

        /// Resolves when Chrome has ended.
        async fn gone(&self) {
            let _ = self.is_gone.subscribe().wait_for(|gone| *gone).await;
        }

        async fn listen(self: Arc<Self>, from: ChildStdout) {
            let mut from = BufReader::new(from);
            let mut said = Vec::new();
            while from.read_until(0, &mut said).await.is_ok_and(|read| read > 0) {
                said.pop_if(|last| *last == 0);
                if let Ok(message) = nb_providers::read_said(&String::from_utf8_lossy(&said)) {
                    self.hear(message);
                }
                said.clear();
            }
            self.waiting().clear();
            self.is_gone.send_replace(true);
        }

        fn hear(&self, mut message: Value) {
            if let Some(id) = message["id"].as_u64() {
                if let Some(waiting) = self.waiting().remove(&id) {
                    let _ = waiting.send(message);
                }
                return;
            }
            let params = message["params"].take();
            let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
            let change = |change: &dyn Fn(&mut Now)| {
                self.now.send_if_modified(|now| {
                    let before = now.clone();
                    change(now);
                    *now != before
                });
            };
            let target = self.target();
            let is_main = params["frameId"] == target.id.as_str();
            match message["method"].as_str().unwrap_or_default() {
                "Page.screencastFrame" => {
                    if self.picture.receiver_count() == 0 {
                        self.tell("Page.stopScreencast", json!({}));
                        return;
                    }
                    self.tell("Page.screencastFrameAck", json!({ "sessionId": params["sessionId"] }));
                    if let Some(picture) = jpeg(&params["data"]) {
                        self.picture.send_replace(Some(Arc::new(picture)));
                    }
                }
                "Page.frameNavigated" if params["frame"]["id"] == target.id.as_str() => {
                    let address = self.shown(&params["frame"]["url"]);
                    change(&|now| (now.address, now.crashed) = (address.clone(), false));
                }
                "Page.navigatedWithinDocument" if is_main => change(&|now| now.address = self.shown(&params["url"])),
                "Page.frameStartedLoading" if is_main => change(&|now| now.loading = true),
                "Page.frameStoppedLoading" if is_main => change(&|now| now.loading = false),
                "Page.javascriptDialogOpening" => {
                    let (kind, message, default) = (text(&params["type"]), text(&params["message"]), text(&params["defaultPrompt"]));
                    change(&|now| now.question = Some(Question { kind: kind.clone(), message: message.clone(), text: default.clone() }));
                }
                "Page.javascriptDialogClosed" => change(&|now| now.question = None),
                "Inspector.targetCrashed" => change(&|now| (now.crashed, now.loading) = (true, false)),
                // There are no tabs here: what would open in one opens in this page.
                "Page.windowOpen" if self.is_own(params["url"].as_str().unwrap_or_default()) => {
                    self.tell("Page.navigate", json!({ "url": params["url"] }));
                }
                "Target.targetCreated"
                    if params["targetInfo"]["type"] == "page" && params["targetInfo"]["targetId"] != target.id.as_str() =>
                {
                    self.tell("Target.closeTarget", json!({ "targetId": params["targetInfo"]["targetId"] }));
                }
                _ => {}
            }
        }

        fn is_own(&self, url: &str) -> bool {
            url.strip_prefix(&self.origin).is_some_and(|rest| rest.starts_with('/'))
        }

        fn shown(&self, url: &Value) -> String {
            let url = url.as_str().unwrap_or_default();
            if self.is_own(url) { url[self.origin.len()..].into() } else { url.into() }
        }

        /// Has Chrome send a picture now and whenever the page changes. For a moment after the site has loaded, it refuses.
        async fn start_pictures(self: Arc<Self>) -> Option<Message> {
            let mut pictures = self.picture.subscribe();
            for _ in 0..100 {
                // While a page still loads, Chrome can accept this and then send nothing until it is asked again.
                if self.ask("Page.startScreencast", json!({ "format": "jpeg", "quality": 70 })).await.is_ok()
                    && timeout(Duration::from_secs(1), pictures.changed()).await.is_ok()
                {
                    break;
                }
                // A busy computer can go on like that for a minute with a page that doesn't change. This one always comes.
                if let Ok(picture) = self.ask("Page.captureScreenshot", json!({ "format": "jpeg", "quality": 70 })).await
                    && let Some(picture) = jpeg(&picture["data"])
                {
                    self.picture.send_if_modified(|now| now.is_none() && now.replace(Arc::new(picture)).is_none());
                    pictures.mark_unchanged();
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            None
        }

        /// Those pictures have one pixel for each of the page's own. This one has all that the person's screen can show.
        async fn sharp_picture(self: Arc<Self>) -> Option<Message> {
            let picture = self.ask("Page.captureScreenshot", json!({ "format": "jpeg", "quality": 85 })).await.ok()?;
            Some(Message::Binary(jpeg(&picture["data"])?.into()))
        }

        /// What the dropdown at this place offers, if there is one.
        async fn choices(self: Arc<Self>, x: f64, y: f64) -> Option<Message> {
            let ask = json!({ "expression": format!("({CHOICES})({x}, {y})"), "returnByValue": true });
            let answer = self.ask("Runtime.evaluate", ask).await.ok()?;
            // The page can answer anything.
            let choices: Choices = serde_json::from_value(answer["result"]["value"].clone()).ok()?;
            Some(Message::Text(json!({ "choices": choices }).to_string().into()))
        }

        /// What a person does in the page.
        fn take(&self, input: Input) {
            match input {
                Input::Mouse { kind, x, y, button, buttons, clicks, modifiers } => {
                    let (kind, button) = (format!("mouse{kind:?}"), format!("{button:?}").to_lowercase());
                    let mouse = json!({ "type": kind, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": clicks, "modifiers": modifiers });
                    self.tell("Input.dispatchMouseEvent", mouse);
                }
                Input::Wheel { x, y, dx, dy, modifiers } => {
                    let wheel = json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy, "modifiers": modifiers });
                    self.tell("Input.dispatchMouseEvent", wheel);
                }
                Input::Key { down, key, code, key_code, text, modifiers } => {
                    let kind = if !down {
                        "keyUp"
                    } else if text.is_some() {
                        "keyDown"
                    } else {
                        "rawKeyDown"
                    };
                    let mut press =
                        json!({ "type": kind, "key": key, "code": code, "windowsVirtualKeyCode": key_code, "modifiers": modifiers });
                    if let Some(text) = text.filter(|_| down) {
                        press["text"] = json!(text);
                    }
                    // This computer and the person's may name it differently, with Cmd or Ctrl.
                    let edit = match key.as_str() {
                        "a" => "selectAll",
                        "z" => "undo",
                        "y" | "Z" => "redo",
                        _ => "",
                    };
                    if down && !edit.is_empty() && modifiers & (CONTROL | META) != 0 {
                        press["commands"] = json!([edit]);
                    }
                    self.tell("Input.dispatchKeyEvent", press);
                }
                Input::Text { text } => {
                    self.tell("Input.insertText", json!({ "text": text }));
                }
                Input::Answer { accept, text } => {
                    self.tell("Page.handleJavaScriptDialog", json!({ "accept": accept, "promptText": text }));
                }
                Input::Size { width, height, scale } => self.resize(width, height, scale),
                Input::Go { to } => match to {
                    Way::Again => {
                        self.tell("Page.reload", json!({}));
                    }
                    Way::Back | Way::Forward => {
                        let step = if matches!(to, Way::Back) { "back" } else { "forward" };
                        self.tell("Runtime.evaluate", json!({ "expression": format!("history.{step}()") }));
                    }
                },
                Input::Choices { .. } => {} // has an answer, see `show`
                Input::Choose { x, y, index } => {
                    self.tell("Runtime.evaluate", json!({ "expression": format!("({CHOOSE})({x}, {y}, {index})") }));
                }
            }
        }
    }

    fn jpeg(data: &Value) -> Option<Vec<u8>> {
        base64::engine::general_purpose::STANDARD.decode(data.as_str()?).ok()
    }

    const CONTROL: u32 = 2;
    const META: u32 = 4;

    #[derive(Debug, Clone, Copy, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum MouseKind {
        Pressed,
        Moved,
        Released,
    }

    #[derive(Debug, Clone, Copy, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Button {
        None,
        Left,
        Middle,
        Right,
    }

    #[derive(Debug, Clone, Copy, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Way {
        Back,
        Forward,
        Again,
    }

    /// What a person does in the page. Places are in its own pixels.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum Input {
        Mouse {
            kind: MouseKind,
            x: f64,
            y: f64,
            button: Button,
            buttons: u32,
            clicks: u32,
            modifiers: u32,
        },
        Wheel {
            x: f64,
            y: f64,
            dx: f64,
            dy: f64,
            modifiers: u32,
        },
        Key {
            down: bool,
            key: String,
            code: String,
            key_code: u32,
            text: Option<String>,
            modifiers: u32,
        },
        Text {
            text: String,
        },
        Answer {
            accept: bool,
            text: Option<String>,
        },
        Size {
            width: u32,
            height: u32,
            scale: f64,
        },
        Go {
            to: Way,
        },
        /// Asks what the dropdown at this place offers. Chrome shows its own list in a window that pictures leave out.
        Choices {
            x: f64,
            y: f64,
        },
        Choose {
            x: f64,
            y: f64,
            index: usize,
        },
    }

    #[derive(Debug, Serialize, Deserialize)]
    struct Choices {
        x: f64,
        y: f64,
        left: f64,
        bottom: f64,
        width: f64,
        selected: i32,
        options: Vec<String>,
    }

    const CHOICES: &str = r#"(x, y) => {
  const list = document.elementFromPoint(x, y)?.closest("select:not(:disabled)");
  if (!list || list.multiple || list.size > 1) return null;
  const { left, bottom, width } = list.getBoundingClientRect();
  return { x, y, left, bottom, width, selected: list.selectedIndex, options: Array.from(list.options, (option) => option.label) };
}"#;
    const CHOOSE: &str = r#"(x, y, index) => {
  const list = document.elementFromPoint(x, y)?.closest("select");
  if (!list || list.selectedIndex === index || !list.options[index] || list.options[index].disabled) return;
  list.selectedIndex = index;
  for (const type of ["input", "change"]) list.dispatchEvent(new Event(type, { bubbles: true }));
}"#;

    /// Pictures of the page and what it is doing, and the person's mouse and keys back.
    async fn live_api(
        State(state): State<Arc<AppState>>,
        ByAgent(by_agent): ByAgent,
        guest: crate::web_pairing::Guest,
        At(place): At<Place>,
        Query(which): Query<Which>,
        socket: WebSocketUpgrade,
    ) -> Response {
        if by_agent {
            return fail(StatusCode::FORBIDDEN, ONLY_PEOPLE);
        }
        if let Err(refusal) = place.check(&state) {
            return refused(refusal);
        }
        let page = previews().get(&place.thread_id).filter(|kept| kept.preview.id == which.id).and_then(|kept| kept.page.clone());
        let Some(page) = page else { return fail(StatusCode::CONFLICT, NOT_OPEN) };
        socket.protocols([SOCKET_PROTOCOL]).on_upgrade(move |socket| async move {
            tokio::select! {
                _ = show(&page, socket) => {}
                () = crate::web_pairing::access_ended(guest) => {}
            }
        })
    }

    async fn show(page: &Arc<Page>, mut viewer: WebSocket) -> Result<()> {
        let mut pictures = page.picture.subscribe();
        let mut now = page.now.subscribe();
        now.mark_changed();
        pictures.mark_changed();
        // A page with an open question answers only after the person did, so nothing here waits for it.
        let mut asked: JoinSet<Option<Message>> = JoinSet::new();
        asked.spawn(page.clone().start_pictures());
        let mut last = None;
        let mut still_at = None;
        // A phone that went to sleep never says goodbye.
        let mut ping = tokio::time::interval(Duration::from_secs(30));
        loop {
            let message = tokio::select! {
                () = page.gone() => return Ok(()),
                changed = pictures.changed() => {
                    changed?;
                    let picture = pictures.borrow_and_update().clone();
                    // Chrome sends the same one again after a sharp one.
                    let Some(picture) = picture.filter(|picture| last.as_ref() != Some(picture)) else { continue };
                    last = Some(picture.clone());
                    still_at = Some(Instant::now() + STILL);
                    Message::Binary(picture.as_ref().clone().into())
                }
                () = tokio::time::sleep_until(still_at.unwrap_or_else(Instant::now)), if still_at.is_some() => {
                    still_at = None;
                    if page.now.borrow().scale > 1.0 {
                        asked.spawn(page.clone().sharp_picture());
                    }
                    continue;
                }
                changed = now.changed() => {
                    changed?;
                    let now = now.borrow_and_update().clone();
                    Message::Text(json!({ "now": now }).to_string().into())
                }
                Some(Ok(Some(answer))) = asked.join_next() => match answer {
                    // The page has changed since.
                    Message::Binary(_) if still_at.is_some() => continue,
                    answer => answer,
                },
                _ = ping.tick() => Message::Ping(Vec::new().into()),
                input = viewer.recv() => match input.context("the viewer left")?? {
                    Message::Text(input) => {
                        match serde_json::from_str(&input) {
                            Ok(Input::Choices { x, y }) => _ = asked.spawn(page.clone().choices(x, y)),
                            Ok(input) => page.take(input),
                            Err(_) => {}
                        }
                        continue;
                    }
                    _ => continue,
                },
            };
            viewer.send(message).await?;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::orchestrator::tests::make_test_state;
        use axum::body::Body;
        use axum::http::Request;
        use std::os::unix::fs::PermissionsExt;
        use tower::ServiceExt;

        fn service(port: u16) -> Service {
            Service { id: "staging".into(), label: "Staging".into(), host: "preview-test".into(), port, path: "/start?x=1".into() }
        }

        struct Folder(PathBuf);

        impl Folder {
            fn new() -> Self {
                let folder = std::env::temp_dir().join(nb_core::new_id("private-preview"));
                std::fs::create_dir_all(&folder).unwrap();
                Self(folder)
            }

            fn write(&self, name: &str, text: &str, mode: u32) -> PathBuf {
                let path = self.0.join(name);
                std::fs::write(&path, text).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
                path
            }
        }

        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        #[test]
        fn only_what_the_owner_wrote_down_for_a_project_is_listed() {
            let folder = Folder::new();
            assert!(listed(&folder.0.join("none.json"), "p1").unwrap().is_empty());
            let good = r#"{"p1":[{"id":"staging","label":"Staging","host":"studio","port":3000}],"p2":"broken"}"#;
            let file = folder.write("list.json", good, 0o600);
            let found = listed(&file, "p1").unwrap();
            assert_eq!((found[0].host.as_str(), found[0].port, found[0].path.as_str()), ("studio", 3000, "/"));
            assert!(listed(&file, "p3").unwrap().is_empty());
            assert!(listed(&file, "p2").is_err());

            let shared = folder.write("shared.json", good, 0o666);
            assert!(listed(&shared, "p1").unwrap_err().to_string().contains("Other accounts"));
        }

        #[test]
        fn a_site_can_name_one_host_and_one_port_only() {
            let folder = Folder::new();
            let says = |change: Value| {
                let mut site = json!({ "id": "a", "label": "A", "host": "studio", "port": 3000 });
                site.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
                let file = folder.write("list.json", &json!({ "p1": [site] }).to_string(), 0o600);
                listed(&file, "p1").map(|_| ()).map_err(|e| format!("{e:#}"))
            };
            assert_eq!(says(json!({ "path": "/a/b?c=d" })), Ok(()));
            for wrong in [
                json!({ "host": "-oProxyCommand=touch /tmp/x" }),
                json!({ "host": "me@studio" }),
                json!({ "host": "studio -L 1:2:3" }),
                json!({ "host": "" }),
                json!({ "port": 0 }),
                json!({ "port": 70000 }),
                json!({ "port": "3000:evil:80" }),
                json!({ "path": "//evil.example" }),
                json!({ "path": "/a\r\nSet-Cookie: x=y" }),
                json!({ "path": "https://evil.example" }),
                json!({ "id": "../a" }),
                json!({ "label": "\u{202e}gnigatS" }),
                json!({ "label": " " }),
                json!({ "target": "10.0.0.5" }),
            ] {
                assert!(says(wrong.clone()).unwrap_err().contains("has a mistake"), "{wrong}");
            }
            let twice = r#"{"p1":[{"id":"a","label":"A","host":"h","port":1},{"id":"a","label":"B","host":"h","port":2}]}"#;
            assert!(listed(&folder.write("list.json", twice, 0o600), "p1").unwrap_err().to_string().contains("two sites"));
        }

        fn door() -> Door {
            Door {
                host: "preview-abc.localhost:4000".into(),
                key: "key_1".into(),
                is_key_used: Mutex::new(false),
                pass: "pass_1".into(),
                path: "/start".into(),
                label: "Staging".into(),
                socket: PathBuf::new(),
            }
        }

        /// The request that goes on to the site, or the answer that the browser gets instead.
        fn asks_inside(door: &Door, head: &str, connected: bool) -> Result<String, String> {
            match door.verdict(Head::parse(head.replace('\n', "\r\n").as_bytes()).unwrap(), connected) {
                Verdict::Forward(request) => Ok(String::from_utf8(request).unwrap()),
                Verdict::Answer(answer) => Err(answer),
                Verdict::Connect => Err("connect".into()),
            }
        }

        fn asks(door: &Door, head: &str) -> Result<String, String> {
            asks_inside(door, head, false)
        }

        const OWN: &str = "http://preview-abc.localhost:4000";

        #[test]
        fn the_door_lets_in_only_the_browser_with_the_key() {
            let door = door();
            let refused = |head: &str| asks(&door, head).unwrap_err().starts_with("HTTP/1.1 403");
            assert!(refused(&format!("GET {OWN}/ HTTP/1.1\nHost: preview-abc.localhost:4000")));
            assert!(refused(&format!("GET {OWN}/ HTTP/1.1\nHost: preview-abc.localhost:4000\nCookie: nb_preview=pass_2")));
            assert!(refused(&format!("GET {OWN}/ HTTP/1.1\nHost: preview-abc.localhost:4000\nCookie: nb_preview=")));
            // A browser that is not ours comes without the proxy, whatever name it knows for this address.
            for host in ["127.0.0.1:4000", "localhost:4000", "evil.example:4000", "preview-abc.localhost:4000"] {
                assert!(refused(&format!("GET / HTTP/1.1\nHost: {host}\nCookie: nb_preview=pass_1")), "{host}");
                assert!(refused(&format!("GET /.nb-preview/key_1 HTTP/1.1\nHost: {host}")), "{host}");
            }
            assert!(refused(&format!("GET {OWN}/ HTTP/1.1\nHost: evil.example\nCookie: nb_preview=pass_1")));
            assert!(refused(&format!(
                "GET {OWN}/ HTTP/1.1\nHost: preview-abc.localhost:4000\nHost: evil.example\nCookie: nb_preview=pass_1"
            )));
            assert!(refused(&format!("GET {OWN}/ HTTP/1.1\nCookie: nb_preview=pass_1")));

            assert!(refused(&format!("GET {OWN}/.nb-preview/key_2 HTTP/1.1\nHost: preview-abc.localhost:4000")));
            assert!(refused(&format!("POST {OWN}/.nb-preview/key_1 HTTP/1.1\nHost: preview-abc.localhost:4000")));
            let entry = format!("GET {OWN}/.nb-preview/key_1 HTTP/1.1\nHost: preview-abc.localhost:4000");
            let entered = asks(&door, &entry).unwrap_err();
            assert!(entered.starts_with("HTTP/1.1 303") && entered.contains("Location: /start\r\n"), "{entered}");
            assert!(entered.contains("Set-Cookie: nb_preview=pass_1; Path=/; HttpOnly; SameSite=Strict\r\n"), "{entered}");
            assert!(refused(&entry), "the key works once");
        }

        #[test]
        fn a_page_gets_no_further_than_its_own_site() {
            let door = door();
            for elsewhere in [
                "http://127.0.0.1:7337/",
                "http://localhost:4000/",
                "http://10.0.0.5/",
                "http://169.254.169.254/latest/meta-data",
                "http://example.com/",
                "http://preview-abc.localhost:4001/",
                "http://preview-abc.localhost:4000.evil.example/",
                "http://preview-abc.localhost:4000@evil.example/",
                "ftp://preview-abc.localhost:4000/",
            ] {
                for host in ["preview-abc.localhost:4000", "127.0.0.1:7337"] {
                    let answer = asks(&door, &format!("GET {elsewhere} HTTP/1.1\nHost: {host}\nCookie: nb_preview=pass_1")).unwrap_err();
                    assert!(answer.starts_with("HTTP/1.1 403") && answer.ends_with(OWN_SITE_ONLY), "{elsewhere}: {answer}");
                }
            }
            for elsewhere in ["127.0.0.1:7337", "example.com:443", "10.0.0.5:22", "preview-abc.localhost:22"] {
                assert!(asks(&door, &format!("CONNECT {elsewhere} HTTP/1.1\nHost: {elsewhere}")).unwrap_err().ends_with(OWN_SITE_ONLY));
            }
            // A connection to the site needs the cookie too, and leads to no second one.
            let connect = "CONNECT preview-abc.localhost:4000 HTTP/1.1\nHost: preview-abc.localhost:4000";
            assert_eq!(asks(&door, connect), Err("connect".into()));
            assert!(asks_inside(&door, connect, true).unwrap_err().starts_with("HTTP/1.1 403"));
            assert!(
                asks_inside(&door, "GET /hmr HTTP/1.1\nHost: preview-abc.localhost:4000", true).unwrap_err().starts_with("HTTP/1.1 403")
            );
        }

        #[test]
        fn the_site_gets_the_request_without_the_pass() {
            let door = door();
            let head = format!(
                "POST {OWN}/a?b=http://c HTTP/1.1\nHost: preview-abc.localhost:4000\nProxy-Connection: keep-alive\n\
             Cookie: a=1; nb_preview=pass_1; b=2\nX: y"
            );
            let sent = asks(&door, &head).unwrap();
            let expected = "POST /a?b=http://c HTTP/1.1\nHost: preview-abc.localhost:4000\nCookie: a=1; b=2\nX: y\nConnection: close\n\n";
            assert_eq!(sent, expected.replace('\n', "\r\n"));
            let socket =
                "GET /hmr HTTP/1.1\nHost: preview-abc.localhost:4000\nConnection: Upgrade\nUpgrade: websocket\nCookie: nb_preview=pass_1";
            let sent = asks_inside(&door, socket, true).unwrap();
            assert!(sent.contains("Connection: Upgrade\r\nUpgrade: websocket\r\n") && !sent.contains("ookie"), "{sent}");
            let other = asks_inside(&door, &socket.replace("websocket", "h2c"), true).unwrap();
            assert!(other.contains("Connection: close") && !other.contains("h2c"), "{other}");
        }

        #[test]
        fn a_head_that_can_be_read_in_two_ways_is_refused() {
            for wrong in
                ["GET / HTTP/1.1\nHost: a", "GET / HTTP/1.1\r\n folded: a", "GET / HTTP/1.1\r\nHost : a", "GET /\r\r\nHost: a", "G\r\nno"]
            {
                assert!(Head::parse(wrong.as_bytes()).is_err(), "{wrong:?}");
            }
        }

        /// An SSH server and a website of its own, for one test.
        struct Server {
            folder: Folder,
            ssh: PathBuf,
            sshd: std::process::Child,
            site: u16,
            _site: JoinSet<()>,
        }

        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.sshd.kill();
                let _ = self.sshd.wait();
            }
        }

        impl Server {
            async fn start() -> Self {
                let folder = Folder::new();
                let at = folder.0.display().to_string();
                for key in ["host", "own"] {
                    let made =
                        std::process::Command::new("ssh-keygen").args(["-qt", "ed25519", "-N", "", "-f"]).arg(folder.0.join(key)).status();
                    assert!(made.unwrap().success());
                }
                let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
                let host_key = std::fs::read_to_string(folder.0.join("host.pub")).unwrap();
                folder.write("known", &format!("[127.0.0.1]:{port} {host_key}"), 0o600);
                let settings = format!(
                    "Port {port}\nListenAddress 127.0.0.1\nHostKey {at}/host\nAuthorizedKeysFile {at}/own.pub\nPidFile none\nStrictModes no\n\
                 UsePAM no\nPasswordAuthentication no\n"
                );
                let settings = folder.write("sshd_config", &settings, 0o600);
                // A forward of its own that a preview must not open.
                let other = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
                let config = format!(
                    "Host preview-test\n  HostName 127.0.0.1\n  Port {port}\n  IdentityFile {at}/own\n  IdentitiesOnly yes\n  \
                 UserKnownHostsFile {at}/known\n  LocalForward {other} localhost:{port}\n"
                );
                let config = folder.write("config", &config, 0o600);
                folder.write("other", &other.to_string(), 0o600);
                let ssh = folder.write("ssh", &format!("#!/bin/sh\nexec ssh -F '{}' \"$@\"\n", config.display()), 0o700);
                let sshd =
                    std::process::Command::new("/usr/sbin/sshd").args(["-D", "-e", "-f"]).arg(settings).stderr(Stdio::null()).spawn();
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let site = listener.local_addr().unwrap().port();
                let app = Router::new()
                    .route("/start", get(|headers: axum::http::HeaderMap| async move { format!("private {:?}", headers.get("cookie")) }))
                    .route("/echo", axum::routing::post(|body: String| async move { body }));
                let mut serving = JoinSet::new();
                serving.spawn(async move { axum::serve(listener, app).await.unwrap() });
                for _ in 0..100 {
                    if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Self { folder, ssh, sshd: sshd.unwrap(), site, _site: serving }
            }
        }

        async fn ask(door: &Door, request: &str) -> String {
            let port: u16 = door.host.rsplit(':').next().unwrap().parse().unwrap();
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream.write_all(request.replace("HOST", &door.host).as_bytes()).await.unwrap();
            let mut answer = String::new();
            timeout(Duration::from_secs(10), stream.read_to_string(&mut answer)).await.unwrap().unwrap();
            answer
        }

        async fn is_gone(folder: &Path) -> bool {
            for _ in 0..100 {
                if !folder.exists() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }

        #[tokio::test]
        async fn a_site_is_reached_over_ssh_until_the_preview_is_dropped() {
            let server = Server::start().await;
            let service = service(server.site);
            let tunnel = Tunnel::open(&server.ssh, &service).await.unwrap();
            let folder = tunnel.folder.clone();
            assert_eq!(std::fs::metadata(&folder).unwrap().mode() & 0o777, 0o700);
            let other: u16 = std::fs::read_to_string(server.folder.0.join("other")).unwrap().parse().unwrap();
            assert!(TcpStream::connect(("127.0.0.1", other)).await.is_err(), "a forward of ~/.ssh/config was opened");

            let (door, serving) = Door::open(&service, tunnel.socket()).await.unwrap();
            door.knock(&service).await.unwrap();
            let plain = ask(&door, "GET http://HOST/start HTTP/1.1\r\nHost: HOST\r\n\r\n").await;
            assert!(plain.starts_with("HTTP/1.1 403") && !plain.contains("private"), "{plain}");
            let entered = ask(&door, &format!("GET http://HOST{ENTRY}{} HTTP/1.1\r\nHost: HOST\r\n\r\n", door.key)).await;
            assert!(entered.starts_with("HTTP/1.1 303"), "{entered}");
            let cookie = format!("Cookie: {PASS}={}", door.pass);
            let page = ask(&door, &format!("GET http://HOST/start HTTP/1.1\r\nHost: HOST\r\n{cookie}\r\n\r\n")).await;
            assert!(page.starts_with("HTTP/1.1 200") && page.ends_with("private None"), "{page}");
            let long = "x".repeat(300_000);
            let echoed =
                ask(&door, &format!("POST http://HOST/echo HTTP/1.1\r\nHost: HOST\r\n{cookie}\r\nContent-Length: 300000\r\n\r\n{long}"))
                    .await;
            assert!(echoed.ends_with(&long));

            let port: u16 = door.host.rsplit(':').next().unwrap().parse().unwrap();
            drop(serving);
            drop(tunnel);
            assert!(is_gone(&folder).await, "the SSH connection goes on");
            assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
        }

        #[tokio::test]
        async fn a_lost_connection_ends_the_tunnel() {
            let server = Server::start().await;
            let mut tunnel = Tunnel::open(&server.ssh, &service(server.site)).await.unwrap();
            let folder = tunnel.folder.clone();
            // The server gives each connection a process of its own.
            let ended = std::process::Command::new("pkill").args(["-P", &server.sshd.id().to_string()]).status().unwrap();
            assert!(ended.success());
            let began = Instant::now();
            timeout(Duration::from_secs(20), tunnel.ended()).await.unwrap();
            assert!(began.elapsed() < Duration::from_secs(10) && is_gone(&folder).await);
        }

        #[tokio::test]
        async fn a_server_that_is_not_known_or_not_there_is_refused() {
            let server = Server::start().await;
            let tunnel = Tunnel::open(&server.ssh, &service(1)).await.unwrap();
            let (door, _serving) = Door::open(&service(1), tunnel.socket()).await.unwrap();
            assert!(door.knock(&service(1)).await.unwrap_err().to_string().contains("Nothing answers on port 1"));

            server.folder.write("known", "", 0o600);
            let unknown = Tunnel::open(&server.ssh, &service(server.site)).await.err().unwrap().to_string();
            assert!(unknown.contains("Could not connect to preview-test") && unknown.contains("Host key"), "{unknown}");
        }

        #[tokio::test]
        async fn nobody_opens_what_is_not_allowed() {
            let (state, project, thread) = make_test_state();
            let (_, _, stranger) = make_test_state();
            let list = json!({ &project.id: [service(3000)], "another": [Service { id: "theirs".into(), ..service(3000) }] });
            std::fs::create_dir_all(nb_core::nb_home_dir()).unwrap();
            std::fs::write(file(), list.to_string()).unwrap();
            std::fs::set_permissions(file(), std::fs::Permissions::from_mode(0o600)).unwrap();

            let ask = |method: &str, thread: &str, query: &str, by_agent: bool, service: &str| {
                let mut request = Request::builder()
                    .method(method)
                    .uri(format!("/api/projects/{}/threads/{thread}/preview{query}", project.id))
                    .header("content-type", "application/json");
                if by_agent {
                    request = request.header(crate::nb_mcp::ASKER_HEADER, thread);
                }
                let request = request.body(Body::from(json!({ "service": service }).to_string())).unwrap();
                let app = routes().with_state(state.clone());
                async move {
                    let answer = app.oneshot(request).await.unwrap();
                    let status = answer.status().as_u16();
                    (status, String::from_utf8(axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap())
                }
            };
            let (status, seen) = ask("GET", &thread.id, "", false, "").await;
            assert!(status == 200 && seen.contains("Staging") && !seen.contains("theirs"), "{seen}");
            assert_eq!(ask("GET", &stranger.id, "", false, "").await.0, 404);
            assert_eq!(ask("POST", &stranger.id, "", false, "staging").await.0, 404);
            assert_eq!(ask("POST", &thread.id, "", false, "theirs").await.0, 403);
            let (status, why) = ask("POST", &thread.id, "", true, "staging").await;
            assert!(status == 403 && why.contains("Only a person"), "{why}");
            assert_eq!(ask("DELETE", &thread.id, "?id=prv_1", true, "").await.0, 403);
            assert_eq!(ask("DELETE", &thread.id, "?id=prv_1", false, "").await.0, 409);
            assert!(!previews().contains_key(&thread.id));
        }

        /// Whether it is stopped or fails, the next one can open.
        #[tokio::test]
        async fn a_preview_that_does_not_open_leaves_nothing() {
            let (state, project, thread) = make_test_state();
            let folder = Folder::new();
            let ssh = |name: &str, does: &str| folder.write(name, &format!("#!/bin/sh\n{does}\n"), 0o700);
            let place = Place { project_id: project.id.clone(), thread_id: thread.id.clone() };
            let start = |ssh: PathBuf| {
                let (stop, stopped) = watch::channel(false);
                let preview = Preview { id: nb_core::new_id("prv"), service: service(1), status: Status::Starting, reason: None };
                previews().insert(thread.id.clone(), Kept { preview: preview.clone(), page: None, stop });
                let (opened, answer) = oneshot::channel();
                tokio::spawn(run(state.clone(), place.clone(), preview.clone(), ssh, stopped, opened));
                (preview.id, answer)
            };
            let (_, answer) = start(ssh("denied", "echo 'me@studio: Permission denied (publickey).' >&2; exit 255"));
            assert!(answer.await.unwrap().unwrap_err().contains("Permission denied (publickey)"));

            let mark = folder.0.join("pid");
            let (id, answer) = start(ssh("slow", &format!("echo \"$$ $5\" > '{}'; exec sleep 60", mark.display())));
            while std::fs::read_to_string(&mark).unwrap_or_default().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(stop(&state, &place, "prv_older").await.unwrap_err().0, StatusCode::CONFLICT);
            stop(&state, &place, &id).await.unwrap();
            assert!(answer.await.is_err() && !previews().contains_key(&thread.id));
            let marked = std::fs::read_to_string(&mark).unwrap();
            let (pid, control) = marked.trim().split_once(' ').unwrap();
            assert!(control.starts_with("/tmp/nb-preview-") && is_gone(Path::new(control).parent().unwrap()).await, "{control}");
            let pid: i32 = pid.parse().unwrap();
            // SAFETY: asks only whether the process is there.
            let is_running = || unsafe { libc::kill(pid, 0) } == 0;
            for _ in 0..100 {
                if !is_running() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("SSH goes on after the preview was stopped");
        }
    }
}
