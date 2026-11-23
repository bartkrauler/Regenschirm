mod api;
mod i18n;
mod location;
mod radar;
mod settings;
mod ui;
mod units;

use gio::prelude::*;
use gtk::prelude::*;
use settings::{Settings, APP_ID};

fn main() {
    // Language must be chosen before gettext / GTK initialisation.
    let language = Settings::new().string("language");
    i18n::init(&language);

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        if let Some(win) = app.active_window() {
            win.present();
            return;
        }
        let win = ui::window::build(app);
        win.present();
    });
    let _ = app.run();
}
