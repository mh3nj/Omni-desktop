//! wasm-bindgen exports for the pure logic (links, templates, HLC).
//! Build: `cargo build --target wasm32-unknown-unknown --no-default-features --features wasm`.
//! The SQLite/OPFS repository for the Web Worker is added in Phase 3.

use crate::hlc::Hlc;
use crate::templates::{render_markdown, validate_template, LogTemplate};
use crate::wiki::{parse_wikilinks, rewrite_wikilinks};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[wasm_bindgen]
pub fn parse_wikilinks_json(body: &str) -> String {
    serde_json::to_string(&parse_wikilinks(body)).unwrap_or_else(|_| "[]".to_string())
}

#[wasm_bindgen]
pub fn rewrite_wikilinks_json(body: &str, old_title: &str, new_title: &str) -> String {
    let (next, count) = rewrite_wikilinks(body, old_title, new_title);
    serde_json::json!({ "body": next, "count": count }).to_string()
}

#[wasm_bindgen]
pub fn validate_template_json(template_json: &str) -> String {
    match serde_json::from_str::<LogTemplate>(template_json) {
        Ok(tpl) => {
            let errors = validate_template(&tpl);
            serde_json::json!({ "ok": errors.is_empty(), "errors": errors }).to_string()
        }
        Err(e) => serde_json::json!({ "ok": false, "errors": [format!("invalid template JSON: {}", e)] })
            .to_string(),
    }
}

#[wasm_bindgen]
pub fn render_template_json(template_json: &str, values_json: &str) -> String {
    let tpl = match serde_json::from_str::<LogTemplate>(template_json) {
        Ok(t) => t,
        Err(e) => {
            return serde_json::json!({ "ok": false, "error": format!("invalid template JSON: {}", e) })
                .to_string()
        }
    };
    let values: serde_json::Value = match serde_json::from_str(values_json) {
        Ok(v) => v,
        Err(e) => {
            return serde_json::json!({ "ok": false, "error": format!("invalid values JSON: {}", e) })
                .to_string()
        }
    };
    match render_markdown(&tpl, &values) {
        Ok(md) => serde_json::json!({ "ok": true, "markdown": md }).to_string(),
        Err(e) => serde_json::json!({ "ok": false, "error": e }).to_string(),
    }
}

#[wasm_bindgen]
pub fn hlc_now(node: &str) -> String {
    Hlc::now(node).to_string()
}

#[wasm_bindgen]
pub fn hlc_merge_json(a: &str, b: &str) -> String {
    match (Hlc::parse(a), Hlc::parse(b)) {
        (Ok(x), Ok(y)) => Hlc::merge(&x, &y).to_string(),
        _ => String::new(),
    }
}
