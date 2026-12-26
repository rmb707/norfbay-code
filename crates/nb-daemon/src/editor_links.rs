//! Opens a project's file in the user's editor, at a line.

use crate::api::fail;
use crate::orchestrator::AppState;
use anyhow::{Context, Result, bail};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use nb_core::inside;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Editor {
    #[default]
    Vscode,
    Cursor,
    Zed,
    Idea,
    Xcode,
}

impl Editor {
    const ALL: [(Self, &str); 5] =
        [(Self::Vscode, "VS Code"), (Self::Cursor, "Cursor"), (Self::Zed, "Zed"), (Self::Idea, "IntelliJ IDEA"), (Self::Xcode, "Xcode")];

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|(editor, _)| *editor == self).map_or("", |(_, name)| name)
    }

    fn is_here(self) -> bool {
        self != Self::Xcode || cfg!(target_os = "macos")
    }

    /// Where it opens this line. `None` for Xcode, whose only address for files leaves the line out.
    fn address(self, file: &str, line: u32, col: u32) -> Option<String> {
        let path = encoded(file);
        Some(match self {
            Self::Xcode => return None,
            Self::Idea => {
                let drive = path.strip_prefix('/').filter(|rest| is_windows(file) && !rest.starts_with('/'));
                format!("idea://open?file={}&line={line}&column={col}", drive.unwrap_or(&path))
            }
            Self::Vscode => format!("vscode://file{path}:{line}:{col}"),
            Self::Cursor => format!("cursor://file{path}:{line}:{col}"),
            Self::Zed => format!("zed://file{path}:{line}:{col}"),
        })
    }

    async fn open(self, file: &Path, line: u32, col: u32) -> Result<()> {
        let opened = match self.address(&file.to_string_lossy(), line, col) {
            Some(address) => crate::opener::open_web(&Url::parse(&address)?).await,
            None => xed(file, line).await,
        };
        opened.with_context(|| format!("{} could not be opened. Is it installed?", self.name()))
    }
}

async fn xed(file: &Path, line: u32) -> Result<()> {
    let done = tokio::process::Command::new("xed").arg("--line").arg(line.to_string()).arg(file).kill_on_drop(true).output().await?;
    if !done.status.success() {
        bail!("{}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

/// Whether a full path is one of Windows, such as `C:\work` or `\\server\share`.
fn is_windows(path: &str) -> bool {
    !path.starts_with('/')
}

/// A full path as part of an address. Nothing in a file's name can end the path or add to the address.
fn encoded(path: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let mut path = std::borrow::Cow::from(path);
    if is_windows(&path) {
        // Editors don't know the `\\?\` that `canonicalize` puts in front.
        let plain = path.strip_prefix(r"\\?\UNC\").map(|share| format!(r"\\{share}"));
        let plain = plain.unwrap_or_else(|| format!("/{}", path.strip_prefix(r"\\?\").unwrap_or(&path)));
        // The colon of the drive has to stay one.
        let (drive, rest) = plain.split_at(plain.find(':').map_or(0, |colon| colon + 1));
        out.push_str(drive);
        path = rest.replace('\\', "/").into();
    }
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            out.push(byte.into());
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[derive(Default, Serialize, Deserialize)]
struct Prefs {
    editor: Editor,
}

fn prefs_file() -> PathBuf {
    nb_core::nb_home_dir().join("editor.json")
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/api/editor", get(editor_api).put(choose_api)).route("/api/editor/open", post(open_api))
}

fn choices(chosen: Editor) -> Json<Value> {
    let editors: Vec<Value> =
        Editor::ALL.iter().filter(|(id, _)| id.is_here()).map(|(id, name)| json!({ "id": id, "name": name })).collect();
    Json(json!({ "editor": chosen, "editors": editors }))
}

async fn editor_api() -> Json<Value> {
    choices(nb_core::files::read::<Prefs>(&prefs_file()).editor)
}

async fn choose_api(Json(prefs): Json<Prefs>) -> Response {
    match nb_core::files::write(&prefs_file(), &prefs) {
        Ok(()) => choices(prefs.editor).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct OpenReq {
    project_id: String,
    thread_id: Option<String>,
    path: String,
    /// The path starts at the top of the repository, as in a list of changes. A project can be a folder further down.
    #[serde(default)]
    from_repository: bool,
    #[serde(default)]
    line: u32,
    #[serde(default)]
    col: u32,
}

/// The real path of a file in the folder. Links are followed first, so none leads out of it.
pub(crate) fn file_in(folder: &Path, from: &Path, path: &str) -> Result<PathBuf, (StatusCode, String)> {
    let gone = |_| (StatusCode::NOT_FOUND, format!("{path} is not there."));
    let folder = inside::real(folder).map_err(gone)?;
    let outside = || (StatusCode::FORBIDDEN, format!("{path} is outside the project."));
    let at = inside::join(from, path).map_err(|_| outside())?;
    let file = inside::real(&at).map_err(|e| if inside::exists(&at) { outside() } else { gone(e) })?;
    if !file.starts_with(&folder) {
        return Err(outside());
    }
    if !file.is_file() {
        return Err((StatusCode::BAD_REQUEST, format!("{path} is not a file.")));
    }
    Ok(file)
}

async fn open_api(State(state): State<Arc<AppState>>, Json(req): Json<OpenReq>) -> Response {
    let Some(place) = crate::changes::place(&state, &req.project_id, req.thread_id.as_deref()) else {
        return fail(StatusCode::NOT_FOUND, "project not found");
    };
    let from = if req.from_repository { crate::thread_worktrees::top_level(&place.root).await } else { place.root.clone() };
    let file = match file_in(&place.root, &from, &req.path) {
        Ok(file) => file,
        Err((status, why)) => return fail(status, why),
    };
    let editor = nb_core::files::read::<Prefs>(&prefs_file()).editor;
    match editor.open(&file, req.line.max(1), req.col.max(1)).await {
        Ok(()) => Json(json!({ "opened_in": editor.name() })).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_editor_gets_the_exact_line() {
        // As it is after `Url`, which the opener takes.
        let address = |editor: Editor, file| editor.address(file, 42, 7).map(|address| Url::parse(&address).unwrap().to_string()).unwrap();
        let (file, path) = ("/work/my app/src/a:b&line=1#ü.rs", "/work/my%20app/src/a%3Ab%26line%3D1%23%C3%BC.rs");
        assert_eq!(address(Editor::Vscode, file), format!("vscode://file{path}:42:7"));
        assert_eq!(address(Editor::Cursor, file), format!("cursor://file{path}:42:7"));
        assert_eq!(address(Editor::Zed, file), format!("zed://file{path}:42:7"));
        assert_eq!(address(Editor::Idea, file), format!("idea://open?file={path}&line=42&column=7"));
        assert_eq!(Editor::Xcode.address(file, 42, 7), None);
        for file in [r"C:\my app\a#.rs", r"\\?\C:\my app\a#.rs"] {
            assert_eq!(address(Editor::Vscode, file), "vscode://file/C:/my%20app/a%23.rs:42:7");
            assert_eq!(address(Editor::Idea, file), "idea://open?file=C:/my%20app/a%23.rs&line=42&column=7");
        }
        assert_eq!(address(Editor::Vscode, r"\\?\UNC\nas\work\a.rs"), "vscode://file//nas/work/a.rs:42:7");
        assert!(Editor::ALL.iter().all(|(editor, name)| editor.name() == *name));
    }

    #[test]
    fn only_files_of_the_project_are_opened() {
        let root = nb_core::files::Temporary::at(std::env::temp_dir().join(nb_core::new_id("editor")));
        let project = root.join("project");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/app.rs"), "").unwrap();
        std::fs::write(root.join("secret.txt"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("secret.txt"), project.join("link.txt")).unwrap();
        let status = |from: &Path, path: &str| file_in(&project, from, path).map_err(|(status, _)| status);
        let app = project.join("src/app.rs").canonicalize().unwrap();
        assert_eq!(status(&project, "src/app.rs"), Ok(app.clone()));
        assert_eq!(status(&project, &app.display().to_string()), Ok(app.clone()));
        assert_eq!(status(&root, "project/src/app.rs"), Ok(app), "from the top of the repository");
        for outside in ["../secret.txt", "src/../../secret.txt", &root.join("secret.txt").display().to_string()] {
            assert_eq!(status(&project, outside), Err(StatusCode::FORBIDDEN), "{outside}");
        }
        #[cfg(unix)]
        assert_eq!(status(&project, "link.txt"), Err(StatusCode::FORBIDDEN));
        assert_eq!(status(&root, "secret.txt"), Err(StatusCode::FORBIDDEN));
        assert_eq!(status(&project, "src/none.rs"), Err(StatusCode::NOT_FOUND));
        assert_eq!(status(&project, "src"), Err(StatusCode::BAD_REQUEST));
        assert!(status(&project, "src/app.rs\0.txt").is_err());
    }
}
