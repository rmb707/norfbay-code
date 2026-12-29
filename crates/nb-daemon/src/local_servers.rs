//! Model servers on this computer: which program serves a port, how large its models are, and whether this computer
//! has the memory for them. Nothing here starts or loads a model.

use reqwest::Url;
use reqwest::header::{HeaderMap, SERVER};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

/// Where these programs listen unless told otherwise. A port that others use too has no name here: whoever serves it
/// has to say what it is.
const PORTS: [(u16, Option<&str>); 4] = [(11434, Some("Ollama")), (1234, Some("LM Studio")), (8080, None), (8000, None)];

#[derive(Serialize)]
pub(crate) struct Server {
    name: &'static str,
    base_url: String,
    models: Vec<String>,
    memory: HashMap<String, Memory>,
}

/// Whether this computer has the memory for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Fit {
    /// Its server has it in memory now.
    Loaded,
    Fits,
    /// It is smaller than the memory, but there may not be enough of it free.
    Tight,
    TooLarge,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Memory {
    fit: Fit,
    /// Of the model itself. The conversation comes on top.
    size: Option<u64>,
    /// Of this computer.
    all: Option<u64>,
}

impl Memory {
    pub(crate) fn of(size: Option<u64>, is_loaded: bool) -> Self {
        let all = nb_core::all_memory();
        let free = crate::memory_guard::free_memory();
        Self { fit: fit(size, is_loaded, all, free, nb_core::may_have_graphics_card()), size, all }
    }
}

fn fit(size: Option<u64>, is_loaded: bool, all: Option<u64>, free: Option<u64>, may_have_card: bool) -> Fit {
    match (size, all, free) {
        _ if is_loaded => Fit::Loaded,
        // Nobody asked how much memory the card has.
        (Some(size), Some(all), _) if size > all => {
            if may_have_card {
                Fit::Unknown
            } else {
                Fit::TooLarge
            }
        }
        // A fifth more is our own margin for the conversation, which grows with its length.
        (Some(size), Some(_), Some(free)) if size + size / 5 <= free => Fit::Fits,
        (Some(_), Some(_), Some(_)) => Fit::Tight,
        _ => Fit::Unknown,
    }
}

/// The address of a server on this computer without its `/v1`. Nothing for one elsewhere: its memory isn't ours.
pub(crate) fn root_here(base_url: &str) -> Option<String> {
    let url = Url::parse(base_url.trim()).ok()?;
    let is_here = url.scheme() == "http" && matches!(url.host_str()?, "127.0.0.1" | "localhost" | "[::1]");
    let path = url.path().trim_end_matches('/');
    is_here.then(|| format!("{}{}", url.origin().ascii_serialization(), path.strip_suffix("/v1").unwrap_or(path)))
}

/// Asks no one but the address itself: through no proxy, and not where it may point to.
pub(crate) fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
}

async fn get(url: String) -> Option<(HeaderMap, Value)> {
    let client = client().timeout(Duration::from_millis(800)).build().ok()?;
    let reply = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let headers = reply.headers().clone();
    Some((headers, reply.json().await.ok()?))
}

/// The servers that run now and have a model to talk to.
pub(crate) async fn running() -> Vec<Server> {
    let asked = PORTS.map(|(port, usual)| server_at(format!("http://127.0.0.1:{port}"), usual));
    let mut found: Vec<Server> = Vec::new();
    for server in futures::future::join_all(asked).await.into_iter().flatten() {
        // A second one of the same program can be added in Settings, with a name that tells them apart.
        if found.iter().all(|other| other.name != server.name) {
            found.push(server);
        }
    }
    found
}

async fn server_at(root: String, usual: Option<&'static str>) -> Option<Server> {
    let (headers, reply) = get(format!("{root}/v1/models")).await?;
    let models = chat_models(&reply);
    if models.is_empty() {
        return None;
    }
    let name = match maker(&reply) {
        Some(name) => name,
        None if looks_like_mlx(&headers, &reply) && get(format!("{root}/health")).await?.1 == serde_json::json!({ "status": "ok" }) => {
            "MLX"
        }
        None => usual?,
    };
    Some(Server { name, memory: memory_at(&root).await, base_url: format!("{root}/v1"), models })
}

fn chat_models(reply: &Value) -> Vec<String> {
    let listed = reply["data"].as_array().into_iter().flatten();
    listed.filter_map(|m| m["id"].as_str()).filter(|id| !id.contains("embed")).map(String::from).collect()
}

/// What llama.cpp and vLLM write beside each of their models.
fn maker(reply: &Value) -> Option<&'static str> {
    match reply["data"][0]["owned_by"].as_str()? {
        "llamacpp" => Some("llama.cpp"),
        "vllm" => Some("vLLM"),
        _ => None,
    }
}

/// The server of MLX doesn't give its name. It runs on Python's own web server and says nothing of who made a model.
fn looks_like_mlx(headers: &HeaderMap, reply: &Value) -> bool {
    let is_python = headers.get(SERVER).and_then(|name| name.to_str().ok()).is_some_and(|name| name.starts_with("BaseHTTP/"));
    is_python && reply["object"] == "list" && reply["data"][0]["object"] == "model" && reply["data"][0].get("owned_by").is_none()
}

/// What the server at this address says about the size of its models. One that says nothing about a model leaves it out.
pub(crate) async fn memory_at(root: &str) -> HashMap<String, Memory> {
    let (openai, ollama, in_use, lm_studio) = tokio::join!(
        get(format!("{root}/v1/models")),
        get(format!("{root}/api/tags")),
        get(format!("{root}/api/ps")),
        get(format!("{root}/api/v1/models")),
    );
    let said = |reply: Option<(HeaderMap, Value)>| reply.map(|(_, body)| body).unwrap_or_default();
    let sizes = sizes(&said(openai), &said(ollama), &said(in_use), &said(lm_studio));
    sizes.into_iter().map(|(id, (size, is_loaded))| (id, Memory::of(Some(size), is_loaded))).collect()
}

/// The bytes of each model, and whether it is in memory.
fn sizes(openai: &Value, ollama: &Value, in_use: &Value, lm_studio: &Value) -> HashMap<String, (u64, bool)> {
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let mut found = HashMap::new();
    let mut add = |id: &Value, size: &Value, is_loaded: bool| {
        if let (Some(id), Some(size @ 1..)) = (id.as_str(), size.as_u64()) {
            found.insert(id.to_string(), (size, is_loaded));
        }
    };
    // llama.cpp has the model it lists in memory, and only then knows its size.
    for model in list(&openai["data"]).iter().filter(|model| model["owned_by"] == "llamacpp") {
        add(&model["id"], &model["meta"]["size"], true);
    }
    let running = list(&in_use["models"]);
    // One with a `remote_host` runs at Ollama, and the little file that is here isn't its size.
    for model in list(&ollama["models"]).iter().filter(|model| model["remote_host"].as_str().is_none_or(str::is_empty)) {
        add(&model["name"], &model["size"], running.iter().any(|one| one["name"] == model["name"]));
    }
    for model in list(&lm_studio["models"]) {
        add(&model["key"], &model["size_bytes"], !list(&model["loaded_instances"]).is_empty());
    }
    found
}

/// A server with fixed answers for the tests, by the start of the request: `GET /v1/models`.
#[cfg(test)]
pub(crate) async fn stand_in(server: &'static str, answers: Vec<(&'static str, String)>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut asked = vec![0; 4096];
            let read = stream.read(&mut asked).await.unwrap_or(0);
            let asked = String::from_utf8_lossy(&asked[..read]).into_owned();
            let answer = answers.iter().find(|(start, _)| asked.starts_with(&format!("{start} ")));
            let (status, body) = answer.map_or(("404 Not Found", "{}"), |(_, body)| ("200 OK", body));
            let head = format!("HTTP/1.1 {status}\r\nserver: {server}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(format!("{head}{body}").as_bytes()).await;
        }
    });
    root
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const GB: u64 = 1 << 30;

    #[test]
    fn only_models_that_can_chat_are_offered() {
        let reply = json!({ "data": [{ "id": "qwen3:8b" }, { "id": "nomic-embed-text" }, {}] });
        assert_eq!(chat_models(&reply), ["qwen3:8b"]);
        assert!(chat_models(&json!({ "error": "no" })).is_empty());
    }

    #[test]
    fn a_model_fits_only_when_everything_is_known() {
        assert_eq!(fit(Some(5 * GB), false, Some(16 * GB), Some(6 * GB), false), Fit::Fits);
        assert_eq!(fit(Some(5 * GB), false, Some(16 * GB), Some(5 * GB), false), Fit::Tight);
        assert_eq!(fit(Some(17 * GB), false, Some(16 * GB), Some(15 * GB), false), Fit::TooLarge);
        assert_eq!(fit(Some(5 * GB), true, Some(16 * GB), Some(GB), false), Fit::Loaded);
        assert_eq!(fit(None, false, Some(16 * GB), Some(15 * GB), false), Fit::Unknown);
        assert_eq!(fit(Some(5 * GB), false, None, None, false), Fit::Unknown);
        assert_eq!(fit(Some(5 * GB), false, Some(16 * GB), None, false), Fit::Unknown);
        assert_eq!(fit(Some(17 * GB), false, Some(16 * GB), Some(15 * GB), true), Fit::Unknown, "a card has memory of its own");
        assert_eq!(fit(Some(5 * GB), false, Some(16 * GB), Some(6 * GB), true), Fit::Fits);
    }

    #[test]
    fn sizes_are_those_the_server_gives() {
        let none = Value::Null;
        let llama =
            json!({ "data": [{ "id": "a.gguf", "owned_by": "llamacpp", "meta": { "size": 7 } }, { "id": "b", "owned_by": "vllm" }] });
        assert_eq!(sizes(&llama, &none, &none, &none), HashMap::from([("a.gguf".into(), (7, true))]));
        let tags = json!({ "models": [
            { "name": "qwen3:8b", "size": 5 }, { "name": "old:1b", "size": 2 }, { "name": "odd", "size": "big" },
            { "name": "far:cloud", "size": 384, "remote_host": "https://ollama.com" },
        ] });
        let ps = json!({ "models": [{ "name": "old:1b" }] });
        assert_eq!(sizes(&none, &tags, &ps, &none), HashMap::from([("qwen3:8b".into(), (5, false)), ("old:1b".into(), (2, true))]));
        let studio =
            json!({ "models": [{ "key": "google/x", "size_bytes": 9, "loaded_instances": [{ "id": "google/x" }] }, { "key": "y" }] });
        assert_eq!(sizes(&none, &none, &none, &studio), HashMap::from([("google/x".into(), (9, true))]));
        assert!(sizes(&json!({ "data": "no" }), &json!([]), &none, &json!("no")).is_empty());
    }

    #[test]
    fn only_a_server_on_this_computer_has_its_memory() {
        assert_eq!(root_here("http://127.0.0.1:11434/v1").as_deref(), Some("http://127.0.0.1:11434"));
        assert_eq!(root_here("http://localhost:8080/v1/").as_deref(), Some("http://localhost:8080"));
        assert_eq!(root_here("http://[::1]:8000").as_deref(), Some("http://[::1]:8000"));
        for other in ["http://192.168.1.4:11434/v1", "http://127.0.0.1.example.com/v1", "https://api.mistral.ai/v1", "localhost:11434", ""]
        {
            assert_eq!(root_here(other), None, "{other}");
        }
    }

    #[tokio::test]
    async fn a_port_that_many_use_is_named_by_what_it_says() {
        let models = |more: &str| vec![("GET /v1/models", format!(r#"{{"object":"list","data":[{{"id":"m","object":"model"{more}}}]}}"#))];
        let named =
            |server, answers, usual| async move { server_at(stand_in(server, answers).await, usual).await.map(|server| server.name) };
        assert_eq!(named("llama.cpp", models(r#","owned_by":"llamacpp""#), None).await, Some("llama.cpp"));
        assert_eq!(named("uvicorn", models(r#","owned_by":"vllm""#), None).await, Some("vLLM"));
        assert_eq!(named("x", models(r#","owned_by":"library""#), Some("Ollama")).await, Some("Ollama"));
        // llama.cpp on the port that LM Studio uses.
        assert_eq!(named("x", models(r#","owned_by":"llamacpp""#), Some("LM Studio")).await, Some("llama.cpp"));
        let mut mlx = models("");
        mlx.push(("GET /health", r#"{"status":"ok"}"#.into()));
        assert_eq!(named("BaseHTTP/0.6 Python/3.12.1", mlx.clone(), None).await, Some("MLX"));
        assert_eq!(named("nginx", mlx, None).await, None);
        assert_eq!(named("BaseHTTP/0.6 Python/3.12.1", models(""), None).await, None);
        assert_eq!(named("x", models(r#","owned_by":"someone""#), None).await, None);
        assert_eq!(named("x", vec![("GET /v1/models", "<html>".into())], None).await, None);
    }
}
