//! Linux GTK4/libadwaita application entry point.
//!
//! Startup order matters: stage the dev GSettings schema before the first
//! settings read, resolve `language` and call `i18n::init` before GTK/gettext
//! initialisation, then dispatch the headless `--search-provider` D-Bus helper
//! before constructing the GUI application. `--background` is the autostart
//! path (hidden process, gated by `notifications_enabled()`).

mod air;
mod api;
mod avalanche;
mod background;
mod biowetter;
mod flood;
mod cache;
mod fire_danger;
mod history;
mod i18n;
mod location;
mod pollen;
mod pressure;
mod radar;
mod report;
mod search_provider;
mod settings;
mod storms;
mod sun;
mod ui;
mod units;
mod uv;
mod warning_map;
mod widget;

use gio::prelude::*;
use gtk::prelude::*;
use settings::{Settings, APP_ID};
use std::cell::Cell;
use std::rc::Rc;

fn main() -> glib::ExitCode {
    // Dev builds need the build.rs-staged schema before the first setting read.
    settings::prepare_dev_schema();
    // Language must be chosen before gettext / GTK initialisation.
    let language = Settings::new().string("language");
    i18n::init(&language);

    // Headless D-Bus search provider/widget data helper: runs without GTK and
    // returns before the GUI application is constructed.
    if std::env::args().any(|a| a == "--search-provider") {
        let code = search_provider::run();
        std::process::exit(if code == glib::ExitCode::SUCCESS { 0 } else { 1 });
    }

    // Autostart launches with --background: stay hidden and exit immediately
    // when notifications are off (stale autostart entry).
    let background_mode = std::env::args().any(|a| a == "--background");
    let settings = Settings::new();
    // A stale autostart entry must not keep a hidden process alive.
    if background_mode && !settings.notifications_enabled() {
        return glib::ExitCode::SUCCESS;
    }

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.add_main_option(
        "background",
        glib::Char::from(b'\0'),
        glib::OptionFlags::NONE,
        glib::OptionArg::None,
        "Start hidden and check for notifications",
        None,
    );
    app.connect_handle_local_options(|app, opts| {
        if opts.contains("background") {
            let _ = app.register(None::<&gio::Cancellable>);
            // Avoid activating an already-running instance and popping its window open.
            if app.is_remote() {
                return std::ops::ControlFlow::Break(glib::ExitCode::SUCCESS);
            }
        }
        std::ops::ControlFlow::Continue(())
    });

    // Default action target for background notifications (`app.show`).
    let show = gio::SimpleAction::new("show", None);
    show.connect_activate({
        let app = app.clone();
        move |_, _| app.activate()
    });
    app.add_action(&show);
    let quit = gio::SimpleAction::new("quit", None);
    quit.connect_activate({
        let app = app.clone();
        move |_, _| app.quit()
    });
    app.add_action(&quit);
    app.set_accels_for_action("app.quit", &["<Control>q"]);
    app.set_accels_for_action("win.location", &["<Control>l"]);
    app.set_accels_for_action("win.settings", &["<Control>comma"]);
    app.set_accels_for_action("win.refresh", &["<Control>r", "F5"]);

    // Autostart launches the app hidden; the first activation belongs to that
    // launch and must not open a window. The next one (app icon or notification
    // `app.show`) does.
    let skip_first = Rc::new(Cell::new(background_mode));
    app.connect_activate({
        let skip_first = skip_first.clone();
        move |app| {
            let existing = app.windows().into_iter()
                .find_map(|w| w.downcast::<adw::ApplicationWindow>().ok());
            if let Some(win) = existing {
                win.present();
                return;
            }
            if skip_first.replace(false) { return; }
            let win = ui::window::build(app);
            win.present();
        }
    });

    {
        let settings = settings.clone();
        app.connect_startup(move |app| {
            // Development builds do not install the bundled symbolic icons.
            if !std::path::Path::new("/.flatpak-info").exists() {
                if let Some(dir) = option_env!("CARGO_MANIFEST_DIR") {
                    let icons = std::path::Path::new(dir).join("data/icons");
                    if icons.is_dir() {
                        if let Some(display) = gtk::gdk::Display::default() {
                            gtk::IconTheme::for_display(&display).add_search_path(&icons);
                        }
                    }
                }
            }
            std::thread::spawn(cache::prune);
            // Warm the Settings-portal clock-format lookup off the main thread
            // so the first window build never blocks on the portal timeout.
            std::thread::spawn(crate::units::prewarm_clock_format);
            background::start(app, settings.clone(), background_mode);
            widget::sync_on_startup(&settings);
        });
    }

    app.run()
}
