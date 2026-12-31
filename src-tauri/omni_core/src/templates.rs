//! Declarative log templates: validation and Markdown rendering.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

pub const FIELD_TYPES: [&str; 11] = [
    "text",
    "number",
    "unit",
    "slider",
    "boolean",
    "single_select",
    "multi_select",
    "timestamp",
    "duration",
    "location",
    "entity_ref",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateField {
    pub key: String,
    pub label: String,
    #[serde(rename = "type")]
    pub field_type: String,
    #[serde(default)]
    pub unit: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogTemplate {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub default_tags: Vec<String>,
    #[serde(default)]
    pub default_links: Vec<String>,
    #[serde(default)]
    pub shortcut_enabled: bool,
    #[serde(default)]
    pub markdown_tpl: Option<String>,
    #[serde(default)]
    pub fields: Vec<TemplateField>,
    #[serde(default)]
    pub presets: Vec<Value>,
    #[serde(default)]
    pub is_pinned: bool,
}

/// Validate a template before it is saved. Returns every problem found.
pub fn validate_template(tpl: &LogTemplate) -> Vec<String> {
    let mut errors = Vec::new();
    if tpl.id.trim().is_empty() {
        errors.push("template id is required".into());
    }
    if tpl.name.trim().is_empty() {
        errors.push("template name is required".into());
    }
    let mut seen = HashSet::new();
    for f in &tpl.fields {
        if f.key.trim().is_empty() {
            errors.push("field key is required".into());
            continue;
        }
        if !seen.insert(f.key.clone()) {
            errors.push(format!("duplicate field key '{}'", f.key));
        }
        if f.label.trim().is_empty() {
            errors.push(format!("field '{}' needs a label", f.key));
        }
        if !FIELD_TYPES.contains(&f.field_type.as_str()) {
            errors.push(format!(
                "field '{}' has unknown type '{}'",
                f.key, f.field_type
            ));
        }
        if matches!(f.field_type.as_str(), "single_select" | "multi_select") && f.options.is_empty() {
            errors.push(format!("field '{}' needs options", f.key));
        }
        if let (Some(min), Some(max)) = (f.min, f.max) {
            if min > max {
                errors.push(format!("field '{}' has min above max", f.key));
            }
        }
    }
    errors
}

fn num_value(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn format_value(v: &Value, unit: Option<&str>) -> String {
    let base = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    match unit {
        Some(u) if !u.trim().is_empty() && !base.is_empty() => format!("{} {}", base, u.trim()),
        _ => base,
    }
}

/// Validate values against the template and return Markdown.
/// Uses `markdown_tpl` when present (`{{key}}` placeholders), otherwise a bullet list.
pub fn render_markdown(tpl: &LogTemplate, values: &Value) -> Result<String, String> {
    let errors = validate_template(tpl);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    let obj = values
        .as_object()
        .ok_or_else(|| "values must be a JSON object".to_string())?;
    let mut resolved: Vec<(String, String)> = Vec::new();
    for f in &tpl.fields {
        let raw = obj.get(&f.key).cloned().unwrap_or(Value::Null);
        if raw.is_null() {
            if f.required {
                return Err(format!("field '{}' ({}) is required", f.key, f.label));
            }
            continue;
        }
        match f.field_type.as_str() {
            "number" | "unit" | "slider" | "duration" => {
                let n = num_value(&raw)
                    .ok_or_else(|| format!("field '{}' must be a number", f.key))?;
                if let Some(min) = f.min {
                    if n < min {
                        return Err(format!("field '{}' is below {}", f.key, min));
                    }
                }
                if let Some(max) = f.max {
                    if n > max {
                        return Err(format!("field '{}' is above {}", f.key, max));
                    }
                }
            }
            "boolean" => {
                if !raw.is_boolean() {
                    return Err(format!("field '{}' must be true or false", f.key));
                }
            }
            "single_select" => {
                let s = raw
                    .as_str()
                    .ok_or_else(|| format!("field '{}' must be text", f.key))?;
                if !f.options.iter().any(|o| o == s) {
                    return Err(format!("field '{}' value '{}' is not an option", f.key, s));
                }
            }
            "multi_select" => {
                let arr = raw
                    .as_array()
                    .ok_or_else(|| format!("field '{}' must be a list", f.key))?;
                for item in arr {
                    let s = item
                        .as_str()
                        .ok_or_else(|| format!("field '{}' list items must be text", f.key))?;
                    if !f.options.iter().any(|o| o == s) {
                        return Err(format!("field '{}' value '{}' is not an option", f.key, s));
                    }
                }
            }
            "timestamp" | "text" | "location" | "entity_ref" => {
                if !(raw.is_string() || raw.is_number()) {
                    return Err(format!("field '{}' must be text or a timestamp", f.key));
                }
            }
            _ => {}
        }
        let unit = f.unit.as_deref().filter(|_| matches!(f.field_type.as_str(), "unit" | "number" | "slider" | "duration"));
        resolved.push((f.key.clone(), format_value(&raw, unit)));
    }

    if let Some(md) = tpl.markdown_tpl.as_deref().filter(|s| !s.trim().is_empty()) {
        let mut out = md.to_string();
        for f in &tpl.fields {
            let val = resolved
                .iter()
                .find(|(k, _)| k == &f.key)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            out = out.replace(&format!("{{{{{}}}}}", f.key), &val);
            out = out.replace(&format!("{{{{{}}}}}", f.label), &val);
        }
        return Ok(out);
    }

    let mut out = format!("# {}\n\n", tpl.name);
    for f in &tpl.fields {
        if let Some((_, v)) = resolved.iter().find(|(k, _)| k == &f.key) {
            out.push_str(&format!("- **{}**: {}\n", f.label, v));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample() -> LogTemplate {
        LogTemplate {
            id: "water".into(),
            name: "Water".into(),
            icon: Some("droplet".into()),
            default_tags: vec!["hydration".into()],
            default_links: vec![],
            shortcut_enabled: true,
            markdown_tpl: None,
            fields: vec![
                TemplateField {
                    key: "amount".into(),
                    label: "Amount".into(),
                    field_type: "unit".into(),
                    unit: Some("ml".into()),
                    options: vec![],
                    required: true,
                    min: Some(0.0),
                    max: Some(5000.0),
                },
                TemplateField {
                    key: "source".into(),
                    label: "Source".into(),
                    field_type: "single_select".into(),
                    unit: None,
                    options: vec!["glass".into(), "bottle".into()],
                    required: false,
                    min: None,
                    max: None,
                },
            ],
            presets: vec![json!({"name": "Glass", "values": {"amount": 250}})],
            is_pinned: true,
        }
    }

    #[test]
    fn validates_and_renders() {
        let tpl = sample();
        assert!(validate_template(&tpl).is_empty());
        let md = render_markdown(&tpl, &json!({"amount": 300, "source": "bottle"})).unwrap();
        assert!(md.contains("**Amount**: 300 ml"));
        assert!(md.contains("**Source**: bottle"));
    }

    #[test]
    fn rejects_bad_values() {
        let tpl = sample();
        assert!(render_markdown(&tpl, &json!({"amount": 9000})).is_err());
        assert!(render_markdown(&tpl, &json!({"source": "glass"})).is_err());
        assert!(render_markdown(&tpl, &json!({"amount": 200, "source": "can"})).is_err());
    }

    #[test]
    fn markdown_template_placeholders() {
        let mut tpl = sample();
        tpl.markdown_tpl = Some("Drank {{amount}} from {{source}}.".into());
        let md = render_markdown(&tpl, &json!({"amount": 250, "source": "glass"})).unwrap();
        assert_eq!(md, "Drank 250 ml from glass.");
    }

    #[test]
    fn catches_template_errors() {
        let mut tpl = sample();
        tpl.fields[1].options.clear();
        tpl.fields.push(tpl.fields[0].clone());
        let errors = validate_template(&tpl);
        assert!(errors.iter().any(|e| e.contains("needs options")));
        assert!(errors.iter().any(|e| e.contains("duplicate")));
    }
}
