mod competition;
mod models;
mod mtfv;
mod services;
#[cfg(test)]
mod test_support;
mod ui;

use gtk4::Application;
use gtk4::prelude::*;
use std::os::unix::process::CommandExt;
use std::sync::Arc;
use tokio::sync::RwLock;

use mtfv::MtfvClient;
use services::{
    KickertoolApiService, MatchLog, MatchServices, MatchStore, OverlayFeed, SettingsService,
};
use ui::MainWindow;

const APP_ID: &str = "com.benfritsch.TFCStreamManager";

fn main() -> glib::ExitCode {
    // Initialize logging
    // Logs go to a file the debug window tails, and to the terminal.
    if let Err(e) = services::logging::init() {
        eprintln!("Logging to a file is not possible: {e:#}");
    }

    // A restore chosen in the settings, applied before anything reads the
    // files it replaces.
    let restored = apply_pending_restore();

    // Create tokio runtime BEFORE GTK app - it needs to live for the entire program
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to create tokio runtime");

    // Wrap runtime in Arc so it can be shared
    let rt = Arc::new(rt);

    // Create the GTK application
    let app = Application::builder().application_id(APP_ID).build();

    // GTK's built-in theme everywhere: macOS has no system theme and gets it
    // anyway; desktop themes like KDE's Breeze break linked toggle buttons,
    // button padding and placeholder text.
    app.connect_startup(|_| {
        if let Some(settings) = gtk4::Settings::default() {
            settings.set_gtk_theme_name(Some("Default"));
        }
    });

    let rt_clone = Arc::clone(&rt);
    app.connect_activate(move |app| {
        // Enter the runtime context
        let _guard = rt_clone.enter();

        // Initialize services
        let settings_service =
            Arc::new(SettingsService::new().expect("Failed to initialize settings service"));

        let loaded = settings_service.load();
        settings_service.migrate_overlays(&loaded);
        // Templates only come from the overlay folder (ADR 0010).
        settings_service.use_overlay_dir(&loaded);
        let trackers = crate::services::Trackers::default();
        trackers.set_home_end(&loaded.tracker_home_end);
        let settings = Arc::new(RwLock::new(loaded));

        let api_service = Arc::new(
            KickertoolApiService::new(Arc::clone(&settings_service))
                .expect("Failed to initialize API service"),
        );

        let store = MatchStore::open(
            settings_service.table_match_path(),
            Some(MatchLog::new(settings_service.match_log_dir())),
        );
        let overlay = OverlayFeed::new(store.clone(), settings_service.translations_path());
        let match_services = MatchServices {
            settings: Arc::clone(&settings),
            store,
            mtfv: Arc::new(MtfvClient::new().expect("Failed to initialize mtfv.de client")),
            trackers,
        };

        // Create and setup main window
        let main_window = MainWindow::new(app);
        let window = main_window.window();
        main_window.setup(
            settings_service,
            api_service,
            overlay,
            match_services,
            settings,
            Arc::clone(&rt_clone),
        );
        if let Some((ok, text)) = &restored {
            ui::show_restore_report(&window, *ok, text);
        }
    });

    let code = app.run();
    if services::backup::restart_requested() {
        // argv[0], not current_exe(): after a package update that is the
        // replaced file. GTK released the app's D-Bus name by now, so the
        // new process becomes the app instead of handing over to this one.
        if let Some(exe) = std::env::args_os().next() {
            let err = std::process::Command::new(exe).exec();
            eprintln!("Restart failed: {err}");
        }
    }
    code
}

/// `(succeeded, what happened)` when a restore was waiting.
fn apply_pending_restore() -> Option<(bool, String)> {
    let service = SettingsService::new().ok()?;
    if !services::backup::has_pending(service.config_dir()) {
        return None;
    }
    let settings = service.load();
    let result = services::backup::apply_pending(
        &service.backup_locations(&settings),
        &service.default_overlay_dir(),
        &service.backup_dir(&settings),
    );
    Some(match result {
        Ok(text) => {
            tracing::info!("Backup restored: {text}");
            (true, text)
        }
        Err(e) => {
            tracing::error!("Backup not restored: {e:#}");
            (false, format!("{e:#}"))
        }
    })
}
