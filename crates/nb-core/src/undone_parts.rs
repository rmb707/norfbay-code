//! Parts of a change that a person took out of a file. They stay here until they are back in it.
use crate::store::Store;
use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

pub(crate) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS undone_parts (
        id TEXT PRIMARY KEY,
        project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES threads(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        patch TEXT NOT NULL,
        staged INTEGER NOT NULL,
        left_as TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS undone_parts_of ON undone_parts (project_id, thread_id);
";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UndonePart {
    pub id: String,
    pub path: String,
    pub patch: String,
    pub staged: bool,
    /// A hash of the file without the part. While it is the same, the part's place is certain.
    #[serde(skip)]
    pub left_as: String,
}

const COLUMNS: &str = "id, path, patch, staged, left_as";

fn part(row: &Row) -> rusqlite::Result<UndonePart> {
    Ok(UndonePart { id: row.get(0)?, path: row.get(1)?, patch: row.get(2)?, staged: row.get(3)?, left_as: row.get(4)? })
}

impl Store {
    pub fn keep_undone_part(&self, project_id: &str, thread_id: Option<&str>, part: &UndonePart) -> Result<()> {
        self.connection().execute(
            "INSERT INTO undone_parts (id, project_id, thread_id, path, patch, staged, left_as) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![part.id, project_id, thread_id, part.path, part.patch, part.staged, part.left_as],
        )?;
        Ok(())
    }

    pub fn undone_part_left_as(&self, id: &str, left_as: &str) -> Result<()> {
        self.connection().execute("UPDATE undone_parts SET left_as = ?2 WHERE id = ?1", params![id, left_as])?;
        Ok(())
    }

    /// Those of a thread, or of the project's folder without one. The last one undone comes last.
    pub fn undone_parts(&self, project_id: &str, thread_id: Option<&str>) -> Result<Vec<UndonePart>> {
        let conn = self.connection();
        let mut found =
            conn.prepare(&format!("SELECT {COLUMNS} FROM undone_parts WHERE project_id = ?1 AND thread_id IS ?2 ORDER BY rowid"))?;
        let parts = found.query_map(params![project_id, thread_id], part)?;
        Ok(parts.collect::<rusqlite::Result<_>>()?)
    }

    pub fn undone_part(&self, project_id: &str, thread_id: Option<&str>, id: &str) -> Result<Option<UndonePart>> {
        let query = format!("SELECT {COLUMNS} FROM undone_parts WHERE project_id = ?1 AND thread_id IS ?2 AND id = ?3");
        Ok(self.connection().query_row(&query, params![project_id, thread_id, id], part).optional()?)
    }

    pub fn forget_undone_part(&self, id: &str) -> Result<()> {
        self.connection().execute("DELETE FROM undone_parts WHERE id = ?1", params![id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::thread_with;

    #[test]
    fn a_part_is_kept_for_its_thread_until_it_is_forgotten() {
        let (store, thread, _) = thread_with(&[]);
        let project = thread.project_id.as_str();
        let part = |id: &str| UndonePart { id: id.into(), path: "a.txt".into(), patch: "@@".into(), staged: true, left_as: String::new() };
        store.keep_undone_part(project, None, &part("b")).unwrap();
        store.keep_undone_part(project, None, &part("a")).unwrap();
        store.undone_part_left_as("b", "hash").unwrap();
        let ids = |thread| store.undone_parts(project, thread).unwrap().into_iter().map(|part| part.id).collect::<Vec<_>>();
        assert_eq!(ids(None), ["b", "a"]);
        assert!(ids(Some(&thread.id)).is_empty());
        assert_eq!(store.undone_part(project, None, "b").unwrap().unwrap().left_as, "hash");
        assert_eq!(store.undone_part(project, Some(&thread.id), "b").unwrap(), None);
        store.forget_undone_part("b").unwrap();
        assert_eq!(ids(None), ["a"]);
        store.keep_undone_part(project, Some(&thread.id), &part("c")).unwrap();
        assert_eq!(ids(Some(&thread.id)), ["c"]);
    }
}
