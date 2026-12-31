//! JSON dispatch layer shared by Tauri IPC, flutter_rust_bridge and WASM.
//! Every binding calls `dispatch(db, method, args)`.

use crate::db::{AiProvider, CommandConfig, Db};
use crate::templates::LogTemplate;
use serde_json::{json, Value};

fn req_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("missing string argument '{}'", key))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

fn opt_i64(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|v| v.as_i64())
}

fn opt_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(|v| v.as_bool())
}

fn opt_string_list(args: &Value, key: &str) -> Option<Vec<String>> {
    args.get(key).and_then(|v| v.as_array()).map(|arr| {
        arr.iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect()
    })
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Run one core method. Returns JSON so every bridge stays thin.
pub fn dispatch(db: &mut Db, method: &str, args: &Value) -> Result<Value, String> {
    match method {
        "core.version" => Ok(json!({
            "schemaVersion": db.schema_version()?,
            "coreVersion": env!("CARGO_PKG_VERSION"),
        })),

        // ── Notes ──
        "notes.create" => {
            let note = db.create_note(
                &req_str(args, "title")?,
                &opt_str(args, "bodyMd").unwrap_or_default(),
                &opt_string_list(args, "tags").unwrap_or_default(),
                opt_bool(args, "aiReadable").unwrap_or(false),
            )?;
            to_value(note)
        }
        "notes.get" => to_value(db.get_note(&req_str(args, "id")?)?),
        "notes.list" => to_value(db.list_notes(
            opt_bool(args, "includeDeleted").unwrap_or(false),
            opt_i64(args, "limit"),
        )?),
        "notes.update" => {
            let id = req_str(args, "id")?;
            let title = opt_str(args, "title");
            let body = opt_str(args, "bodyMd");
            let tags = opt_string_list(args, "tags");
            let ai = opt_bool(args, "aiReadable");
            to_value(db.update_note(&id, title.as_deref(), body.as_deref(), tags, ai)?)
        }
        "notes.rename" => {
            let id = req_str(args, "id")?;
            let title = req_str(args, "title")?;
            to_value(db.rename_note(&id, &title)?)
        }
        "notes.delete" => {
            db.delete_note(&req_str(args, "id")?)?;
            Ok(json!({ "ok": true }))
        }
        "notes.search" => {
            let query = opt_str(args, "query").unwrap_or_default();
            let limit = opt_i64(args, "limit").unwrap_or(50).clamp(1, 500) as usize;
            to_value(db.search_notes(&query, limit)?)
        }

        // ── Tasks ──
        "tasks.create" => {
            let task = db.create_task(
                &req_str(args, "title")?,
                &opt_str(args, "bodyMd").unwrap_or_default(),
                opt_i64(args, "priority").unwrap_or(0),
                opt_i64(args, "dueAt"),
                opt_str(args, "parentNoteId").as_deref(),
                opt_bool(args, "aiReadable").unwrap_or(false),
            )?;
            to_value(task)
        }
        "tasks.get" => to_value(db.get_task(&req_str(args, "id")?)?),
        "tasks.list" => to_value(db.list_tasks(
            opt_bool(args, "includeDeleted").unwrap_or(false),
            opt_i64(args, "limit"),
        )?),
        "tasks.update" => {
            let id = req_str(args, "id")?;
            let title = opt_str(args, "title");
            let status = opt_str(args, "status");
            let priority = opt_i64(args, "priority");
            let due_at = if args.get("dueAt").is_some() {
                Some(opt_i64(args, "dueAt"))
            } else {
                None
            };
            let body = opt_str(args, "bodyMd");
            let parent = if args.get("parentNoteId").is_some() {
                Some(opt_str(args, "parentNoteId"))
            } else {
                None
            };
            let ai = opt_bool(args, "aiReadable");
            to_value(db.update_task(
                &id,
                title.as_deref(),
                status.as_deref(),
                priority,
                due_at,
                body.as_deref(),
                parent,
                ai,
            )?)
        }
        "tasks.setStatus" => {
            let id = req_str(args, "id")?;
            let status = req_str(args, "status")?;
            to_value(db.set_task_status(&id, &status)?)
        }
        "tasks.delete" => {
            db.delete_task(&req_str(args, "id")?)?;
            Ok(json!({ "ok": true }))
        }

        // ── Links ──
        "links.backlinks" => {
            let target_type = req_str(args, "targetType")?;
            let target_id = req_str(args, "targetId")?;
            to_value(db.backlinks(&target_type, &target_id)?)
        }

        // ── Templates ──
        "templates.list" => to_value(db.list_templates()?),
        "templates.get" => to_value(db.get_template(&req_str(args, "id")?)?),
        "templates.save" => {
            let raw = args
                .get("template")
                .cloned()
                .ok_or_else(|| "missing object argument 'template'".to_string())?;
            let tpl: LogTemplate =
                serde_json::from_value(raw).map_err(|e| format!("invalid template: {}", e))?;
            to_value(db.save_template(&tpl)?)
        }
        "templates.delete" => {
            db.delete_template(&req_str(args, "id")?)?;
            Ok(json!({ "ok": true }))
        }

        // ── Log entries ──
        "logs.save" => {
            let template_id = req_str(args, "templateId")?;
            let data = args
                .get("data")
                .cloned()
                .ok_or_else(|| "missing object argument 'data'".to_string())?;
            let entry = db.save_log_entry(
                &template_id,
                &data,
                opt_i64(args, "occurredAt"),
                opt_str(args, "externalSource").as_deref(),
                opt_str(args, "externalRecordId").as_deref(),
            )?;
            to_value(entry)
        }
        "logs.applyExternal" => {
            let template_id = req_str(args, "templateId")?;
            let data = args
                .get("data")
                .cloned()
                .ok_or_else(|| "missing object argument 'data'".to_string())?;
            let occurred_at = opt_i64(args, "occurredAt")
                .ok_or_else(|| "missing number argument 'occurredAt'".to_string())?;
            let source = req_str(args, "externalSource")?;
            let record = req_str(args, "externalRecordId")?;
            let hlc = req_str(args, "hlc")?;
            to_value(db.apply_external_log_entry(
                &template_id,
                &data,
                occurred_at,
                &source,
                &record,
                &hlc,
            )?)
        }
        "logs.list" => {
            let template_id = opt_str(args, "templateId");
            to_value(db.list_log_entries(template_id.as_deref(), opt_i64(args, "limit"))?)
        }

        // ── AI consent ──
        "ai.context" => {
            let query = opt_str(args, "query");
            let limit = opt_i64(args, "limit").unwrap_or(20).clamp(1, 200) as usize;
            to_value(db.ai_context(query.as_deref(), limit)?)
        }

        // ── AI providers ──
        "providers.list" => to_value(db.list_providers()?),
        "providers.save" => {
            let raw = args
                .get("provider")
                .cloned()
                .ok_or_else(|| "missing object argument 'provider'".to_string())?;
            let provider: AiProvider =
                serde_json::from_value(raw).map_err(|e| format!("invalid provider: {}", e))?;
            to_value(db.save_provider(&provider)?)
        }
        "providers.delete" => {
            db.delete_provider(&req_str(args, "id")?)?;
            Ok(json!({ "ok": true }))
        }

        // ── External sync state ──
        "sync.getState" => to_value(db.get_sync_state(&req_str(args, "source")?)?),
        "sync.setState" => {
            let source = req_str(args, "source")?;
            let cursor = opt_str(args, "cursorToken");
            let status = opt_str(args, "status").unwrap_or_else(|| "idle".to_string());
            let error = opt_str(args, "lastError");
            to_value(db.set_sync_state(&source, cursor.as_deref(), &status, error.as_deref())?)
        }

        // ── Command registry ──
        "commands.list" => to_value(db.list_commands()?),
        "commands.save" => {
            let raw = args
                .get("config")
                .cloned()
                .ok_or_else(|| "missing object argument 'config'".to_string())?;
            let cfg: CommandConfig =
                serde_json::from_value(raw).map_err(|e| format!("invalid command config: {}", e))?;
            to_value(db.save_command(&cfg)?)
        }

        other => Err(format!("unknown omni_core method '{}'", other)),
    }
}
