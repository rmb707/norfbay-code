//! How answers reach a screen: app files are kept for good, an unchanged answer isn't sent twice,
//! whatever goes to another device is compressed, and every page gets rules for what it may load.

use crate::access::Caller;
use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn};
use axum::response::{Html, IntoResponse, Response};
use flate2::Crc;
use serde::Serialize;
use std::hash::{DefaultHasher, Hash, Hasher};
use tower_http::CompressionLevel;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate, SizeAbove};
use zlib_rs::{Deflate, DeflateConfig, DeflateError, DeflateFlush};

/// The interface runs only its own scripts and talks only to this daemon, so markup that slips in from
/// a model or a file can neither act nor send anything out. `ipc:` is the desktop window's own bridge.
const APP_POLICY: &str = "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; \
    media-src 'self' data: blob:; font-src 'self' data:; object-src 'none'; base-uri 'none'; \
    form-action 'self'; frame-ancestors 'self'; connect-src 'self' ipc: http://ipc.localhost";

/// The app's policy for the address it was asked under. Older Safari doesn't count a WebSocket to the
/// same address as `'self'`, so it is named.
fn app_policy(host: Option<&HeaderValue>) -> HeaderValue {
    let plain = |host: &&str| host.bytes().all(|b| b.is_ascii_alphanumeric() || b".:-[]".contains(&b));
    host.and_then(|host| host.to_str().ok())
        .filter(plain)
        .and_then(|host| format!("{APP_POLICY} ws://{host} wss://{host}").parse().ok())
        .unwrap_or(HeaderValue::from_static(APP_POLICY))
}

/// Files and model-made visuals shown as pages. Their scripts run without NB Code's origin, so they
/// can't call the API, and load only from hosts that carry public libraries and fonts.
pub const UNTRUSTED_PAGE_POLICY: &str = "sandbox allow-scripts; default-src 'none'; \
    script-src 'unsafe-inline' 'unsafe-eval' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://cdn.tailwindcss.com; \
    style-src 'unsafe-inline' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://fonts.googleapis.com; \
    font-src data: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://fonts.gstatic.com; \
    img-src data: blob:; media-src data: blob:; base-uri 'none'; form-action 'none'; frame-ancestors 'self'";

/// The page a visual from a reply is shown in. The app sends it the markup, and it keeps this policy.
pub async fn visual_page() -> Response {
    const PAGE: &str = r#"<!doctype html><meta charset="utf-8"><script>
addEventListener("message", ({ data }) => { document.open(); document.write(data); document.close(); }, { once: true });
</script>"#;
    ([(header::CONTENT_SECURITY_POLICY, UNTRUSTED_PAGE_POLICY)], Html(PAGE)).into_response()
}

/// Goes on every answer. A handler that sets its own policy keeps it.
pub async fn protect(req: Request, next: Next) -> Response {
    let policy = app_policy(req.headers().get(header::HOST));
    // The website people pair with asks for this page to learn that a computer is on. It can't read the answer.
    let front = req.uri().path() == "/";
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.entry(header::CONTENT_SECURITY_POLICY).or_insert(policy);
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // For a policy that says nothing about frames: no other website may show NB Code and have it clicked.
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static(if front { "cross-origin" } else { "same-origin" }));
    resp
}

/// Sends `body` as JSON, or an empty 304 when the caller already has exactly this.
#[allow(dead_code)]
pub fn json_if_changed(request: &HeaderMap, body: &impl Serialize) -> Response {
    let text = match serde_json::to_string(body) {
        Ok(text) => text,
        Err(e) => return crate::api::fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    };
    let tag = etag_of(text.as_bytes());
    cached_json_if_changed(request, axum::body::Bytes::from(text), &tag)
}

/// Computes a fast weak ETag for a serialized JSON payload.
pub fn etag_of(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("W/\"{:016x}\"", hasher.finish())
}

/// Zero-copy fast path for pre-serialized cached JSON responses (no re-serialization, no re-hashing).
pub fn cached_json_if_changed(request: &HeaderMap, body: axum::body::Bytes, tag: &str) -> Response {
    let known = request.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()).is_some_and(|v| v.split(',').any(|t| t.trim() == tag));
    let headers = [(header::ETAG, tag.to_string()), (header::CACHE_CONTROL, "no-cache".to_string())];
    if known {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    (headers, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// File names under `/assets` carry a hash of their content, so a copy never goes out of date.
async fn keep_assets(req: Request, next: Next) -> Response {
    let is_asset = req.uri().path().starts_with("/assets/");
    let mut resp = next.run(req).await;
    if is_asset && resp.status().is_success() {
        resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    resp
}

/// Compressing for a window on this Mac costs more time than it saves.
async fn plain_on_this_mac(mut req: Request, next: Next) -> Response {
    if !req.extensions().get::<Caller>().is_some_and(Caller::is_remote) {
        req.headers_mut().remove(header::ACCEPT_ENCODING);
    }
    next.run(req).await
}

/// How much of what a window got before is there to refer to. It is all that is kept for the window.
const REMEMBERED: usize = 1 << 14;

/// The events for one window on another device, as a single deflate stream with a line for each.
/// Reuses one `Deflate` compressor across events instead of allocating ~200 KB and rehashing the
/// 16 KB dictionary on every single WebSocket frame (eliminating GB/s heap churn under load).
pub struct PackedEvents {
    past: Vec<u8>,
    deflate: Option<Deflate>,
    sum: Crc,
}

impl PackedEvents {
    pub fn new() -> Self {
        Self { past: Vec::with_capacity(REMEMBERED), deflate: None, sum: Crc::new() }
    }

    /// The next piece of the stream. The window can read this event without waiting for another one.
    pub fn add(&mut self, event: String) -> Result<Vec<u8>, DeflateError> {
        let mut line = event.into_bytes();
        line.push(b'\n');
        let deflate = self.deflate.get_or_insert_with(|| {
            let mut d = Deflate::new_with_config(DeflateConfig { window_bits: -14, mem_level: 7, ..Default::default() });
            if !self.past.is_empty() {
                let _ = d.set_dictionary(&self.past);
            }
            d
        });
        let start_in = deflate.total_in() as usize;
        let start_out = deflate.total_out() as usize;
        let mut piece = vec![0; line.len() / 2 + 64];
        loop {
            let read = deflate.total_in() as usize - start_in;
            let written = deflate.total_out() as usize - start_out;
            deflate.compress(&line[read..], &mut piece[written..], DeflateFlush::SyncFlush)?;
            let size = deflate.total_out() as usize - start_out;
            if size < piece.len() {
                piece.truncate(size);
                break;
            }
            piece.resize(2 * size, 0);
        }
        // Deflate wouldn't notice a piece that is lost or changed on the way. The check of all text so far takes the
        // place of the four bytes that end every flushed piece, which the page knows.
        self.sum.update(&line);
        let end = piece.len() - 4;
        piece[end..].copy_from_slice(&self.sum.sum().to_be_bytes());
        Ok(piece)
    }
}

/// Goes inside `access::guard`, which says who is asking.
pub fn layer(app: Router) -> Router {
    let worth_it = SizeAbove::new(1024)
        .and(DefaultPredicate::new())
        .and(NotForContentType::const_new("video/"))
        .and(NotForContentType::const_new("audio/"))
        .and(NotForContentType::const_new("application/zip"));
    app.layer(from_fn(keep_assets))
        .layer(CompressionLayer::new().quality(CompressionLevel::Fastest).compress_when(worth_it))
        .layer(from_fn(plain_on_this_mac))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use serde_json::json;
    use std::io::Write;
    use tower::ServiceExt;

    async fn ask(path: &str, caller: Caller, tag: Option<&str>) -> Response {
        let app = layer(
            Router::new()
                .route("/api/big", get(|h: HeaderMap| async move { json_if_changed(&h, &json!({ "a": "x".repeat(4000) })) }))
                .route("/assets/a.js", get(|| async { "x".repeat(4000) })),
        );
        let mut req = Request::builder().uri(path).header(header::ACCEPT_ENCODING, "gzip, br").extension(caller);
        if let Some(tag) = tag {
            req = req.header(header::IF_NONE_MATCH, tag);
        }
        app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
    }

    fn phone() -> Caller {
        Caller::Tailnet { login: "me".into(), address: "100.64.0.2".into() }
    }

    #[test]
    fn the_policy_names_the_apps_own_sockets_and_no_others() {
        let policy = |host: &str| app_policy(Some(&host.parse().unwrap())).to_str().unwrap().to_string();
        assert!(policy("127.0.0.1:7337").ends_with(" ws://127.0.0.1:7337 wss://127.0.0.1:7337"));
        assert!(policy("[::1]:7337").ends_with(" wss://[::1]:7337"));
        for odd in ["a b", "x; script-src *", "x,y", "*"] {
            assert_eq!(policy(odd), APP_POLICY, "{odd}");
        }
    }

    #[tokio::test]
    async fn compresses_for_other_devices_only() {
        let far = ask("/api/big", phone(), None).await;
        assert_eq!(far.headers()[header::CONTENT_ENCODING], "gzip");
        let near = ask("/api/big", Caller::Local, None).await;
        assert!(near.headers().get(header::CONTENT_ENCODING).is_none());
    }

    /// Reads what `PackedEvents` makes, as a page does.
    struct Window {
        unpacked: flate2::write::DeflateDecoder<Vec<u8>>,
        sum: Crc,
    }

    impl Window {
        fn read(&mut self, piece: &[u8]) -> String {
            let (body, check) = piece.split_at(piece.len() - 4);
            self.unpacked.write_all(body).unwrap();
            self.unpacked.write_all(&[0, 0, 0xff, 0xff]).unwrap();
            self.unpacked.flush().unwrap();
            let line = std::mem::take(self.unpacked.get_mut());
            self.sum.update(&line);
            assert_eq!(check, self.sum.sum().to_be_bytes());
            String::from_utf8(line).unwrap()
        }
    }

    #[test]
    fn packed_events_are_small_and_each_can_be_read_at_once() {
        let mut packed = PackedEvents::new();
        let mut window = Window { unpacked: flate2::write::DeflateDecoder::new(Vec::new()), sum: Crc::new() };
        let (mut plain, mut sent) = (0, 0);
        // The big one doesn't fit into the buffers in between, and the empty one has nothing to pack.
        for (n, words) in [3, 3, 40_000, 3, 0, 3, 3, 3, 3].into_iter().enumerate() {
            let text: String = (0..words).map(|word| format!("{} ", (word + n) * 7919 % 1000)).collect();
            let event = json!({ "thread_id": "thr_1", "project_id": "p_1", "event": { "type": "text_delta", "text": text } }).to_string();
            let piece = packed.add(event.clone()).unwrap();
            assert_eq!(window.read(&piece), format!("{event}\n"));
            if words == 3 && n > 0 {
                plain += event.len();
                sent += piece.len();
            }
        }
        assert!(sent * 3 < plain, "{sent} of {plain} bytes");
    }

    /// Text that can't be packed gets longer, and every length has to fit into the space for the piece.
    #[test]
    fn events_of_any_length_and_content_arrive_unchanged() {
        let mut packed = PackedEvents::new();
        let mut window = Window { unpacked: flate2::write::DeflateDecoder::new(Vec::new()), sum: Crc::new() };
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for n in 0..600 {
            let length = if n % 50 == 0 { random() % 200_000 } else { random() % 300 };
            let of = if n % 3 == 0 { 0x7f - 0x20 } else { 4 };
            let event: String = (0..length).map(|_| char::from(0x20 + (random() % of) as u8)).collect::<String>() + "模型 🙂";
            let piece = packed.add(event.clone()).unwrap();
            assert!(piece.len() < event.len() + event.len() / 100 + 32, "{} for {}", piece.len(), event.len());
            assert!(window.read(&piece) == format!("{event}\n"), "event {n}");
            assert_eq!(packed.past.capacity(), REMEMBERED);
        }
    }

    #[tokio::test]
    async fn an_unchanged_answer_is_not_sent_again() {
        let first = ask("/api/big", Caller::Local, None).await;
        assert_eq!(first.status(), StatusCode::OK);
        let tag = first.headers()[header::ETAG].to_str().unwrap().to_string();
        let again = ask("/api/big", phone(), Some(&tag)).await;
        assert_eq!(again.status(), StatusCode::NOT_MODIFIED);
        let changed = ask("/api/big", Caller::Local, Some("W/\"0\"")).await;
        assert_eq!(changed.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn app_files_are_kept_for_good() {
        let file = ask("/assets/a.js", phone(), None).await;
        assert!(file.headers()[header::CACHE_CONTROL].to_str().unwrap().contains("immutable"));
        let missing = ask("/assets/gone.js", phone(), None).await;
        assert!(missing.headers().get(header::CACHE_CONTROL).is_none());
    }
}
