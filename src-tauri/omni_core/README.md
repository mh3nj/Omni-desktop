# omni_core

Shared local-first domain core for Omni (MIT). One source of truth for desktop
(Tauri), Android (Flutter) and web. It lives inside the desktop repo at
`src-tauri/omni_core`, so a fresh desktop clone builds without an extra checkout.

## Modules

| Module | Purpose |
| --- | --- |
| `src/hlc.rs` | Hybrid Logical Clock: generate, parse, merge, receive/send ordering |
| `src/wiki.rs` | `[[title]]`, `[[title|alias]]`, `[[type:id]]` parser and rename rewrite |
| `src/templates.rs` | Template validation (11 field types) and Markdown rendering |
| `src/db.rs` | SQLite (WAL) migrations + repositories: notes, tasks, links, templates, log entries, AI providers, external sync state, command registry |
| `src/api.rs` | `dispatch(db, method, args) -> JSON` shared by every binding |
| `src/wasm.rs` | wasm-bindgen exports for the pure logic (feature `wasm`) |

## Database

SQLite with `PRAGMA user_version` migrations (current: 1). Tables: `notes`,
`tasks`, `links`, `templates`, `log_entries`, `ai_providers`,
`external_sync_state`, `command_registry_config`, plus FTS5 tables
`notes_fts` / `tasks_fts`.

Design rules:

- `ai_readable` defaults to `0` (closed). `ai_context` returns only rows with
  `ai_readable = 1` and never returns deleted rows.
- `ai_providers.auth_ref` stores a secret reference name. Raw API keys are
  rejected by validation.
- External log records are deduplicated on `(external_source, external_record_id)`.
- Conflicts resolve by HLC: the higher clock wins; equal clocks tie-break on node id.

## Build and test

```bash
cargo test                                   # native SQLite repository + unit tests
cargo check --target wasm32-unknown-unknown --no-default-features --features wasm
```

## Bindings

- Desktop (Tauri): `src-tauri/src/lib.rs` manages `CoreState(Mutex<omni_core::Db>)`
  and exposes `omni_core_call(method, args)`. Frontend client: `src/utils/omniCore.ts`.
- Android (FRB): call the same `dispatch` function through a `flutter_rust_bridge`
  wrapper (Phase 4).
- Web (WASM + OPFS): pure logic bindings are ready (`src/wasm.rs`). The OPFS SQLite
  repository inside a Web Worker is Phase 3.

## Local model (testing only)

`model-manifest.json` lists the on-demand model files:
`qwen35_2b_q4.litertlm` (1.07 GB, sha256 `dae29484...`) and `tokenizer.json`.
The 1.9 GB `qwen35_2b.litertlm` variant must not be downloaded or bundled.
The model is never shipped inside release binaries.
