//! Measures many turns of NB Code's own loop at the same time, against a stand-in model that streams at a real pace.
//!
//! `scripts/scale/own-loop.sh` runs it. The model is a process of its own, so what it needs isn't counted.

use crate::types::*;
use bytes::Bytes;
use http_body_util::{BodyExt, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use serde_json::{Value, json};
use std::alloc::{GlobalAlloc, Layout, System};
use std::convert::Infallible;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

struct Counted;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static LIVE: AtomicI64 = AtomicI64::new(0);

#[global_allocator]
static ALLOCATOR: Counted = Counted;

// SAFETY: everything is passed on to the system's allocator as it came.
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        LIVE.fetch_add(layout.size() as i64, Relaxed);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as i64, Relaxed);
        unsafe { System.dealloc(at, layout) }
    }
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Relaxed);
        LIVE.fetch_add(size as i64 - layout.size() as i64, Relaxed);
        unsafe { System.realloc(at, layout, size) }
    }
}

fn setting(name: &str, usual: usize) -> usize {
    std::env::var(name).ok().and_then(|value| value.parse().ok()).unwrap_or(usual)
}

/// Lets the client trust the stand-in, which made its own certificate.
pub(crate) fn trust(client: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match std::env::var("MANY_CERTIFICATE").ok().and_then(|path| std::fs::read(path).ok()) {
        Some(pem) => client.add_root_certificate(reqwest::Certificate::from_pem(&pem).unwrap()),
        None => client,
    }
}

const WORDS: [&str; 16] = [
    " the",
    " function",
    " returns",
    " a",
    " list",
    " of",
    " \"open\"",
    " files,",
    " so",
    " we",
    " read",
    " it",
    " once",
    " and",
    " keep",
    "\nthen",
];

/// The events of one reply: words, and a call of `read_file` when there is a round left.
fn reply(kind: &str, round: usize, rounds: usize, words: usize) -> Vec<(bool, String)> {
    let mut events = Vec::with_capacity(words + 20);
    let calls = round < rounds;
    let arguments = json!({ "path": format!("notes-{round}.md") }).to_string();
    let pieces: Vec<&str> = arguments.split_inclusive(['"', '-']).collect();
    if kind == "anthropic" {
        let mut add = |paced: bool, event: Value| {
            let name = event["type"].as_str().unwrap().to_string();
            events.push((paced, format!("event: {name}\ndata: {event}\n\n")));
        };
        add(
            false,
            json!({ "type": "message_start", "message": { "id": "msg_01", "type": "message", "role": "assistant", "content": [], "usage": { "input_tokens": 900, "output_tokens": 1 } } }),
        );
        add(false, json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } }));
        for at in 0..words {
            add(true, json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": WORDS[at % 16] } }));
        }
        add(false, json!({ "type": "content_block_stop", "index": 0 }));
        if calls {
            add(
                false,
                json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": format!("toolu_{round}"), "name": "read_file", "input": {} } }),
            );
            for piece in pieces {
                add(
                    true,
                    json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": piece } }),
                );
            }
            add(false, json!({ "type": "content_block_stop", "index": 1 }));
        }
        let reason = if calls { "tool_use" } else { "end_turn" };
        add(false, json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": words } }));
        add(false, json!({ "type": "message_stop" }));
        return events;
    }
    let mut add = |paced: bool, delta: Value, reason: Value| {
        let event = json!({ "id": "chatcmpl-B9MBs8CjcvOU2jLn4n570S5qMJKcT", "object": "chat.completion.chunk", "created": 1_766_700_000, "model": "stand-in", "system_fingerprint": "fp_44709d6fcb",
            "choices": [{ "index": 0, "delta": delta, "logprobs": null, "finish_reason": reason }] });
        events.push((paced, format!("data: {event}\n\n")));
    };
    add(false, json!({ "role": "assistant", "content": "" }), Value::Null);
    for at in 0..words {
        add(true, json!({ "content": WORDS[at % 16] }), Value::Null);
    }
    if calls {
        let start =
            json!({ "index": 0, "id": format!("call_{round}"), "type": "function", "function": { "name": "read_file", "arguments": "" } });
        add(false, json!({ "tool_calls": [start] }), Value::Null);
        for piece in pieces {
            add(true, json!({ "tool_calls": [{ "index": 0, "function": { "arguments": piece } }] }), Value::Null);
        }
    }
    add(false, json!({}), json!(if calls { "tool_calls" } else { "stop" }));
    let usage = json!({ "id": "chatcmpl-B9MBs8CjcvOU2jLn4n570S5qMJKcT", "object": "chat.completion.chunk", "choices": [], "usage": { "prompt_tokens": 900, "completion_tokens": words, "total_tokens": 900 + words } });
    events.push((false, format!("data: {usage}\n\ndata: [DONE]\n\n")));
    events
}

#[derive(Default)]
struct Seen {
    open: AtomicUsize,
    most_open: AtomicUsize,
    streams: AtomicUsize,
    most_streams: AtomicUsize,
    requests: AtomicUsize,
    bytes: AtomicUsize,
}

fn up(count: &AtomicUsize, most: &AtomicUsize) {
    most.fetch_max(count.fetch_add(1, Relaxed) + 1, Relaxed);
}

type Answer = hyper::Response<BoxBody<Bytes, Infallible>>;

async fn answer(request: hyper::Request<Incoming>, seen: Arc<Seen>, replies: Arc<Vec<Vec<(bool, String)>>>) -> Result<Answer, Infallible> {
    let whole = |text: String| hyper::Response::new(http_body_util::Full::new(Bytes::from(text)).boxed());
    if request.uri().path() == "/seen" {
        let of = |count: &AtomicUsize| count.load(Relaxed);
        return Ok(whole(
            json!({ "connections": of(&seen.most_open), "streams": of(&seen.most_streams), "requests": of(&seen.requests), "bytes": of(&seen.bytes) })
                .to_string(),
        ));
    }
    if request.method() == "GET" {
        return Ok(whole("{}".into()));
    }
    // Every answered call names the call it answers, so counting them tells which round this is.
    let mut body = request.into_body();
    let (mut round, mut tail) = (0, Vec::new());
    while let Some(Ok(frame)) = body.frame().await {
        let Ok(data) = frame.into_data() else { continue };
        seen.bytes.fetch_add(data.len(), Relaxed);
        tail.extend_from_slice(&data);
        for mark in [&b"\"tool_call_id\""[..], b"\"tool_use_id\""] {
            round += memchr::memmem::find_iter(&tail, mark).count();
        }
        // Shorter than the shortest mark, so that none is counted twice.
        tail.drain(..tail.len().saturating_sub(12));
    }
    seen.requests.fetch_add(1, Relaxed);
    up(&seen.streams, &seen.most_streams);
    let pace = Duration::from_micros(1_000_000 / setting("MANY_PACE", 50) as u64);
    let state = (0usize, tokio::time::Instant::now() + Duration::from_millis(500), seen, replies);
    let events = futures::stream::unfold(state, move |(at, due, seen, replies)| async move {
        let Some((paced, event)) = replies[round.min(replies.len() - 1)].get(at) else {
            seen.streams.fetch_sub(1, Relaxed);
            return None;
        };
        let due = if *paced { due + pace } else { due };
        tokio::time::sleep_until(due).await;
        Some((Ok(Frame::data(Bytes::from(event.clone()))), (at + 1, due, seen, replies)))
    });
    Ok(hyper::Response::builder().header("content-type", "text/event-stream").body(BodyExt::boxed(StreamBody::new(events))).unwrap())
}

/// The stand-in. It says its port and answers until its input ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "only the measurement starts it"]
async fn stand_in_model() {
    let kind = std::env::var("MANY_KIND").unwrap_or_default();
    let (rounds, words) = (setting("MANY_ROUNDS", 3), setting("MANY_WORDS", 400));
    let replies = Arc::new((0..=rounds).map(|round| reply(&kind, round, rounds, words)).collect::<Vec<_>>());
    let seen = Arc::new(Seen::default());
    let listener = tokio::net::TcpSocket::new_v4().unwrap();
    listener.set_reuseaddr(true).unwrap();
    listener.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = listener.listen(4096).unwrap();
    let tls = std::env::var("MANY_CERTIFICATE").ok().map(|certificate| {
        use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
        let chain = vec![CertificateDer::from_pem_file(&certificate).unwrap()];
        let key = PrivateKeyDer::from_pem_file(Path::new(&certificate).with_extension("key")).unwrap();
        #[expect(deprecated, reason = "the same library that NB Code itself connects with")]
        let mut config =
            tokio_rustls::rustls::ServerConfig::builder_with_provider(Arc::new(tokio_rustls::rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(chain, key)
                .unwrap();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        tokio_rustls::TlsAcceptor::from(Arc::new(config))
    });
    println!("\nPORT {}", listener.local_addr().unwrap().port());
    std::io::stdout().flush().unwrap();
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let _ = socket.set_nodelay(true);
            let (seen, replies, tls) = (seen.clone(), replies.clone(), tls.clone());
            tokio::spawn(async move {
                up(&seen.open, &seen.most_open);
                let service = hyper::service::service_fn(|request| answer(request, seen.clone(), replies.clone()));
                let mut server = hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
                // As many as nginx lets one connection have.
                server.http2().max_concurrent_streams(128);
                if let Some(tls) = tls {
                    if let Ok(socket) = tls.accept(socket).await {
                        let _ = server.serve_connection(hyper_util::rt::TokioIo::new(socket), service).await;
                    }
                } else {
                    let _ = server.serve_connection(hyper_util::rt::TokioIo::new(socket), service).await;
                }
                seen.open.fetch_sub(1, Relaxed);
            });
        }
    });
    tokio::task::spawn_blocking(|| std::io::stdin().lock().lines().for_each(drop)).await.unwrap();
}

fn cpu() -> Duration {
    // SAFETY: `getrusage` fills in the struct it is given.
    let used = unsafe {
        let mut used = std::mem::zeroed::<libc::rusage>();
        libc::getrusage(libc::RUSAGE_SELF, &mut used);
        used
    };
    let time = |at: libc::timeval| Duration::new(at.tv_sec as u64, at.tv_usec as u32 * 1000);
    time(used.ru_utime) + time(used.ru_stime)
}

/// Memory of this process that isn't a file's, in bytes.
fn resident() -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|line| line.strip_prefix("RssAnon:")).unwrap_or("0 kB");
    line.trim().trim_end_matches(" kB").parse::<i64>().unwrap_or(0) * 1024
}

/// A conversation of about `tokens` tokens, with the quotation marks and line breaks of code.
fn history(tokens: usize) -> Vec<ChatMessage> {
    let mut messages = Vec::new();
    let mut left = (tokens * 4).max(40);
    let mut at = 0;
    while left > 0 || at % 2 == 0 {
        let size = left.clamp(40, 6000);
        let content: String = (at..).flat_map(|word| WORDS[word * 7 % 16].chars()).take(size).collect();
        messages.push(ChatMessage {
            role: if at % 2 == 0 { "user" } else { "assistant" }.into(),
            content,
            reasoning: None,
            tool_calls: None,
            tool_call_id: None,
        });
        left = left.saturating_sub(size);
        at += 1;
    }
    messages
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, started by scripts/scale/own-loop.sh"]
async fn many_turns() {
    let agents = setting("MANY_AGENTS", 200);
    let kind = std::env::var("MANY_KIND").unwrap_or_default();
    // SAFETY: `setrlimit` only reads the struct.
    unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &libc::rlimit { rlim_cur: 20_000, rlim_max: 20_000 }) };
    let mut model = std::process::Command::new(std::env::var("MANY_MODEL_ON").unwrap_or("env".into()))
        .args(std::env::var("MANY_MODEL_ON").is_ok().then_some(["-c", "4-7"]).into_iter().flatten())
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "many_turns::stand_in_model", "--nocapture"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Stays open until the end: the model's test program writes to it again.
    let mut said = std::io::BufReader::new(model.stdout.take().unwrap());
    let port = (&mut said).lines().find_map(|line| line.unwrap().strip_prefix("PORT ").map(String::from)).unwrap();
    let scheme = if std::env::var("MANY_CERTIFICATE").is_ok() { "https" } else { "http" };
    let origin = format!("{scheme}://localhost:{port}");

    let folder = PathBuf::from(std::env::var("MANY_FOLDER").unwrap());
    let text: String = (0..8000).map(|at| WORDS[at * 5 % 16]).collect();
    for round in 0..setting("MANY_ROUNDS", 3) {
        std::fs::write(folder.join(format!("notes-{round}.md")), &text[round..8000 + round]).unwrap();
    }
    let mut ctx = crate::permission::tests::turn(nb_core::AutonomyPolicy::FullBypass, None).0;
    ctx.workspace_root = folder;
    ctx.lane_id = Some("l1".into());
    let provider = nb_core::ProviderInstanceConfig {
        id: "stand-in".into(),
        display_name: "Stand-in".into(),
        driver: if kind == "anthropic" { nb_core::ProviderDriverKind::AnthropicApi } else { nb_core::ProviderDriverKind::OpenAiCompat },
        enabled: true,
        is_open_weight: false,
        provider_tier: "frontier".into(),
        base_url: Some(format!("{origin}/v1")),
        binary_path: None,
        home_path: None,
        api_key_ref: Some("env:PATH".into()),
        default_model: "stand-in".into(),
        allowed_models: vec![],
        extra_body: None,
    };
    let turn = |tokens: usize| {
        let request = ModelRequest {
            lane_id: Some("l1".into()),
            effort: "high".into(),
            system_prompt: "You are an agent that works on a project. ".repeat(150),
            messages: history(tokens),
            tools: ctx.tools(),
            ..crate::http::fake::request("stand-in", "")
        };
        let (provider, ctx) = (provider.clone(), ctx.clone());
        async move {
            let (tx, mut rx) = mpsc::channel(128);
            let started = Instant::now();
            let read = async move {
                let (mut events, mut first) = (0usize, None);
                while let Some(event) = rx.recv().await {
                    events += 1;
                    if matches!(event, StreamEvent::TextDelta { .. }) {
                        first.get_or_insert_with(|| started.elapsed());
                    }
                }
                (events, first)
            };
            let (outcome, (events, first)) = tokio::join!(crate::run_provider_turn(&provider, request, Some(ctx), tx), read);
            (outcome.unwrap(), events, first.unwrap())
        }
    };
    // The first turn sets up what all share.
    let one = tokio::spawn(turn(20)).await.unwrap();
    let words = setting("MANY_WORDS", 400);
    let whole: usize = (0..words).map(|at| WORDS[at % 16].len()).sum();
    assert_eq!(one.0.assistant_text.len(), whole);

    let sizes = (0..agents).map(|at| match std::env::var("MANY_TOKENS").ok().and_then(|tokens| tokens.parse().ok()) {
        Some(tokens) => tokens,
        None => (20.0 * 5000f64.powf(at as f64 / agents.max(2) as f64)) as usize,
    });
    let sizes: Vec<usize> = sizes.collect();
    let histories: usize = sizes.iter().map(|tokens| history(*tokens).iter().map(|message| message.content.len()).sum::<usize>()).sum();
    let (rss_before, live_before, allocations_before, cpu_before) = (resident(), LIVE.load(Relaxed), ALLOCATIONS.load(Relaxed), cpu());
    let began = Instant::now();
    let most = Arc::new([AtomicI64::new(0), AtomicI64::new(0)]);
    let watch = tokio::spawn({
        let most = most.clone();
        async move {
            loop {
                most[0].fetch_max(resident(), Relaxed);
                most[1].fetch_max(LIVE.load(Relaxed), Relaxed);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    });
    let ramp = Duration::from_secs(4);
    let turns: Vec<_> = sizes
        .iter()
        .enumerate()
        .map(|(at, tokens)| {
            let (tokens, turn) = (*tokens, &turn);
            let wait = ramp.mul_f64(at as f64 / agents as f64);
            // The history is made when the turn begins, as when it is read from the database.
            let turn = turn(tokens);
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                turn.await
            })
        })
        .collect();
    tokio::time::sleep(ramp + Duration::from_secs(1)).await;
    let (steady_cpu, steady_since, steady_allocations) = (cpu(), Instant::now(), ALLOCATIONS.load(Relaxed));
    tokio::time::sleep(Duration::from_secs(20)).await;
    let steady = (cpu() - steady_cpu).as_secs_f64() / steady_since.elapsed().as_secs_f64();
    let steady_allocations = (ALLOCATIONS.load(Relaxed) - steady_allocations) as f64 / steady_since.elapsed().as_secs_f64();
    let (mut events, mut first) = (0, Vec::new());
    for turn in turns {
        let (outcome, count, word) = turn.await.unwrap();
        assert_eq!(outcome.assistant_text.len(), whole, "words were lost");
        assert_eq!(outcome.tool_trace.len(), setting("MANY_ROUNDS", 3));
        assert!(outcome.tool_trace.iter().all(|call| call["is_error"] == false), "{:?}", outcome.tool_trace);
        events += count;
        first.push(word.as_millis());
    }
    watch.abort();
    let took = began.elapsed();
    let seen: Value = crate::http::stream_client().get(format!("{origin}/seen")).send().await.unwrap().json().await.unwrap();
    first.sort_unstable();
    let mb = |bytes: i64| (bytes as f64 / 1024.0 / 1024.0 * 100.0).round() / 100.0;
    let each = |bytes: i64| mb((bytes - histories as i64) / agents as i64);
    let (rss, live) = (most[0].load(Relaxed) - rss_before, most[1].load(Relaxed) - live_before);
    let result = json!({
        "agents": agents, "kind": kind, "scheme": scheme,
        "histories_mb": mb(histories as i64), "rss_mb": mb(rss), "live_mb": mb(live),
        "rss_each_beside_history_mb": each(rss), "live_each_beside_history_mb": each(live),
        "steady_cores": (steady * 1000.0).round() / 1000.0, "cpu_s": (cpu() - cpu_before).as_secs_f64(),
        "allocations_per_second": steady_allocations.round(), "allocations_each": (ALLOCATIONS.load(Relaxed) - allocations_before) / agents,
        "events_each": events / agents, "first_word_ms": [first[first.len() / 2], first[first.len() * 95 / 100], first[first.len() - 1]],
        "seconds": took.as_secs_f64(), "seen": seen, "future_bytes": std::mem::size_of_val(&turn(20)),
    });
    println!("RESULT {result}");
    drop(model.stdin.take());
    let _ = model.wait();
    drop(said);
}
