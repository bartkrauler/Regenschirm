//! Embeds `po/*.po` as static lookup tables so every platform shares the
//! one translation source of truth (no gettext, no .mo files).
//! English is the source language (the msgid); each `lookup_<code>` maps
//! msgids to that language. Untranslated entries fall back to English.

use std::env;
use std::path::PathBuf;

const CODES: &[&str] = &["de", "es", "fr", "sv", "nb", "da", "fi", "pl"];

/// Extracts the contents of a PO string literal starting at the first `"`.
fn literal(s: &str) -> String {
    let Some(start) = s.find('"') else {
        return String::new();
    };
    let rest = &s[start + 1..];
    let mut out = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '"' {
            break;
        }
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_po(text: &str) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut msgid: Option<String> = None;
    let mut msgstr: Option<String> = None;
    let mut finish = |msgid: &mut Option<String>, msgstr: &mut Option<String>| {
        if let (Some(id), Some(s)) = (msgid.take(), msgstr.take())
            && !id.is_empty()
            && !s.is_empty()
        {
            entries.push((id, s));
        }
    };
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("msgid ") {
            finish(&mut msgid, &mut msgstr);
            msgid = Some(literal(t));
        } else if t.starts_with("msgstr ") {
            msgstr = Some(literal(t));
        } else if t.starts_with('"') {
            if let Some(s) = msgstr.as_mut() {
                s.push_str(&literal(t));
            } else if let Some(id) = msgid.as_mut() {
                id.push_str(&literal(t));
            }
        } else if t.is_empty() {
            finish(&mut msgid, &mut msgstr);
        }
    }
    finish(&mut msgid, &mut msgstr);
    entries
}

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    for code in CODES {
        let name = format!("../../po/{code}.po");
        println!("cargo:rerun-if-changed={name}");
        let src = manifest.join(format!("../../po/{code}.po"));
        let text =
            std::fs::read_to_string(&src).unwrap_or_else(|e| panic!("po/{code}.po readable: {e}"));
        let mut entries = parse_po(&text);
        // Sorted by msgid in UTF-8 byte order (`str` Ord), so binary search works.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|a, b| a.0 == b.0);
        let upper = code.to_uppercase();
        let mut code_str = format!("pub static LOOKUP_{upper}: &[(&str, &str)] = &[\n");
        for (id, s) in &entries {
            code_str.push_str(&format!("    ({id:?}, {s:?}),\n"));
        }
        code_str.push_str(&format!(
            "];\n\npub fn lookup_{code}(msgid: &str) -> Option<&'static str> {{\n    LOOKUP_{upper}\n        .binary_search_by(|entry| entry.0.cmp(msgid))\n        .ok()\n        .map(|index| LOOKUP_{upper}[index].1)\n}}\n"
        ));
        let out = out_dir.join(format!("translations_{code}.rs"));
        std::fs::write(out, code_str).expect("write translations");
    }
}
