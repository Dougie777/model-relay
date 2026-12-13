use std::collections::HashMap;
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use futures::{SinkExt, StreamExt};
use relay::app::{build_router, AppState, Config};
use relay::owners::Registry;
use relay::protocol::{PROTOCOL, ServerFrame, WorkerFrame};
use relay::scheduling::RelayCore;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{connect_async, tungstenite::Message};

fn temp_path(tag: &str) -> std::path::PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("model-relay-e2e-{tag}-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

struct Server {
    port: u16,
    path: std::path::PathBuf,
}

async fn start_server(tag: &str, owners: &[(&str, &str)]) -> Server {
    let path = temp_path(tag);
    let registry = Arc::new(Registry::open(&path).unwrap());
    for (name, password) in owners {
        registry.create(name, password).unwrap();
    }
    let keys = Arc::new(relay::keys::KeyRegistry::open(temp_path(&format!("{tag}-keys"))).unwrap());
    let usage = Arc::new(relay::usage::UsageStore::open(temp_path(&format!("{tag}-usage"))).unwrap());
    let state = AppState::new(
        RelayCore::new(usage.clone()),
        registry,
        keys,
        usage,
        Config { dashboard_password: "dashboard-password-123".to_string(), api_token: None },
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, build_router(state)).await.unwrap();
    });
    Server { port, path }
}

#[allow(clippy::too_many_arguments)]
async fn fake_worker(url: String, bearer: String, owner: String, name: String,
                     models: Vec<String>, contexts: HashMap<String, u64>, content: String,
                     ready: mpsc::Sender<()>) {
    fake_worker_vision(url, bearer, owner, name, models, contexts, HashMap::new(), content, ready)
        .await
}

#[allow(clippy::too_many_arguments)]
async fn fake_worker_vision(url: String, bearer: String, owner: String, name: String,
                     models: Vec<String>, contexts: HashMap<String, u64>,
                     vision: HashMap<String, bool>, content: String,
                     ready: mpsc::Sender<()>) {
    let mut request = url.into_client_request().unwrap();
    request.headers_mut().insert("Authorization",
        HeaderValue::from_str(&format!("Bearer {bearer}")).unwrap());
    let Ok((mut ws, _response)) = connect_async(request).await else { return };

    let register = WorkerFrame::Register { protocol: PROTOCOL, owner, name, slots: 2, models,
                                           contexts, vision };
    if ws.send(Message::text(serde_json::to_string(&register).unwrap())).await.is_err() {
        return;
    }
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                if let Ok(ServerFrame::Registered { .. }) = serde_json::from_str::<ServerFrame>(&text) {
                    break;
                }
            }
            Some(Ok(Message::Close(_))) | None => return,
            _ => {}
        }
    }
    let _ = ready.send(()).await;

    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                let Ok(ServerFrame::Job { id, body }) = serde_json::from_str::<ServerFrame>(&text) else {
                    continue;
                };
                let completion = serde_json::json!({
                    "id": format!("chatcmpl-{id}"),
                    "model": body.get("model").cloned().unwrap_or(serde_json::Value::Null),
                    "choices": [{ "index": 0, "message": { "role": "assistant", "content": content.clone() },
                                  "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": 5, "completion_tokens": 10, "total_tokens": 15 },
                });
                let payload = serde_json::to_string(&completion).unwrap();
                let frames = [
                    WorkerFrame::Headers { id: id.clone(), status: 200,
                        content_type: "application/json".to_string() },
                    WorkerFrame::Chunk { id: id.clone(), data: STANDARD.encode(payload.as_bytes()) },
                    WorkerFrame::Stats { id: id.clone(), tokens: 10, seconds: 1.0,
                                         prompt_tokens: Some(5), cached_tokens: None },
                    WorkerFrame::End { id: id.clone() },
                ];
                for frame in frames {
                    if ws.send(Message::text(serde_json::to_string(&frame).unwrap())).await.is_err() {
                        return;
                    }
                }
            }
            Some(Ok(Message::Ping(payload))) => {
                if ws.send(Message::Pong(payload)).await.is_err() {
                    return;
                }
            }
            Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
            Some(Ok(_)) => {}
        }
    }
}

#[tokio::test]
async fn routes_chat_to_owner_worker() {
    let server = start_server("chat", &[("alice", "alice-password-123")]).await;
    let (ready_tx, mut ready_rx) = mpsc::channel::<()>(1);
    let worker = tokio::spawn(fake_worker(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "alice-password-123".to_string(), "alice".to_string(), "w1".to_string(),
        vec!["test-model".to_string()], HashMap::new(), "hello from w1".to_string(), ready_tx,
    ));
    ready_rx.recv().await.unwrap();

    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://127.0.0.1:{}/v1/chat/completions", server.port))
        .bearer_auth("alice-password-123")
        .json(&serde_json::json!({
            "model": "test-model",
            "messages": [{ "role": "user", "content": "hi" }],
            "stream": false,
        }))
        .send().await.unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "hello from w1");

    worker.abort();
    let _ = std::fs::remove_file(&server.path);
}

#[tokio::test]
async fn vision_requests_route_to_vision_capable_worker() {
    let server = start_server("vision", &[("alice", "alice-password-1")]).await;
    let (t_tx, mut t_rx) = mpsc::channel::<()>(1);
    let (v_tx, mut v_rx) = mpsc::channel::<()>(1);
    // Text-only worker registered first so naive ranking would prefer it.
    let w_text = tokio::spawn(fake_worker(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "alice-password-1".to_string(), "alice".to_string(), "text-w".to_string(),
        vec!["vis-model".to_string()], HashMap::new(), "text-only reply".to_string(), t_tx));
    let mut vision_map = HashMap::new();
    vision_map.insert("vis-model".to_string(), true);
    let w_vision = tokio::spawn(fake_worker_vision(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "alice-password-1".to_string(), "alice".to_string(), "vision-w".to_string(),
        vec!["vis-model".to_string()], HashMap::new(), vision_map,
        "vision reply".to_string(), v_tx));
    t_rx.recv().await.unwrap();
    v_rx.recv().await.unwrap();

    let client = reqwest::Client::new();
    // Plain text request: either worker may serve it.
    let text_body = chat_completion(server.port, "alice-password-1", "vis-model").await;
    assert!(text_body["choices"][0]["message"]["content"].as_str().is_some());

    // Image request: must land on the vision-capable worker only.
    let response = client
        .post(format!("http://127.0.0.1:{}/v1/chat/completions", server.port))
        .bearer_auth("alice-password-1")
        .json(&serde_json::json!({
            "model": "vis-model",
            "messages": [{ "role": "user", "content": [
                { "type": "text", "text": "what is this?" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAA" } },
            ] }],
            "stream": false,
        }))
        .send().await.unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "vision reply");

    // A vision request when NO worker supports vision => 503 no_vision_worker.
    let w_text2 = tokio::spawn(fake_worker(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "alice-password-1".to_string(), "alice".to_string(), "text-w2".to_string(),
        vec!["other-model".to_string()], HashMap::new(), "x".to_string(),
        mpsc::channel::<()>(1).0));
    let response = client
        .post(format!("http://127.0.0.1:{}/v1/chat/completions", server.port))
        .bearer_auth("alice-password-1")
        .json(&serde_json::json!({
            "model": "other-model",
            "messages": [{ "role": "user", "content": [
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAA" } },
            ] }],
            "stream": false,
        }))
        .send().await.unwrap();
    assert_eq!(response.status(), 503);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["error"]["code"], "no_vision_worker");

    w_text.abort();
    w_vision.abort();
    w_text2.abort();
    let _ = std::fs::remove_file(&server.path);
}

#[tokio::test]
async fn owner_requests_use_own_worker() {
    let server = start_server("priority",
        &[("alice", "alice-password-1"), ("bob", "bob-password-1")]).await;
    let (a_tx, mut a_rx) = mpsc::channel::<()>(1);
    let (b_tx, mut b_rx) = mpsc::channel::<()>(1);
    let w_alice = tokio::spawn(fake_worker(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "alice-password-1".to_string(), "alice".to_string(), "alice-w".to_string(),
        vec!["shared-model".to_string()], HashMap::new(), "alice-machine".to_string(), a_tx));
    let w_bob = tokio::spawn(fake_worker(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "bob-password-1".to_string(), "bob".to_string(), "bob-w".to_string(),
        vec!["shared-model".to_string()], HashMap::new(), "bob-machine".to_string(), b_tx));
    a_rx.recv().await.unwrap();
    b_rx.recv().await.unwrap();

    let alice_body = chat_completion(server.port, "alice-password-1", "shared-model").await;
    assert_eq!(alice_body["choices"][0]["message"]["content"], "alice-machine");
    let bob_body = chat_completion(server.port, "bob-password-1", "shared-model").await;
    assert_eq!(bob_body["choices"][0]["message"]["content"], "bob-machine");

    w_alice.abort();
    w_bob.abort();
    let _ = std::fs::remove_file(&server.path);
}

async fn chat_completion(port: u16, bearer: &str, model: &str) -> serde_json::Value {
    reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .bearer_auth(bearer)
        .json(&serde_json::json!({
            "model": model,
            "messages": [{ "role": "user", "content": "hi" }],
            "stream": false,
        }))
        .send().await.unwrap()
        .json().await.unwrap()
}

#[tokio::test]
async fn tier_routes_enforce_context_floor() {
    let server = start_server("tiers", &[("alice", "alice-password-123")]).await;
    let (ready_tx, mut ready_rx) = mpsc::channel::<()>(1);
    let mut contexts = HashMap::new();
    contexts.insert("big-model".to_string(), 262144u64);
    let worker = tokio::spawn(fake_worker(
        format!("ws://127.0.0.1:{}/worker", server.port),
        "alice-password-123".to_string(), "alice".to_string(), "w1".to_string(),
        vec!["big-model".to_string()], contexts, "tiered reply".to_string(), ready_tx,
    ));
    ready_rx.recv().await.unwrap();

    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{}", server.port);
    let body = serde_json::json!({
        "model": "big-model",
        "messages": [{ "role": "user", "content": "hi" }],
        "stream": false,
    });

    for prefix in ["256k", "fast/256k", "256k/fast", "slow/256k"] {
        let response = client.post(format!("{base}/{prefix}/v1/chat/completions"))
            .bearer_auth("alice-password-123").json(&body).send().await.unwrap();
        assert_eq!(response.status(), 200, "prefix {prefix}");
    }

    let response = client.post(format!("{base}/1m/v1/chat/completions"))
        .bearer_auth("alice-password-123").json(&body).send().await.unwrap();
    assert_eq!(response.status(), 503);

    let response = client.post(format!("{base}/foo/v1/chat/completions"))
        .bearer_auth("alice-password-123").json(&body).send().await.unwrap();
    assert_eq!(response.status(), 404);
    let response = client.post(format!("{base}/a/b/c/v1/chat/completions"))
        .bearer_auth("alice-password-123").json(&body).send().await.unwrap();
    assert_eq!(response.status(), 404);

    let listed: serde_json::Value = client.get(format!("{base}/v1/models"))
        .bearer_auth("alice-password-123").send().await.unwrap().json().await.unwrap();
    assert_eq!(listed["data"][0]["id"], "big-model");
    assert_eq!(listed["data"][0]["min_context"], 262144);
    let tiered: serde_json::Value = client.get(format!("{base}/256k/v1/models"))
        .bearer_auth("alice-password-123").send().await.unwrap().json().await.unwrap();
    assert_eq!(tiered["data"].as_array().unwrap().len(), 1);
    let excluded: serde_json::Value = client.get(format!("{base}/1m/v1/models"))
        .bearer_auth("alice-password-123").send().await.unwrap().json().await.unwrap();
    assert_eq!(excluded["data"].as_array().unwrap().len(), 0);

    let response = client.get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(response.status(), 401);
    let response = client.get(format!("{base}/256k/v1/models")).send().await.unwrap();
    assert_eq!(response.status(), 401);

    worker.abort();
    let _ = std::fs::remove_file(&server.path);
}
#[tokio::test]
async fn docs_endpoints_serve_embedded_readme() {
    let server = start_server("docs", &[]).await;
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{}", server.port);
    for (path, needle) in [
        ("/README.md", "model-relay"),
        ("/docs/HOW-TO-ADD-A-WORKER.md", "How to add a worker"),
        ("/docs/HOW-TO-SETUP-A-SERVER.md", "How to set up a server"),
    ] {
        let response = client.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(response.status(), 200, "{path}");
        assert!(response.headers().get(reqwest::header::CONTENT_TYPE).unwrap()
            .to_str().unwrap().starts_with("text/markdown"));
        let body = response.text().await.unwrap();
        assert!(body.contains(needle), "{path} missing {needle:?}");
    }
    let _ = std::fs::remove_file(&server.path);
}
