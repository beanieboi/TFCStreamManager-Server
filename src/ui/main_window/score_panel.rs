//! Live scores from the server UI, for every competition (ADR 0012). The
//! panel sends the same commands as the tablet. Goals are counted; sets are
//! entered by hand, because set rules (overtime in the last set) vary.

use gtk4::prelude::*;
use std::rc::Rc;

use super::score_view::ScoreView;
use super::{CounterRows, MainWindow, ServerContext};
use crate::competition::{
    CommandError, Competition, Event, Format, Labels, Scoreboard, Side, TableMatch,
};

impl MainWindow {
    /// Runs a command on the match on the table and shows a refusal.
    pub(super) fn run_command(
        context: &ServerContext,
        f: impl FnOnce(&mut TableMatch, u64) -> Result<(), CommandError>,
    ) {
        let result = context
            .runtime
            .block_on(crate::services::match_store::ORIGIN.scope(
                "server UI".to_owned(),
                context.match_services.store.mutate_current(f),
            ));
        let message = match result {
            Ok(_) => String::new(),
            Err(e) => {
                tracing::debug!("Command refused: {e}");
                format!("Nicht möglich: {e}")
            }
        };
        context.score.error.set_text(&message);
    }

    /// Wires +1 and -1 per side of one counter.
    fn connect_counter(
        context: &Rc<ServerContext>,
        rows: &CounterRows,
        add: fn(Side) -> Event,
        sub: fn(&mut TableMatch, Side, u64) -> Result<(), CommandError>,
    ) {
        for side in [Side::Home, Side::Away] {
            let ctx = Rc::clone(context);
            rows.add_button(side).connect_clicked(move |_| {
                Self::run_command(&ctx, |m, revision| m.apply(add(side), revision));
            });
            let ctx = Rc::clone(context);
            rows.sub_button(side).connect_clicked(move |_| {
                Self::run_command(&ctx, |m, revision| sub(m, side, revision));
            });
        }
    }

    pub(super) fn connect_score_panel(context: Rc<ServerContext>) {
        let panel = &context.score;
        // -1 goal: a correction to one less, logged and undoable.
        Self::connect_counter(
            &context,
            &panel.goals,
            |side| Event::Goal { side },
            |m, side, revision| {
                let sb = m.scoreboard();
                match one_less(side, (sb.home.score, sb.away.score)) {
                    Some((home, away)) => m.apply(Event::Correct { home, away }, revision),
                    None => Ok(()),
                }
            },
        );
        // -1 set: in an MTFV game the last set is reopened; in a single
        // game the count is corrected.
        Self::connect_counter(
            &context,
            &panel.sets,
            |side| Event::SetWon { side },
            |m, side, revision| {
                if matches!(m.format, Format::Sets { .. }) {
                    return m.reopen_set(side, revision);
                }
                let sb = m.scoreboard();
                let sets = sb.home.game_sets.zip(sb.away.game_sets).unwrap_or_default();
                match one_less(side, sets) {
                    Some((home, away)) => m.apply(Event::CorrectSets { home, away }, revision),
                    None => Ok(()),
                }
            },
        );

        // -1 timeout: a correction to one less, logged and undoable.
        Self::connect_counter(
            &context,
            &panel.timeouts,
            |side| Event::Timeout { side },
            |m, side, revision| {
                let sb = m.scoreboard();
                match one_less(side, (sb.home.timeouts, sb.away.timeouts)) {
                    Some((home, away)) => m.apply(Event::CorrectTimeouts { home, away }, revision),
                    None => Ok(()),
                }
            },
        );

        let ctx = Rc::clone(&context);
        panel
            .swap_sides_button
            .set_active(ctx.overlay.sides_swapped());
        panel.swap_sides_button.connect_toggled(move |button| {
            ctx.overlay.set_sides_swapped(button.is_active());
            tracing::info!(
                "Seitenwechsel: overlay sides {}",
                if button.is_active() {
                    "swapped"
                } else {
                    "normal"
                }
            );
        });

        let ctx = Rc::clone(&context);
        panel.next_game_button.connect_clicked(move |_| {
            Self::run_command(&ctx, |m, revision| match m.next_game() {
                Some(unit) => m.apply(Event::Select { unit }, revision),
                None => Ok(()),
            });
        });

        // Players: taken over with Enter, or when leaving the field.
        for entry in [&panel.home_players, &panel.away_players] {
            let ctx = Rc::clone(&context);
            entry.connect_activate(move |_| Self::put_players_on_table(&ctx));
            let focus = gtk4::EventControllerFocus::new();
            let ctx = Rc::clone(&context);
            focus.connect_leave(move |_| Self::put_players_on_table(&ctx));
            entry.add_controller(focus);
        }

        Self::connect_edit(&context);

        let ctx = Rc::clone(&context);
        panel
            .clear_button
            .connect_clicked(move |button| Self::confirm_clear(&ctx, button));
    }

    /// "Bearbeiten": the labels and team names of the match on the table,
    /// for every competition (ADR 0013).
    fn connect_edit(context: &Rc<ServerContext>) {
        let panel = &context.score;
        let ctx = Rc::clone(context);
        panel.edit_button.connect_toggled(move |button| {
            let edit = &ctx.score.edit;
            let open = button.is_active();
            if open && let Some(sb) = ctx.match_services.store.scoreboard() {
                let l = &sb.labels;
                for (entry, text) in [
                    (&edit.tournament, &l.tournament),
                    (&edit.discipline, &l.discipline),
                    (&edit.round, &l.round),
                    (&edit.group, &l.group),
                    (&edit.table, &l.table),
                    (&edit.home, &sb.home.team),
                    (&edit.away, &sb.away.team),
                ] {
                    entry.set_text(text);
                }
                // A Frei Einzel or Doppel is named after its players.
                let teams = ScoreView::of(&sb, &ctx.translations()).teams_visible;
                for widget in [
                    edit.teams_label.upcast_ref::<gtk4::Widget>(),
                    edit.home.upcast_ref(),
                    edit.away.upcast_ref(),
                ] {
                    widget.set_visible(teams);
                }
            }
            edit.container.set_visible(open);
        });

        let ctx = Rc::clone(context);
        panel.edit.apply_button.connect_clicked(move |_| {
            let edit = &ctx.score.edit;
            let text = |entry: &gtk4::Entry| entry.text().trim().to_owned();
            let labels = Labels {
                tournament: text(&edit.tournament),
                round: text(&edit.round),
                group: text(&edit.group),
                discipline: text(&edit.discipline),
                table: text(&edit.table),
            };
            let teams = WidgetExt::is_visible(&edit.home);
            let (home, away) = (text(&edit.home), text(&edit.away));
            Self::run_command(&ctx, |m, revision| {
                if teams {
                    m.set_setup(Some(labels), Some(home), Some(away), revision)
                } else {
                    m.set_setup(Some(labels), None, None, revision)
                }
            });
            ctx.score.edit_button.set_active(false);
        });

        let edit_button = panel.edit_button.clone();
        panel
            .edit
            .cancel_button
            .connect_clicked(move |_| edit_button.set_active(false));
    }

    /// "Tisch leeren", after asking: the match and its score are gone.
    fn confirm_clear(context: &Rc<ServerContext>, button: &gtk4::Button) {
        let Some(sb) = context.match_services.store.scoreboard() else {
            return;
        };
        let parent = button.root().and_downcast::<gtk4::Window>();
        let dialog = gtk4::MessageDialog::new(
            parent.as_ref(),
            gtk4::DialogFlags::MODAL,
            gtk4::MessageType::Question,
            gtk4::ButtonsType::OkCancel,
            "Das Spiel vom Tisch nehmen?",
        );
        let summary = ScoreView::of(&sb, &context.translations()).summary;
        dialog.format_secondary_text(Some(&format!(
            "{summary}\nDer Stand ist danach weg; das Overlay zeigt kein Spiel."
        )));
        let ctx = Rc::clone(context);
        dialog.connect_response(move |dialog, response| {
            if response == gtk4::ResponseType::Ok {
                ctx.runtime.block_on(ctx.match_services.store.replace(None));
            }
            dialog.close();
        });
        dialog.present();
    }

    /// The heading's line: the competition of the match on the table, and
    /// the Kickertool table followed.
    pub(super) fn show_source(context: &ServerContext) {
        let mut parts = vec![
            context
                .match_services
                .store
                .scoreboard()
                .map_or("kein Spiel", |sb| sb.competition.label())
                .to_owned(),
        ];
        if let Some(f) = context.following.borrow().as_ref() {
            parts.push(format!("folgt {}", f.label));
        }
        context.score.source.set_text(&parts.join(" · "));
    }

    /// The players typed in for the current game go to the table, if they
    /// differ from those shown.
    pub(super) fn put_players_on_table(ctx: &Rc<ServerContext>) {
        let typed = [ctx.score.home_players.text(), ctx.score.away_players.text()];
        let changed = ctx.match_services.store.scoreboard().is_some()
            && typed
                .iter()
                .zip(ctx.score.shown_players.borrow().iter())
                .any(|(typed, shown)| typed.as_str() != shown);
        if !changed {
            return;
        }
        let names = |entry: &gtk4::Entry| -> Vec<String> {
            entry
                .text()
                .split('/')
                .map(|n| n.trim().to_owned())
                .collect()
        };
        let home = names(&ctx.score.home_players);
        let away = names(&ctx.score.away_players);
        Self::run_command(ctx, |m, revision| {
            // A Frei Einzel or Doppel is known by its players: they are
            // also the name of the side.
            let frei_players =
                m.competition == Competition::Manual && !matches!(m.format, Format::Race { .. });
            let names = |players: &[String]| {
                players
                    .iter()
                    .map(|p| p.trim())
                    .filter(|p| !p.is_empty())
                    .collect::<Vec<_>>()
                    .join(" / ")
            };
            let (home_name, away_name) = (names(&home), names(&away));
            let slot = m.current_slot(Side::Home);
            m.set_lineup(Side::Home, slot, home, revision)?;
            let slot = m.current_slot(Side::Away);
            m.set_lineup(Side::Away, slot, away, m.revision())?;
            if frei_players {
                m.set_setup(None, Some(home_name), Some(away_name), m.revision())?;
            }
            Ok(())
        });
    }

    fn set_counter(rows: &CounterRows, values: Option<(u16, u16)>, enabled: bool) {
        for widget in &rows.widgets {
            widget.set_sensitive(enabled);
        }
        let text = |v: Option<u16>| v.map_or_else(|| "–".to_owned(), |v| v.to_string());
        rows.home_value.set_text(&text(values.map(|v| v.0)));
        rows.away_value.set_text(&text(values.map(|v| v.1)));
        // Nothing to take back at 0.
        let (home, away) = values.unwrap_or_default();
        rows.home_sub.set_sensitive(enabled && home > 0);
        rows.away_sub.set_sensitive(enabled && away > 0);
    }

    /// Shows the match on the table. Typed players and corrections are only
    /// overwritten when the game changes or the field is not being edited.
    pub(super) fn update_score_panel(context: &ServerContext, scoreboard: Option<&Scoreboard>) {
        let panel = &context.score;

        Self::show_source(context);
        let Some(sb) = scoreboard else {
            panel.title.set_text("Kein Spiel auf dem Tisch");
            panel.home_team.set_text("Heim");
            panel.away_team.set_text("Gast");
            Self::set_counter(&panel.goals, None, false);
            Self::set_counter(&panel.sets, None, false);
            Self::set_counter(&panel.timeouts, None, false);
            panel.next_game_button.set_visible(false);
            for entry in [&panel.home_players, &panel.away_players] {
                entry.set_text("");
                entry.set_sensitive(false);
            }
            *panel.shown_players.borrow_mut() = Default::default();
            panel.shown_game.borrow_mut().clear();
            panel.edit_button.set_active(false);
            panel.edit_button.set_sensitive(false);
            panel.clear_button.set_sensitive(false);
            context.next.replaces.set_text("Der Tisch ist leer.");
            return;
        };

        let view = ScoreView::of(sb, &context.translations());
        panel.title.set_text(&view.title);
        context
            .next
            .replaces
            .set_text(&format!("Ersetzt: {}", view.summary));
        panel.edit_button.set_sensitive(true);
        panel.clear_button.set_sensitive(true);
        for entry in [&panel.home_players, &panel.away_players] {
            entry.set_sensitive(true);
        }
        panel.home_team.set_text(&view.home_team);
        panel.away_team.set_text(&view.away_team);
        panel.home_team.set_visible(view.teams_visible);
        panel.away_team.set_visible(view.teams_visible);
        panel
            .home_players
            .set_placeholder_text(Some(view.players_placeholder));
        panel
            .away_players
            .set_placeholder_text(Some(view.players_placeholder));
        Self::set_counter(&panel.goals, Some(view.goals), view.running);
        Self::set_counter(&panel.sets, view.sets, view.sets_enabled);
        Self::set_counter(&panel.timeouts, Some(view.timeouts), view.running);
        panel.next_game_button.set_visible(view.next_game_visible);
        panel.next_game_button.set_sensitive(view.next_game_enabled);

        // A new game shows its players; within a game, typing is left alone.
        let game = view.game_key;
        let new_game = *panel.shown_game.borrow() != game;
        if new_game {
            *panel.shown_game.borrow_mut() = game;
            // The form was for the match before.
            panel.edit_button.set_active(false);
        }
        let mut shown_players = panel.shown_players.borrow_mut();
        for (i, (entry, players)) in [
            (&panel.home_players, &sb.home.players),
            (&panel.away_players, &sb.away.players),
        ]
        .into_iter()
        .enumerate()
        {
            let names: Vec<_> = players.iter().map(|p| p.display_name()).collect();
            let names = names.join(" / ");
            if new_game || entry.text() == shown_players[i] {
                entry.set_text(&names);
            }
            shown_players[i] = names;
        }
    }
}

fn one_less(side: Side, (home, away): (u16, u16)) -> Option<(u16, u16)> {
    match side {
        Side::Home if home > 0 => Some((home - 1, away)),
        Side::Away if away > 0 => Some((home, away - 1)),
        _ => None,
    }
}
