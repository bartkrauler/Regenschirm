//! Embedded translations generated from `po/de.po` by `build.rs`.
//! English is the source language (the msgid); German is the lookup table.

use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    De,
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    if LANG.load(Ordering::Relaxed) == 1 { Lang::De } else { Lang::En }
}

include!(concat!(env!("OUT_DIR"), "/translations_de.rs"));

pub fn tr_lang(lang: Lang, msgid: &str) -> String {
    match lang {
        Lang::De => lookup_de(msgid).unwrap_or(msgid).to_string(),
        Lang::En => msgid.to_string(),
    }
}

pub fn tr(msgid: &str) -> String {
    tr_lang(lang(), msgid)
}

fn tr_fmt_lang(lang: Lang, msgid: &str, args: &[(&str, &str)]) -> String {
    let mut s = tr_lang(lang, msgid);
    for (k, v) in args {
        s = s.replace(&format!("{{{}}}", k), v);
    }
    s
}

pub fn tr_fmt(msgid: &str, args: &[(&str, &str)]) -> String {
    tr_fmt_lang(lang(), msgid, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn german_strings_from_po() {
        assert_eq!(tr_lang(Lang::De, "About Regenschirm"), "Über Regenschirm");
        assert_eq!(tr_lang(Lang::De, "Cloud cover"), "Bewölkung");
        // Long single-line msgid used by the details view.
        let wind = "Wind is the average movement of air near the ground over the past ten minutes. The direction names where the wind comes from: a westerly wind blows from west to east.";
        assert!(tr_lang(Lang::De, wind).starts_with("Wind ist die durchschnittliche"));
    }

    #[test]
    fn placeholder_substitution() {
        assert_eq!(tr_fmt_lang(Lang::De, "+{m} min", &[("m", "5")]), "+5 min");
        assert_eq!(
            tr_fmt_lang(Lang::De, "Thunderstorm in about {minutes} minutes", &[("minutes", "20")]),
            "Gewitter in etwa 20 Minuten"
        );
    }

    #[test]
    fn english_fallback_for_unknown_and_english() {
        assert_eq!(tr_lang(Lang::De, "No such string"), "No such string");
        assert_eq!(tr_lang(Lang::En, "About Regenschirm"), "About Regenschirm");
    }
}
