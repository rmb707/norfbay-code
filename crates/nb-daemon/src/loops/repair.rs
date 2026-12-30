//! A repair is a normal frontier task, followed by a new independent verdict.
//! The reviewer supplies evidence only. It cannot choose permissions or a command.
use super::*;

#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    #[default]
    Off,
    Read,
    Copy,
}

pub(super) async fn check_mode(state: &AppState, project: &str, mode: Mode) -> Result<()> {
    ensure!(mode != Mode::Off, "Choose a repair type.");
    if mode == Mode::Copy {
        let project = state.store.get_project(project)?.context("Missing project.")?;
        ensure!(
            crate::thread_worktrees::has_commits(std::path::Path::new(&project.workspace_root)).await?,
            "File repairs require a Git project with a commit. Choose read-only investigation instead."
        );
    }
    Ok(())
}

impl Board {
    pub(super) fn start_repair(&mut self, mode: Mode, assignment: Option<&str>) -> Result<()> {
        ensure!(
            matches!(self.status.as_str(), "blocked" | "running") && !self.tasks.iter().any(|t| t.live() || t.repair),
            "A repair already ran this cycle or work is still active."
        );
        let last = self.tasks.len() - 1;
        ensure!(
            self.tasks[..last].iter().all(|t| t.status == "done") && self.tasks[last].final_check && self.tasks[last].status == "blocked",
            "Resolve the unfinished tasks before repairing a review."
        );
        ensure!(self.budget.saturating_sub(self.used) >= 2, "A repair and a fresh review require two remaining launches.");
        let (label, command) = match mode {
            Mode::Read => ("Investigate the missing evidence", ""),
            Mode::Copy => ("Fix the verified issue in a separate copy", "git diff --check"),
            Mode::Off => bail!("Repairs are off."),
        };
        let title = assignment.unwrap_or(label).trim();
        ensure!((1..=500).contains(&title.chars().count()), "Describe the repair in 1–500 characters.");
        let mut task = Task::new(Step { title: title.into(), command: command.into(), depends_on: (0..last).collect() }, false);
        task.repair = true;
        task.evidence = format!("Review finding: {}", short(&self.tasks[last].evidence, 600));
        self.tasks.insert(last, task);
        let review = &mut self.tasks[last + 1];
        review.reset();
        review.evidence.clear();
        review.step.depends_on.push(last);
        self.repair_mode = mode;
        self.status = "running".into();
        self.note(format!("{label}. A fresh reviewer will check the result."));
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    project_id: String,
    loop_id: String,
    assignment: String,
    mode: Mode,
}

async fn prepare(state: &AppState, requests: Vec<Request>) -> Result<(String, Vec<(String, String, i64, Board)>)> {
    ensure!((1..=4).contains(&requests.len()), "Choose one to four loops.");
    let mut question = String::from(
        "Allow one frontier repair and a new review per cycle within the current limits? The first repair starts now. Edits stay in a separate Git copy until you apply them. No publishing or account changes.\n",
    );
    let mut updates = Vec::new();
    for Request { project_id, loop_id, assignment, mode } in requests {
        let (version, mut board) = state.store.project_loop::<Board>(&project_id, &loop_id)?.context("Loop not found.")?;
        ensure!(board.status == "blocked" && !board.sources.is_empty(), "Choose a blocked handoff.");
        let project = state.store.get_project(&project_id)?.context("Project not found.")?;
        check_mode(state, &project_id, mode).await?;
        board.start_repair(mode, Some(&assignment))?;
        let scope = if mode == Mode::Copy { "Git copy · git diff --check" } else { "Read only" };
        question.push_str(&format!(
            "\n{} · {} · {} launches left\n{}\n{}\n",
            project.title,
            scope,
            board.budget - board.used,
            short(&board.goal, 100),
            assignment.trim()
        ));
        updates.push((project_id, loop_id, version, board));
    }
    Ok((question, updates))
}

pub(super) async fn propose(
    State(state): State<Arc<AppState>>,
    headers: axum::http::HeaderMap,
    Json(requests): Json<Vec<Request>>,
) -> Response {
    use crate::nb_mcp::{ASKER_HEADER, HELPER_HEADER};
    let Some(caller) = headers.get(ASKER_HEADER).and_then(|v| v.to_str().ok()) else { return forbidden() };
    if headers.contains_key(HELPER_HEADER) || !state.store.get_thread(caller).is_ok_and(|t| t.is_some_and(|t| t.status == "active")) {
        return forbidden();
    }
    let (question, updates) = match prepare(&state, requests).await {
        Ok(prepared) => prepared,
        Err(e) => return fail(StatusCode::BAD_REQUEST, e),
    };
    const YES: &str = "Start repairs";
    let (_, answer) =
        crate::api::ask_in_chat(&state, caller, question, vec![YES.into(), "Cancel".into()], None, std::time::Duration::from_secs(600))
            .await;
    if answer.ok().flatten().as_deref() != Some(YES) {
        return fail(StatusCode::FORBIDDEN, "No repair was approved.");
    }
    if let Err(e) = state.store.apply_loop_repairs(&updates) {
        return fail(StatusCode::CONFLICT, e);
    }
    WAKE.notify_one();
    Json(json!({"loops":updates.iter().map(|(_,id,_,b)|json!({"id":id,"status":b.status,"mode":b.repair_mode})).collect::<Vec<_>>()}))
        .into_response()
}
