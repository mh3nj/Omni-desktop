use omni_core::api::dispatch;
use omni_core::db::Db;
use omni_core::templates::{LogTemplate, TemplateField};
use serde_json::json;

fn memory_db() -> Db {
    let mut db = Db::open_in_memory().expect("open memory db");
    db.migrate().expect("migrate");
    db
}

#[test]
fn migration_sets_schema_version_and_is_idempotent() {
    let mut db = Db::open_in_memory().unwrap();
    db.migrate().unwrap();
    db.migrate().unwrap();
    assert_eq!(db.schema_version().unwrap(), 1);
}

#[test]
fn notes_crud_and_fts_search() {
    let mut db = memory_db();
    let n = db
        .create_note("Morning routine", "Stretch and drink water", &["health".into()], false)
        .unwrap();
    assert!(!n.ai_readable);
    assert_eq!(n.title, "Morning routine");

    let found = db.search_notes("water", 10).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, n.id);

    let upd = db
        .update_note(&n.id, None, Some("Stretch and drink 500 ml water"), None, Some(true))
        .unwrap();
    assert!(upd.ai_readable);
    assert!(upd.updated_at >= n.updated_at);

    db.delete_note(&n.id).unwrap();
    assert!(db.search_notes("water", 10).unwrap().is_empty());
    assert!(db.list_notes(false, None).unwrap().is_empty());
    assert_eq!(db.list_notes(true, None).unwrap().len(), 1);
}

#[test]
fn wiki_links_backlinks_and_rename_propagation() {
    let mut db = memory_db();
    let heart = db.create_note("Heart Rate", "Resting 62", &[], false).unwrap();
    let log = db
        .create_note(
            "Daily Log",
            "Checked [[Heart Rate]] today and [[Heart Rate|pulse]] too.\nNext line",
            &[],
            false,
        )
        .unwrap();
    let tasks_back = db
        .create_task("Review", "See [[Heart Rate]]", 1, None, None, false)
        .unwrap();

    let back = db.backlinks("note", &heart.id).unwrap();
    assert_eq!(back.len(), 3);
    assert!(back.iter().all(|b| b.source_type == "note" || b.source_type == "task"));
    let from_log = back.iter().find(|b| b.source_id == log.id).unwrap();
    assert_eq!(from_log.line_no, 1);
    assert!(from_log.snippet.contains("Checked [[Heart Rate]]"));

    // Rename propagates atomically to bodies and link edges.
    let renamed = db.rename_note(&heart.id, "Pulse").unwrap();
    assert_eq!(renamed.title, "Pulse");
    let log_after = db.get_note(&log.id).unwrap().unwrap();
    assert!(log_after.body_md.contains("[[Pulse]] today"));
    assert!(log_after.body_md.contains("[[Pulse|pulse]]"));
    let task_after = db.get_task(&tasks_back.id).unwrap().unwrap();
    assert!(task_after.body_md.contains("[[Pulse]]"));

    let back_after = db.backlinks("note", &heart.id).unwrap();
    assert!(back_after.iter().any(|b| b.source_id == log.id && b.display_text == "Pulse"));
}

#[test]
fn typed_wiki_links_resolve_by_id() {
    let mut db = memory_db();
    let tpl = LogTemplate {
        id: "water".into(),
        name: "Water".into(),
        icon: None,
        default_tags: vec![],
        default_links: vec![],
        shortcut_enabled: true,
        markdown_tpl: None,
        fields: vec![TemplateField {
            key: "amount".into(),
            label: "Amount".into(),
            field_type: "unit".into(),
            unit: Some("ml".into()),
            options: vec![],
            required: true,
            min: None,
            max: None,
        }],
        presets: vec![],
        is_pinned: false,
    };
    db.save_template(&tpl).unwrap();
    let n = db
        .create_note("Hydration", "Uses [[template:water|Water log]]", &[], false)
        .unwrap();
    let back = db.backlinks("template", "water").unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].source_id, n.id);
    assert_eq!(back[0].display_text, "Water log");
}

#[test]
fn ai_consent_filters_notes_and_tasks() {
    let mut db = memory_db();
    db.create_note("Private note", "secret blood result", &[], false).unwrap();
    db.create_note("Shared note", "public blood result", &[], true).unwrap();
    db.create_task("Private task", "secret task", 0, None, None, false).unwrap();
    db.create_task("Shared task", "public task", 2, None, None, true).unwrap();

    let all = db.ai_context(None, 50).unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|i| i.title.starts_with("Shared")));

    let filtered = db.ai_context(Some("blood"), 50).unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].title, "Shared note");

    // Toggling consent makes an item visible or hidden immediately.
    let private = db.list_notes(false, None).unwrap().into_iter().find(|n| n.title == "Private note").unwrap();
    db.update_note(&private.id, None, None, None, Some(true)).unwrap();
    let after = db.ai_context(Some("blood"), 50).unwrap();
    assert_eq!(after.len(), 2);
}

#[test]
fn template_validation_log_save_and_hlc_dedup() {
    let mut db = memory_db();
    let tpl = LogTemplate {
        id: "water".into(),
        name: "Water".into(),
        icon: None,
        default_tags: vec![],
        default_links: vec![],
        shortcut_enabled: true,
        markdown_tpl: None,
        fields: vec![TemplateField {
            key: "amount".into(),
            label: "Amount".into(),
            field_type: "unit".into(),
            unit: Some("ml".into()),
            options: vec![],
            required: true,
            min: Some(0.0),
            max: Some(5000.0),
        }],
        presets: vec![json!({"name": "Glass", "values": {"amount": 250}})],
        is_pinned: true,
    };
    db.save_template(&tpl).unwrap();

    let entry = db
        .save_log_entry("water", &json!({"amount": 300}), Some(1_700_000_000_000), None, None)
        .unwrap();
    assert!(entry.rendered_md.contains("300 ml"));

    assert!(db.save_log_entry("water", &json!({"amount": 9000}), Some(1), None, None).is_err());

    let ext1 = db
        .apply_external_log_entry(
            "water",
            &json!({"amount": 300}),
            1_700_000_000_000,
            "health_connect",
            "hc-1",
            "0001700000000000-00001-health",
        )
        .unwrap();
    // Older remote clock must not overwrite.
    let ext_old = db
        .apply_external_log_entry(
            "water",
            &json!({"amount": 999}),
            1_700_000_000_000,
            "health_connect",
            "hc-1",
            "0001600000000000-00001-health",
        )
        .unwrap();
    assert_eq!(ext_old.id, ext1.id);
    assert_eq!(ext_old.data["amount"], 300);

    // Newer remote clock wins and updates the same row.
    let ext_new = db
        .apply_external_log_entry(
            "water",
            &json!({"amount": 450}),
            1_700_000_000_000,
            "health_connect",
            "hc-1",
            "0001800000000000-00001-health",
        )
        .unwrap();
    assert_eq!(ext_new.id, ext1.id);
    assert_eq!(ext_new.data["amount"], 450);
    assert_eq!(db.list_log_entries(Some("water"), None).unwrap().len(), 2);
}

#[test]
fn providers_commands_and_sync_state() {
    let mut db = memory_db();
    // Raw API keys are rejected; only secret references are stored.
    let bad = db.save_provider(&omni_core::db::AiProvider {
        id: String::new(),
        kind: "openai".into(),
        name: "OpenAI".into(),
        base_url: "https://api.openai.com/v1".into(),
        model_name: "gpt".into(),
        auth_ref: "sk-secret".into(),
        enabled: true,
        config: json!({}),
        updated_at: 0,
    });
    assert!(bad.is_err());

    let p = db
        .save_provider(&omni_core::db::AiProvider {
            id: String::new(),
            kind: "ollama".into(),
            name: "Ollama".into(),
            base_url: "http://localhost:11434/v1".into(),
            model_name: "qwen".into(),
            auth_ref: "ollama_local".into(),
            enabled: true,
            config: json!({"timeoutMs": 30000}),
            updated_at: 0,
        })
        .unwrap();
    assert_eq!(db.list_providers().unwrap().len(), 1);
    db.delete_provider(&p.id).unwrap();
    assert!(db.list_providers().unwrap().is_empty());

    let st = db
        .set_sync_state("health_connect", Some("cursor-1"), "ok", None)
        .unwrap();
    assert_eq!(st.cursor_token.as_deref(), Some("cursor-1"));
    assert!(st.last_synced_at.is_some());

    let cmd = db
        .save_command(&omni_core::db::CommandConfig {
            id: String::new(),
            command_id: "notes.new".into(),
            alias: Some("nn".into()),
            hotkey: Some("Ctrl+Shift+N".into()),
            pinned_order: Some(1),
            macro_steps: json!([{"action": "open", "target": "notes"}]),
            enabled: true,
        })
        .unwrap();
    let again = db
        .save_command(&omni_core::db::CommandConfig {
            id: String::new(),
            command_id: "notes.new".into(),
            alias: Some("new".into()),
            hotkey: None,
            pinned_order: Some(1),
            macro_steps: json!([]),
            enabled: true,
        })
        .unwrap();
    assert_eq!(again.id, cmd.id);
    assert_eq!(db.list_commands().unwrap().len(), 1);
    assert_eq!(db.list_commands().unwrap()[0].alias.as_deref(), Some("new"));
}

#[test]
fn json_dispatch_round_trip() {
    let mut db = memory_db();
    let created = dispatch(&mut db, "notes.create", &json!({"title": "Test", "aiReadable": true})).unwrap();
    let id = created["id"].as_str().unwrap().to_string();
    let list = dispatch(&mut db, "notes.list", &json!({})).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1);
    let ctx = dispatch(&mut db, "ai.context", &json!({"limit": 5})).unwrap();
    assert_eq!(ctx.as_array().unwrap().len(), 1);
    let task = dispatch(&mut db, "tasks.create", &json!({"title": "Do it", "aiReadable": false})).unwrap();
    let tid = task["id"].as_str().unwrap().to_string();
    let done = dispatch(&mut db, "tasks.setStatus", &json!({"id": tid, "status": "done"})).unwrap();
    assert_eq!(done["status"], "done");
    let _ = dispatch(&mut db, "notes.delete", &json!({"id": id})).unwrap();
    assert!(dispatch(&mut db, "nope.method", &json!({})).is_err());
}
