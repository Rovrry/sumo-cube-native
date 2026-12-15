//! GTK4 / libadwaita native Linux desktop application crate for SuMo.

pub mod app_state;
pub mod config;
pub mod gl_loader;
pub mod move_assets;
pub mod runtime;
pub mod svg_cache;
pub mod theme;
pub mod ui;

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use sumo_core::CubeMode;
use sumo_storage::Storage;

use crate::app_state::AppState;
use crate::config::{AppConfig, XdgPaths};
use crate::ui::window::MainWindow;

/// Canonical freedesktop application ID.
pub const APP_ID: &str = "io.github.rovrry.sumo-cube";

/// Runs the single-instance GTK4 / libadwaita SuMo desktop application.
pub fn run() -> glib::ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.set_accels_for_action("win.search", &["<Control>k"]);

    app.connect_activate(|app| {
        if let Some(existing) = app.active_window() {
            existing.present();
            return;
        }

        let paths = XdgPaths::resolve();
        let config = AppConfig::load_or_default(&paths.config_path);
        theme::apply_theme_with_options(
            config.theme_mode,
            config.accent_theme,
            config.reduce_transparency,
        );

        let mut storage = match Storage::open(&paths.db_path) {
            Ok(db) => db,
            Err(err) => {
                eprintln!(
                    "[sumo-app] failed to open database at {}: {err}; falling back to in-memory DB",
                    paths.db_path.display()
                );
                match Storage::open_in_memory() {
                    Ok(mem) => mem,
                    Err(mem_err) => {
                        eprintln!("[sumo-app] fatal: cannot open fallback SQLite DB: {mem_err}");
                        return;
                    }
                }
            }
        };

        for mode in CubeMode::ALL {
            if let Err(err) = storage.seed_mode(mode) {
                eprintln!("[sumo-app] failed to seed preset pack for {mode}: {err}");
            }
        }

        let state = AppState::new(storage, config, paths.config_path);
        let main_window = MainWindow::new(app, state);
        main_window.present();
    });

    app.run()
}
