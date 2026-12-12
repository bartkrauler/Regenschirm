//! Embeds `po/de.po` as a static lookup table so every platform shares the
//! one translation source of truth (no gettext, no .mo files).

use std::env;
use std::path::PathBuf;

/// Extracts the contents of a PO string literal starting at the first `"`.
fn literal(s: &str) -> String {
    let Some(start) = s.find('"') else { return String::new() };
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

fn main() {
    println!("cargo:rerun-if-changed=../../po/de.po");
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = manifest.join("../../po/de.po");
    let text = std::fs::read_to_string(&src).expect("po/de.po readable");
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut msgid: Option<String> = None;
    let mut msgstr: Option<String> = None;
    let mut finish = |msgid: &mut Option<String>, msgstr: &mut Option<String>| {
        if let (Some(id), Some(s)) = (msgid.take(), msgstr.take()) {
            // An untranslated entry (`msgstr ""`) must fall back to English.
            if !id.is_empty() && !s.is_empty() {
                entries.push((id, s));
            }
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
            if msgstr.is_some() {
                msgstr.as_mut().unwrap().push_str(&literal(t));
            } else if let Some(id) = msgid.as_mut() {
                id.push_str(&literal(t));
            }
        } else if t.is_empty() {
            finish(&mut msgid, &mut msgstr);
        }
    }
    finish(&mut msgid, &mut msgstr);

    let mut code = String::from(
        "pub fn lookup_de(msgid: &str) -> Option<&'static str> {\n    match msgid {\n",
    );
    for (id, de) in &entries {
        code.push_str(&format!("        {id:?} => Some({de:?}),\n"));
    }
    code.push_str("        _ => None,\n    }\n}\n");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap()).join("translations_de.rs");
    std::fs::write(out, code).expect("write translations");
}
