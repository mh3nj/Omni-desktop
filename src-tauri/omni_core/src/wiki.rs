//! Wiki-link parsing and rename rewriting.
//!
//! Supported forms:
//! - `[[title]]`
//! - `[[title|alias]]`
//! - `[[type:id]]`
//! - `[[type:id|alias]]` where type is one of `note`, `task`, `template`, `log`.

use serde::{Deserialize, Serialize};

pub const LINK_TYPES: [&str; 4] = ["note", "task", "template", "log"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WikiLink {
    /// Empty when the link is title based (`[[title]]`).
    pub target_type: String,
    /// Set for `[[type:id]]` links.
    pub target_id: Option<String>,
    /// Title or id text used to resolve the target.
    pub target_title: String,
    /// Text shown in the UI and in the backlinks panel.
    pub display_text: String,
    /// 1-based line number inside the source body.
    pub line_no: i64,
    /// Original token, including brackets.
    pub raw: String,
}

fn is_typed_left(left: &str) -> Option<(&str, &str)> {
    let (kind, id) = left.split_once(':')?;
    let kind = kind.trim();
    let id = id.trim();
    if id.is_empty() || !LINK_TYPES.contains(&kind) {
        return None;
    }
    Some((kind, id))
}

/// Parse every `[[...]]` token in a Markdown body.
pub fn parse_wikilinks(body: &str) -> Vec<WikiLink> {
    let mut out = Vec::new();
    for (idx, line) in body.lines().enumerate() {
        let mut rest = line;
        while let Some(start) = rest.find("[[") {
            let after_open = &rest[start + 2..];
            let Some(end) = after_open.find("]]") else {
                break;
            };
            let inner = &after_open[..end];
            rest = &after_open[end + 2..];
            if inner.trim().is_empty() || inner.contains('[') || inner.contains('\n') {
                continue;
            }
            let (left_raw, alias) = match inner.split_once('|') {
                Some((l, a)) => (l.trim(), Some(a.trim()).filter(|a| !a.is_empty())),
                None => (inner.trim(), None),
            };
            if left_raw.is_empty() {
                continue;
            }
            let (target_type, target_id, title) = match is_typed_left(left_raw) {
                Some((kind, id)) => (kind.to_string(), Some(id.to_string()), id.to_string()),
                None => (String::new(), None, left_raw.to_string()),
            };
            let display_text = alias
                .map(|a| a.to_string())
                .unwrap_or_else(|| title.clone());
            out.push(WikiLink {
                target_type,
                target_id,
                target_title: title,
                display_text,
                line_no: idx as i64 + 1,
                raw: format!("[[{}]]", inner),
            });
        }
    }
    out
}

/// Replace `[[old_title]]` / `[[old_title|alias]]` with `[[new_title]]` in a body.
/// Typed `[[type:id]]` links are not touched because ids never change on rename.
pub fn rewrite_wikilinks(body: &str, old_title: &str, new_title: &str) -> (String, usize) {
    let old_trim = old_title.trim();
    let new_trim = new_title.trim();
    if old_trim.is_empty() || new_trim.is_empty() || old_trim == new_trim {
        return (body.to_string(), 0);
    }
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    let mut count = 0usize;
    while let Some(start) = rest.find("[[") {
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("]]") else {
            break;
        };
        let inner = &after_open[..end];
        out.push_str(&rest[..start]);
        let (left_raw, alias) = match inner.split_once('|') {
            Some((l, a)) => (l.trim().to_string(), Some(a.trim().to_string()).filter(|a| !a.is_empty())),
            None => (inner.trim().to_string(), None),
        };
        let typed = is_typed_left(&left_raw);
        if typed.is_none() && left_raw == old_trim {
            count += 1;
            match alias {
                Some(a) => {
                    out.push_str(&format!("[[{}|{}]]", new_trim, a));
                }
                None => {
                    out.push_str(&format!("[[{}]]", new_trim));
                }
            }
        } else {
            out.push_str(&format!("[[{}]]", inner));
        }
        rest = &after_open[end + 2..];
    }
    out.push_str(rest);
    (out, count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_forms_with_line_numbers() {
        let body = "Line one [[Heart Rate]]\nSecond [[note:n123|Heart note]] and [[task:t1]]\n[[template:daily|Daily]]";
        let links = parse_wikilinks(body);
        assert_eq!(links.len(), 4);
        assert_eq!(links[0].target_title, "Heart Rate");
        assert_eq!(links[0].target_id, None);
        assert_eq!(links[0].line_no, 1);
        assert_eq!(links[1].target_type, "note");
        assert_eq!(links[1].target_id.as_deref(), Some("n123"));
        assert_eq!(links[1].display_text, "Heart note");
        assert_eq!(links[1].line_no, 2);
        assert_eq!(links[2].target_type, "task");
        assert_eq!(links[2].target_id.as_deref(), Some("t1"));
        assert_eq!(links[2].display_text, "t1");
        assert_eq!(links[3].target_type, "template");
        assert_eq!(links[3].line_no, 3);
    }

    #[test]
    fn ignores_empty_and_broken_tokens() {
        let links = parse_wikilinks(r#"[[ ]] [[]] [[a"#);
        assert!(links.is_empty());
        assert!(parse_wikilinks("[[unknown:x]]").first().unwrap().target_id.is_none());
    }

    #[test]
    fn rewrite_keeps_alias_and_typed_links() {
        let body = "See [[Old]] and [[Old|alias]] and [[note:abc|Old]].";
        let (next, n) = rewrite_wikilinks(body, "Old", "New");
        assert_eq!(n, 2);
        assert_eq!(next, "See [[New]] and [[New|alias]] and [[note:abc|Old]].");
    }
}
