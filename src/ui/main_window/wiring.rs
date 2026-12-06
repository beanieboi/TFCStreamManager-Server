use futures_channel::oneshot;
use gtk4::prelude::*;
use gtk4::{ApplicationWindow, Button, ButtonsType, DialogFlags, MessageDialog, MessageType};
use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use tokio::runtime::Runtime;

use super::{Following, KickertoolControls, MainWindow, ServerContext};
use crate::models::{Table, Tournament};
use crate::services::{ApiError, KickertoolApiService};
use crate::ui::{DebugLog, SettingsDialog};

impl MainWindow {
    pub(super) fn run_async_into_ui<T, Fut, OnResult>(
        runtime: &Arc<Runtime>,
        future: Fut,
        on_result: OnResult,
    ) where
        T: Send + 'static,
        Fut: Future<Output = T> + Send + 'static,
        OnResult: FnOnce(T) + 'static,
    {
        let (tx, rx) = oneshot::channel();

        runtime.spawn(async move {
            let result = future.await;
            let _ = tx.send(result);
        });

        glib::spawn_future_local(async move {
            if let Ok(result) = rx.await {
                on_result(result);
            }
        });
    }

    /// Saves the settings and restarts the web server when the port changed.
    pub(super) fn connect_settings_dialog(
        settings_button: &Button,
        parent: &ApplicationWindow,
        api_service: Arc<KickertoolApiService>,
        context: Rc<ServerContext>,
    ) {
        let parent = parent.clone();
        settings_button.connect_clicked(move |_| {
            let dialog = SettingsDialog::new(
                &parent,
                &context.settings_service,
                context.read_settings(Clone::clone),
            );
            let api = Arc::clone(&api_service);
            let context = Rc::clone(&context);

            dialog.run(move |result| {
                let Some(chosen) = result else {
                    return;
                };
                match context.settings_service.save_api_key(&chosen.api_key) {
                    Ok(()) => tracing::info!("API key saved successfully"),
                    Err(e) => tracing::error!("Failed to save API key: {}", e),
                }
                context.runtime.block_on(api.update_api_key(chosen.api_key));

                let port_changed = context.read_settings(|s| s.port != chosen.port);
                context.update_settings(|s| {
                    s.port = chosen.port;
                    s.refresh_interval = chosen.refresh_interval;
                    s.overlay_dir = chosen.overlay_dir;
                });
                // Possibly another overlay folder; open pages reload with
                // its files.
                context.read_settings(|s| context.settings_service.use_overlay_dir(s));
                Self::follow_overlay(&context);
                if port_changed {
                    Self::restart_server(&context);
                }
            });
        });
    }

    /// Opens the overlay of the running server in the default browser.
    pub(super) fn connect_overlay_button(
        overlay_button: &Button,
        parent: &ApplicationWindow,
        context: Rc<ServerContext>,
    ) {
        let parent = parent.clone();
        overlay_button.connect_clicked(move |_| {
            let port = context.read_settings(|s| s.port);
            gtk4::show_uri(Some(&parent), &Self::overlay_url(port), 0);
        });
    }

    pub(super) fn connect_retry_button(retry_button: &Button, context: Rc<ServerContext>) {
        retry_button.connect_clicked(move |_| Self::restart_server(&context));
    }

    pub(super) fn connect_debug_button(
        debug_button: &Button,
        parent: &ApplicationWindow,
        debug_log: Rc<DebugLog>,
    ) {
        let parent = parent.clone();
        debug_button.connect_clicked(move |_| {
            debug_log.show(&parent);
        });
    }

    fn show_kickertool_access_dialog(parent: &ApplicationWindow, message: &str) {
        let dialog = MessageDialog::new(
            Some(parent),
            DialogFlags::MODAL,
            MessageType::Error,
            ButtonsType::Ok,
            "Problem beim Zugriff auf die Kickertool-API",
        );
        dialog.format_secondary_text(Some(message));
        dialog.connect_response(|dialog, _| {
            dialog.close();
        });
        dialog.present();
    }

    pub(super) fn connect_refresh_tournaments(
        kickertool: &KickertoolControls,
        parent: &ApplicationWindow,
        api_service: Arc<KickertoolApiService>,
        tournaments: Rc<RefCell<Vec<Tournament>>>,
        tournament_tables: Rc<RefCell<HashMap<String, Vec<Table>>>>,
        runtime: Arc<Runtime>,
    ) {
        let api_service_clone = Arc::clone(&api_service);
        let tournaments_clone = Rc::clone(&tournaments);
        let tournament_tables_clone = Rc::clone(&tournament_tables);
        let tournament_combo_clone = kickertool.tournament_combo.clone();
        let parent = parent.clone();
        let rt = Arc::clone(&runtime);
        kickertool.refresh_button.connect_clicked(move |_| {
            let api = Arc::clone(&api_service_clone);
            let tournaments = Rc::clone(&tournaments_clone);
            let tables = Rc::clone(&tournament_tables_clone);
            let combo = tournament_combo_clone.clone();
            let parent = parent.clone();

            combo.remove_all();
            tracing::debug!("Loading tournaments...");

            Self::run_async_into_ui(
                &rt,
                async move { api.load_tournaments_with_tables().await },
                move |result| match result {
                    Ok((all_tournaments, all_tables)) => {
                        tracing::info!("Loaded {} tournaments", all_tournaments.len());
                        if all_tournaments.is_empty() {
                            Self::show_kickertool_access_dialog(
                                &parent,
                                "Für diesen API-Schlüssel wurden keine Turniere gefunden. Prüfe, ob der Schlüssel gültig ist und Zugriff auf die Turniere hat.",
                            );
                        }
                        for tournament in &all_tournaments {
                            combo.append(Some(&tournament.id), &tournament.name);
                        }
                        *tournaments.borrow_mut() = all_tournaments;
                        *tables.borrow_mut() = all_tables;
                    }
                    Err(e) => {
                        tracing::error!("Failed to load tournaments: {}", e);
                        if let Some(api_error) = e.downcast_ref::<ApiError>() {
                            let message = match api_error {
                                ApiError::Unauthorized => {
                                    "Der Kickertool-API-Schlüssel ist ungültig oder abgelaufen. Erstelle in Kickertool einen neuen Schlüssel und speichere ihn in den Einstellungen."
                                }
                                ApiError::Forbidden => {
                                    "Der Kickertool-API-Schlüssel hat keinen Zugriff auf die Turnierdaten dieses Kontos."
                                }
                                ApiError::RequestFailed { .. } => {
                                    "Kickertool hat die API-Anfrage abgelehnt. HTTP-Status und Antwort stehen im Debug-Log."
                                }
                            };
                            Self::show_kickertool_access_dialog(&parent, message);
                        }
                    }
                },
            );
        });
    }

    /// Choosing a tournament fills its tables. Neither choice changes the
    /// table; "Tisch folgen" does (ADR 0013).
    pub(super) fn connect_tournament_selection(
        tournaments: Rc<RefCell<Vec<Tournament>>>,
        tournament_tables: Rc<RefCell<HashMap<String, Vec<Table>>>>,
        selected_tournament: Rc<RefCell<Option<Tournament>>>,
        context: Rc<ServerContext>,
    ) {
        let table_combo = context.kickertool.table_combo.clone();
        let ctx = Rc::clone(&context);
        context
            .kickertool
            .tournament_combo
            .connect_changed(move |combo| {
                table_combo.remove_all();
                let tournament = combo.active_id().and_then(|id| {
                    tournaments
                        .borrow()
                        .iter()
                        .find(|t| t.id == id.as_str())
                        .cloned()
                });
                if let Some(tournament) = &tournament
                    && let Some(tables) = tournament_tables.borrow().get(&tournament.id)
                {
                    for table in tables {
                        table_combo.append(Some(&table.id), &table.to_string());
                    }
                }
                *selected_tournament.borrow_mut() = tournament;
                Self::refresh_follow_button(&ctx);
            });
        let ctx = Rc::clone(&context);
        context
            .kickertool
            .table_combo
            .connect_changed(move |_| Self::refresh_follow_button(&ctx));
    }

    /// "Tisch folgen" follows the chosen table; for the table followed it
    /// reads "Nicht mehr folgen". Another table chosen meanwhile is followed
    /// instead.
    pub(super) fn connect_follow_button(
        selected_tournament: Rc<RefCell<Option<Tournament>>>,
        context: Rc<ServerContext>,
    ) {
        let ctx = Rc::clone(&context);
        context.kickertool.follow_button.connect_clicked(move |_| {
            if Self::follows_selection(&ctx) {
                Self::stop_following(&ctx);
                return;
            }
            let k = &ctx.kickertool;
            let (Some(tournament), Some(table_id)) = (
                selected_tournament.borrow().clone(),
                k.table_combo.active_id(),
            ) else {
                return;
            };
            let following = Following {
                tournament_id: tournament.id.clone(),
                table_id: table_id.to_string(),
                label: format!(
                    "{} · {}",
                    k.table_combo.active_text().unwrap_or_default(),
                    tournament.name
                ),
            };
            tracing::info!("Following Kickertool {}", following.label);
            let monitor = ctx.table_monitor.clone();
            let table_id = following.table_id.clone();
            ctx.runtime.spawn(async move {
                monitor.start_monitoring(tournament, table_id).await;
            });
            *ctx.following.borrow_mut() = Some(following);
            Self::refresh_follow_button(&ctx);
            Self::show_source(&ctx);
        });
        Self::refresh_follow_button(&context);
    }

    /// Stops following a Kickertool table, if one is followed.
    pub(super) fn stop_following(context: &ServerContext) {
        if context.following.borrow_mut().take().is_none() {
            return;
        }
        context
            .runtime
            .block_on(context.table_monitor.stop_monitoring());
        Self::refresh_follow_button(context);
        Self::show_source(context);
    }

    /// Whether the table followed is the one chosen, or none is chosen.
    fn follows_selection(context: &ServerContext) -> bool {
        let k = &context.kickertool;
        let following = context.following.borrow();
        let Some(f) = following.as_ref() else {
            return false;
        };
        match (k.tournament_combo.active_id(), k.table_combo.active_id()) {
            (Some(tournament), Some(table)) => {
                f.tournament_id == tournament.as_str() && f.table_id == table.as_str()
            }
            _ => true,
        }
    }

    fn refresh_follow_button(context: &ServerContext) {
        let k = &context.kickertool;
        let stop = Self::follows_selection(context);
        k.follow_button.set_label(if stop {
            "Nicht mehr folgen"
        } else {
            "Tisch folgen"
        });
        k.follow_button
            .set_sensitive(stop || k.table_combo.active_id().is_some());
    }
}
