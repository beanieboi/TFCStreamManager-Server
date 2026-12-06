use gtk4::prelude::*;
use gtk4::{
    Box as GtkBox, Button, ComboBoxText, Entry, Grid, Label, Orientation, SpinButton, Stack,
    ToggleButton,
};

use super::{
    CompetitionButtons, CounterRows, EditControls, FreiControls, HeaderControls,
    KickertoolControls, MainWindow, MtfvControls, NextPanel, RaceControls, ScorePanel,
};
use crate::competition::Side;

impl MainWindow {
    /// The only toolbar: server and app actions on the right. The status
    /// label on the left only shows server errors.
    pub(super) fn build_header() -> (GtkBox, HeaderControls) {
        let header_box = GtkBox::new(Orientation::Horizontal, 8);

        let status_label = Label::new(None);
        status_label.set_hexpand(true);
        status_label.set_xalign(0.0);
        status_label.set_ellipsize(gtk4::pango::EllipsizeMode::End);

        let overlay_button = Button::with_label("Overlay anzeigen");
        overlay_button.set_sensitive(false);

        let retry_button = Button::with_label("Erneut versuchen");
        retry_button.set_visible(false);

        let settings_button = Button::with_label("Einstellungen");
        let debug_button = Button::with_label("Debug");

        header_box.append(&status_label);
        header_box.append(&retry_button);
        header_box.append(&overlay_button);
        header_box.append(&settings_button);
        header_box.append(&debug_button);

        (
            header_box,
            HeaderControls {
                status_label,
                overlay_button,
                retry_button,
                settings_button,
                debug_button,
            },
        )
    }

    /// What is played (ADR 0012).
    pub(super) fn build_competition_buttons() -> (GtkBox, CompetitionButtons) {
        let competition_box = GtkBox::new(Orientation::Horizontal, 0);
        competition_box.add_css_class("linked");

        let kickertool = ToggleButton::with_label("Kickertool");
        let mtfv = ToggleButton::with_label("MTFV");
        let manual = ToggleButton::with_label("Frei");
        mtfv.set_group(Some(&kickertool));
        manual.set_group(Some(&kickertool));

        competition_box.append(&kickertool);
        competition_box.append(&mtfv);
        competition_box.append(&manual);

        (
            competition_box,
            CompetitionButtons {
                kickertool,
                mtfv,
                manual,
            },
        )
    }

    pub(super) fn build_content_stack() -> (Stack, KickertoolControls, MtfvControls, FreiControls) {
        let content_stack = Stack::new();

        let empty_label = Label::new(Some("Wettbewerb wählen, um loszulegen"));
        empty_label.set_valign(gtk4::Align::Center);
        content_stack.add_named(&empty_label, Some("empty"));

        let (kickertool_panel, kickertool) = Self::build_kickertool_panel();
        content_stack.add_named(&kickertool_panel, Some("kickertool"));

        let (mtfv_panel, mtfv) = Self::build_mtfv_panel();
        content_stack.add_named(&mtfv_panel, Some("mtfv"));

        let (frei_panel, frei) = Self::build_frei_panel();
        content_stack.add_named(&frei_panel, Some("manual"));

        content_stack.set_visible_child_name("empty");
        (content_stack, kickertool, mtfv, frei)
    }

    /// "Nächstes Spiel": the competition buttons in its heading, the setup
    /// of the chosen one, and what its action would replace. Collapsible,
    /// to give the match on the table the room while it runs.
    pub(super) fn build_next_section(
        competition_box: &GtkBox,
        content_stack: &Stack,
    ) -> (GtkBox, NextPanel) {
        let section = GtkBox::new(Orientation::Vertical, 8);
        let header = GtkBox::new(Orientation::Horizontal, 12);
        header.append(&section_heading("Nächstes Spiel"));
        header.append(competition_box);
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        header.append(&spacer);
        let collapse = ToggleButton::with_label("Einklappen");
        header.append(&collapse);
        section.append(&header);

        let content = GtkBox::new(Orientation::Vertical, 8);
        content.append(content_stack);
        let replaces = Label::new(None);
        replaces.set_xalign(0.0);
        replaces.set_wrap(true);
        replaces.add_css_class("dim-label");
        content.append(&replaces);
        let error = Label::new(None);
        error.set_xalign(0.0);
        error.set_wrap(true);
        error.add_css_class("error");
        content.append(&error);
        let revealer = gtk4::Revealer::builder()
            .reveal_child(true)
            .child(&content)
            .build();
        section.append(&revealer);
        collapse.connect_toggled(move |button| {
            let collapsed = button.is_active();
            revealer.set_reveal_child(!collapsed);
            button.set_label(if collapsed {
                "Ausklappen"
            } else {
                "Einklappen"
            });
        });

        (section, NextPanel { replaces, error })
    }

    fn build_kickertool_panel() -> (Grid, KickertoolControls) {
        let grid = setup_grid();
        row_label(&grid, "Turnier:", 0);
        let tournament_combo = ComboBoxText::new();
        let refresh_button = reload_button("Turniere von Kickertool neu laden");
        grid.attach(&with_button(&tournament_combo, &refresh_button), 1, 0, 1, 1);

        row_label(&grid, "Tisch:", 1);
        let table_combo = ComboBoxText::new();
        table_combo.set_hexpand(true);
        grid.attach(&table_combo, 1, 1, 1, 1);

        let follow_button = Button::with_label("Tisch folgen");
        follow_button.set_sensitive(false);
        follow_button.set_tooltip_text(Some(
            "Das jeweils aktuelle Spiel dieses Tisches kommt auf den Tisch",
        ));
        grid.attach(&action_row(&[&follow_button]), 1, 2, 1, 1);

        (
            grid,
            KickertoolControls {
                tournament_combo,
                table_combo,
                refresh_button,
                follow_button,
            },
        )
    }

    /// Begegnungen of a day from the mtfv.de season overview.
    /// A grid, so labels, dropdowns and buttons line up: the buttons share
    /// a column (same width), the format info sits under the dropdowns.
    fn build_mtfv_panel() -> (Grid, MtfvControls) {
        let grid = setup_grid();
        let row_label = |text: &str, row: i32| row_label(&grid, text, row);

        row_label("Liga:", 0);
        let league_combo = ComboBoxText::new();
        let reload_button = reload_button("Saisonübersicht von mtfv.de neu laden");
        grid.attach(&with_button(&league_combo, &reload_button), 1, 0, 1, 1);

        // Under the league: its games (set league), or the race settings
        // for the day (race league). One of the two is shown.
        let games_label = Label::new(None);
        games_label.set_xalign(0.0);
        games_label.add_css_class("dim-label");
        grid.attach(&games_label, 1, 1, 1, 1);

        let race = race_controls();
        grid.attach(&race.settings_row, 1, 1, 1, 1);
        grid.attach(&race.games_label, 0, 2, 1, 1);
        grid.attach(&race.games, 1, 2, 1, 1);

        row_label("Begegnung:", 3);
        let fixture_combo = ComboBoxText::new();
        fixture_combo.set_hexpand(true);
        grid.attach(&fixture_combo, 1, 3, 1, 1);
        let load_button = Button::with_label("Auf den Tisch");
        load_button.set_sensitive(false);
        load_button.set_tooltip_text(Some("Diese Begegnung als neues Spiel auf den Tisch"));
        grid.attach(&action_row(&[&load_button]), 1, 4, 1, 1);

        (
            grid,
            MtfvControls {
                league_combo,
                reload_button,
                games_label,
                race,
                fixture_combo,
                load_button,
            },
        )
    }

    /// Everything entered (ADR 0012). The kind at the top decides the
    /// fields: team names for a race; the players of Einzel and Doppel are
    /// entered below, with the score.
    fn build_frei_panel() -> (Grid, FreiControls) {
        let grid = setup_grid();
        let row_label = |text: &str, row: i32| row_label(&grid, text, row);

        row_label("Art:", 0);
        let kinds = GtkBox::new(Orientation::Horizontal, 0);
        kinds.add_css_class("linked");
        let singles = ToggleButton::with_label("Einzel");
        let doubles = ToggleButton::with_label("Doppel");
        let race = ToggleButton::with_label("Race");
        doubles.set_group(Some(&singles));
        race.set_group(Some(&singles));
        kinds.append(&singles);
        kinds.append(&doubles);
        kinds.append(&race);
        grid.attach(&kinds, 1, 0, 2, 1);

        let wide_entry = |text: &str, row: i32| {
            row_label(text, row);
            let entry = Entry::new();
            entry.set_hexpand(true);
            grid.attach(&entry, 1, row, 2, 1);
            entry
        };
        let tournament = wide_entry("Turnier:", 1);
        let discipline = wide_entry("Disziplin:", 2);
        let round = wide_entry("Runde:", 3);
        let group = wide_entry("Gruppe:", 4);

        // Race only: the teams; their names head the score below, as in
        // MTFV. Players of Einzel and Doppel are entered below, with the
        // score.
        let team_label = row_label("Teams:", 5);
        let [team_a, team_b] = [Entry::new(), Entry::new()];
        for (column, entry, placeholder) in [(1, &team_a, "Team Heim"), (2, &team_b, "Team Gast")] {
            entry.set_hexpand(true);
            entry.set_placeholder_text(Some(placeholder));
            grid.attach(entry, column, 5, 1, 1);
        }

        let race_settings = race_controls();
        grid.attach(&race_settings.settings_row, 1, 6, 2, 1);
        grid.attach(&race_settings.games_label, 0, 7, 1, 1);
        grid.attach(&race_settings.games, 1, 7, 2, 1);

        let apply_button = Button::with_label("Auf den Tisch");
        apply_button.set_tooltip_text(Some("Ein neues Spiel mit diesen Angaben auf den Tisch"));
        grid.attach(&action_row(&[&apply_button]), 1, 8, 2, 1);

        (
            grid,
            FreiControls {
                singles,
                doubles,
                race,
                tournament,
                discipline,
                round,
                group,
                team_label,
                team_a,
                team_b,
                race_settings,
                apply_button,
            },
        )
    }

    /// "Auf dem Tisch": the match on the table, for every competition.
    pub(super) fn build_score_panel() -> (GtkBox, ScorePanel) {
        let panel = GtkBox::new(Orientation::Vertical, 8);

        let header = GtkBox::new(Orientation::Horizontal, 12);
        header.append(&section_heading("Auf dem Tisch"));
        let source = Label::new(None);
        source.set_hexpand(true);
        source.set_xalign(0.0);
        source.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        source.add_css_class("dim-label");
        header.append(&source);
        let edit_button = ToggleButton::with_label("Bearbeiten");
        edit_button.set_tooltip_text(Some("Turnier, Runde, Gruppe und Teamnamen ändern"));
        header.append(&edit_button);
        panel.append(&header);

        let title = Label::new(None);
        title.set_xalign(0.0);
        title.set_wrap(true);
        panel.append(&title);

        let edit = build_edit_controls();
        edit.container.set_visible(false);
        panel.append(&edit.container);

        let grid = Grid::builder().row_spacing(8).column_spacing(8).build();
        let home_team = Label::new(None);
        let away_team = Label::new(None);
        for (column, label) in [(1, &home_team), (2, &away_team)] {
            label.set_hexpand(true);
            label.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            grid.attach(label, column, 0, 1, 1);
        }

        row_label(&grid, "Spieler:", 1);
        let home_players = Entry::builder().placeholder_text("Name / Name").build();
        let away_players = Entry::builder().placeholder_text("Name / Name").build();
        for (column, entry) in [(1, &home_players), (2, &away_players)] {
            entry.set_tooltip_text(Some("Übernommen mit Enter oder beim Verlassen des Feldes"));
            grid.attach(entry, column, 1, 1, 1);
        }

        let goals = counter_rows(&grid, 2, "Tore:");
        let sets = counter_rows(&grid, 3, "Sätze:");
        sets.add_button(Side::Home)
            .set_tooltip_text(Some("Satz für Heim, der nächste beginnt bei 0:0"));
        sets.add_button(Side::Away)
            .set_tooltip_text(Some("Satz für Gast, der nächste beginnt bei 0:0"));
        let timeouts = counter_rows(&grid, 4, "Auszeiten:");
        timeouts
            .add_button(Side::Home)
            .set_tooltip_text(Some("Auszeit für Heim (zählt je Satz)"));
        timeouts
            .add_button(Side::Away)
            .set_tooltip_text(Some("Auszeit für Gast (zählt je Satz)"));
        panel.append(&grid);

        // Seitenwechsel: only the overlay shows the sides exchanged; this
        // panel keeps Heim left and Gast right.
        let swap_sides_button = ToggleButton::with_label("Seitenwechsel");
        swap_sides_button.set_tooltip_text(Some(
            "Tauscht die Seiten nur im Overlay; hier bleibt alles wie es ist",
        ));
        // MTFV set leagues: after the game's sets, the operator moves on.
        let next_game_button = Button::with_label("Nächstes Spiel");
        next_game_button.set_visible(false);
        next_game_button.set_tooltip_text(Some("Weiter mit dem nächsten Spiel der Begegnung"));
        let clear_button = Button::with_label("Tisch leeren");
        clear_button.set_tooltip_text(Some("Das Spiel vom Tisch nehmen"));
        let actions = GtkBox::new(Orientation::Horizontal, 8);
        actions.append(&swap_sides_button);
        actions.append(&next_game_button);
        let spacer = GtkBox::new(Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        actions.append(&spacer);
        actions.append(&clear_button);
        panel.append(&actions);

        let error = Label::new(None);
        error.set_xalign(0.0);
        error.set_wrap(true);
        error.add_css_class("error");
        panel.append(&error);

        (
            panel,
            ScorePanel {
                source,
                edit_button,
                edit,
                title,
                home_team,
                away_team,
                home_players,
                away_players,
                next_game_button,
                swap_sides_button,
                clear_button,
                goals,
                sets,
                timeouts,
                error,
                shown_game: Default::default(),
                shown_players: Default::default(),
            },
        )
    }
}

/// Labels and team names of the match on the table, behind "Bearbeiten".
fn build_edit_controls() -> EditControls {
    let container = setup_grid();
    // Two fields per row: labels in columns 0 and 2.
    let entry = |text: &str, row: i32, column: i32| {
        if column == 1 {
            row_label(&container, text, row);
        } else {
            let label = Label::new(Some(text));
            label.set_xalign(0.0);
            container.attach(&label, column - 1, row, 1, 1);
        }
        let entry = Entry::new();
        entry.set_hexpand(true);
        container.attach(&entry, column, row, 1, 1);
        entry
    };
    let tournament = entry("Turnier:", 0, 1);
    let round = entry("Runde:", 0, 3);
    let group = entry("Gruppe:", 1, 1);
    let discipline = entry("Disziplin:", 1, 3);
    let table = entry("Tisch:", 2, 1);
    let teams_label = row_label(&container, "Teams:", 3);
    let [home, away] = [Entry::new(), Entry::new()];
    for (column, entry, placeholder) in [(1, &home, "Team Heim"), (3, &away, "Team Gast")] {
        entry.set_placeholder_text(Some(placeholder));
        container.attach(entry, column, 3, 1, 1);
    }
    let apply_button = Button::with_label("Übernehmen");
    let cancel_button = Button::with_label("Abbrechen");
    container.attach(&action_row(&[&cancel_button, &apply_button]), 1, 4, 3, 1);
    EditControls {
        container,
        tournament,
        discipline,
        round,
        group,
        table,
        teams_label,
        home,
        away,
        apply_button,
        cancel_button,
    }
}

/// A section's title, as "Tracker".
pub(super) fn section_heading(text: &str) -> Label {
    let label = Label::new(Some(text));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    label
}

/// The grid of a form: labels in column 0, fields from column 1.
fn setup_grid() -> Grid {
    Grid::builder()
        .row_spacing(8)
        .column_spacing(8)
        .margin_top(4)
        .build()
}

fn row_label(grid: &Grid, text: &str, row: i32) -> Label {
    let label = Label::new(Some(text));
    label.set_width_chars(12);
    label.set_xalign(0.0);
    grid.attach(&label, 0, row, 1, 1);
    label
}

/// A small ⟳ button next to the list it reloads.
fn reload_button(tooltip: &str) -> Button {
    let button = Button::with_label("⟳");
    button.set_tooltip_text(Some(tooltip));
    button
}

/// `combo` taking the width, `button` after it.
fn with_button(combo: &ComboBoxText, button: &Button) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 8);
    combo.set_hexpand(true);
    row.append(combo);
    row.append(button);
    row
}

/// The action of a form, at its right edge.
fn action_row(buttons: &[&Button]) -> GtkBox {
    let row = GtkBox::new(Orientation::Horizontal, 8);
    row.set_halign(gtk4::Align::End);
    for button in buttons {
        row.append(*button);
    }
    row
}

/// One grid row: the label, then per team `[−1] value [  +1  ]`, so label,
/// value and buttons line up with the rows above. Used for goals, sets and
/// timeouts.
fn counter_rows(grid: &Grid, row: i32, title: &str) -> CounterRows {
    let label = Label::new(Some(title));
    label.set_width_chars(12);
    label.set_xalign(0.0);
    grid.attach(&label, 0, row, 1, 1);

    let mut widgets: Vec<gtk4::Widget> = vec![label.upcast()];
    let mut side = |column| {
        let cell = GtkBox::new(Orientation::Horizontal, 8);
        let sub = Button::with_label("−1");
        sub.set_valign(gtk4::Align::Center);
        sub.set_tooltip_text(Some("Einen zurücknehmen"));
        // Room for three digits; "+1" takes the rest of the width.
        let value = Label::new(Some("–"));
        value.add_css_class("title-2");
        value.set_width_chars(3);
        let add = Button::with_label("+1");
        add.set_valign(gtk4::Align::Center);
        add.set_hexpand(true);
        cell.append(&sub);
        cell.append(&value);
        cell.append(&add);
        grid.attach(&cell, column, row, 1, 1);
        widgets.push(cell.upcast());
        (value, add, sub)
    };
    let (home_value, home_add, home_sub) = side(1);
    let (away_value, away_add, away_sub) = side(2);

    CounterRows {
        widgets,
        home_value,
        away_value,
        home_add,
        away_add,
        home_sub,
        away_sub,
    }
}

/// Race settings for the day: target, goals per segment and the resulting
/// number of segments, and a row for one button per segment's game.
fn race_controls() -> RaceControls {
    let settings_row = GtkBox::new(Orientation::Horizontal, 8);
    let target = SpinButton::with_range(1.0, 999.0, 1.0);
    target.set_tooltip_text(Some("Ein Unentschieden ist ein Tor davor."));
    let segment = SpinButton::with_range(0.0, 99.0, 1.0);
    segment.set_tooltip_text(Some("0: keine Segmente"));
    let segments_label = Label::new(None);
    segments_label.add_css_class("dim-label");
    settings_row.append(&Label::new(Some("Race bis")));
    settings_row.append(&target);
    settings_row.append(&Label::new(Some("Tore je Segment")));
    settings_row.append(&segment);
    settings_row.append(&segments_label);

    let games_label = Label::new(Some("Spiele:"));
    games_label.set_width_chars(12);
    games_label.set_xalign(0.0);
    let games = GtkBox::new(Orientation::Horizontal, 0);
    games.add_css_class("linked");
    games.set_halign(gtk4::Align::Start);
    RaceControls {
        settings_row,
        target,
        segment,
        segments_label,
        games_label,
        games,
    }
}
