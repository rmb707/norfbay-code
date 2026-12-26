//! Work that isn't committed yet. A helper's copy of the project starts with it, and what the helper did is added on
//! top of it, so nobody has to commit first.

use crate::checkpoints::{current_tree, git, git_codes};
use crate::thread_worktrees::{
    GIT_FAST_TIMEOUT_SECS, GIT_MUTATE_TIMEOUT_SECS, MAX_CHANGED_FILES, NOT_KEPT, ThreadWorktreeMergeResult, clean_up, commit_copy,
    commit_error, git_out, git_try, has_in_progress_git_op, nul_separated, refused, run_cmd, top_level,
};
use anyhow::{Result, bail};
use std::path::Path;

/// The files around `folder` as they are now, as a commit that is on no branch. `None` when all of it is committed.
pub async fn as_commit(folder: &Path) -> Result<Option<String>> {
    let top = top_level(folder).await;
    let tree = current_tree(&top, false).await?;
    let committed = git_out(&top, &["rev-parse", "HEAD^{tree}"], GIT_FAST_TIMEOUT_SECS).await?;
    if tree == committed.trim() {
        return Ok(None);
    }
    commit(&top, &tree, &["HEAD"]).await.map(Some)
}

async fn commit(top: &Path, tree: &str, parents: &[&str]) -> Result<String> {
    let mut args = [&NOT_KEPT[..], &["commit-tree", tree, "-m", "Changes that were not committed yet"]].concat();
    args.extend(parents.iter().flat_map(|parent| ["-p", parent]));
    let made = run_cmd("git", top, &args, GIT_MUTATE_TIMEOUT_SECS).await?;
    if !made.success {
        bail!("{}", commit_error(&made));
    }
    Ok(made.stdout.trim().into())
}

/// Adds the work in `copy` to the files in `folder`, uncommitted like what is there already, and removes the copy.
/// `start` is what the copy began with, if that is on no branch.
pub async fn add_on_top(
    folder: &Path,
    copy: &Path,
    branch: &str,
    start: Option<&str>,
    title: &str,
    tidy_up: impl Future<Output = ()>,
) -> Result<ThreadWorktreeMergeResult> {
    let top = top_level(folder).await;
    if let Some(reason) = commit_copy(copy, branch, title, false).await? {
        return refused(reason, Vec::new());
    }
    if let Some(op) = has_in_progress_git_op(&top).await? {
        return refused(format!("The folder has an unfinished {op}. Finish or abort it first."), Vec::new());
    }
    // Someone can be writing in the folder right now.
    for _ in 0..3 {
        let here = current_tree(&top, true).await?;
        let parents: Vec<&str> = std::iter::once("HEAD").chain(start).collect();
        let ours = commit(&top, &here, &parents).await?;
        let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", &ours, branch];
        let merged = run_cmd("git", &top, &args, GIT_MUTATE_TIMEOUT_SECS).await?;
        let mut said = nul_separated(&merged.stdout).map(String::from);
        let Some(tree) = said.next() else {
            bail!("Git could not put the changes together: {}", merged.stderr.lines().next().unwrap_or_default());
        };
        if !merged.success {
            let files: Vec<String> = said.collect();
            let summary =
                format!("The same place was changed here too, in `{}`. Ask the agent to fit its change to that.", files.join("`, `"));
            return refused(summary, files);
        }
        if !put_in(&top, &here, &tree).await? {
            continue;
        }
        crate::git_diff::invalidate_diff_cache(&top);
        let added = git_try(&top, &["diff-tree", "-r", "--name-only", "-z", &here, &tree], GIT_FAST_TIMEOUT_SECS).await.unwrap_or_default();
        let merged_files = nul_separated(&added).take(MAX_CHANGED_FILES).map(String::from).collect();
        let (cleaned_up, note) = clean_up(&top, copy, branch, Some(tidy_up)).await;
        return Ok(ThreadWorktreeMergeResult {
            ok: true,
            merged_commit: None,
            merged_files,
            summary: format!("Added next to the changes that aren't committed yet.{note}"),
            conflicts: Vec::new(),
            cleaned_up,
        });
    }
    refused("The files here changed while the work was being added. Try again in a moment.".into(), Vec::new())
}

/// Changes the files in `top` by what is different between two trees. Git reads each file as it is at that moment, so what
/// was written elsewhere in it meanwhile stays. `false`, with nothing changed, where the two don't fit.
async fn put_in(top: &Path, from: &str, to: &str) -> Result<bool> {
    if from == to {
        return Ok(true);
    }
    let plain = ["--no-ext-diff", "--no-textconv", "--no-renames", "--src-prefix=a/", "--dst-prefix=b/"];
    let args = [&["diff-tree", "-r", "-p", "--binary", "--full-index"], &plain[..], &[from, to]].concat();
    let patch = git(top, &args, None, None).await?;
    let files = git(top, &["diff-tree", "-r", "--name-only", "-z", "--no-renames", from, to], None, None).await?;
    let files: Vec<String> = nul_separated(&String::from_utf8_lossy(&files)).map(String::from).collect();
    let apply = ["apply", "--whitespace=nowarn"];
    let (code, _) = nb_core::git::changing(&files, git_codes(top, &apply, None, Some(&patch), &[0, 1])).await?;
    Ok(code == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn what_is_written_while_work_is_added_stays() {
        let folder = std::env::temp_dir().join(nb_core::new_id("nb-put-in"));
        std::fs::create_dir(&folder).unwrap();
        let write = |file: &str, text: &str| std::fs::write(folder.join(file), text).unwrap();
        let read = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap();
        for args in [&["init", "-q"][..], &["config", "core.autocrlf", "false"]] {
            assert!(run_cmd("git", &folder, args, 20).await.unwrap().success);
        }
        write("page.txt", "1\n2\n3\n4\n5\n6\n7\n8\n");
        write("other.txt", "old\n");
        write("gone.txt", "x\n");
        let here = current_tree(&folder, true).await.unwrap();
        write("page.txt", "1\n2\n3\n4\n5\n6\n7\neight\n");
        std::fs::remove_file(folder.join("gone.txt")).unwrap();
        std::fs::write(folder.join("picture.bin"), [0u8, 159, 146, 150]).unwrap();
        let with_work = current_tree(&folder, true).await.unwrap();

        // The folder is as it was, but someone else has just written to two of its files.
        write("page.txt", "one\n2\n3\n4\n5\n6\n7\n8\n");
        write("other.txt", "new\n");
        write("gone.txt", "x\n");
        std::fs::remove_file(folder.join("picture.bin")).unwrap();
        assert!(put_in(&folder, &here, &with_work).await.unwrap());
        assert_eq!((read("page.txt").as_str(), read("other.txt").as_str()), ("one\n2\n3\n4\n5\n6\n7\neight\n", "new\n"));
        assert!(!folder.join("gone.txt").exists() && std::fs::read(folder.join("picture.bin")).unwrap() == [0, 159, 146, 150]);

        write("page.txt", "1\n2\n3\n4\n5\n6\n7\n8 and more\n");
        write("gone.txt", "x\n");
        std::fs::remove_file(folder.join("picture.bin")).unwrap();
        assert!(!put_in(&folder, &here, &with_work).await.unwrap());
        assert!(read("page.txt").ends_with("8 and more\n") && folder.join("gone.txt").exists(), "all of it or nothing");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
