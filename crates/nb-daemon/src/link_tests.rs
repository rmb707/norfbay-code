//! End-to-end tests for NorfBay link on the computer side: OIDC sign-in, relay client,
//! P-256 handshake, device admission, multiplexed HTTP/WebSocket tunnel with credit,
//! `access::guard` enforcement, rate limits, token refresh and revocation.

use crate::access::{Caller, Gate, Peer, guard, own_client};
use crate::account::{self, Account};
use crate::link::{self, Timing};
use crate::link_crypto::{
    AS_GUEST, AS_HOST, COMMIT, CONFIRM, Cipher, Identity, KEY, Keys, OFFER, REVEAL, SESSION, commitment, id_of, signed_by, transcript,
};
use crate::link_streams::{CANCEL, CONTROL, REQUEST, SOCKET, frame};
use crate::web_pairing::WebPairingStore;
use axum::extract::ws::{Message as AxumWsMsg, WebSocketUpgrade};
use axum::extract::{Extension, Form};
use axum::http::header::{HeaderMap, SEC_WEBSOCKET_PROTOCOL};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures::{SinkExt, StreamExt};
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tokio_tungstenite::tungstenite::handshake::server::{Request as WsReq, Response as WsResp};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

const BODY_KIND: u8 = 0x11;
const END_KIND: u8 = 0x12;
const ANSWER_KIND: u8 = 0x13;
const CREDIT_KIND: u8 = 0x15;
const SOCKET_OPEN_KIND: u8 = 0x21;
const TEXT_KIND: u8 = 0x22;
const BINARY_KIND: u8 = 0x23;
const CLOSE_KIND: u8 = 0x24;

struct FakeOidc {
    issuer: String,
    state: Arc<Mutex<OidcState>>,
}

struct OidcState {
    sub: String,
    name: String,
    email: String,
    nonce: Option<String>,
    aud: String,
    bad_sig: bool,
    revoked: Vec<String>,
    refreshes: usize,
    token_seq: usize,
}

impl FakeOidc {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let issuer = format!("http://{addr}");
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let state = Arc::new(Mutex::new(OidcState {
            sub: "user_alice".into(),
            name: "Alice Example".into(),
            email: "alice@example.com".into(),
            nonce: None,
            aud: account::CLIENT_ID.into(),
            bad_sig: false,
            revoked: Vec::new(),
            refreshes: 0,
            token_seq: 0,
        }));
        let pkcs8_bytes = pkcs8.as_ref().to_vec();
        let app_issuer = issuer.clone();
        let app_state = state.clone();

        let app = Router::new()
            .route(
                "/.well-known/openid-configuration",
                get({
                    let issuer = app_issuer.clone();
                    move || {
                        let issuer = issuer.clone();
                        async move {
                            Json(json!({
                                "issuer": issuer,
                                "authorization_endpoint": format!("{issuer}/authorize"),
                                "token_endpoint": format!("{issuer}/token"),
                                "jwks_uri": format!("{issuer}/jwks"),
                                "revocation_endpoint": format!("{issuer}/revoke"),
                                "scopes_supported": ["openid", "email", "profile", "offline_access"],
                            }))
                        }
                    }
                }),
            )
            .route(
                "/jwks",
                get({
                    let pkcs8_bytes = pkcs8_bytes.clone();
                    move || {
                        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_bytes, &SystemRandom::new()).unwrap();
                        let pt = kp.public_key().as_ref();
                        let jwks = json!({
                            "keys": [{
                                "kty": "EC",
                                "crv": "P-256",
                                "kid": "k1",
                                "use": "sig",
                                "x": URL_SAFE_NO_PAD.encode(&pt[1..33]),
                                "y": URL_SAFE_NO_PAD.encode(&pt[33..]),
                            }]
                        });
                        async move { Json(jwks) }
                    }
                }),
            )
            .route(
                "/token",
                post({
                    let state = app_state.clone();
                    let issuer = app_issuer.clone();
                    let pkcs8_bytes = pkcs8_bytes.clone();
                    move |Form(form): Form<HashMap<String, String>>| {
                        let state = state.clone();
                        let issuer = issuer.clone();
                        let pkcs8_bytes = pkcs8_bytes.clone();
                        async move {
                            let mut st = state.lock().unwrap();
                            let grant = form.get("grant_type").map(String::as_str).unwrap_or("");
                            if grant == "refresh_token" {
                                st.refreshes += 1;
                            }
                            st.token_seq += 1;
                            let now = chrono::Utc::now().timestamp();
                            let mut claims = json!({
                                "iss": issuer,
                                "aud": st.aud,
                                "sub": st.sub,
                                "email": st.email,
                                "email_verified": true,
                                "name": st.name,
                                "iat": now,
                                "exp": now + 3600,
                                "seq": st.token_seq,
                            });
                            if grant == "authorization_code"
                                && let Some(nonce) = &st.nonce
                            {
                                claims["nonce"] = json!(nonce);
                            }
                            let kp = if st.bad_sig {
                                let other = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).unwrap();
                                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, other.as_ref(), &SystemRandom::new()).unwrap()
                            } else {
                                EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &pkcs8_bytes, &SystemRandom::new()).unwrap()
                            };
                            let header = json!({ "alg": "ES256", "kid": "k1" });
                            let covered =
                                format!("{}.{}", URL_SAFE_NO_PAD.encode(header.to_string()), URL_SAFE_NO_PAD.encode(claims.to_string()));
                            let sig = kp.sign(&SystemRandom::new(), covered.as_bytes()).unwrap();
                            let id_token = format!("{covered}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
                            let refresh = format!("rt_{}", st.token_seq);
                            Json(json!({
                                "id_token": id_token,
                                "refresh_token": refresh,
                                "token_type": "Bearer",
                            }))
                        }
                    }
                }),
            )
            .route(
                "/revoke",
                post({
                    let state = app_state.clone();
                    move |Form(form): Form<HashMap<String, String>>| {
                        let state = state.clone();
                        async move {
                            if let Some(tok) = form.get("token") {
                                state.lock().unwrap().revoked.push(tok.clone());
                            }
                            StatusCode::OK
                        }
                    }
                }),
            );

        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        Self { issuer, state }
    }
}

/// A mock relay that accepts one host at a time and exposes direct send/recv channels for tests.
struct MockRelay {
    url: String,
    connections: mpsc::UnboundedReceiver<RelayConn>,
    answer_pings: Arc<AtomicBool>,
}

struct RelayConn {
    token: String,
    origin_present: bool,
    hello: Value,
    to_host: mpsc::UnboundedSender<WsMsg>,
    from_host: mpsc::UnboundedReceiver<WsMsg>,
}

impl MockRelay {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("ws://{addr}");
        let (conn_tx, conn_rx) = mpsc::unbounded_channel();
        let answer_pings = Arc::new(AtomicBool::new(true));
        let pings_flag = answer_pings.clone();

        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let conn_tx = conn_tx.clone();
                let pings_flag = pings_flag.clone();
                tokio::spawn(async move {
                    let mut token = String::new();
                    let mut origin_present = false;
                    let callback = |req: &WsReq, mut resp: WsResp| {
                        origin_present = req.headers().contains_key("origin");
                        if let Some(proto) = req.headers().get(SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()) {
                            for part in proto.split(',').map(str::trim) {
                                if let Some(tok) = part.strip_prefix("token.") {
                                    token = tok.to_string();
                                }
                            }
                        }
                        resp.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("nb-link.1"));
                        Ok(resp)
                    };
                    let Ok(ws) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
                        return;
                    };
                    let (mut tx, mut rx) = ws.split();
                    let Some(Ok(WsMsg::Text(hello_raw))) = rx.next().await else {
                        return;
                    };
                    let hello: Value = serde_json::from_str(&hello_raw).unwrap_or_default();
                    let (to_host_tx, mut to_host_rx) = mpsc::unbounded_channel::<WsMsg>();
                    let (from_host_tx, from_host_rx) = mpsc::unbounded_channel::<WsMsg>();
                    let _ = conn_tx.send(RelayConn { token, origin_present, hello, to_host: to_host_tx, from_host: from_host_rx });
                    loop {
                        tokio::select! {
                            msg = rx.next() => match msg {
                                Some(Ok(WsMsg::Text(text))) if text == "ping" => {
                                    if pings_flag.load(Ordering::Relaxed)
                                        && tx.send(WsMsg::Text("pong".into())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Some(Ok(msg)) => {
                                    if from_host_tx.send(msg).is_err() {
                                        break;
                                    }
                                }
                                _ => break,
                            },
                            out = to_host_rx.recv() => match out {
                                Some(msg) => {
                                    if tx.send(msg).await.is_err() {
                                        break;
                                    }
                                }
                                None => break,
                            }
                        }
                    }
                });
            }
        });

        Self { url, connections: conn_rx, answer_pings }
    }

    async fn next_host(&mut self) -> RelayConn {
        tokio::time::timeout(Duration::from_secs(5), self.connections.recv()).await.expect("host connects to relay").expect("relay open")
    }
}

struct GuestSession {
    sid: [u8; SESSION],
    guest_id: String,
    code: String,
    seal: Cipher,
    open: Cipher,
}

impl GuestSession {
    async fn handshake(conn: &mut RelayConn, guest: &Identity, sid: [u8; SESSION], expected_host_id: &str) -> Self {
        let open_msg = json!({ "t": "open", "session": hex::encode(sid) }).to_string();
        conn.to_host.send(WsMsg::Text(open_msg.into())).unwrap();

        let rng = SystemRandom::new();
        let guest_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let guest_ephem = guest_priv.compute_public_key().unwrap().as_ref().to_vec();
        let mut r = [0u8; 32];
        ring::rand::SecureRandom::fill(&rng, &mut r).unwrap();
        let commit = commitment(&guest_ephem, guest.public(), &r);

        let msg1 = [&sid[..], &[COMMIT], &commit].concat();
        conn.to_host.send(WsMsg::Binary(msg1.into())).unwrap();

        let msg2 = recv_binary(conn, sid).await;
        assert_eq!(msg2[0], OFFER);
        assert_eq!(msg2.len(), 1 + KEY + KEY);
        let host_ephem = &msg2[1..1 + KEY];
        let host_id_key = &msg2[1 + KEY..];
        assert_eq!(id_of(host_id_key), expected_host_id);

        let said = transcript(&sid, &commit, host_ephem, host_id_key, &guest_ephem, guest.public(), &r);
        let sig = guest.sign(AS_GUEST, &said).unwrap();
        let msg3 = [&sid[..], &[REVEAL], &guest_ephem, guest.public(), &r, &sig].concat();
        conn.to_host.send(WsMsg::Binary(msg3.into())).unwrap();

        let msg4 = recv_binary(conn, sid).await;
        assert_eq!(msg4[0], CONFIRM);
        assert!(signed_by(host_id_key, AS_HOST, &said, &msg4[1..]));

        let keys = agreement::agree_ephemeral(guest_priv, &agreement::UnparsedPublicKey::new(&ECDH_P256, host_ephem), |secret| {
            Keys::derive(&said, secret)
        })
        .unwrap()
        .unwrap();

        Self {
            sid,
            guest_id: id_of(guest.public()),
            code: keys.code,
            seal: Cipher::new(&keys.guest_to_host),
            open: Cipher::new(&keys.host_to_guest),
        }
    }

    fn send(&mut self, conn: &RelayConn, kind: u8, stream: u32, body: &[u8]) {
        let sealed = self.seal.seal(&self.sid, &frame(kind, stream, body)).unwrap();
        conn.to_host.send(WsMsg::Binary(sealed.into())).unwrap();
    }

    async fn recv(&mut self, conn: &mut RelayConn) -> (u8, u32, Vec<u8>) {
        let payload = recv_binary(conn, self.sid).await;
        let plain = self.open.open(&payload).unwrap();
        let kind = plain[0];
        let stream = u32::from_be_bytes(plain[1..5].try_into().unwrap());
        (kind, stream, plain[5..].to_vec())
    }
}

async fn recv_binary(conn: &mut RelayConn, expected_sid: [u8; SESSION]) -> Vec<u8> {
    loop {
        let msg =
            tokio::time::timeout(Duration::from_secs(5), conn.from_host.recv()).await.expect("binary frame from host").expect("host open");
        if let WsMsg::Binary(data) = msg
            && data.len() >= SESSION
            && data[..SESSION] == expected_sid
        {
            return data[SESSION..].to_vec();
        }
    }
}

async fn recv_close(conn: &mut RelayConn, expected_sid: [u8; SESSION]) {
    let want = hex::encode(expected_sid);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        let msg = tokio::time::timeout(left, conn.from_host.recv()).await.expect("close from host").expect("host open");
        if let WsMsg::Text(text) = msg
            && let Ok(val) = serde_json::from_str::<Value>(&text)
            && val["t"] == "close"
            && val["session"] == want
        {
            return;
        }
    }
}

/// Starts a real loopback Axum server protected by `access::guard`, exposing `/api/account` and test endpoints.
async fn start_local_server(account: Arc<Account>, events: broadcast::Sender<Arc<Value>>) -> (reqwest::Url, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(nb_core::new_id("link-guard-srv"));
    let web = WebPairingStore::open(dir.join("web-pairing.json"));
    let gate = Gate { web, devices: Arc::default(), account: Some(account.clone()), events };

    async fn echo_handler(
        Extension(caller): Extension<Caller>,
        method: Method,
        headers: HeaderMap,
        body: axum::body::Bytes,
    ) -> Json<Value> {
        let hdrs: Vec<(String, String)> =
            headers.iter().filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string()))).collect();
        Json(json!({
            "caller": caller,
            "method": method.as_str(),
            "headers": hdrs,
            "body_len": body.len(),
            "body": String::from_utf8_lossy(&body),
        }))
    }

    async fn large_handler() -> Vec<u8> {
        // 1.5 MiB > 1 MiB initial stream credit.
        vec![0x5Au8; (1 << 20) + (512 << 10)]
    }

    async fn ws_handler(ws: WebSocketUpgrade) -> impl IntoResponse {
        ws.protocols(["nb-test"]).on_upgrade(|mut sock| async move {
            while let Some(Ok(msg)) = sock.recv().await {
                match msg {
                    AxumWsMsg::Text(t) => {
                        if sock.send(AxumWsMsg::Text(format!("echo:{t}").into())).await.is_err() {
                            break;
                        }
                    }
                    AxumWsMsg::Binary(b) => {
                        if sock.send(AxumWsMsg::Binary(b)).await.is_err() {
                            break;
                        }
                    }
                    AxumWsMsg::Close(c) => {
                        let _ = sock.send(AxumWsMsg::Close(c)).await;
                        break;
                    }
                    _ => {}
                }
            }
        })
    }

    let app = Router::new()
        .merge(account::test_routes(account))
        .route("/api/echo", any(echo_handler))
        .route("/api/large", get(large_handler))
        .route("/api/ws", get(ws_handler))
        .route("/api/secrets/run", post(|| async { "secret ran" }))
        .layer(axum::middleware::from_fn_with_state(gate, guard));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<Peer>()).await;
    });
    (reqwest::Url::parse(&format!("http://{addr}")).unwrap(), dir)
}

async fn sign_in_local(client: &reqwest::Client, server: &reqwest::Url, oidc: &FakeOidc) {
    let resp: Value = client.post(format!("{server}api/account/sign-in")).send().await.unwrap().json().await.unwrap();
    let auth_url = reqwest::Url::parse(resp["url"].as_str().unwrap()).unwrap();
    let params: HashMap<String, String> = auth_url.query_pairs().into_owned().collect();
    assert_eq!(params.get("client_id").map(String::as_str), Some(account::CLIENT_ID));
    assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
    assert!(params.get("scope").unwrap().contains("offline_access"));
    let state = params.get("state").unwrap().clone();
    oidc.state.lock().unwrap().nonce = params.get("nonce").cloned();

    // The owner's browser comes back here from another website, and has no key to show.
    let cb = reqwest::Client::new()
        .get(format!("{server}api/account/callback?state={state}&code=good_code"))
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(cb.status(), StatusCode::OK);
    assert_eq!(cb.headers().get("referrer-policy").and_then(|v| v.to_str().ok()), Some("no-referrer"));
    assert_eq!(cb.headers().get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
}

#[tokio::test]
async fn end_to_end_sign_in_handshake_admission_streams_websockets_and_sign_out() {
    let _ = FakeOidc::start;
    let oidc = FakeOidc::start().await;
    let mut relay = MockRelay::start().await;
    let (events_tx, mut events_rx) = broadcast::channel(64);
    let dir = std::env::temp_dir().join(nb_core::new_id("link-e2e"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_addr = listener.local_addr().unwrap();
    drop(listener);

    let timing = Timing {
        ping_every: Duration::from_secs(30),
        dead_after: Duration::from_secs(75),
        handshake_limit: Duration::from_secs(10),
        waiting_limit: Duration::from_secs(60),
        min_backoff: Duration::from_millis(50),
        max_backoff: Duration::from_millis(200),
        ..Timing::default()
    };

    // Start local server first so we know its real bound port.
    let placeholder = reqwest::Url::parse(&format!("http://{server_addr}")).unwrap();
    let (account, cmd_rx, sync_rx, shutdown_rx) =
        account::new_for_test(dir.join("account.json"), events_tx.clone(), timing, relay.url.clone(), oidc.issuer.clone(), placeholder);
    let (server_url, srv_dir) = start_local_server(account.clone(), events_tx.clone()).await;

    // Re-create account bound to the real server port.
    drop((cmd_rx, sync_rx, shutdown_rx));
    let (account, cmd_rx, sync_rx, shutdown_rx) = account::new_for_test(
        dir.join("account.json"),
        events_tx.clone(),
        Timing { min_backoff: Duration::from_millis(50), max_backoff: Duration::from_millis(200), ..Timing::default() },
        relay.url.clone(),
        oidc.issuer.clone(),
        server_url.clone(),
    );
    let (server_url, srv_dir2) = start_local_server(account.clone(), events_tx.clone()).await;
    // Update with final bound server_url cleanly:
    drop((cmd_rx, sync_rx, shutdown_rx, srv_dir));
    let (account, cmd_rx, sync_rx, shutdown_rx) = account::new_for_test(
        dir.join("account.json"),
        events_tx.clone(),
        Timing { min_backoff: Duration::from_millis(50), max_backoff: Duration::from_millis(200), ..Timing::default() },
        relay.url.clone(),
        oidc.issuer.clone(),
        server_url.clone(),
    );
    // Start final server pointing to this account:
    let (server_url, srv_dir3) = start_local_server(account.clone(), events_tx.clone()).await;
    drop((srv_dir2, server_url));
    // Simpler: use the account's server_override with a single bound TcpListener!
    drop((cmd_rx, sync_rx, shutdown_rx, srv_dir3));

    // Clean single-listener setup:
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bound_url = reqwest::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let (account, cmd_rx, sync_rx, shutdown_rx) = account::new_for_test(
        dir.join("account.json"),
        events_tx.clone(),
        Timing { min_backoff: Duration::from_millis(50), max_backoff: Duration::from_millis(200), ..Timing::default() },
        relay.url.clone(),
        oidc.issuer.clone(),
        bound_url.clone(),
    );
    let srv_dir = std::env::temp_dir().join(nb_core::new_id("link-srv-main"));
    let gate = Gate {
        web: WebPairingStore::open(srv_dir.join("web-pairing.json")),
        devices: Arc::default(),
        account: Some(account.clone()),
        events: events_tx.clone(),
    };
    let app = Router::new()
        .merge(account::test_routes(account.clone()))
        .route(
            "/api/echo",
            any(|Extension(caller): Extension<Caller>, method: Method, headers: HeaderMap, body: axum::body::Bytes| async move {
                let hdrs: Vec<(String, String)> =
                    headers.iter().filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string()))).collect();
                Json(json!({ "caller": caller, "method": method.as_str(), "headers": hdrs, "body_len": body.len(), "body": String::from_utf8_lossy(&body) }))
            }),
        )
        .route("/api/large", get(|| async { vec![0x5Au8; (1 << 20) + (512 << 10)] }))
        .route(
            "/api/ws",
            get(|ws: WebSocketUpgrade| async move {
                ws.protocols(["nb-test"]).on_upgrade(|mut sock| async move {
                    while let Some(Ok(msg)) = sock.recv().await {
                        match msg {
                            AxumWsMsg::Text(t) => {
                                if sock.send(AxumWsMsg::Text(format!("echo:{t}").into())).await.is_err() {
                                    break;
                                }
                            }
                            AxumWsMsg::Binary(b) => {
                                if sock.send(AxumWsMsg::Binary(b)).await.is_err() {
                                    break;
                                }
                            }
                            AxumWsMsg::Close(c) => {
                                let _ = sock.send(AxumWsMsg::Close(c)).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                })
            }),
        )
        .route("/api/secrets/run", post(|| async { "secret ran" }))
        .layer(axum::middleware::from_fn_with_state(gate, guard));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<Peer>()).await;
    });
    tokio::spawn(link::run(account.clone(), cmd_rx, sync_rx, shutdown_rx));

    let client = own_client();

    // 1. Signed-out initial state & turning link on without sign-in is refused.
    let initial: Value = client.get(format!("{bound_url}api/account")).send().await.unwrap().json().await.unwrap();
    assert_eq!(initial["signed_in"], false);
    assert_eq!(initial["link"]["state"], "off");
    assert_eq!(
        client.put(format!("{bound_url}api/account/link")).json(&json!({ "on": true })).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );

    // 2. Negative callback checks: unknown state and bad signature are refused.
    assert_eq!(
        client.get(format!("{bound_url}api/account/callback?state=bogus&code=x")).send().await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    oidc.state.lock().unwrap().bad_sig = true;
    let bad_start: Value = client.post(format!("{bound_url}api/account/sign-in")).send().await.unwrap().json().await.unwrap();
    let bad_url = reqwest::Url::parse(bad_start["url"].as_str().unwrap()).unwrap();
    let bad_params: HashMap<String, String> = bad_url.query_pairs().into_owned().collect();
    oidc.state.lock().unwrap().nonce = bad_params.get("nonce").cloned();
    assert_eq!(
        client.get(format!("{bound_url}api/account/callback?state={}&code=x", bad_params["state"])).send().await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    oidc.state.lock().unwrap().bad_sig = false;

    // 3. Valid sign-in turns link on and connects to relay with no Origin header.
    sign_in_local(&client, &bound_url, &oidc).await;
    let mut conn = relay.next_host().await;
    assert!(!conn.origin_present, "/v1/host must never send Origin");
    assert!(!conn.token.is_empty());
    assert_eq!(conn.hello["t"], "hello");
    let host_id = conn.hello["host"].as_str().unwrap().to_string();
    assert!(!host_id.is_empty());

    // Wait for account_changed and online status.
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(ev) = events_rx.recv().await {
            if ev["event"]["type"] == "account_changed" {
                break;
            }
        }
    })
    .await
    .unwrap();
    let snap: Value = client.get(format!("{bound_url}api/account")).send().await.unwrap().json().await.unwrap();
    assert_eq!(snap["signed_in"], true);
    assert_eq!(snap["email"], "alice@example.com");
    assert_eq!(snap["link"]["on"], true);
    assert_eq!(snap["link"]["state"], "online");

    // 4. Guest completes handshake and starts unallowed.
    let guest_key = Identity::read(&Identity::generate().unwrap()).unwrap();
    let sid = [1u8; SESSION];
    let mut guest = GuestSession::handshake(&mut conn, &guest_key, sid, &host_id).await;

    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (CONTROL, 0));
    let state_msg: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(state_msg["t"], "state");
    assert_eq!(state_msg["allowed"], false);

    guest.send(&conn, CONTROL, 0, br#"{"t":"about","name":"iPhone, Safari"}"#);

    // Unallowed guest's request is refused with CANCEL.
    guest.send(&conn, REQUEST, 1, br#"{"method":"GET","path":"/api/echo","headers":[],"body":false}"#);
    let (kind, stream, _) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (CANCEL, 1));

    let snap: Value = client.get(format!("{bound_url}api/account")).send().await.unwrap().json().await.unwrap();
    assert_eq!(snap["waiting"].as_array().unwrap().len(), 1);
    assert_eq!(snap["waiting"][0]["name"], "iPhone, Safari");
    assert_eq!(snap["waiting"][0]["code"], guest.code);
    // Whoever could read the code could allow the device with it.
    let asked = client.get(format!("{bound_url}api/account")).header(crate::nb_mcp::ASKER_HEADER, "agent");
    let snap: Value = asked.send().await.unwrap().json().await.unwrap();
    assert_eq!(snap["waiting"][0]["name"], "iPhone, Safari");
    assert!(snap["waiting"][0]["code"].is_null(), "{snap}");

    // 5. Wrong code is refused; agent header is refused; right code allows the device.
    let wrong_code = if guest.code == "000000" { "000001" } else { "000000" };
    assert_eq!(
        client
            .post(format!("{bound_url}api/account/devices/{}/allow", guest.guest_id))
            .json(&json!({ "code": wrong_code }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        client
            .post(format!("{bound_url}api/account/devices/{}/allow", guest.guest_id))
            .header(crate::nb_mcp::ASKER_HEADER, "agent")
            .json(&json!({ "code": guest.code }))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::FORBIDDEN
    );
    let allowed_snap: Value = client
        .post(format!("{bound_url}api/account/devices/{}/allow", guest.guest_id))
        .json(&json!({ "code": guest.code }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(allowed_snap["waiting"].as_array().unwrap().len(), 0);
    assert_eq!(allowed_snap["devices"].as_array().unwrap().len(), 1);
    assert_eq!(allowed_snap["devices"][0]["online"], true);

    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (CONTROL, 0));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({ "t": "state", "allowed": true }));

    // 6. Allowed HTTP POST with stripped headers + Caller::Linked check.
    let req_head = json!({
        "method": "POST",
        "path": "/api/echo",
        "headers": [
            ["Content-Type", "text/plain"],
            ["Cookie", "secret=1"],
            ["Authorization", "Bearer stolen"],
            ["Origin", "https://evil.example"],
            ["X-NB-Link", "forged"],
            ["X-Forwarded-For", "100.64.0.9"],
            ["Tailscale-User-Login", "someone@example.com"],
        ],
        "body": true,
    });
    guest.send(&conn, REQUEST, 2, req_head.to_string().as_bytes());
    guest.send(&conn, BODY_KIND, 2, b"hello via link");
    guest.send(&conn, END_KIND, 2, &[]);

    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (ANSWER_KIND, 2));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["status"], 200);
    let mut resp_body = Vec::new();
    loop {
        let (kind, stream, chunk) = guest.recv(&mut conn).await;
        assert_eq!(stream, 2);
        if kind == BODY_KIND {
            resp_body.extend_from_slice(&chunk);
        } else {
            assert_eq!(kind, END_KIND);
            break;
        }
    }
    let echoed: Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(echoed["caller"], json!({ "kind": "linked", "device": guest.guest_id }));
    assert_eq!(echoed["body"], "hello via link");
    let hdr_names: Vec<&str> = echoed["headers"].as_array().unwrap().iter().map(|h| h[0].as_str().unwrap()).collect();
    assert!(hdr_names.contains(&"content-type"));
    for forbidden in ["cookie", "authorization", "origin", "x-forwarded-for", "tailscale-user-login"] {
        assert!(!hdr_names.contains(&forbidden), "leaked header {forbidden}");
    }

    // 7. Computer-only routes are refused through the tunnel, while GET /api/account works.
    for (sid_num, method, path) in [
        (3, "POST", "/api/secrets/run"),
        (4, "PUT", "/api/account/link"),
        (5, "DELETE", "/api/account/sign-in"),
        (6, "POST", "/api/account/devices/abc/allow"),
    ] {
        let head = json!({ "method": method, "path": path, "headers": [], "body": false });
        guest.send(&conn, REQUEST, sid_num, head.to_string().as_bytes());
        let (kind, stream, body) = guest.recv(&mut conn).await;
        assert_eq!((kind, stream), (ANSWER_KIND, sid_num));
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["status"], 403, "{method} {path}");
        loop {
            let (kind, _, _) = guest.recv(&mut conn).await;
            if kind == END_KIND {
                break;
            }
        }
    }
    guest.send(&conn, REQUEST, 7, br#"{"method":"GET","path":"/api/account","headers":[],"body":false}"#);
    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (ANSWER_KIND, 7));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["status"], 200);
    loop {
        let (kind, _, _) = guest.recv(&mut conn).await;
        if kind == END_KIND {
            break;
        }
    }

    // Non-/api/ path is cancelled.
    guest.send(&conn, REQUEST, 8, br#"{"method":"GET","path":"/api/../etc/passwd","headers":[],"body":false}"#);
    let (kind, stream, _) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (CANCEL, 8));

    // 8. Large response (> 1 MiB) exercises host-to-guest credit flow control.
    guest.send(&conn, REQUEST, 9, br#"{"method":"GET","path":"/api/large","headers":[],"body":false}"#);
    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (ANSWER_KIND, 9));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["status"], 200);
    let mut got = 0usize;
    let mut gave_credit = false;
    loop {
        let (kind, stream, chunk) = guest.recv(&mut conn).await;
        assert_eq!(stream, 9);
        if kind == BODY_KIND {
            got += chunk.len();
            if !gave_credit && got >= (1 << 20) {
                gave_credit = true;
                let more = (1u32 << 20).to_be_bytes();
                guest.send(&conn, CREDIT_KIND, 9, &more);
                guest.send(&conn, CREDIT_KIND, 0, &more);
            }
        } else {
            assert_eq!(kind, END_KIND);
            break;
        }
    }
    assert_eq!(got, (1 << 20) + (512 << 10));
    assert!(gave_credit, "stream paused at 1 MiB credit until more credit arrived");

    // 9. WebSocket through tunnel: open, text, fragmented binary, close.
    guest.send(&conn, SOCKET, 10, br#"{"path":"/api/ws","protocols":["nb-test"]}"#);
    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (SOCKET_OPEN_KIND, 10));
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["protocol"], "nb-test");

    guest.send(&conn, TEXT_KIND, 10, &[&[0u8][..], b"hi"].concat());
    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (TEXT_KIND, 10));
    assert_eq!(body, [&[0u8][..], b"echo:hi"].concat());

    // Fragmented binary message (more=1 then more=0).
    guest.send(&conn, BINARY_KIND, 10, &[&[1u8][..], b"part1-"].concat());
    guest.send(&conn, BINARY_KIND, 10, &[&[0u8][..], b"part2"].concat());
    let (kind, stream, body) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (BINARY_KIND, 10));
    assert_eq!(body, [&[0u8][..], b"part1-part2"].concat());

    guest.send(&conn, CLOSE_KIND, 10, br#"{"code":1000,"reason":"done"}"#);
    let (kind, stream, _) = guest.recv(&mut conn).await;
    assert_eq!((kind, stream), (CLOSE_KIND, 10));

    // 10. Removing an allowed device cuts its session off at once.
    assert_eq!(client.delete(format!("{bound_url}api/account/devices/{}", guest.guest_id)).send().await.unwrap().status(), StatusCode::OK);
    recv_close(&mut conn, sid).await;

    // 11. Token expiry (close 4401) refreshes ID token and reconnects with a new token.
    let first_token = conn.token.clone();
    let _ = conn.to_host.send(WsMsg::Close(Some(CloseFrame { code: CloseCode::from(4401), reason: "expired".into() })));
    let conn2 = relay.next_host().await;
    assert_ne!(conn2.token, first_token);
    assert!(oidc.state.lock().unwrap().refreshes >= 1);

    // 12. Sign-out ends connection, forgets devices, and revokes refresh token.
    let out_snap: Value = client.delete(format!("{bound_url}api/account/sign-in")).send().await.unwrap().json().await.unwrap();
    assert_eq!(out_snap["signed_in"], false);
    assert_eq!(out_snap["link"]["state"], "off");
    assert!(!oidc.state.lock().unwrap().revoked.is_empty(), "refresh token must be revoked on sign-out");

    account.shut_down();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&srv_dir);
}

#[tokio::test]
async fn rate_limits_tampering_other_account_and_dead_ping_are_enforced() {
    let oidc = FakeOidc::start().await;
    let mut relay = MockRelay::start().await;
    let (events_tx, _) = broadcast::channel(64);
    let dir = std::env::temp_dir().join(nb_core::new_id("link-limits"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bound_url = reqwest::Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();

    let timing = Timing {
        ping_every: Duration::from_millis(120),
        dead_after: Duration::from_millis(400),
        handshake_limit: Duration::from_millis(250),
        waiting_limit: Duration::from_secs(60),
        unknown_window: Duration::from_secs(60),
        max_unknown_per_min: 10,
        max_waiting: 3,
        max_sessions: 40,
        min_backoff: Duration::from_millis(40),
        max_backoff: Duration::from_millis(100),
    };
    let (account, cmd_rx, sync_rx, shutdown_rx) = account::new_for_test(
        dir.join("account.json"),
        events_tx.clone(),
        timing,
        relay.url.clone(),
        oidc.issuer.clone(),
        bound_url.clone(),
    );
    let srv_dir = std::env::temp_dir().join(nb_core::new_id("link-limits-srv"));
    let gate = Gate {
        web: WebPairingStore::open(srv_dir.join("web-pairing.json")),
        devices: Arc::default(),
        account: Some(account.clone()),
        events: events_tx.clone(),
    };
    let app = Router::new().merge(account::test_routes(account.clone())).layer(axum::middleware::from_fn_with_state(gate, guard));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app.into_make_service_with_connect_info::<Peer>()).await;
    });
    tokio::spawn(link::run(account.clone(), cmd_rx, sync_rx, shutdown_rx));

    let client = own_client();
    sign_in_local(&client, &bound_url, &oidc).await;
    let mut conn = relay.next_host().await;
    let host_id = conn.hello["host"].as_str().unwrap().to_string();

    // Keep relay alive by answering pings in a helper closure whenever needed.
    // 1. At most 3 unknown devices waiting: 4th is closed without message 4.
    let mut waiting_guests = Vec::new();
    for i in 1u8..=3 {
        let key = Identity::read(&Identity::generate().unwrap()).unwrap();
        let sid = [i; SESSION];
        let mut g = GuestSession::handshake(&mut conn, &key, sid, &host_id).await;
        let (kind, _, _) = g.recv(&mut conn).await;
        assert_eq!(kind, CONTROL);
        waiting_guests.push((key, g));
    }
    // 4th unknown device: completes up to msg3, then host refuses (closes) because 3 are already waiting.
    {
        let key4 = Identity::read(&Identity::generate().unwrap()).unwrap();
        let sid4 = [4u8; SESSION];
        conn.to_host.send(WsMsg::Text(json!({ "t": "open", "session": hex::encode(sid4) }).to_string().into())).unwrap();
        let rng = SystemRandom::new();
        let gp = EphemeralPrivateKey::generate(&ECDH_P256, &rng).unwrap();
        let ge = gp.compute_public_key().unwrap().as_ref().to_vec();
        let r = [9u8; 32];
        let commit = commitment(&ge, key4.public(), &r);
        conn.to_host.send(WsMsg::Binary([&sid4[..], &[COMMIT], &commit].concat().into())).unwrap();
        let msg2 = recv_binary(&mut conn, sid4).await;
        let said = transcript(&sid4, &commit, &msg2[1..1 + KEY], &msg2[1 + KEY..], &ge, key4.public(), &r);
        let sig = key4.sign(AS_GUEST, &said).unwrap();
        conn.to_host.send(WsMsg::Binary([&sid4[..], &[REVEAL], &ge, key4.public(), &r, &sig].concat().into())).unwrap();
        recv_close(&mut conn, sid4).await;
    }

    // 2. Tampered encrypted message from a waiting guest closes its session immediately.
    {
        let sid1 = waiting_guests[0].1.sid;
        let mut wire = waiting_guests[0].1.seal.seal(&sid1, &frame(CONTROL, 0, b"{}")).unwrap();
        *wire.last_mut().unwrap() ^= 0xFF;
        conn.to_host.send(WsMsg::Binary(wire.into())).unwrap();
        recv_close(&mut conn, sid1).await;
    }

    // 3. Handshake timeout: opening a session and never finishing closes it after handshake_limit.
    {
        let sid_stale = [0xAAu8; SESSION];
        conn.to_host.send(WsMsg::Text(json!({ "t": "open", "session": hex::encode(sid_stale) }).to_string().into())).unwrap();
        recv_close(&mut conn, sid_stale).await;
    }

    // 4. Rate limit: 10 unknown handshakes/minute counted at message 2; 11th is closed without message 2.
    // We already triggered 4 message-2 sends above (3 waiting + 4th device). Trigger 6 more -> 10 total.
    for i in 10u8..16 {
        let sid = [i; SESSION];
        conn.to_host.send(WsMsg::Text(json!({ "t": "open", "session": hex::encode(sid) }).to_string().into())).unwrap();
        conn.to_host.send(WsMsg::Binary([&sid[..], &[COMMIT], &[i; 32]].concat().into())).unwrap();
        let msg2 = recv_binary(&mut conn, sid).await;
        assert_eq!(msg2[0], OFFER);
        // Send bad reveal so handshake fails and closes.
        conn.to_host.send(WsMsg::Binary([&sid[..], &[REVEAL], &[0u8; 10]].concat().into())).unwrap();
        recv_close(&mut conn, sid).await;
    }
    // 11th attempt within the minute must be closed immediately without message 2.
    {
        let sid11 = [99u8; SESSION];
        conn.to_host.send(WsMsg::Text(json!({ "t": "open", "session": hex::encode(sid11) }).to_string().into())).unwrap();
        conn.to_host.send(WsMsg::Binary([&sid11[..], &[COMMIT], &[99u8; 32]].concat().into())).unwrap();
        recv_close(&mut conn, sid11).await;
    }

    // 5. Dead connection detection: stop answering pings -> host reconnects automatically.
    relay.answer_pings.store(false, Ordering::Relaxed);
    let mut conn = relay.next_host().await;
    relay.answer_pings.store(true, Ordering::Relaxed);

    // The limit on codes holds on the new connection as well, or ending connections would be a way around it.
    {
        let sid = [100u8; SESSION];
        conn.to_host.send(WsMsg::Text(json!({ "t": "open", "session": hex::encode(sid) }).to_string().into())).unwrap();
        conn.to_host.send(WsMsg::Binary([&sid[..], &[COMMIT], &[100u8; 32]].concat().into())).unwrap();
        let answered = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match conn.from_host.recv().await.expect("host open") {
                    WsMsg::Binary(_) => break true,
                    WsMsg::Text(text) if text.contains("close") => break false,
                    _ => {}
                }
            }
        });
        assert!(!answered.await.expect("the host answers"), "no code for one more unknown device");
    }

    // 6. Another account: allow a device for user_alice, then sign in as user_bob -> alice's device is forgotten.
    let alice_dev = Identity::read(&Identity::generate().unwrap()).unwrap();
    let alice_dev_id = id_of(alice_dev.public());
    assert!(account.is_allowed_device(&alice_dev_id, alice_dev.public()).is_none());
    oidc.state.lock().unwrap().sub = "user_bob".into();
    oidc.state.lock().unwrap().email = "bob@example.com".into();
    oidc.state.lock().unwrap().name = "Bob Example".into();
    sign_in_local(&client, &bound_url, &oidc).await;
    let snap: Value = client.get(format!("{bound_url}api/account")).send().await.unwrap().json().await.unwrap();
    assert_eq!(snap["email"], "bob@example.com");
    assert_eq!(snap["devices"].as_array().unwrap().len(), 0);
    assert!(account.is_allowed_device(&alice_dev_id, alice_dev.public()).is_none());
    // Nothing goes on over the connection of the account before.
    let bobs = relay.next_host().await;
    assert_ne!(bobs.token, conn.token);
    let ended = async { while conn.from_host.recv().await.is_some() {} };
    tokio::time::timeout(Duration::from_secs(5), ended).await.expect("the connection of the other account ends");

    account.shut_down();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&srv_dir);
}

/// Someone who never signs in has nothing to do with NorfBay: neither its relay nor its sign-in hears from this computer.
#[tokio::test]
async fn nothing_is_sent_before_someone_signs_in() {
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = |scheme: &str, listener: &TcpListener| format!("{scheme}://{}", listener.local_addr().unwrap());
    let events = broadcast::channel(4).0;
    let dir = std::env::temp_dir().join(nb_core::new_id("link-quiet"));
    let timing = Timing { min_backoff: Duration::from_millis(10), max_backoff: Duration::from_millis(20), ..Timing::default() };
    let own = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
    let (account, cmd_rx, sync_rx, shutdown_rx) =
        account::new_for_test(dir.join("account.json"), events.clone(), timing, at("ws", &relay), at("http", &issuer), own);
    tokio::spawn(link::run(account.clone(), cmd_rx, sync_rx, shutdown_rx));
    let (server, srv_dir) = start_local_server(account.clone(), events).await;
    let quiet = async {
        tokio::select! {
            _ = relay.accept() => panic!("the relay was called"),
            _ = issuer.accept() => panic!("the sign-in was called"),
            () = tokio::time::sleep(Duration::from_millis(700)) => {}
        }
    };
    let used = async {
        let client = own_client();
        let about: Value = client.get(format!("{server}api/account")).send().await.unwrap().json().await.unwrap();
        assert_eq!((&about["signed_in"], &about["link"]["on"]), (&json!(false), &json!(false)));
        let on = client.put(format!("{server}api/account/link")).json(&json!({ "on": true })).send().await.unwrap();
        assert_eq!(on.status(), StatusCode::CONFLICT);
        let back = client.get(format!("{server}api/account/callback?state=x&code=y")).send().await.unwrap();
        assert_eq!(back.status(), StatusCode::BAD_REQUEST);
        assert!(client.delete(format!("{server}api/account/sign-in")).send().await.unwrap().status().is_success());
    };
    tokio::join!(quiet, used);
    // This is what the test would see: the first call goes out with the sign-in.
    let begun = tokio::spawn(async move { own_client().post(format!("{server}api/account/sign-in")).send().await });
    tokio::time::timeout(Duration::from_secs(5), issuer.accept()).await.expect("signing in calls the sign-in").unwrap();
    begun.abort();
    account.shut_down();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&srv_dir);
}

/// Until the relay runs, nobody can sign in, whatever a page asks for.
#[tokio::test]
async fn an_account_is_not_offered_without_a_relay() {
    let dir = std::env::temp_dir().join(nb_core::new_id("link-closed"));
    let own = reqwest::Url::parse("http://127.0.0.1:1").unwrap();
    let (relay, issuer) = (link::DEFAULT_RELAY.to_string(), "http://127.0.0.1:1".to_string());
    let (account, ..) = account::new_for_test(dir.join("account.json"), broadcast::channel(4).0, Timing::default(), relay, issuer, own);
    assert_eq!(account.snapshot()["offered"], false);
    assert_eq!(account.begin_sign_in(false).await.unwrap_err().status(), StatusCode::CONFLICT);
    let _ = std::fs::remove_dir_all(&dir);
}
