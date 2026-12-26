//! The directory of connectors and skills, and which connectors a project leaves out.

use crate::access::ByAgent;
use crate::api::fail;
use crate::orchestrator::AppState;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use nb_providers::SaveMcpReq;
use nb_providers::mcp_catalog::{CATALOG, find};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/mcps/catalog", get(catalog_api))
        .route("/api/mcps/catalog/{id}/install", post(install_api))
        .route("/api/projects/{id}/connectors", get(left_out_api).patch(use_in_project_api))
}

async fn catalog_api(State(state): State<Arc<AppState>>) -> Json<Value> {
    let connectors = state.mcp.list_connectors();
    let servers = CATALOG.servers.iter().map(|server| {
        let mut entry = json!(server);
        entry["installed"] = json!(server.installed(&connectors).map(|card| &card.name));
        entry
    });
    Json(json!({ "servers": servers.collect::<Vec<_>>(), "skills": CATALOG.skills }))
}

#[derive(Deserialize)]
struct InstallReq {
    #[serde(default)]
    env: BTreeMap<String, String>,
}

async fn install_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<InstallReq>) -> Response {
    let Some(entry) = find(&id) else {
        return fail(StatusCode::NOT_FOUND, format!("“{id}” is not in the directory."));
    };
    // Saving it again would replace the user's own settings and key.
    if let Some(card) = entry.installed(&state.mcp.list_connectors()) {
        return fail(StatusCode::CONFLICT, format!("{} is there already, as “{}”.", entry.name, card.name));
    }
    let given = |name: &String| req.env.get(name).is_some_and(|value| !value.trim().is_empty());
    if let Some(missing) = entry.required_env_vars.iter().find(|name| !given(name)) {
        return fail(StatusCode::BAD_REQUEST, format!("{} needs {missing}.", entry.name));
    }
    let saved = state.mcp.save_custom(SaveMcpReq {
        name: entry.id.clone(),
        transport: entry.transport.clone(),
        command: entry.command.clone(),
        args: entry.args.clone(),
        url: entry.url.clone(),
        enabled: true,
        bearer_token: None,
        env: req.env,
    });
    match saved {
        Ok(server) => Json(json!({ "name": server.name, "connectors": state.mcp.list_connectors() })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

async fn left_out_api(State(state): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    if !matches!(state.store.get_project(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "project not found");
    }
    Json(json!({ "left_out": state.mcp.left_out_of(&id) })).into_response()
}

#[derive(Deserialize)]
struct UseReq {
    name: String,
    on: bool,
}

async fn use_in_project_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, by: ByAgent, Json(req): Json<UseReq>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, "Only a person can choose a project's connectors.");
    }
    if !matches!(state.store.get_project(&id), Ok(Some(_))) {
        return fail(StatusCode::NOT_FOUND, "project not found");
    }
    match state.mcp.use_in_project(&id, &req.name, req.on) {
        Ok(left_out) => Json(json!({ "left_out": left_out })).into_response(),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn ask(app: &Router, method: &str, path: &str, body: Value, by_agent: bool) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(path).header("content-type", "application/json");
        if by_agent {
            request = request.header(crate::nb_mcp::ASKER_HEADER, "thr_agent");
        }
        let answer = app.clone().oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = answer.status();
        (status, serde_json::from_slice(&to_bytes(answer.into_body(), 1 << 20).await.unwrap()).unwrap())
    }

    #[tokio::test]
    async fn a_listed_connector_is_set_up_once_and_can_be_left_out_of_a_project() {
        let (state, project, _) = crate::orchestrator::tests::make_test_state();
        // The tests' own home folder outlasts a run.
        let _ = state.mcp.remove_server("fetch");
        let app = routes().with_state(state);
        let entry = |list: Value, id: &str| list["servers"].as_array().unwrap().iter().find(|entry| entry["id"] == id).unwrap().clone();
        assert_eq!(entry(ask(&app, "GET", "/api/mcps/catalog", json!({}), false).await.1, "fetch")["installed"], Value::Null);

        let install = "/api/mcps/catalog/fetch/install";
        assert_eq!(ask(&app, "POST", install, json!({}), false).await.0, StatusCode::OK);
        assert_eq!(entry(ask(&app, "GET", "/api/mcps/catalog", json!({}), false).await.1, "fetch")["installed"], "fetch");
        assert_eq!(ask(&app, "POST", install, json!({}), false).await.0, StatusCode::CONFLICT);

        let connectors = format!("/api/projects/{}/connectors", project.id);
        let off = json!({ "name": "fetch", "on": false });
        assert_eq!(ask(&app, "PATCH", &connectors, off.clone(), true).await.0, StatusCode::FORBIDDEN);
        assert_eq!(ask(&app, "GET", &connectors, json!({}), false).await.1["left_out"], json!([]));
        assert_eq!(ask(&app, "PATCH", &connectors, off.clone(), false).await.1["left_out"], json!(["fetch"]));
        assert_eq!(ask(&app, "PATCH", "/api/projects/none/connectors", off, false).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn what_is_missing_or_unknown_is_not_set_up() {
        let (state, ..) = crate::orchestrator::tests::make_test_state();
        let app = routes().with_state(state);
        assert_eq!(ask(&app, "POST", "/api/mcps/catalog/none/install", json!({}), false).await.0, StatusCode::NOT_FOUND);
        let (status, answer) = ask(&app, "POST", "/api/mcps/catalog/postgres/install", json!({ "env": { "DSN": " " } }), false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(answer["error"].as_str().unwrap().contains("DSN"), "{answer}");
    }
}
