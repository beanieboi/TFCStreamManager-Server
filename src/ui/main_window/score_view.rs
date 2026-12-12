//! What the score panel shows for the match on the table, without GTK, so
//! the rules can be tested: the text, which inputs are enabled, and when a
//! new game starts.

use crate::competition::{CompetitionKind, Format, Outcome, Scoreboard, SideView};
use crate::models::{Translations, Waiting};
use crate::services::FreiKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScoreView {
    /// Competition and labels, the sides, and the format with the game.
    pub title: String,
    pub home_team: String,
    pub away_team: String,
    /// A Frei Einzel or Doppel has no teams: its players are the sides.
    pub teams_visible: bool,
    pub players_placeholder: &'static str,
    pub goals: (u16, u16),
    pub sets: Option<(u16, u16)>,
    pub timeouts: (u16, u16),
    /// Goals and timeouts; not after the match or a finished MTFV game.
    pub running: bool,
    /// Sets are entered by hand; a race has none.
    pub sets_enabled: bool,
    /// MTFV set leagues: "Nächstes Spiel", enabled once the game is over.
    pub next_game_visible: bool,
    pub next_game_enabled: bool,
    /// Changes with every new game: another match, or the next game of a
    /// Begegnung (not with its sets). The panel then shows its players.
    pub game_key: String,
}

impl ScoreView {
    pub fn of(sb: &Scoreboard, translations: &Translations) -> Self {
        let running = sb.outcome.is_none() && !sb.unit.game_over;
        let race = matches!(sb.format, Format::Race { .. });
        let sets_league = matches!(sb.format, Format::Sets { .. });
        let name = |team: &str, fallback: &str| {
            if team.is_empty() {
                fallback.to_owned()
            } else {
                team.to_owned()
            }
        };
        Self {
            title: title(sb, translations),
            home_team: name(&sb.home.team, "Heim"),
            away_team: name(&sb.away.team, "Gast"),
            teams_visible: !(sb.competition == CompetitionKind::Manual && !race),
            players_placeholder: if sb.unit.singles {
                "Name, Vorname"
            } else {
                "Name / Name"
            },
            goals: (sb.home.score, sb.away.score),
            sets: sb.home.game_sets.zip(sb.away.game_sets),
            timeouts: (sb.home.timeouts, sb.away.timeouts),
            running,
            sets_enabled: running && !race,
            next_game_visible: sets_league,
            next_game_enabled: sets_league && sb.unit.game_over && sb.unit.game < sb.unit.games,
            game_key: format!(
                "{}|{}|{}|{}|{}",
                sb.competition.key(),
                sb.title,
                sb.home.team,
                sb.away.team,
                sb.unit.game
            ),
        }
    }
}

/// Three lines: "Kickertool: Cup · Runde 1 · Doppel · Tisch 1", the sides
/// ("A (Max / Moritz) – B"), and the format with the game and the outcome.
fn title(sb: &Scoreboard, translations: &Translations) -> String {
    let labels = [
        sb.title.as_str(),
        sb.labels.discipline.as_str(),
        sb.labels.group.as_str(),
        sb.labels.table.as_str(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    // A race shows its segment; an MTFV Begegnung in sets its game.
    let (format, game) = match sb.format {
        Format::Race { target, .. } => (
            Some(format!("Race to {target}")),
            sb.segment.map(|(number, count)| {
                let segment = format!("Segment {number}/{count}");
                if sb.unit.games > 1 {
                    format!("{segment} · {}", translations.game(sb.home.slot))
                } else {
                    segment
                }
            }),
        ),
        Format::Sets { .. } => (
            Some(format!(
                "{} (Spiel {}/{}) · Satz {}/{}",
                translations.game(sb.home.slot),
                sb.unit.game,
                sb.unit.games,
                sb.unit.set_in_game.unwrap_or(1),
                sb.unit.sets_in_game.unwrap_or(1)
            )),
            Some(format!(
                "{}Sätze gesamt {}:{}",
                if sb.unit.game_over {
                    "Spiel beendet · "
                } else {
                    ""
                },
                sb.home.match_points,
                sb.away.match_points
            )),
        ),
        Format::ManualSets => (None, None),
    };
    let outcome = match sb.outcome {
        Some(Outcome::Home) => Some(format!("Beendet, Sieg {}", sb.home.team)),
        Some(Outcome::Away) => Some(format!("Beendet, Sieg {}", sb.away.team)),
        Some(Outcome::Draw) => Some("Beendet, unentschieden".to_owned()),
        None => None,
    };
    let details = [format, game, outcome]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let sides = format!("{} – {}", side(&sb.home, "Heim"), side(&sb.away, "Gast"));
    format!("{}: {labels}\n{sides}\n{details}", sb.competition.label())
}

/// The title without a match; `waiting` is the Kickertool table that has
/// none yet.
pub(super) fn no_match_title(waiting: Option<&Waiting>) -> String {
    match waiting {
        Some(waiting) => format!(
            "Kickertool: {} · {}\n{}",
            waiting.tournament,
            waiting.table,
            if waiting.check_in {
                "Anmeldung läuft"
            } else {
                "Warte auf Spiel"
            }
        ),
        None => "Kein Spiel auf dem Tisch".to_owned(),
    }
}

/// The team with its players, or whichever of the two there is.
fn side(side: &SideView, fallback: &str) -> String {
    let players = side
        .players
        .iter()
        .map(|p| p.display_name())
        .collect::<Vec<_>>()
        .join(" / ");
    match (side.team.is_empty(), players.is_empty()) {
        (false, false) if side.team != players => format!("{} ({players})", side.team),
        (false, _) => side.team.clone(),
        (true, false) => players,
        (true, true) => fallback.to_owned(),
    }
}

/// The kind of a Frei match; `None` for another competition.
pub(super) fn frei_kind(sb: &Scoreboard) -> Option<FreiKind> {
    let kind = match sb.format {
        Format::Race { .. } => FreiKind::Race,
        _ if sb.unit.singles => FreiKind::Singles,
        _ => FreiKind::Doubles,
    };
    (sb.competition == CompetitionKind::Manual).then_some(kind)
}

/// "→ 7 Segmente" for a race of 42 in sixes.
pub(super) fn segments_text(target: u16, segment: u16) -> String {
    if segment == 0 {
        String::new()
    } else {
        format!("→ {} Segmente", target.div_ceil(segment))
    }
}

/// "5 Spiele à 2 Sätze: D1 E1 D2 E2 D3".
pub(super) fn games_text(games: &[(String, usize)]) -> String {
    let names: Vec<_> = games.iter().map(|(name, _)| name.as_str()).collect();
    let sets = games.iter().map(|(_, sets)| *sets).max().unwrap_or(1);
    format!(
        "{} Spiele à {} Sätze: {}",
        games.len(),
        sets,
        names.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competition::test_support::{
        LANDESLIGA, apply, frei, goal, kickertool, with_modus, won,
    };
    use crate::competition::{Event, MatchFormat, Side, TableMatch};

    fn view(m: &TableMatch) -> ScoreView {
        ScoreView::of(&m.scoreboard(), &Translations::fixture())
    }

    #[test]
    fn a_frei_einzel_shows_players_as_sides_and_takes_sets_by_hand() {
        let mut m = frei(MatchFormat::Sets {}, true);
        m.home = crate::competition::Team::named("");
        let v = view(&m);
        assert!(!v.teams_visible, "the players are the sides");
        assert_eq!(v.home_team, "Heim", "no name yet");
        assert_eq!(v.players_placeholder, "Name, Vorname");
        assert_eq!(v.title, "Frei: \nHeim – B\n");
        assert_eq!(v.sets, Some((0, 0)));
        assert!(v.running && v.sets_enabled);
        assert!(!v.next_game_visible);
        assert_eq!(frei_kind(&m.scoreboard()), Some(FreiKind::Singles));
    }

    #[test]
    fn without_a_match_the_title_says_whether_one_is_expected() {
        assert_eq!(no_match_title(None), "Kein Spiel auf dem Tisch");
        let mut waiting = Waiting {
            tournament: "Cup".into(),
            table: "Tisch 1".into(),
            check_in: false,
        };
        assert_eq!(
            no_match_title(Some(&waiting)),
            "Kickertool: Cup · Tisch 1\nWarte auf Spiel"
        );
        waiting.check_in = true;
        assert_eq!(
            no_match_title(Some(&waiting)),
            "Kickertool: Cup · Tisch 1\nAnmeldung läuft"
        );
    }

    #[test]
    fn a_kickertool_match_shows_its_teams_and_the_winner() {
        let mut m = frei(MatchFormat::Sets {}, false);
        m.competition = kickertool();
        m.labels.tournament = "Cup".into();
        m.labels.table = "Tisch 1".into();
        let v = view(&m);
        assert!(v.teams_visible);
        assert_eq!(v.players_placeholder, "Name / Name");
        assert_eq!(v.title, "Kickertool: Cup · Tisch 1\nA – B\n");
        assert_eq!(frei_kind(&m.scoreboard()), None);

        won(&mut m, Side::Away);
        apply(&mut m, Event::Finish).unwrap();
        let v = view(&m);
        assert_eq!(v.title.lines().last(), Some("Beendet, Sieg B"));
        assert!(
            !v.running && !v.sets_enabled,
            "nothing to enter after the end"
        );
    }

    #[test]
    fn a_race_shows_its_segment_and_has_no_sets() {
        let mut m = with_modus(crate::competition::Format::mtfv_race(), LANDESLIGA);
        for _ in 0..7 {
            goal(&mut m, Side::Home);
        }
        let v = view(&m);
        assert_eq!(
            v.title.lines().last(),
            Some("Race to 42 · Segment 2/7 · Doubles 2")
        );
        assert_eq!(v.sets, None);
        assert!(v.running && !v.sets_enabled);
        assert!(v.teams_visible, "a Frei race has teams");
        assert_eq!(frei_kind(&m.scoreboard()), Some(FreiKind::Race));
    }

    #[test]
    fn a_set_league_moves_on_by_hand_after_the_game() {
        let modus = "D1D1H,D1D1G,E1E1H,E1E1G";
        let mut m = with_modus(crate::competition::Format::mtfv_sets(), modus);
        let v = view(&m);
        assert!(v.next_game_visible && !v.next_game_enabled);
        assert_eq!(
            v.title.lines().last(),
            Some("Doubles 1 (Spiel 1/2) · Satz 1/2 · Sätze gesamt 0:0")
        );
        let first_game = v.game_key;

        won(&mut m, Side::Home);
        assert_eq!(view(&m).game_key, first_game, "the next set: same game");
        won(&mut m, Side::Home);
        let v = view(&m);
        assert!(v.next_game_enabled);
        assert!(!v.running, "the finished game takes no goals");
        assert_eq!(
            v.title.lines().last(),
            Some("Doubles 1 (Spiel 1/2) · Satz 2/2 · Spiel beendet · Sätze gesamt 2:0")
        );
        assert_eq!(v.game_key, first_game, "still the same game");

        let unit = m.next_game().unwrap();
        apply(&mut m, Event::Select { unit }).unwrap();
        assert_ne!(
            view(&m).game_key,
            first_game,
            "a new game shows its players"
        );
    }

    #[test]
    fn a_side_is_its_team_with_the_players() {
        let mut m = frei(MatchFormat::Sets {}, false);
        let rev = m.revision();
        m.set_lineup(
            Side::Home,
            m.current_slot(Side::Home),
            vec!["Max".into(), "Moritz".into()],
            rev,
        )
        .unwrap();
        assert_eq!(view(&m).title.lines().nth(1), Some("A (Max / Moritz) – B"));
        m.home = crate::competition::Team::named("Max / Moritz");
        assert_eq!(
            view(&m).title.lines().nth(1),
            Some("Max / Moritz – B"),
            "named after its players: once"
        );
    }

    #[test]
    fn texts_of_the_race_settings_and_league_games() {
        assert_eq!(segments_text(42, 6), "→ 7 Segmente");
        assert_eq!(segments_text(42, 5), "→ 9 Segmente");
        assert_eq!(segments_text(42, 0), "");
        let games = [
            ("D1".to_owned(), 2),
            ("E1".to_owned(), 2),
            ("D2".to_owned(), 1),
        ];
        assert_eq!(games_text(&games), "3 Spiele à 2 Sätze: D1 E1 D2");
    }
}
