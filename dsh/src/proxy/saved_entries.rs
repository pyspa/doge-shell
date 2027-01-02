//! Database lookups for commands that must distinguish missing rows from errors.

use super::to_wire_snippet;
use crate::{db::Db, shell::Shell, snippet::SnippetManager};
use anyhow::Result;
use dsh_builtin::shell_capabilities::SavedEntryCapability;
use dsh_types::snippet::Snippet;
use rusqlite::OptionalExtension;

fn database() -> Result<Db> {
    Db::new(crate::environment::get_data_file("dsh.db")?)
}

impl SavedEntryCapability for Shell {
    fn try_list_snippets(&self) -> Result<Vec<Snippet>> {
        Ok(SnippetManager::try_open_default()?
            .list()?
            .into_iter()
            .map(to_wire_snippet)
            .collect())
    }

    fn try_get_snippet(&self, name: &str) -> Result<Option<Snippet>> {
        Ok(SnippetManager::try_open_default()?
            .get(name)?
            .map(to_wire_snippet))
    }

    fn try_remove_snippet(&mut self, name: &str) -> Result<bool> {
        SnippetManager::try_open_default()?.remove(name)
    }

    fn try_list_bookmarks(&self) -> Result<Vec<(String, String, i64)>> {
        let db = database()?;
        let conn = db.get_connection();
        let mut stmt = conn.prepare(
            "SELECT name, command, use_count FROM bookmarks ORDER BY use_count DESC, name ASC",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn try_get_bookmark(&self, name: &str) -> Result<Option<(String, i64)>> {
        let db = database()?;
        let conn = db.get_connection();
        Ok(conn
            .query_row(
                "SELECT command, use_count FROM bookmarks WHERE name = ?1",
                [name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    fn try_remove_bookmark(&mut self, name: &str) -> Result<bool> {
        let db = database()?;
        Ok(db
            .get_connection()
            .execute("DELETE FROM bookmarks WHERE name = ?1", [name])?
            > 0)
    }

    fn try_list_dir_aliases(&self) -> Result<Vec<(String, String)>> {
        let db = database()?;
        let conn = db.get_connection();
        let mut stmt = conn.prepare("SELECT name, path FROM dir_aliases ORDER BY name")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn try_get_dir_alias(&self, name: &str) -> Result<Option<String>> {
        let db = database()?;
        let conn = db.get_connection();
        Ok(conn
            .query_row(
                "SELECT path FROM dir_aliases WHERE name = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn try_remove_dir_alias(&mut self, name: &str) -> Result<bool> {
        let db = database()?;
        Ok(db
            .get_connection()
            .execute("DELETE FROM dir_aliases WHERE name = ?1", [name])?
            > 0)
    }
}
