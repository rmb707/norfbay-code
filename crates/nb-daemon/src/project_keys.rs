//! The keys of a project: names of environment variables whose values are in the Keychain. The project's own commands get
//! them, and `nb_secret_run` can use them. Agents see only the names.

use crate::api::fail;
use crate::keychain_vault::{self as vault, SecretEnvBinding};
use crate::orchestrator::AppState;
use crate::project_actions::Place;
use anyhow::{Context, Result, bail};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use nb_providers::permission::{ALLOW, DENY, OR_SAY, Permission};
use serde::Deserialize;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const MOST: usize = 16;

const OUTSIDE: &str = "The files here come from someone who can't write to the repository, so no command there gets a key.";

/// How the names of the services begin that belong to one project.
pub const OWN: &str = "nb-code-project-";

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/projects/{id}/keys", get(list_api).post(add_api))
        .route("/api/projects/{id}/keys/{env_var}", delete(remove_api))
}

/// The names that each project has.
type Keys = BTreeMap<String, BTreeSet<String>>;

/// It has names only, and stays on this computer: another one has a Keychain of its own.
fn file() -> PathBuf {
    nb_core::nb_home_dir().join("project-keys.json")
}

pub fn of(project_id: &str) -> BTreeSet<String> {
    nb_core::files::read::<Keys>(&file()).remove(project_id).unwrap_or_default()
}

fn edit(project_id: &str, change: impl FnOnce(&mut BTreeSet<String>) -> Result<()>) -> Result<()> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut all: Keys = nb_core::files::read(&file());
    let keys = all.entry(project_id.into()).or_default();
    change(keys)?;
    if keys.is_empty() {
        all.remove(project_id);
    }
    nb_core::files::write(&file(), &all)
}

/// To ask before a value is saved.
pub fn has_room<'a>(project_id: &str, more: impl IntoIterator<Item = &'a String>) -> Result<()> {
    let mut keys = of(project_id);
    keys.extend(more.into_iter().cloned());
    if keys.len() > MOST {
        bail!("A project can have {MOST} keys. Remove one of them in its Actions window first.");
    }
    Ok(())
}

/// Notes that a project has a key, whose value is saved under [`own_service`].
pub fn link(project_id: &str, env_var: &str) -> Result<()> {
    let env_var = vault::validate_env_var_name(env_var)?;
    has_room(project_id, [&env_var])?;
    edit(project_id, |keys| {
        keys.insert(env_var);
        Ok(())
    })
}

/// Where the Keychain has the keys of a project, each under the name of its variable. No other project gets them.
pub fn own_service(project_id: &str) -> String {
    format!("{OWN}{project_id}")
}

fn binding(project_id: &str, env_var: String) -> SecretEnvBinding {
    SecretEnvBinding { service: own_service(project_id), account: env_var.clone(), env_var }
}

async fn unlink(project_id: &str, env_var: &str) -> Result<()> {
    if of(project_id).contains(env_var) {
        vault::delete_keychain_secret(&own_service(project_id), env_var).await?;
    }
    edit(project_id, |keys| {
        keys.remove(env_var);
        Ok(())
    })
}

/// The project is deleted.
pub async fn forget(project_id: &str) {
    for env_var in of(project_id) {
        if let Err(e) = unlink(project_id, &env_var).await {
            tracing::warn!("a key of a deleted project stays in the Keychain: {e:#}");
        }
    }
}

/// The values, for a command that is about to start. One that isn't in the Keychain any more is left out.
pub async fn values(project_id: &str) -> Vec<(String, String)> {
    let mut values = Vec::new();
    for env_var in of(project_id) {
        match vault::read_keychain_secret_raw(&own_service(project_id), &env_var).await {
            Ok(Some(value)) => values.push((env_var, value)),
            Ok(None) => {}
            Err(e) => tracing::warn!("{env_var} could not be read from the Keychain: {e:#}"),
        }
    }
    values
}

/// The project an agent works in, and its folder there. A helper can work in another one than the chat that called it.
fn whereabouts(state: &AppState, thread_id: Option<&str>, lane_id: Option<&str>) -> (Option<String>, Option<Result<Place>>) {
    let lane = lane_id.and_then(|id| state.store.get_lane(id).ok().flatten());
    let thread = thread_id.and_then(|id| state.store.get_thread(id).ok().flatten());
    let project = lane.map(|lane| lane.project_id).or(thread.map(|thread| thread.project_id));
    let place = project.as_deref().map(|id| Place::of_agent(state, id, thread_id, lane_id));
    (project, place)
}

/// Checks which keys a command of an agent may have, and gives it those of its project when it names none. Returns the
/// folder the agent works in, which a sandbox leaves open.
pub fn prepare(state: &AppState, req: &mut vault::SecretRunReq) -> Result<(PathBuf, Vec<u16>)> {
    let (project, place) = whereabouts(state, req.thread_id.as_deref(), req.lane_id.as_deref());
    let from_outside = matches!(&place, Some(Ok(place)) if place.from_outside(state));
    if from_outside || req.cwd.as_deref().is_some_and(|cwd| is_in_outside_copy(state, cwd)) {
        bail!("{OUTSIDE}");
    }
    let held_to = match &place {
        Some(Ok(place)) => (place.root.clone(), place.project.sandbox_ports.clone()),
        _ => ("/tmp".into(), Vec::new()),
    };
    let own = project.as_deref().map(own_service);
    if req.secrets.iter().any(|key| key.service.trim().starts_with(OWN) && Some(key.service.trim()) != own.as_deref()) {
        bail!("This key belongs to another project. Ask for one of your own with nb_request_secret and its env_var.");
    }
    if req.secrets.is_empty() {
        let (Some(project), Some(place)) = (project, place) else {
            bail!("Name the `secrets` to use. Only an agent that works in a project can leave them out.");
        };
        req.secrets = of(&project).into_iter().map(|env_var| binding(&project, env_var)).collect();
        if req.secrets.is_empty() {
            bail!("This project has no keys yet. Ask for one with nb_request_secret and its env_var.");
        }
        if req.cwd.is_none() {
            req.cwd = Some(place?.root.to_string_lossy().into_owned());
        }
    }
    Ok(held_to)
}

/// An agent in the sandbox has the keys of its own project. For any other one the person is asked, each time.
pub async fn ask_for_others(state: &Arc<AppState>, req: &vault::SecretRunReq) -> Result<()> {
    let (project, _) = whereabouts(state, req.thread_id.as_deref(), req.lane_id.as_deref());
    let own = project.as_deref().map(own_service);
    let mut others = BTreeSet::new();
    for key in req.secrets.iter().filter(|key| Some(key.service.trim()) != own.as_deref()) {
        // Only what can be a name, or it could say something else to the person.
        let (service, account) =
            (vault::validate_keychain_token("service", &key.service)?, vault::validate_keychain_token("account", &key.account)?);
        others.insert(if account == "default" { format!("“{service}”") } else { format!("“{service}” ({account})") });
    }
    if others.is_empty() {
        return Ok(());
    }
    let names = Vec::from_iter(others).join(", ");
    let lane = req.lane_id.as_deref().and_then(|id| state.store.get_lane(id).ok().flatten());
    let chat = lane.map_or(req.thread_id.clone(), |lane| lane.parent_thread_id);
    let chat = chat.filter(|id| matches!(state.store.get_thread(id), Ok(Some(_))));
    let chat =
        chat.with_context(|| format!("You work in a sandbox, and {names} isn't a key of this project. Nobody is here to ask for it."))?;
    let question = format!(
        "An agent in the sandbox wants to use a key that isn't one of this project: {names}. The key goes to this command:\n\n{}",
        req.command
    );
    let options = [ALLOW, DENY].map(String::from).to_vec();
    let (_, answer) = crate::api::ask_in_chat(state, &chat, question, options, Some(OR_SAY.into()), Duration::from_secs(600)).await;
    let answer =
        answer.ok().flatten().context("Nobody answered whether you may use this key. Go on without it and say so in your reply.")?;
    if let Permission::Denied(why) = Permission::from_answer(&answer) {
        bail!(why);
    }
    Ok(())
}

/// When that can't be read, it is.
pub fn is_in_outside_copy(state: &AppState, folder: &str) -> bool {
    if nb_core::outside::copy_of(folder.trim().as_ref()).is_some() {
        return true;
    }
    let real = |path: &str| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let folder = real(folder.trim());
    state.store.outside_copies().map_or(true, |roots| roots.iter().any(|(root, _)| folder.starts_with(real(root))))
}

/// The project that gets a key the person enters because an agent asks for it. Nobody is asked for one that code from
/// outside would get.
pub fn project_asking(state: &AppState, thread_id: Option<&str>, lane_id: Option<&str>) -> Result<Option<String>> {
    let (project, place) = whereabouts(state, thread_id, lane_id);
    if matches!(place, Some(Ok(place)) if place.from_outside(state)) {
        bail!("{OUTSIDE}");
    }
    Ok(project.filter(|project| project != nb_core::organize::NO_PROJECT))
}

/// For agents. Empty when there are none.
pub fn told(project_id: &str) -> String {
    let names = Vec::from_iter(of(project_id));
    if names.is_empty() {
        return String::new();
    }
    format!("Its keys: {}. `nb_action_run`, and `nb_secret_run` without `secrets`, have them in the environment.", names.join(", "))
}

async fn list(project_id: &str) -> Response {
    let saved = match vault::list_keychain_entries(None).await {
        Ok(saved) => saved,
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let own = own_service(project_id);
    let is_there = |env_var: &str| saved.iter().any(|entry| entry.stored && entry.service == own && entry.account == env_var);
    let keys: Vec<_> = of(project_id).into_iter().map(|env_var| json!({ "saved": is_there(&env_var), "env_var": env_var })).collect();
    Json(json!({ "keys": keys })).into_response()
}

async fn list_api(Path(id): Path<String>) -> Response {
    list(&id).await
}

#[derive(Deserialize)]
struct AddReq {
    env_var: String,
    value: String,
}

async fn add_api(State(state): State<Arc<AppState>>, Path(id): Path<String>, Json(req): Json<AddReq>) -> Response {
    let project = match state.store.get_project(&id) {
        Ok(Some(project)) => project,
        Ok(None) => return fail(StatusCode::NOT_FOUND, "This project is gone."),
        Err(e) => return fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    };
    let add = async {
        let env_var = vault::validate_env_var_name(&req.env_var)?;
        has_room(&id, [&env_var])?;
        let label = format!("{env_var} of {}", project.title);
        vault::store_keychain_secret(&own_service(&id), &env_var, &req.value, Some(&label), Some(&env_var), None, None).await?;
        link(&id, &env_var)
    };
    match add.await {
        Ok(()) => list(&id).await,
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

async fn remove_api(Path((id, env_var)): Path<(String, String)>) -> Response {
    match unlink(&id, &env_var).await {
        Ok(_) => list(&id).await,
        Err(e) => fail(StatusCode::BAD_REQUEST, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_has_a_few_names() {
        let project = nb_core::new_id("proj");
        for name in ["STRIPE_KEY", "API_KEY", "STRIPE_KEY"] {
            link(&project, name).unwrap();
        }
        assert_eq!(Vec::from_iter(of(&project)), ["API_KEY", "STRIPE_KEY"]);
        assert!(told(&project).starts_with("Its keys: API_KEY, STRIPE_KEY. "));
        assert!(of("proj_other").is_empty() && told("proj_other").is_empty());
        assert!(link(&project, "not a name").is_err());
        for n in 0..14 {
            link(&project, &format!("KEY_{n}")).unwrap();
        }
        assert!(link(&project, "ONE_TOO_MANY").is_err() && link(&project, "API_KEY").is_ok());
        edit(&project, |keys| {
            keys.clear();
            Ok(())
        })
        .unwrap();
        assert!(!nb_core::files::read::<Keys>(&file()).contains_key(&project));
    }

    #[test]
    fn a_helper_that_works_in_another_project_asks_for_that_one() {
        let (state, here, thread) = crate::orchestrator::tests::make_test_state();
        let folder = std::env::temp_dir().join(nb_core::new_id("there"));
        std::fs::create_dir(&folder).unwrap();
        let there = nb_core::Project { id: nb_core::new_id("proj"), workspace_root: folder.display().to_string(), ..here.clone() };
        let there = state.store.upsert_project(&there).unwrap();
        let lane = nb_core::SubagentLane {
            id: nb_core::new_id("lane"),
            project_id: there.id.clone(),
            parent_epoch_id: state.store.get_active_epoch(&there.id).unwrap().id,
            parent_thread_id: Some(thread.id.clone()),
            parent_lane_id: None,
            depth: 0,
            crew_id: None,
            by_agent: true,
            start_commit: None,
            start_tree: None,
            agent_role: nb_core::AgentRole::Builder,
            title: "Helper".into(),
            prompt: String::new(),
            provider_id: "p".into(),
            model: "m".into(),
            effort: "high".into(),
            worktree_path: None,
            branch: None,
            status: "running".into(),
            activity_detail: None,
            gates: vec![],
            receipt: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        state.store.create_lane(&lane).unwrap();
        link(&there.id, "STRIPE_KEY").unwrap();
        assert_eq!(project_asking(&state, Some(&thread.id), None).unwrap(), Some(here.id));
        assert_eq!(project_asking(&state, Some(&thread.id), Some(&lane.id)).unwrap(), Some(there.id.clone()));
        let mut run: vault::SecretRunReq =
            serde_json::from_value(json!({ "command": "true", "cwd": "/tmp", "thread_id": thread.id, "lane_id": lane.id })).unwrap();
        prepare(&state, &mut run).unwrap();
        assert_eq!((run.secrets.len(), run.secrets[0].service.clone()), (1, own_service(&there.id)));
        std::fs::remove_dir(folder).unwrap();
    }
}
