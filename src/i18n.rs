//! Linux adapter: resolves the GSettings language choice to a core `Lang`.
//! Translations live in `regenschirm_core::i18n` (embedded from `po/de.po`).

use regenschirm_core::i18n::{Lang, set_lang};

/// Must run once at startup, before any threads are spawned.
pub fn init(language: &str) {
    let resolved = match language {
        "de" => Lang::De,
        "en" => Lang::En,
        _ => {
            if system_lang_de() { Lang::De } else { Lang::En }
        }
    };
    set_lang(resolved);
}

fn is_c_locale(l: &str) -> bool {
    matches!(l, "C" | "POSIX") || l.starts_with("C.")
}

fn is_de(language: Option<&str>, vars: [Option<&str>; 3]) -> bool {
    let posix = vars.into_iter().flatten().find(|l| !l.is_empty());
    // GNU gettext evaluates LANGUAGE first unless the POSIX locale is C/POSIX.
    if !posix.is_some_and(is_c_locale) {
        if let Some(first) = language.and_then(|l| l.split(':').find(|s| !s.is_empty())) {
            return first.starts_with("de");
        }
    }
    posix.map(|l| l.starts_with("de")).unwrap_or(false)
}

fn system_lang_de() -> bool {
    let language = std::env::var("LANGUAGE").ok();
    let vars = ["LC_ALL", "LC_MESSAGES", "LANG"].map(|k| std::env::var(k).ok());
    is_de(language.as_deref(), vars.each_ref().map(|v| v.as_deref()))
}

/// Is the UI German? Reads only GSettings and the environment, never the
/// Settings portal, so it is cheap enough for every settings change.
pub fn is_german(s: &crate::settings::Settings) -> bool {
    s.string("language") == "de" || (s.string("language") == "system" && system_lang_de())
}

/// Translate a message id.
pub fn tr(msgid: &str) -> String {
    regenschirm_core::i18n::tr(msgid)
}

/// Translate then substitute `{name}` placeholders.
pub fn tr_fmt(msgid: &str, args: &[(&str, &str)]) -> String {
    regenschirm_core::i18n::tr_fmt(msgid, args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_precedence() {
        assert!(!is_de(None, [Some("en_US.UTF-8"), Some("en_US.UTF-8"), Some("de_DE.UTF-8")]));
        assert!(!is_de(None, [None, Some("en_US.UTF-8"), Some("de_DE.UTF-8")]));
        assert!(is_de(None, [None, Some("de_DE.UTF-8"), Some("de_DE.UTF-8")]));
        assert!(is_de(None, [None, None, Some("de_DE.UTF-8")]));
        assert!(is_de(None, [Some(""), None, Some("de_DE.UTF-8")]));
        assert!(!is_de(None, [None, None, Some("")]));
        assert!(!is_de(None, [None, None, None]));
        // LANGUAGE overrides LANG/LC_MESSAGES unless POSIX locale is C/POSIX.
        assert!(!is_de(Some("en_US:en"), [None, None, Some("de_DE.UTF-8")]));
        assert!(is_de(Some("de:en"), [None, None, Some("en_US.UTF-8")]));
        assert!(is_de(Some(":de"), [None, None, Some("en_US.UTF-8")]));
        assert!(!is_de(Some("de"), [None, None, Some("C.UTF-8")]));
        assert!(!is_de(Some("de"), [Some("C"), None, Some("de_DE.UTF-8")]));
    }
}
