//! Embedded translations generated from `po/*.po` by `build.rs`.
//! English is the source language (the msgid); each other language is a
//! lookup table. Missing entries fall back to English.
//!
//! The default active language is a process-wide atomic (`LANG`), overridable
//! per thread with `with_lang` so background workers cannot flip the UI's
//! language. UI code translates through `tr`/`tr_fmt` at render time; cached
//! reports store msgids or semantic values, so switching language takes effect
//! without refetching. In English the app's own name is remapped to "Umbrella".

use std::cell::Cell;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    De,
    Es,
    Fr,
    Sv,
    Nb,
    Da,
    Fi,
    Pl,
}

impl Lang {
    /// Resolve a language/setting/locale string ("de", "fr_FR.UTF-8",
    /// "no_NO", "system", …) to a supported language. Unknown, "C" and
    /// "POSIX" fall back to English.
    pub fn from_code(s: &str) -> Lang {
        let first = s
            .trim()
            .split(['_', '-', '.', ':', '@'])
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match first.as_str() {
            "de" => Lang::De,
            "es" => Lang::Es,
            "fr" => Lang::Fr,
            "sv" => Lang::Sv,
            "nb" | "nn" | "no" => Lang::Nb,
            "da" => Lang::Da,
            "fi" => Lang::Fi,
            "pl" => Lang::Pl,
            _ => Lang::En,
        }
    }

    pub fn from_u8(value: u8) -> Lang {
        match value {
            1 => Lang::De,
            2 => Lang::Es,
            3 => Lang::Fr,
            4 => Lang::Sv,
            5 => Lang::Nb,
            6 => Lang::Da,
            7 => Lang::Fi,
            8 => Lang::Pl,
            _ => Lang::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::De => "de",
            Lang::Es => "es",
            Lang::Fr => "fr",
            Lang::Sv => "sv",
            Lang::Nb => "nb",
            Lang::Da => "da",
            Lang::Fi => "fi",
            Lang::Pl => "pl",
        }
    }

    /// Decimal separator convention: comma everywhere except English.
    pub fn uses_decimal_comma(self) -> bool {
        self != Lang::En
    }

    pub fn is_german(self) -> bool {
        self == Lang::De
    }
}

/// Active language as `Lang` discriminant; 0 is English.
static LANG: AtomicU8 = AtomicU8::new(0);

thread_local! {
    static THREAD_LANG: Cell<Option<Lang>> = const { Cell::new(None) };
}

pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

fn global_lang() -> Lang {
    Lang::from_u8(LANG.load(Ordering::Relaxed))
}

pub fn lang() -> Lang {
    THREAD_LANG.with(Cell::get).unwrap_or_else(global_lang)
}

/// Run `f` with `lang` active on this thread, restoring the previous override
/// on normal return and on panic.
pub fn with_lang<R>(lang: Lang, f: impl FnOnce() -> R) -> R {
    struct Restore(Option<Lang>);
    impl Drop for Restore {
        fn drop(&mut self) {
            THREAD_LANG.with(|cell| cell.set(self.0));
        }
    }
    let previous = THREAD_LANG.with(|cell| cell.replace(Some(lang)));
    let _guard = Restore(previous);
    f()
}

include!(concat!(env!("OUT_DIR"), "/translations_de.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_es.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_fr.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_sv.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_nb.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_da.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_fi.rs"));
include!(concat!(env!("OUT_DIR"), "/translations_pl.rs"));

/// Look up `msgid` for a specific language without touching global state.
pub fn tr_lang(lang: Lang, msgid: &str) -> String {
    let hit = match lang {
        // The app name is Umbrella in English; only strings whose subject is
        // the app name itself are remapped, not generic prose.
        Lang::En => match msgid {
            "Regenschirm" => Some("Umbrella"),
            "About Regenschirm" => Some("About Umbrella"),
            "Quit Regenschirm" => Some("Quit Umbrella"),
            "Show Regenschirm in the GNOME notification center" => {
                Some("Show Umbrella in the GNOME notification center")
            }
            "Replaces the built-in GNOME Weather widget with weather forecasts, rain radar nowcast and warnings. Works even when Regenschirm is closed." => {
                Some(
                    "Replaces the built-in GNOME Weather widget with weather forecasts, rain radar nowcast and warnings. Works even when Umbrella is closed.",
                )
            }
            "Regenschirm checks every 15 minutes while it runs in the background. Warnings, radar, thunderstorms, aurora and pollen depend on the national service covering your location." => {
                Some(
                    "Umbrella checks every 15 minutes while it runs in the background. Warnings, radar, thunderstorms, aurora and pollen depend on the national service covering your location.",
                )
            }
            _ => None,
        },
        Lang::De => lookup_de(msgid),
        Lang::Es => lookup_es(msgid),
        Lang::Fr => lookup_fr(msgid),
        Lang::Sv => lookup_sv(msgid),
        Lang::Nb => lookup_nb(msgid),
        Lang::Da => lookup_da(msgid),
        Lang::Fi => lookup_fi(msgid),
        Lang::Pl => lookup_pl(msgid),
    };
    hit.unwrap_or(msgid).to_string()
}

pub fn tr(msgid: &str) -> String {
    tr_lang(lang(), msgid)
}

pub fn tr_fmt_lang(lang: Lang, msgid: &str, args: &[(&str, &str)]) -> String {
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
        let wind = "Wind is the average movement of air near the ground over the past ten minutes. The direction names where the wind comes from: a westerly wind blows from west to east.";
        assert!(tr_lang(Lang::De, wind).starts_with("Wind ist die durchschnittliche"));
    }

    #[test]
    fn other_languages_from_po() {
        assert!(!tr_lang(Lang::Es, "Cloud cover").is_empty());
        assert_ne!(tr_lang(Lang::Es, "Cloud cover"), "Cloud cover");
        assert_ne!(tr_lang(Lang::Fr, "Cloud cover"), "Cloud cover");
        assert_ne!(tr_lang(Lang::Sv, "Cloud cover"), "Cloud cover");
        assert_ne!(tr_lang(Lang::Nb, "Cloud cover"), "Cloud cover");
        assert_ne!(tr_lang(Lang::Da, "Cloud cover"), "Cloud cover");
        assert_ne!(tr_lang(Lang::Fi, "Cloud cover"), "Cloud cover");
        assert_ne!(tr_lang(Lang::Pl, "Cloud cover"), "Cloud cover");
    }

    #[test]
    fn fire_danger_descriptions_are_localized_in_every_language() {
        let ids = [
            "FOEN (BAFU) publishes the Swiss forest fire danger warning on a five-level scale from 1 (very low) to 5 (very high).",
            "Natural Resources Canada (CWFIS) publishes the daily Canadian fire danger rating on a five-level scale from 1 (very low) to 5 (very high).",
            "NOAA SPC fire weather outlooks and NWS fire danger indices are mapped to a five-level scale from 1 (very low) to 5 (very high).",
        ];
        for lang in [Lang::De, Lang::Es, Lang::Fr, Lang::Sv, Lang::Nb, Lang::Da, Lang::Fi, Lang::Pl] {
            for id in ids {
                let translated = tr_lang(lang, id);
                assert_ne!(translated, id, "{lang:?} missing translation for {id}");
                assert!(!translated.trim().is_empty());
            }
        }
    }

    #[test]
    fn avalanche_descriptions_are_localized_in_every_language() {
        let ids = [
            "Avalanche Canada publishes daily regional avalanche danger ratings on a five-level scale from 1 (low) to 5 (extreme), with avalanche problems and a short outlook.",
            "NVE / Varsom publishes daily avalanche danger ratings on a five-level scale from 1 (low) to 5 (extreme) and landslide warnings from yellow to red (levels 2 to 4).",
            "In Alpine regions Regenschirm links directly to the official regional avalanche service during the winter season, without a network request.",
            "The regional avalanche warning services publish daily EAWS CAAML v6 bulletins on the five-level European danger scale from 1 (low) to 5 (extreme), with danger ratings by elevation, avalanche problems, the snowpack situation and a tendency.",
        ];
        for lang in [Lang::De, Lang::Es, Lang::Fr, Lang::Sv, Lang::Nb, Lang::Da, Lang::Fi, Lang::Pl] {
            for id in ids {
                let translated = tr_lang(lang, id);
                assert_ne!(translated, id, "{lang:?} missing translation for {id}");
                assert!(!translated.trim().is_empty());
            }
        }
    }

    #[test]
    fn caaml_problem_and_elevation_labels_are_localized_in_every_language() {
        let ids = [
            "New snow",
            "Wind slab",
            "Persistent weak layer",
            "Wet snow",
            "Gliding snow",
            "Cornices",
            "Favourable situation",
            "No distinct avalanche problem",
            "Above treeline",
            "Below treeline",
            "Treeline",
            "Morning",
            "Afternoon",
        ];
        for lang in [Lang::De, Lang::Es, Lang::Fr, Lang::Sv, Lang::Nb, Lang::Da, Lang::Fi, Lang::Pl] {
            for id in ids {
                let translated = tr_lang(lang, id);
                assert_ne!(translated, id, "{lang:?} missing translation for {id}");
                assert!(!translated.trim().is_empty());
            }
        }
    }

    #[test]
    fn column_headings_are_localized_in_every_language() {
        let expected = [
            (Lang::De, "Regen", "Min", "Max"),
            (Lang::Es, "Lluvia", "Mín.", "Máx."),
            (Lang::Fr, "Pluie", "Min", "Max"),
            (Lang::Sv, "Regn", "Min", "Max"),
            (Lang::Nb, "Regn", "Min", "Maks"),
            (Lang::Da, "Regn", "Min.", "Maks."),
            (Lang::Fi, "Sade", "Min.", "Maks."),
            (Lang::Pl, "Deszcz", "Min.", "Maks."),
        ];
        for (lang, rain, min, max) in expected {
            assert_eq!(tr_lang(lang, "Rain"), rain, "Rain in {lang:?}");
            assert_eq!(tr_lang(lang, "Min"), min, "Min in {lang:?}");
            assert_eq!(tr_lang(lang, "Max"), max, "Max in {lang:?}");
        }
    }

    #[test]
    fn language_code_resolution() {
        assert_eq!(Lang::from_code("de"), Lang::De);
        assert_eq!(Lang::from_code("de_DE.UTF-8"), Lang::De);
        assert_eq!(Lang::from_code("FR_fr"), Lang::Fr);
        assert_eq!(Lang::from_code("no_NO.UTF-8"), Lang::Nb);
        assert_eq!(Lang::from_code("nn"), Lang::Nb);
        assert_eq!(Lang::from_code("sv_SE"), Lang::Sv);
        assert_eq!(Lang::from_code("pl_PL"), Lang::Pl);
        assert_eq!(Lang::from_code("es_ES"), Lang::Es);
        assert_eq!(Lang::from_code("da_DK"), Lang::Da);
        assert_eq!(Lang::from_code("fi_FI"), Lang::Fi);
        assert_eq!(Lang::from_code("en_US"), Lang::En);
        assert_eq!(Lang::from_code("C"), Lang::En);
        assert_eq!(Lang::from_code("system"), Lang::En);
        assert_eq!(Lang::from_code(""), Lang::En);
        assert!(Lang::Pl.uses_decimal_comma());
        assert!(!Lang::En.uses_decimal_comma());
        assert_eq!(Lang::Nb.code(), "nb");
    }

    #[test]
    fn placeholder_substitution() {
        assert_eq!(tr_fmt_lang(Lang::De, "+{m} min", &[("m", "5")]), "+5 min");
        assert_eq!(
            tr_fmt_lang(
                Lang::De,
                "Thunderstorm in about {minutes} minutes",
                &[("minutes", "20")]
            ),
            "Gewitter in etwa 20 Minuten"
        );
    }

    #[test]
    fn lookup_tables_are_sorted_and_complete() {
        fn check(table: &[(&str, &str)], lookup: fn(&str) -> Option<&'static str>) {
            assert!(
                table.windows(2).all(|pair| pair[0].0 < pair[1].0),
                "table is not sorted by msgid"
            );
            for (id, translation) in table {
                assert_eq!(lookup(id), Some(*translation), "{id}");
            }
            assert_eq!(lookup("No such string"), None);
        }
        check(LOOKUP_DE, lookup_de);
        check(LOOKUP_ES, lookup_es);
        check(LOOKUP_FR, lookup_fr);
        check(LOOKUP_SV, lookup_sv);
        check(LOOKUP_NB, lookup_nb);
        check(LOOKUP_DA, lookup_da);
        check(LOOKUP_FI, lookup_fi);
        check(LOOKUP_PL, lookup_pl);
    }

    #[test]
    fn app_name_is_localized_in_every_language() {
        assert_eq!(tr_lang(Lang::En, "Regenschirm"), "Umbrella");
        assert_eq!(tr_lang(Lang::De, "Regenschirm"), "Regenschirm");
        assert_eq!(tr_lang(Lang::Es, "Regenschirm"), "Paraguas");
        assert_eq!(tr_lang(Lang::Fr, "Regenschirm"), "Parapluie");
        assert_eq!(tr_lang(Lang::Sv, "Regenschirm"), "Paraply");
        assert_eq!(tr_lang(Lang::Nb, "Regenschirm"), "Paraply");
        assert_eq!(tr_lang(Lang::Da, "Regenschirm"), "Paraply");
        assert_eq!(tr_lang(Lang::Fi, "Regenschirm"), "Sateenvarjo");
        assert_eq!(tr_lang(Lang::Pl, "Regenschirm"), "Parasol");
        assert_eq!(tr_lang(Lang::En, "Quit Regenschirm"), "Quit Umbrella");
        assert_eq!(
            tr_lang(
                Lang::En,
                "Show Regenschirm in the GNOME notification center"
            ),
            "Show Umbrella in the GNOME notification center"
        );
        assert_eq!(
            tr_lang(
                Lang::En,
                "Replaces the built-in GNOME Weather widget with weather forecasts, rain radar nowcast and warnings. Works even when Regenschirm is closed."
            ),
            "Replaces the built-in GNOME Weather widget with weather forecasts, rain radar nowcast and warnings. Works even when Umbrella is closed."
        );
        assert_eq!(
            tr_lang(
                Lang::En,
                "Regenschirm checks every 15 minutes while it runs in the background. Warnings, radar, thunderstorms, aurora and pollen depend on the national service covering your location."
            ),
            "Umbrella checks every 15 minutes while it runs in the background. Warnings, radar, thunderstorms, aurora and pollen depend on the national service covering your location."
        );
    }

    #[test]
    fn with_lang_scopes_nests_and_restores_on_panic() {
        let global = lang();
        assert_eq!(lang(), global);
        with_lang(Lang::De, || {
            assert_eq!(lang(), Lang::De);
            assert_eq!(tr("Cloud cover"), tr_lang(Lang::De, "Cloud cover"));
            with_lang(Lang::Fr, || {
                assert_eq!(lang(), Lang::Fr);
                assert_eq!(tr("Cloud cover"), tr_lang(Lang::Fr, "Cloud cover"));
            });
            assert_eq!(lang(), Lang::De);
        });
        assert_eq!(lang(), global);

        let panicked = std::panic::catch_unwind(|| {
            with_lang(Lang::Pl, || {
                assert_eq!(lang(), Lang::Pl);
                panic!("unwind through with_lang");
            });
        });
        assert!(panicked.is_err());
        assert_eq!(lang(), global);
    }

    #[test]
    fn concurrent_with_lang_does_not_leak_between_threads() {
        let global = lang();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let german = tr_lang(Lang::De, "Cloud cover");
        let french = tr_lang(Lang::Fr, "Cloud cover");
        let run = |language, expected: String, barrier: std::sync::Arc<std::sync::Barrier>| {
            std::thread::spawn(move || {
                barrier.wait();
                for _ in 0..250 {
                    with_lang(language, || {
                        assert_eq!(tr("Cloud cover"), expected);
                        assert_eq!(
                            tr_fmt("Station {name}", &[("name", "X")]),
                            tr_fmt_lang(language, "Station {name}", &[("name", "X")])
                        );
                    });
                    assert_eq!(lang(), global, "override leaked outside with_lang");
                }
            })
        };
        let de = run(Lang::De, german, barrier.clone());
        let fr = run(Lang::Fr, french, barrier);
        de.join().unwrap();
        fr.join().unwrap();
        assert_eq!(lang(), global);
    }

    #[test]
    fn english_fallback_for_unknown_and_english() {
        assert_eq!(tr_lang(Lang::De, "No such string"), "No such string");
        assert_eq!(tr_lang(Lang::En, "Cloud cover"), "Cloud cover");
        assert_eq!(tr_lang(Lang::En, "About Regenschirm"), "About Umbrella");
        assert_eq!(tr_lang(Lang::Pl, "No such string"), "No such string");
    }
}
