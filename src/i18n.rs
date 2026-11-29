//! gettext setup. English is the source language; German lives in po/de.po.

use gettextrs::{bind_textdomain_codeset, bindtextdomain, gettext, setlocale, textdomain, LocaleCategory};

pub const DOMAIN: &str = "regenschirm";

/// Must run once at startup, before any threads are spawned.
pub fn init(language: &str) {
    if language != "system" {
        // SAFETY: single-threaded startup, before the GTK main loop or any worker exists.
        unsafe { std::env::set_var("LANGUAGE", language); }
    }
    // SAFETY: same as above; setlocale is required before gettext.
    unsafe { setlocale(LocaleCategory::LcAll, ""); }
    // GNU gettext ignores LANGUAGE in the C/POSIX locale; switch LC_MESSAGES
    // so an explicit non-English language choice still loads translations.
    if language != "system" && language != "en" {
        let cur = unsafe { setlocale(LocaleCategory::LcMessages, "") }
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        if matches!(cur.as_str(), "" | "C" | "POSIX") || cur.starts_with("C.") {
            for loc in ["de_DE.UTF-8", "de_DE.utf8", "en_US.UTF-8", "en_US.utf8"] {
                if unsafe { setlocale(LocaleCategory::LcMessages, loc) }.is_some() {
                    break;
                }
            }
        }
    }
    let dir = std::env::var("REGENSCHIRM_LOCALEDIR")
        .unwrap_or_else(|_| "/app/share/locale".to_string());
    let _ = bindtextdomain(DOMAIN, &dir);
    let _ = bind_textdomain_codeset(DOMAIN, "UTF-8");
    let _ = textdomain(DOMAIN);
}

/// Translate a message id.
pub fn tr(msgid: &str) -> String {
    gettext(msgid)
}

/// Translate then substitute `{name}` placeholders.
pub fn tr_fmt(msgid: &str, args: &[(&str, &str)]) -> String {
    let mut s = gettext(msgid);
    for (k, v) in args {
        s = s.replace(&format!("{{{}}}", k), v);
    }
    s
}
