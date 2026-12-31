//! SQLite repository layer: versioned migrations, repositories, FTS5 search,
//! wiki-link edges, per-item AI consent and HLC conflict resolution.

use crate::hlc::Hlc;
use crate::templates::{render_markdown, validate_template, LogTemplate, TemplateField};
use crate::wiki::{parse_wikilinks, rewrite_wikilinks};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static ID_SEQ: AtomicU32 = AtomicU32::new(1);

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn new_id(prefix: &str) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed) as u64 & 0xFFFF;
    format!("{}_{:x}{:04x}", prefix, now_ms() as u64, seq)
}

fn estr(e: impl std::fmt::Display) -> String {
    e.to_string()
}

const MIGRATION_V1: &str = r#"
CREATE TABLE notes (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    body_md TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    ai_readable INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    hlc TEXT NOT NULL,
    deleted_at INTEGER
);
CREATE INDEX idx_notes_updated ON notes(updated_at DESC);

CREATE TABLE tasks (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'todo',
    priority INTEGER NOT NULL DEFAULT 0,
    due_at INTEGER,
    body_md TEXT NOT NULL DEFAULT '',
    parent_note_id TEXT,
    ai_readable INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    hlc TEXT NOT NULL,
    deleted_at INTEGER
);
CREATE INDEX idx_tasks_due ON tasks(due_at);
CREATE INDEX idx_tasks_status ON tasks(status);

CREATE TABLE links (
    id TEXT PRIMARY KEY,
    source_type TEXT NOT NULL,
    source_id TEXT NOT NULL,
    target_type TEXT NOT NULL,
    target_id TEXT,
    display_text TEXT NOT NULL DEFAULT '',
    line_no INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);
CREATE INDEX idx_links_source ON links(source_type, source_id);
CREATE INDEX idx_links_target ON links(target_type, target_id);

CREATE TABLE templates (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    schema_json TEXT NOT NULL,
    markdown_tpl TEXT,
    presets_json TEXT NOT NULL DEFAULT '[]',
    is_pinned INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL
);

CREATE TABLE log_entries (
    id TEXT PRIMARY KEY,
    template_id TEXT NOT NULL,
    data_json TEXT NOT NULL,
    rendered_md TEXT NOT NULL DEFAULT '',
    external_source TEXT,
    external_record_id TEXT,
    occurred_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    hlc TEXT NOT NULL
);
CREATE UNIQUE INDEX idx_log_external ON log_entries(external_source, external_record_id)
    WHERE external_source IS NOT NULL AND external_record_id IS NOT NULL;
CREATE INDEX idx_log_template ON log_entries(template_id, occurred_at DESC);

CREATE TABLE ai_providers (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    base_url TEXT NOT NULL DEFAULT '',
    model_name TEXT NOT NULL DEFAULT '',
    auth_ref TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1,
    config_json TEXT NOT NULL DEFAULT '{}',
    updated_at INTEGER NOT NULL
);

CREATE TABLE external_sync_state (
    source TEXT PRIMARY KEY,
    cursor_token TEXT,
    last_synced_at INTEGER,
    status TEXT NOT NULL DEFAULT 'idle',
    last_error TEXT
);

CREATE TABLE command_registry_config (
    id TEXT PRIMARY KEY,
    command_id TEXT NOT NULL UNIQUE,
    alias TEXT,
    hotkey TEXT,
    pinned_order INTEGER,
    macro_steps_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1
);

CREATE VIRTUAL TABLE notes_fts USING fts5(title, body_md, content='notes', content_rowid='rowid');
CREATE TRIGGER notes_fts_ai AFTER INSERT ON notes BEGIN
    INSERT INTO notes_fts(rowid, title, body_md) VALUES (new.rowid, new.title, new.body_md);
END;
CREATE TRIGGER notes_fts_ad AFTER DELETE ON notes BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, title, body_md) VALUES ('delete', old.rowid, old.title, old.body_md);
END;
CREATE TRIGGER notes_fts_au AFTER UPDATE ON notes BEGIN
    INSERT INTO notes_fts(notes_fts, rowid, title, body_md) VALUES ('delete', old.rowid, old.title, old.body_md);
    INSERT INTO notes_fts(rowid, title, body_md) VALUES (new.rowid, new.title, new.body_md);
END;

CREATE VIRTUAL TABLE tasks_fts USING fts5(title, body_md, content='tasks', content_rowid='rowid');
CREATE TRIGGER tasks_fts_ai AFTER INSERT ON tasks BEGIN
    INSERT INTO tasks_fts(rowid, title, body_md) VALUES (new.rowid, new.title, new.body_md);
END;
CREATE TRIGGER tasks_fts_ad AFTER DELETE ON tasks BEGIN
    INSERT INTO tasks_fts(tasks_fts, rowid, title, body_md) VALUES ('delete', old.rowid, old.title, old.body_md);
END;
CREATE TRIGGER tasks_fts_au AFTER UPDATE ON tasks BEGIN
    INSERT INTO tasks_fts(tasks_fts, rowid, title, body_md) VALUES ('delete', old.rowid, old.title, old.body_md);
    INSERT INTO tasks_fts(rowid, title, body_md) VALUES (new.rowid, new.title, new.body_md);
END;
"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: String,
    pub title: String,
    pub body_md: String,
    pub tags: Vec<String>,
    pub ai_readable: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub hlc: String,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: i64,
    pub due_at: Option<i64>,
    pub body_md: String,
    pub parent_note_id: Option<String>,
    pub ai_readable: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub hlc: String,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Backlink {
    pub source_type: String,
    pub source_id: String,
    pub source_title: String,
    pub display_text: String,
    pub line_no: i64,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub id: String,
    pub template_id: String,
    pub data: Value,
    pub rendered_md: String,
    pub external_source: Option<String>,
    pub external_record_id: Option<String>,
    pub occurred_at: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub hlc: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProvider {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub base_url: String,
    pub model_name: String,
    /// Name of the secret reference (keychain / vault entry). Never the raw key.
    pub auth_ref: String,
    pub enabled: bool,
    pub config: Value,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncState {
    pub source: String,
    pub cursor_token: Option<String>,
    pub last_synced_at: Option<i64>,
    pub status: String,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandConfig {
    pub id: String,
    pub command_id: String,
    pub alias: Option<String>,
    pub hotkey: Option<String>,
    pub pinned_order: Option<i64>,
    pub macro_steps: Value,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiContextItem {
    pub kind: String,
    pub id: String,
    pub title: String,
    pub snippet: String,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct TemplateSchema {
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    default_tags: Vec<String>,
    #[serde(default)]
    default_links: Vec<String>,
    #[serde(default)]
    shortcut_enabled: bool,
    #[serde(default)]
    fields: Vec<TemplateField>,
}

pub struct Db {
    conn: Connection,
    node: String,
}

fn map_note(row: &Row<'_>) -> rusqlite::Result<Note> {
    let tags_json: String = row.get(3)?;
    let ai: i64 = row.get(4)?;
    Ok(Note {
        id: row.get(0)?,
        title: row.get(1)?,
        body_md: row.get(2)?,
        tags: serde_json::from_str(&tags_json).unwrap_or_default(),
        ai_readable: ai != 0,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        hlc: row.get(7)?,
        deleted_at: row.get(8)?,
    })
}

fn map_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    let ai: i64 = row.get(7)?;
    Ok(Task {
        id: row.get(0)?,
        title: row.get(1)?,
        status: row.get(2)?,
        priority: row.get(3)?,
        due_at: row.get(4)?,
        body_md: row.get(5)?,
        parent_note_id: row.get(6)?,
        ai_readable: ai != 0,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        hlc: row.get(10)?,
        deleted_at: row.get(11)?,
    })
}

fn map_log(row: &Row<'_>) -> rusqlite::Result<LogEntry> {
    let data_json: String = row.get(2)?;
    Ok(LogEntry {
        id: row.get(0)?,
        template_id: row.get(1)?,
        data: serde_json::from_str(&data_json).unwrap_or(Value::Null),
        rendered_md: row.get(3)?,
        external_source: row.get(4)?,
        external_record_id: row.get(5)?,
        occurred_at: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        hlc: row.get(9)?,
    })
}

fn map_provider(row: &Row<'_>) -> rusqlite::Result<AiProvider> {
    let config_json: String = row.get(7)?;
    let enabled: i64 = row.get(6)?;
    Ok(AiProvider {
        id: row.get(0)?,
        kind: row.get(1)?,
        name: row.get(2)?,
        base_url: row.get(3)?,
        model_name: row.get(4)?,
        auth_ref: row.get(5)?,
        enabled: enabled != 0,
        config: serde_json::from_str(&config_json).unwrap_or_else(|_| serde_json::json!({})),
        updated_at: row.get(8)?,
    })
}

fn fts_match_query(q: &str) -> String {
    let tokens: Vec<String> = q
        .split_whitespace()
        .map(|t| t.replace('"', "\"\""))
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{}\"*", t))
        .collect();
    if tokens.is_empty() {
        "\"\"".to_string()
    } else {
        tokens.join(" AND ")
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::open_with_node(path, "local")
    }

    pub fn open_with_node(path: impl AsRef<Path>, node: &str) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(estr)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
            .map_err(estr)?;
        let mut db = Db {
            conn,
            node: node.to_string(),
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(estr)?;
        let mut db = Db {
            conn,
            node: "local".to_string(),
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn migrate(&mut self) -> Result<(), String> {
        let current: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(estr)?;
        if current < 1 {
            let tx = self.conn.transaction().map_err(estr)?;
            tx.execute_batch(MIGRATION_V1).map_err(estr)?;
            tx.pragma_update(None, "user_version", 1).map_err(estr)?;
            tx.commit().map_err(estr)?;
        }
        Ok(())
    }

    pub fn schema_version(&self) -> Result<i64, String> {
        self.conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(estr)
    }

    // ───────────────────────── Notes ─────────────────────────

    pub fn create_note(
        &mut self,
        title: &str,
        body_md: &str,
        tags: &[String],
        ai_readable: bool,
    ) -> Result<Note, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("note title is required".into());
        }
        let id = new_id("note");
        let now = now_ms();
        let hlc = Hlc::now(&self.node).to_string();
        let tags_json = serde_json::to_string(tags).unwrap_or_else(|_| "[]".into());
        let tx = self.conn.transaction().map_err(estr)?;
        tx.execute(
            "INSERT INTO notes (id, title, body_md, tags_json, ai_readable, created_at, updated_at, hlc, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL)",
            params![id, title, body_md, tags_json, ai_readable as i64, now, now, hlc],
        )
        .map_err(estr)?;
        Self::sync_links(&tx, "note", &id, body_md, now)?;
        tx.commit().map_err(estr)?;
        self.get_note(&id)?
            .ok_or_else(|| "note not found after insert".to_string())
    }

    pub fn get_note(&self, id: &str) -> Result<Option<Note>, String> {
        self.conn
            .query_row(
                "SELECT id, title, body_md, tags_json, ai_readable, created_at, updated_at, hlc, deleted_at FROM notes WHERE id = ?1",
                params![id],
                map_note,
            )
            .optional()
            .map_err(estr)
    }

    pub fn list_notes(&self, include_deleted: bool, limit: Option<i64>) -> Result<Vec<Note>, String> {
        let lim = limit.unwrap_or(500).clamp(1, 5000);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, title, body_md, tags_json, ai_readable, created_at, updated_at, hlc, deleted_at
                 FROM notes WHERE (?1 = 1 OR deleted_at IS NULL)
                 ORDER BY updated_at DESC LIMIT ?2",
            )
            .map_err(estr)?;
        let rows = stmt
            .query_map(params![include_deleted as i64, lim], map_note)
            .map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }

    pub fn update_note(
        &mut self,
        id: &str,
        title: Option<&str>,
        body_md: Option<&str>,
        tags: Option<Vec<String>>,
        ai_readable: Option<bool>,
    ) -> Result<Note, String> {
        let existing = self
            .get_note(id)?
            .filter(|n| n.deleted_at.is_none())
            .ok_or_else(|| format!("note '{}' not found", id))?;
        let new_title = match title {
            Some(t) => {
                let t = t.trim();
                if t.is_empty() {
                    return Err("note title is required".into());
                }
                t.to_string()
            }
            None => existing.title.clone(),
        };
        let new_body = body_md.map(|s| s.to_string()).unwrap_or_else(|| existing.body_md.clone());
        let new_tags = tags.unwrap_or_else(|| existing.tags.clone());
        let new_ai = ai_readable.unwrap_or(existing.ai_readable);
        let tags_json = serde_json::to_string(&new_tags).unwrap_or_else(|_| "[]".into());
        let now = now_ms();
        let node = self.node.clone();
        let hlc = Hlc::now(&node).to_string();
        let tx = self.conn.transaction().map_err(estr)?;
        tx.execute(
            "UPDATE notes SET title = ?1, body_md = ?2, tags_json = ?3, ai_readable = ?4, updated_at = ?5, hlc = ?6 WHERE id = ?7",
            params![new_title, new_body, tags_json, new_ai as i64, now, hlc, id],
        )
        .map_err(estr)?;
        if new_title != existing.title {
            // The new title is already written, so rewritten references resolve to this id.
            Self::propagate_rename(&tx, "note", id, &existing.title, &new_title, now, &node)?;
        }
        Self::sync_links(&tx, "note", id, &new_body, now)?;
        tx.commit().map_err(estr)?;
        self.get_note(id)?
            .ok_or_else(|| format!("note '{}' not found after update", id))
    }

    /// Rename a note and atomically rewrite every `[[old title]]` reference.
    pub fn rename_note(&mut self, id: &str, new_title: &str) -> Result<Note, String> {
        self.update_note(id, Some(new_title), None, None, None)
    }

    pub fn delete_note(&mut self, id: &str) -> Result<(), String> {
        let now = now_ms();
        let hlc = Hlc::now(&self.node).to_string();
        let tx = self.conn.transaction().map_err(estr)?;
        let changed = tx
            .execute(
                "UPDATE notes SET deleted_at = ?1, updated_at = ?1, hlc = ?2 WHERE id = ?3 AND deleted_at IS NULL",
                params![now, hlc, id],
            )
            .map_err(estr)?;
        if changed == 0 {
            return Err(format!("note '{}' not found", id));
        }
        tx.execute(
            "DELETE FROM links WHERE source_type = 'note' AND source_id = ?1",
            params![id],
        )
        .map_err(estr)?;
        tx.commit().map_err(estr)?;
        Ok(())
    }

    pub fn search_notes(&self, query: &str, limit: usize) -> Result<Vec<Note>, String> {
        let q = query.trim();
        if q.is_empty() {
            return self.list_notes(false, Some(limit as i64));
        }
        let lim = limit.clamp(1, 500) as i64;
        let fts = fts_match_query(q);
        let sql = "SELECT n.id, n.title, n.body_md, n.tags_json, n.ai_readable, n.created_at, n.updated_at, n.hlc, n.deleted_at
                   FROM notes_fts JOIN notes n ON n.rowid = notes_fts.rowid
                   WHERE notes_fts MATCH ?1 AND n.deleted_at IS NULL
                   ORDER BY bm25(notes_fts) LIMIT ?2";
        if let Ok(mut stmt) = self.conn.prepare(sql) {
            if let Ok(rows) = stmt.query_map(params![fts, lim], map_note) {
                let mut out = Vec::new();
                let mut ok = true;
                for r in rows {
                    match r {
                        Ok(n) => out.push(n),
                        Err(_) => {
                            ok = false;
                            break;
                        }
                    }
                }
                if ok {
                    return Ok(out);
                }
            }
        }
        // Fallback for queries that FTS5 cannot parse.
        let like = format!("%{}%", q);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, title, body_md, tags_json, ai_readable, created_at, updated_at, hlc, deleted_at
                 FROM notes WHERE deleted_at IS NULL AND (title LIKE ?1 OR body_md LIKE ?1)
                 ORDER BY updated_at DESC LIMIT ?2",
            )
            .map_err(estr)?;
        let rows = stmt.query_map(params![like, lim], map_note).map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }

    // ───────────────────────── Tasks ─────────────────────────

    #[allow(clippy::too_many_arguments)]
    pub fn create_task(
        &mut self,
        title: &str,
        body_md: &str,
        priority: i64,
        due_at: Option<i64>,
        parent_note_id: Option<&str>,
        ai_readable: bool,
    ) -> Result<Task, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("task title is required".into());
        }
        let id = new_id("task");
        let now = now_ms();
        let hlc = Hlc::now(&self.node).to_string();
        let tx = self.conn.transaction().map_err(estr)?;
        tx.execute(
            "INSERT INTO tasks (id, title, status, priority, due_at, body_md, parent_note_id, ai_readable, created_at, updated_at, hlc, deleted_at)
             VALUES (?1, ?2, 'todo', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL)",
            params![id, title, priority, due_at, body_md, parent_note_id, ai_readable as i64, now, now, hlc],
        )
        .map_err(estr)?;
        Self::sync_links(&tx, "task", &id, body_md, now)?;
        tx.commit().map_err(estr)?;
        self.get_task(&id)?
            .ok_or_else(|| "task not found after insert".to_string())
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>, String> {
        self.conn
            .query_row(
                "SELECT id, title, status, priority, due_at, body_md, parent_note_id, ai_readable, created_at, updated_at, hlc, deleted_at
                 FROM tasks WHERE id = ?1",
                params![id],
                map_task,
            )
            .optional()
            .map_err(estr)
    }

    pub fn list_tasks(&self, include_deleted: bool, limit: Option<i64>) -> Result<Vec<Task>, String> {
        let lim = limit.unwrap_or(500).clamp(1, 5000);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, title, status, priority, due_at, body_md, parent_note_id, ai_readable, created_at, updated_at, hlc, deleted_at
                 FROM tasks WHERE (?1 = 1 OR deleted_at IS NULL)
                 ORDER BY (due_at IS NULL), due_at ASC, priority DESC, updated_at DESC LIMIT ?2",
            )
            .map_err(estr)?;
        let rows = stmt
            .query_map(params![include_deleted as i64, lim], map_task)
            .map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }

    pub fn update_task(
        &mut self,
        id: &str,
        title: Option<&str>,
        status: Option<&str>,
        priority: Option<i64>,
        due_at: Option<Option<i64>>,
        body_md: Option<&str>,
        parent_note_id: Option<Option<String>>,
        ai_readable: Option<bool>,
    ) -> Result<Task, String> {
        let existing = self
            .get_task(id)?
            .filter(|t| t.deleted_at.is_none())
            .ok_or_else(|| format!("task '{}' not found", id))?;
        let new_title = match title {
            Some(t) => {
                let t = t.trim();
                if t.is_empty() {
                    return Err("task title is required".into());
                }
                t.to_string()
            }
            None => existing.title.clone(),
        };
        let new_status = status.map(|s| s.to_string()).unwrap_or_else(|| existing.status.clone());
        if !["todo", "doing", "blocked", "done", "cancelled"].contains(&new_status.as_str()) {
            return Err(format!("unknown task status '{}'", new_status));
        }
        let new_priority = priority.unwrap_or(existing.priority);
        let new_due = due_at.unwrap_or(existing.due_at);
        let new_body = body_md.map(|s| s.to_string()).unwrap_or_else(|| existing.body_md.clone());
        let new_parent = parent_note_id.unwrap_or_else(|| existing.parent_note_id.clone());
        let new_ai = ai_readable.unwrap_or(existing.ai_readable);
        let now = now_ms();
        let node = self.node.clone();
        let hlc = Hlc::now(&node).to_string();
        let tx = self.conn.transaction().map_err(estr)?;
        tx.execute(
            "UPDATE tasks SET title = ?1, status = ?2, priority = ?3, due_at = ?4, body_md = ?5, parent_note_id = ?6, ai_readable = ?7, updated_at = ?8, hlc = ?9 WHERE id = ?10",
            params![new_title, new_status, new_priority, new_due, new_body, new_parent, new_ai as i64, now, hlc, id],
        )
        .map_err(estr)?;
        if new_title != existing.title {
            Self::propagate_rename(&tx, "task", id, &existing.title, &new_title, now, &node)?;
        }
        Self::sync_links(&tx, "task", id, &new_body, now)?;
        tx.commit().map_err(estr)?;
        self.get_task(id)?
            .ok_or_else(|| format!("task '{}' not found after update", id))
    }

    pub fn set_task_status(&mut self, id: &str, status: &str) -> Result<Task, String> {
        self.update_task(id, None, Some(status), None, None, None, None, None)
    }

    pub fn delete_task(&mut self, id: &str) -> Result<(), String> {
        let now = now_ms();
        let hlc = Hlc::now(&self.node).to_string();
        let tx = self.conn.transaction().map_err(estr)?;
        let changed = tx
            .execute(
                "UPDATE tasks SET deleted_at = ?1, updated_at = ?1, hlc = ?2 WHERE id = ?3 AND deleted_at IS NULL",
                params![now, hlc, id],
            )
            .map_err(estr)?;
        if changed == 0 {
            return Err(format!("task '{}' not found", id));
        }
        tx.execute(
            "DELETE FROM links WHERE source_type = 'task' AND source_id = ?1",
            params![id],
        )
        .map_err(estr)?;
        tx.commit().map_err(estr)?;
        Ok(())
    }

    // ───────────────────────── Links ─────────────────────────

    fn sync_links(
        tx: &Transaction<'_>,
        source_type: &str,
        source_id: &str,
        body: &str,
        now: i64,
    ) -> Result<(), String> {
        tx.execute(
            "DELETE FROM links WHERE source_type = ?1 AND source_id = ?2",
            params![source_type, source_id],
        )
        .map_err(estr)?;
        for wl in parse_wikilinks(body) {
            let (target_type, target_id) = if let Some(tid) = wl.target_id.clone() {
                (wl.target_type.clone(), Some(tid))
            } else {
                let note_id: Option<String> = tx
                    .query_row(
                        "SELECT id FROM notes WHERE title = ?1 AND deleted_at IS NULL LIMIT 1",
                        params![wl.target_title],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(estr)?;
                if let Some(nid) = note_id {
                    ("note".to_string(), Some(nid))
                } else {
                    let task_id: Option<String> = tx
                        .query_row(
                            "SELECT id FROM tasks WHERE title = ?1 AND deleted_at IS NULL LIMIT 1",
                            params![wl.target_title],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(estr)?;
                    match task_id {
                        Some(tid) => ("task".to_string(), Some(tid)),
                        None => ("unresolved".to_string(), None),
                    }
                }
            };
            tx.execute(
                "INSERT INTO links (id, source_type, source_id, target_type, target_id, display_text, line_no, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    new_id("lnk"),
                    source_type,
                    source_id,
                    target_type,
                    target_id,
                    wl.display_text,
                    wl.line_no,
                    now
                ],
            )
            .map_err(estr)?;
        }
        Ok(())
    }

    fn propagate_rename(
        tx: &Transaction<'_>,
        kind: &str,
        id: &str,
        old_title: &str,
        new_title: &str,
        now: i64,
        node: &str,
    ) -> Result<(), String> {
        let hlc = Hlc::now(node).to_string();
        tx.execute(
            "UPDATE links SET display_text = ?1 WHERE target_type = ?2 AND target_id = ?3 AND display_text = ?4",
            params![new_title, kind, id, old_title],
        )
        .map_err(estr)?;
        for (table, source_type) in [("notes", "note"), ("tasks", "task")] {
            let mut rows: Vec<(String, String)> = Vec::new();
            {
                let mut stmt = tx
                    .prepare(&format!(
                        "SELECT id, body_md FROM {} WHERE deleted_at IS NULL AND body_md LIKE '%[[%'",
                        table
                    ))
                    .map_err(estr)?;
                let mapped = stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(estr)?;
                for item in mapped {
                    rows.push(item.map_err(estr)?);
                }
            }
            for (row_id, body) in rows {
                if table == "notes" && row_id == id {
                    continue;
                }
                let (next, n) = rewrite_wikilinks(&body, old_title, new_title);
                if n == 0 {
                    continue;
                }
                tx.execute(
                    &format!("UPDATE {} SET body_md = ?1, updated_at = ?2, hlc = ?3 WHERE id = ?4", table),
                    params![next, now, hlc, row_id],
                )
                .map_err(estr)?;
                Self::sync_links(tx, source_type, &row_id, &next, now)?;
            }
        }
        Ok(())
    }

    pub fn backlinks(&self, target_type: &str, target_id: &str) -> Result<Vec<Backlink>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT source_type, source_id, display_text, line_no FROM links
                 WHERE target_type = ?1 AND target_id = ?2 ORDER BY created_at DESC",
            )
            .map_err(estr)?;
        let rows = stmt
            .query_map(params![target_type, target_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .map_err(estr)?;
        let mut entries: Vec<(String, String, String, i64)> = Vec::new();
        for r in rows {
            entries.push(r.map_err(estr)?);
        }
        let mut out = Vec::new();
        for (st, sid, display, line_no) in entries {
            let table = match st.as_str() {
                "note" => "notes",
                "task" => "tasks",
                _ => continue,
            };
            let found: Option<(String, String)> = self
                .conn
                .query_row(
                    &format!(
                        "SELECT title, body_md FROM {} WHERE id = ?1 AND deleted_at IS NULL",
                        table
                    ),
                    params![sid],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(estr)?;
            let Some((title, body)) = found else { continue };
            let snippet = body
                .lines()
                .nth(line_no.saturating_sub(1) as usize)
                .unwrap_or("")
                .trim()
                .to_string();
            out.push(Backlink {
                source_type: st,
                source_id: sid,
                source_title: title,
                display_text: display,
                line_no,
                snippet: truncate_chars(&snippet, 160),
            });
        }
        Ok(out)
    }

    // ───────────────────────── Templates ─────────────────────────

    pub fn save_template(&mut self, tpl: &LogTemplate) -> Result<LogTemplate, String> {
        let errors = validate_template(tpl);
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        let schema = TemplateSchema {
            icon: tpl.icon.clone(),
            default_tags: tpl.default_tags.clone(),
            default_links: tpl.default_links.clone(),
            shortcut_enabled: tpl.shortcut_enabled,
            fields: tpl.fields.clone(),
        };
        let schema_json = serde_json::to_string(&schema).map_err(estr)?;
        let presets_json = serde_json::to_string(&tpl.presets).map_err(estr)?;
        let now = now_ms();
        self.conn
            .execute(
                "INSERT INTO templates (id, name, schema_json, markdown_tpl, presets_json, is_pinned, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, schema_json = excluded.schema_json,
                   markdown_tpl = excluded.markdown_tpl, presets_json = excluded.presets_json,
                   is_pinned = excluded.is_pinned, updated_at = excluded.updated_at",
                params![
                    tpl.id,
                    tpl.name,
                    schema_json,
                    tpl.markdown_tpl,
                    presets_json,
                    tpl.is_pinned as i64,
                    now
                ],
            )
            .map_err(estr)?;
        self.get_template(&tpl.id)?
            .ok_or_else(|| "template not found after save".to_string())
    }

    fn template_from_row(row: &Row<'_>) -> rusqlite::Result<LogTemplate> {
        let id: String = row.get(0)?;
        let name: String = row.get(1)?;
        let schema_json: String = row.get(2)?;
        let markdown_tpl: Option<String> = row.get(3)?;
        let presets_json: String = row.get(4)?;
        let pinned: i64 = row.get(5)?;
        let schema: TemplateSchema = serde_json::from_str(&schema_json).unwrap_or_default();
        Ok(LogTemplate {
            id,
            name,
            icon: schema.icon,
            default_tags: schema.default_tags,
            default_links: schema.default_links,
            shortcut_enabled: schema.shortcut_enabled,
            markdown_tpl,
            fields: schema.fields,
            presets: serde_json::from_str(&presets_json).unwrap_or_default(),
            is_pinned: pinned != 0,
        })
    }

    pub fn get_template(&self, id: &str) -> Result<Option<LogTemplate>, String> {
        self.conn
            .query_row(
                "SELECT id, name, schema_json, markdown_tpl, presets_json, is_pinned FROM templates WHERE id = ?1",
                params![id],
                Self::template_from_row,
            )
            .optional()
            .map_err(estr)
    }

    pub fn list_templates(&self) -> Result<Vec<LogTemplate>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, name, schema_json, markdown_tpl, presets_json, is_pinned FROM templates
                 ORDER BY is_pinned DESC, name ASC",
            )
            .map_err(estr)?;
        let rows = stmt.query_map([], Self::template_from_row).map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }

    pub fn delete_template(&mut self, id: &str) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM templates WHERE id = ?1", params![id])
            .map_err(estr)?;
        Ok(())
    }

    // ───────────────────────── Log entries ─────────────────────────

    fn insert_log_entry(
        &mut self,
        template_id: &str,
        data: &Value,
        occurred_at: i64,
        external_source: Option<&str>,
        external_record_id: Option<&str>,
    ) -> Result<LogEntry, String> {
        let tpl = self
            .get_template(template_id)?
            .ok_or_else(|| format!("unknown template '{}'", template_id))?;
        let rendered = render_markdown(&tpl, data)?;
        let data_json = serde_json::to_string(data).map_err(estr)?;
        let now = now_ms();
        let hlc = Hlc::now(&self.node).to_string();
        let id = new_id("log");

        // Deduplicate external records by (external_source, external_record_id).
        if let (Some(src), Some(rec)) = (external_source, external_record_id) {
            let existing: Option<LogEntry> = self
                .conn
                .query_row(
                    "SELECT id, template_id, data_json, rendered_md, external_source, external_record_id, occurred_at, created_at, updated_at, hlc
                     FROM log_entries WHERE external_source = ?1 AND external_record_id = ?2 LIMIT 1",
                    params![src, rec],
                    map_log,
                )
                .optional()
                .map_err(estr)?;
            if let Some(prev) = existing {
                let incoming = Hlc::parse(&hlc)?;
                let stored = Hlc::parse(&prev.hlc)?;
                if incoming <= stored {
                    return Ok(prev);
                }
                self.conn
                    .execute(
                        "UPDATE log_entries SET template_id = ?1, data_json = ?2, rendered_md = ?3, occurred_at = ?4, updated_at = ?5, hlc = ?6 WHERE id = ?7",
                        params![template_id, data_json, rendered, occurred_at, now, hlc, prev.id],
                    )
                    .map_err(estr)?;
                return self
                    .get_log_entry(&prev.id)?
                    .ok_or_else(|| "log entry not found after update".to_string());
            }
        }

        self.conn
            .execute(
                "INSERT INTO log_entries (id, template_id, data_json, rendered_md, external_source, external_record_id, occurred_at, created_at, updated_at, hlc)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![id, template_id, data_json, rendered, external_source, external_record_id, occurred_at, now, now, hlc],
            )
            .map_err(estr)?;
        self.get_log_entry(&id)?
            .ok_or_else(|| "log entry not found after insert".to_string())
    }

    pub fn save_log_entry(
        &mut self,
        template_id: &str,
        data: &Value,
        occurred_at: Option<i64>,
        external_source: Option<&str>,
        external_record_id: Option<&str>,
    ) -> Result<LogEntry, String> {
        self.insert_log_entry(
            template_id,
            data,
            occurred_at.unwrap_or_else(now_ms),
            external_source,
            external_record_id,
        )
    }

    /// Apply an entry that came from an external source (Health Connect, LAN sync).
    /// Prefers the newer HLC when the same external record is seen again.
    pub fn apply_external_log_entry(
        &mut self,
        template_id: &str,
        data: &Value,
        occurred_at: i64,
        external_source: &str,
        external_record_id: &str,
        remote_hlc: &str,
    ) -> Result<LogEntry, String> {
        let remote = Hlc::parse(remote_hlc)?;
        let existing: Option<LogEntry> = self
            .conn
            .query_row(
                "SELECT id, template_id, data_json, rendered_md, external_source, external_record_id, occurred_at, created_at, updated_at, hlc
                 FROM log_entries WHERE external_source = ?1 AND external_record_id = ?2 LIMIT 1",
                params![external_source, external_record_id],
                map_log,
            )
            .optional()
            .map_err(estr)?;
        if let Some(prev) = existing {
            let stored = Hlc::parse(&prev.hlc)?;
            if remote <= stored {
                return Ok(prev);
            }
        }
        let entry = self.insert_log_entry(
            template_id,
            data,
            occurred_at,
            Some(external_source),
            Some(external_record_id),
        )?;
        // Keep the remote clock so later merges see the true origin time.
        if remote.to_string() != entry.hlc {
            let _ = self.conn.execute(
                "UPDATE log_entries SET hlc = ?1 WHERE id = ?2",
                params![remote.to_string(), entry.id],
            );
        }
        self.get_log_entry(&entry.id)?
            .ok_or_else(|| "log entry not found after merge".to_string())
    }

    pub fn get_log_entry(&self, id: &str) -> Result<Option<LogEntry>, String> {
        self.conn
            .query_row(
                "SELECT id, template_id, data_json, rendered_md, external_source, external_record_id, occurred_at, created_at, updated_at, hlc
                 FROM log_entries WHERE id = ?1",
                params![id],
                map_log,
            )
            .optional()
            .map_err(estr)
    }

    pub fn list_log_entries(
        &self,
        template_id: Option<&str>,
        limit: Option<i64>,
    ) -> Result<Vec<LogEntry>, String> {
        let lim = limit.unwrap_or(200).clamp(1, 5000);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, template_id, data_json, rendered_md, external_source, external_record_id, occurred_at, created_at, updated_at, hlc
                 FROM log_entries WHERE (?1 IS NULL OR template_id = ?1)
                 ORDER BY occurred_at DESC LIMIT ?2",
            )
            .map_err(estr)?;
        let rows = stmt.query_map(params![template_id, lim], map_log).map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }

    // ───────────────────────── AI consent ─────────────────────────

    /// Context for the local model and external APIs. Only items with
    /// `ai_readable = 1` are ever returned; deleted items are excluded.
    pub fn ai_context(&self, query: Option<&str>, limit: usize) -> Result<Vec<AiContextItem>, String> {
        let lim = limit.clamp(1, 200) as i64;
        let raw = query.unwrap_or("").trim();
        let like = format!("%{}%", raw);
        let any = raw.is_empty();
        let mut items: Vec<(i64, AiContextItem)> = Vec::new();

        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, title, body_md, updated_at FROM notes
                     WHERE ai_readable = 1 AND deleted_at IS NULL AND (?1 = 1 OR title LIKE ?2 OR body_md LIKE ?2)
                     ORDER BY updated_at DESC LIMIT ?3",
                )
                .map_err(estr)?;
            let rows = stmt
                .query_map(params![any as i64, like, lim], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(estr)?;
            for r in rows {
                let (id, title, body, updated) = r.map_err(estr)?;
                let snippet = if body.trim().is_empty() {
                    String::new()
                } else {
                    truncate_chars(&body, 240)
                };
                items.push((
                    updated,
                    AiContextItem {
                        kind: "note".into(),
                        id,
                        title,
                        snippet,
                    },
                ));
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, title, body_md, status, updated_at FROM tasks
                     WHERE ai_readable = 1 AND deleted_at IS NULL AND (?1 = 1 OR title LIKE ?2 OR body_md LIKE ?2)
                     ORDER BY updated_at DESC LIMIT ?3",
                )
                .map_err(estr)?;
            let rows = stmt
                .query_map(params![any as i64, like, lim], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })
                .map_err(estr)?;
            for r in rows {
                let (id, title, body, status, updated) = r.map_err(estr)?;
                let snippet = if body.trim().is_empty() {
                    format!("status: {}", status)
                } else {
                    format!("status: {} · {}", status, truncate_chars(&body, 240))
                };
                items.push((
                    updated,
                    AiContextItem {
                        kind: "task".into(),
                        id,
                        title,
                        snippet,
                    },
                ));
            }
        }
        items.sort_by(|a, b| b.0.cmp(&a.0));
        items.truncate(lim as usize);
        Ok(items.into_iter().map(|(_, item)| item).collect())
    }

    // ───────────────────────── AI providers ─────────────────────────

    pub fn save_provider(&mut self, provider: &AiProvider) -> Result<AiProvider, String> {
        if provider.kind.trim().is_empty() {
            return Err("provider kind is required".into());
        }
        if provider.name.trim().is_empty() {
            return Err("provider name is required".into());
        }
        let url = provider.base_url.trim();
        if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("provider base_url must start with http:// or https://".into());
        }
        let auth = provider.auth_ref.trim();
        if auth.starts_with("sk-")
            || auth.starts_with("Bearer ")
            || auth.starts_with("AIza")
            || auth.len() > 200
            || auth.contains(char::is_whitespace)
        {
            return Err("auth_ref must be a secret reference name, not a raw API key".into());
        }
        let id = if provider.id.trim().is_empty() {
            new_id("prov")
        } else {
            provider.id.clone()
        };
        let config_json = serde_json::to_string(&provider.config).map_err(estr)?;
        let now = now_ms();
        self.conn
            .execute(
                "INSERT INTO ai_providers (id, kind, name, base_url, model_name, auth_ref, enabled, config_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, name = excluded.name, base_url = excluded.base_url,
                   model_name = excluded.model_name, auth_ref = excluded.auth_ref, enabled = excluded.enabled,
                   config_json = excluded.config_json, updated_at = excluded.updated_at",
                params![
                    id,
                    provider.kind.trim(),
                    provider.name.trim(),
                    url,
                    provider.model_name.trim(),
                    auth,
                    provider.enabled as i64,
                    config_json,
                    now
                ],
            )
            .map_err(estr)?;
        self.get_provider(&id)?
            .ok_or_else(|| "provider not found after save".to_string())
    }

    pub fn get_provider(&self, id: &str) -> Result<Option<AiProvider>, String> {
        self.conn
            .query_row(
                "SELECT id, kind, name, base_url, model_name, auth_ref, enabled, config_json, updated_at FROM ai_providers WHERE id = ?1",
                params![id],
                map_provider,
            )
            .optional()
            .map_err(estr)
    }

    pub fn list_providers(&self) -> Result<Vec<AiProvider>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, kind, name, base_url, model_name, auth_ref, enabled, config_json, updated_at FROM ai_providers ORDER BY updated_at DESC")
            .map_err(estr)?;
        let rows = stmt.query_map([], map_provider).map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }

    pub fn delete_provider(&mut self, id: &str) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM ai_providers WHERE id = ?1", params![id])
            .map_err(estr)?;
        Ok(())
    }

    // ───────────────────────── External sync state ─────────────────────────

    pub fn set_sync_state(
        &mut self,
        source: &str,
        cursor_token: Option<&str>,
        status: &str,
        last_error: Option<&str>,
    ) -> Result<SyncState, String> {
        if source.trim().is_empty() {
            return Err("sync source is required".into());
        }
        let now = now_ms();
        self.conn
            .execute(
                "INSERT INTO external_sync_state (source, cursor_token, last_synced_at, status, last_error)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(source) DO UPDATE SET cursor_token = excluded.cursor_token, last_synced_at = excluded.last_synced_at,
                   status = excluded.status, last_error = excluded.last_error",
                params![source, cursor_token, now, status, last_error],
            )
            .map_err(estr)?;
        self.get_sync_state(source)?
            .ok_or_else(|| "sync state not found after save".to_string())
    }

    pub fn get_sync_state(&self, source: &str) -> Result<Option<SyncState>, String> {
        self.conn
            .query_row(
                "SELECT source, cursor_token, last_synced_at, status, last_error FROM external_sync_state WHERE source = ?1",
                params![source],
                |r| {
                    Ok(SyncState {
                        source: r.get(0)?,
                        cursor_token: r.get(1)?,
                        last_synced_at: r.get(2)?,
                        status: r.get(3)?,
                        last_error: r.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(estr)
    }

    // ───────────────────────── Command registry ─────────────────────────

    pub fn save_command(&mut self, cfg: &CommandConfig) -> Result<CommandConfig, String> {
        let command_id = cfg.command_id.trim();
        if command_id.is_empty() {
            return Err("command_id is required".into());
        }
        let id = if cfg.id.trim().is_empty() {
            let existing: Option<String> = self
                .conn
                .query_row(
                    "SELECT id FROM command_registry_config WHERE command_id = ?1",
                    params![command_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(estr)?;
            existing.unwrap_or_else(|| new_id("cmd"))
        } else {
            cfg.id.clone()
        };
        let macro_json = serde_json::to_string(&cfg.macro_steps).map_err(estr)?;
        self.conn
            .execute(
                "INSERT INTO command_registry_config (id, command_id, alias, hotkey, pinned_order, macro_steps_json, enabled)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(command_id) DO UPDATE SET alias = excluded.alias, hotkey = excluded.hotkey,
                   pinned_order = excluded.pinned_order, macro_steps_json = excluded.macro_steps_json, enabled = excluded.enabled",
                params![id, command_id, cfg.alias, cfg.hotkey, cfg.pinned_order, macro_json, cfg.enabled as i64],
            )
            .map_err(estr)?;
        Ok(CommandConfig {
            id,
            command_id: command_id.to_string(),
            alias: cfg.alias.clone(),
            hotkey: cfg.hotkey.clone(),
            pinned_order: cfg.pinned_order,
            macro_steps: cfg.macro_steps.clone(),
            enabled: cfg.enabled,
        })
    }

    pub fn list_commands(&self) -> Result<Vec<CommandConfig>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, command_id, alias, hotkey, pinned_order, macro_steps_json, enabled
                 FROM command_registry_config ORDER BY (pinned_order IS NULL), pinned_order ASC, command_id ASC",
            )
            .map_err(estr)?;
        let rows = stmt
            .query_map([], |r| {
                let macro_json: String = r.get(5)?;
                let enabled: i64 = r.get(6)?;
                Ok(CommandConfig {
                    id: r.get(0)?,
                    command_id: r.get(1)?,
                    alias: r.get(2)?,
                    hotkey: r.get(3)?,
                    pinned_order: r.get(4)?,
                    macro_steps: serde_json::from_str(&macro_json).unwrap_or_else(|_| serde_json::json!([])),
                    enabled: enabled != 0,
                })
            })
            .map_err(estr)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(estr)?);
        }
        Ok(out)
    }
}
