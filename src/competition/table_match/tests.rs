use super::*;
use crate::competition::{Outcome, parse_modus};

pub fn team(id: &str, players: &[(&str, &str)]) -> Team {
    Team {
        id: id.into(),
        name: format!("Team {id}"),
        roster: players
            .iter()
            .map(|(pid, name)| Player {
                id: (*pid).into(),
                first_name: (*name).into(),
                last_name: "X".into(),
            })
            .collect(),
    }
}

fn with_modus(format: Format, modus: &str) -> TableMatch {
    TableMatch::new(
        Labels {
            tournament: "Test".into(),
            ..Default::default()
        },
        team("h", &[("1", "A"), ("2", "B")]),
        team("a", &[("3", "C"), ("4", "D")]),
        format,
        parse_modus(modus).unwrap(),
        Competition::Manual,
    )
    .unwrap()
}

pub fn goal(m: &mut TableMatch, side: Side) {
    let rev = m.revision();
    m.apply(Event::Goal { side }, rev).unwrap();
}

/// Plays one unit so that it ends exactly at (home, away): the side that
/// ends lower (running total in a race, unit score otherwise) scores
/// first, so the unit ends on the other side's last goal.
pub fn play_unit(m: &mut TableMatch, home: u16, away: u16) {
    let (base_h, base_a) = match m.format {
        Format::Race { .. } => m.progress().totals(),
        Format::Sets { .. } | Format::ManualSets => (0, 0),
    };
    let order = if base_h + home >= base_a + away {
        [(Side::Away, away), (Side::Home, home)]
    } else {
        [(Side::Home, home), (Side::Away, away)]
    };
    for (side, n) in order {
        for _ in 0..n {
            goal(m, side);
        }
    }
}

#[test]
fn race_from_adr_example() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5");
    // running totals 6:3 12:10 18:13 24:15 30:23 35:36 42:40
    for (h, a) in [(6, 3), (6, 7), (6, 3), (6, 2), (6, 8), (5, 13), (7, 4)] {
        play_unit(&mut m, h, a);
    }
    let p = m.progress();
    assert_eq!(p.totals(), (42, 40));
    assert_eq!(p.outcome, Some(Outcome::Home));
    assert_eq!(p.scores[5], (5, 13));
    assert!(p.done.iter().all(|d| *d));
}

#[test]
fn race_segment_advances_on_leader_threshold() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5");
    for _ in 0..5 {
        goal(&mut m, Side::Home);
    }
    assert_eq!(m.progress().current, 0);
    goal(&mut m, Side::Home);
    let sb = m.scoreboard();
    assert_eq!(sb.unit.index, 1);
    assert_eq!(sb.home.score, 6);
    assert_eq!(sb.home.slot, Slot::doubles(2));
    assert_eq!(sb.home.game_sets, None);
}

#[test]
fn race_draw_at_41() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5");
    for (h, a) in [(6, 5), (5, 7), (7, 3), (6, 3), (6, 7), (6, 8), (5, 8)] {
        play_unit(&mut m, h, a);
    }
    let p = m.progress();
    assert_eq!(p.totals(), (41, 41));
    assert_eq!(p.outcome, Some(Outcome::Draw));
    let rev = m.revision();
    assert_eq!(
        m.apply(Event::Goal { side: Side::Home }, rev),
        Err(CommandError::Finished)
    );
}

#[test]
fn undo_crosses_segment_boundary() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5");
    for _ in 0..6 {
        goal(&mut m, Side::Away);
    }
    assert_eq!(m.progress().current, 1);
    let rev = m.revision();
    m.apply(Event::Undo, rev).unwrap();
    let p = m.progress();
    assert_eq!(p.current, 0);
    assert_eq!(p.scores[0], (0, 5));
    assert!(!p.done[0]);
}

#[test]
fn undo_reverts_finish_and_double_undo() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G");
    goal(&mut m, Side::Home);
    goal(&mut m, Side::Home);
    let rev = m.revision();
    m.apply(Event::Finish, rev).unwrap();
    assert_eq!(m.progress().outcome, Some(Outcome::Draw));
    m.apply(Event::Undo, m.revision()).unwrap();
    assert_eq!(m.progress().outcome, None);
    m.apply(Event::Undo, m.revision()).unwrap();
    assert_eq!(m.progress().scores[0], (1, 0));
    m.apply(Event::Undo, m.revision()).unwrap();
    assert_eq!(
        m.apply(Event::Undo, m.revision()),
        Err(CommandError::NothingToUndo)
    );
}

#[test]
fn stale_revision_is_rejected() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G");
    goal(&mut m, Side::Home);
    assert_eq!(
        m.apply(Event::Goal { side: Side::Home }, 0),
        Err(CommandError::Conflict { current: 1, got: 0 })
    );
    assert_eq!(m.progress().scores[0], (1, 0));
}

fn won(m: &mut TableMatch, side: Side) {
    let rev = m.revision();
    m.apply(Event::SetWon { side }, rev).unwrap();
}

fn next_game(m: &mut TableMatch) {
    let unit = m.next_game().expect("a next game");
    let rev = m.revision();
    m.apply(Event::Select { unit }, rev).unwrap();
}

#[test]
fn mtfv_sets_end_by_hand_and_keep_their_goals() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G,E1E1H,E1E1G");
    play_unit(&mut m, 8, 7);
    let sb = m.scoreboard();
    assert_eq!(sb.outcome, None);
    assert_eq!(sb.unit.set_in_game, Some(1), "goals never end a set");
    won(&mut m, Side::Home);
    let sb = m.scoreboard();
    assert_eq!(sb.unit.set_in_game, Some(2), "the game's next set follows");
    assert_eq!((sb.home.score, sb.away.score), (0, 0));
    assert_eq!(sb.home.game_sets, Some(1));
    assert_eq!(m.progress().scores[0], (8, 7), "the set keeps its goals");
}

#[test]
fn the_operator_moves_on_to_the_next_game() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G,E1E1H,E1E1G");
    won(&mut m, Side::Home);
    assert_eq!(m.next_game(), None, "the game is not over");
    won(&mut m, Side::Away);
    let sb = m.scoreboard();
    assert!(sb.unit.game_over);
    assert_eq!((sb.home.game_sets, sb.away.game_sets), (Some(1), Some(1)));
    let rev = m.revision();
    assert_eq!(
        m.apply(Event::Goal { side: Side::Home }, rev),
        Err(CommandError::GameOver)
    );
    assert_eq!(m.next_game(), Some(2));
    next_game(&mut m);
    let sb = m.scoreboard();
    assert!(!sb.unit.game_over);
    assert_eq!((sb.unit.game, sb.unit.games), (2, 2));
    assert_eq!(sb.unit.set_in_game, Some(1));
    assert_eq!(sb.home.game_sets, Some(0));
    assert_eq!((sb.home.match_points, sb.away.match_points), (1, 1));
}

#[test]
fn the_last_set_ends_the_begegnung_by_sets() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G,E1E1H,E1E1G");
    won(&mut m, Side::Home);
    won(&mut m, Side::Home);
    next_game(&mut m);
    won(&mut m, Side::Away);
    won(&mut m, Side::Home);
    let sb = m.scoreboard();
    assert_eq!(sb.outcome, Some(Outcome::Home));
    assert_eq!((sb.home.match_points, sb.away.match_points), (3, 1));
    assert!(!sb.unit.game_over);
}

#[test]
fn only_the_last_set_can_be_reopened() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G,E1E1H,E1E1G");
    goal(&mut m, Side::Home);
    won(&mut m, Side::Home);
    let rev = m.revision();
    assert_eq!(m.reopen_set(Side::Away, rev), Err(CommandError::NotLastSet));
    m.reopen_set(Side::Home, rev).unwrap();
    let sb = m.scoreboard();
    assert_eq!(sb.unit.set_in_game, Some(1));
    assert_eq!(sb.home.score, 1);
    assert_eq!(sb.home.game_sets, Some(0));

    won(&mut m, Side::Home);
    goal(&mut m, Side::Away);
    let rev = m.revision();
    assert_eq!(
        m.reopen_set(Side::Home, rev),
        Err(CommandError::NotLastSet),
        "a goal came after it"
    );
}

#[test]
fn select_jumps_to_unit_in_sets_only() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G,E1E1H,E1E1G");
    m.apply(Event::Select { unit: 2 }, 0).unwrap();
    goal(&mut m, Side::Away);
    assert_eq!(m.progress().scores[2], (0, 1));
    assert_eq!(
        m.apply(Event::Select { unit: 9 }, m.revision()),
        Err(CommandError::NoSuchUnit(9))
    );

    let mut race = with_modus(Format::mtfv_race(), "D1D1,D2D2");
    assert_eq!(
        race.apply(Event::Select { unit: 1 }, 0),
        Err(CommandError::SelectInRace)
    );
}

#[test]
fn lineups_are_validated_and_resolved() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1H,D1D1G,E1E1H,E1E1G");
    m.set_lineup(
        Side::Home,
        Slot::doubles(1),
        vec!["1".into(), "2".into()],
        0,
    )
    .unwrap();
    assert_eq!(m.revision(), 1);
    assert_eq!(
        m.set_lineup(
            Side::Home,
            Slot::singles(1),
            vec!["1".into(), "2".into()],
            1
        ),
        Err(CommandError::TooManyPlayers {
            slot: Slot::singles(1),
            max: 1
        })
    );
    assert_eq!(
        m.set_lineup(Side::Away, Slot::doubles(3), vec![], 1),
        Err(CommandError::NoSuchSlot(Slot::doubles(3)))
    );
    let sb = m.scoreboard();
    let names: Vec<_> = sb.home.players.iter().map(Player::display_name).collect();
    assert_eq!(names, vec!["A X", "B X"]);
    assert!(sb.away.players.is_empty());
}

#[test]
fn persists_and_restores() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5");
    play_unit(&mut m, 6, 2);
    let json = serde_json::to_string(&m).unwrap();
    let back: TableMatch = serde_json::from_str(&json).unwrap();
    assert_eq!(back, m);
    assert_eq!(back.progress().totals(), (6, 2));
}

fn single(format: MatchFormat) -> TableMatch {
    TableMatch::single_game(
        Competition::Manual,
        Labels::default(),
        Team::named("A"),
        Team::named("B"),
        false,
        format,
    )
}

fn correct(m: &mut TableMatch, home: u16, away: u16) -> Result<(), CommandError> {
    let rev = m.revision();
    m.apply(Event::Correct { home, away }, rev)
}

fn set_won(m: &mut TableMatch, side: Side) {
    let rev = m.revision();
    m.apply(Event::SetWon { side }, rev).unwrap();
}

#[test]
fn manual_sets_never_end_by_goals() {
    let mut m = single(MatchFormat::Sets {});
    assert_eq!(m.units.len(), 1);
    for _ in 0..12 {
        goal(&mut m, Side::Home);
    }
    let sb = m.scoreboard();
    assert_eq!(sb.home.score, 12, "overtime: no set ends by itself");
    assert_eq!(sb.home.game_sets, Some(0));
    assert_eq!(sb.outcome, None);
    assert_eq!(sb.unit.set_in_game, None);
    assert_eq!(sb.match_format, Some(MatchFormat::Sets {}));
}

#[test]
fn a_set_entered_by_hand_starts_the_next_at_zero() {
    let mut m = single(MatchFormat::Sets {});
    correct(&mut m, 5, 3).unwrap();
    set_won(&mut m, Side::Home);
    let sb = m.scoreboard();
    assert_eq!((sb.home.score, sb.away.score), (0, 0));
    assert_eq!((sb.home.game_sets, sb.away.game_sets), (Some(1), Some(0)));
    assert_eq!((sb.home.match_points, sb.away.match_points), (1, 0));

    let rev = m.revision();
    m.apply(Event::CorrectSets { home: 1, away: 1 }, rev)
        .unwrap();
    assert_eq!(m.scoreboard().away.game_sets, Some(1));

    let rev = m.revision();
    m.apply(Event::Undo, rev).unwrap();
    let rev = m.revision();
    m.apply(Event::Undo, rev).unwrap();
    let sb = m.scoreboard();
    assert_eq!(
        (sb.home.score, sb.away.score),
        (5, 3),
        "undo brings the set back"
    );
    assert_eq!(sb.home.game_sets, Some(0));
}

#[test]
fn finish_decides_by_sets() {
    let mut m = single(MatchFormat::Sets {});
    set_won(&mut m, Side::Away);
    goal(&mut m, Side::Home);
    let rev = m.revision();
    m.apply(Event::Finish, rev).unwrap();
    assert_eq!(m.scoreboard().outcome, Some(Outcome::Away));
    let rev = m.revision();
    assert_eq!(
        m.apply(Event::SetWon { side: Side::Home }, rev),
        Err(CommandError::Finished)
    );
}

#[test]
fn sets_are_only_entered_by_hand_in_manual_sets() {
    let mut race = single(MatchFormat::Race {
        target: 10,
        segment: 0,
    });
    assert_eq!(
        race.apply(Event::SetWon { side: Side::Home }, 0),
        Err(CommandError::SetsNotManual)
    );
    assert_eq!(
        race.apply(Event::CorrectSets { home: 1, away: 0 }, 0),
        Err(CommandError::SetsNotManual)
    );
    assert_eq!(race.scoreboard().home.game_sets, None);
}

#[test]
fn correct_in_a_race_sets_the_totals() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5");
    correct(&mut m, 14, 9).unwrap();
    let sb = m.scoreboard();
    assert_eq!((sb.home.score, sb.away.score), (14, 9));
    assert_eq!(sb.unit.index, 2, "segments follow the totals");
    correct(&mut m, 42, 30).unwrap();
    assert_eq!(m.scoreboard().outcome, Some(Outcome::Home));
    assert_eq!(correct(&mut m, 1, 1), Err(CommandError::Finished));
}

#[test]
fn format_change_replays_the_log() {
    let mut m = single(MatchFormat::Race {
        target: 10,
        segment: 0,
    });
    correct(&mut m, 4, 2).unwrap();
    assert_eq!(m.scoreboard().outcome, None);
    let rev = m.revision();
    m.set_format(
        MatchFormat::Race {
            target: 4,
            segment: 0,
        },
        rev,
    )
    .unwrap();
    assert_eq!(m.scoreboard().outcome, Some(Outcome::Home));
    let rev = m.revision();
    m.set_format(MatchFormat::Sets {}, rev).unwrap();
    let sb = m.scoreboard();
    assert_eq!(sb.outcome, None);
    assert_eq!((sb.home.score, sb.away.score), (4, 2));
}

#[test]
fn mtfv_format_is_fixed() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2");
    m.competition = Competition::Mtfv {
        veranstaltung_id: 1,
        begegnung_id: 2,
        teamspiel_ids: vec![],
    };
    assert_eq!(m.match_format(), None);
    assert_eq!(
        m.set_format(
            MatchFormat::Race {
                target: 4,
                segment: 0,
            },
            0
        ),
        Err(CommandError::FormatFixed)
    );
}

#[test]
fn setup_changes_names_and_labels() {
    let mut m = single(MatchFormat::Sets {});
    let labels = Labels {
        tournament: "Cup".into(),
        round: "Finale".into(),
        ..Default::default()
    };
    m.set_setup(Some(labels), None, Some("Gast".into()), 0)
        .unwrap();
    let sb = m.scoreboard();
    assert_eq!(sb.title, "Cup · Finale");
    assert_eq!(sb.home.team, "A");
    assert_eq!(sb.away.team, "Gast");
    assert_eq!(m.revision(), 1);
}

#[test]
fn typed_names_and_roster_ids_both_resolve() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2");
    m.set_lineup(
        Side::Home,
        Slot::doubles(1),
        vec!["1".into(), " Max ".into(), "".into()],
        0,
    )
    .unwrap();
    let names: Vec<_> = m
        .scoreboard()
        .home
        .players
        .iter()
        .map(Player::display_name)
        .collect();
    assert_eq!(names, ["A X", "Max"]);
}

#[test]
fn race_target_changes_and_replays() {
    let mut m = with_modus(Format::mtfv_race(), "D1D1,D2D2");
    correct(&mut m, 30, 20).unwrap();
    let rev = m.revision();
    m.set_race(30, 6, rev).unwrap();
    assert_eq!(
        m.format,
        Format::Race {
            target: 30,
            segment: 6,
            draw_at: Some(29)
        }
    );
    assert_eq!(m.scoreboard().outcome, Some(Outcome::Home));
    let mut sets = single(MatchFormat::Sets {});
    assert_eq!(sets.set_race(30, 6, 0), Err(CommandError::NotARace));
}

fn timeout(m: &mut TableMatch, side: Side) -> Result<(), CommandError> {
    let rev = m.revision();
    m.apply(Event::Timeout { side }, rev)
}

fn timeouts(m: &TableMatch) -> (u16, u16) {
    let sb = m.scoreboard();
    (sb.home.timeouts, sb.away.timeouts)
}

#[test]
fn timeouts_count_per_set_and_undo() {
    let mut m = single(MatchFormat::Sets {});
    timeout(&mut m, Side::Home).unwrap();
    goal(&mut m, Side::Away);
    timeout(&mut m, Side::Away).unwrap();
    timeout(&mut m, Side::Home).unwrap();
    assert_eq!(timeouts(&m), (2, 1));
    assert_eq!(m.scoreboard().away.score, 1, "a timeout is not a goal");

    set_won(&mut m, Side::Home);
    assert_eq!(timeouts(&m), (0, 0), "the next set starts without timeouts");
    timeout(&mut m, Side::Away).unwrap();
    assert_eq!(timeouts(&m), (0, 1));

    let rev = m.revision();
    m.apply(Event::Undo, rev).unwrap();
    let rev = m.revision();
    m.apply(Event::Undo, rev).unwrap();
    assert_eq!(
        timeouts(&m),
        (2, 1),
        "undoing the set brings its timeouts back"
    );

    let rev = m.revision();
    m.apply(Event::CorrectTimeouts { home: 1, away: 1 }, rev)
        .unwrap();
    assert_eq!(timeouts(&m), (1, 1));
}

#[test]
fn timeouts_start_again_in_the_next_set_of_a_league_game() {
    let mut m = with_modus(Format::mtfv_sets(), "D1D1,D1D1");
    timeout(&mut m, Side::Home).unwrap();
    assert_eq!(timeouts(&m), (1, 0));
    set_won(&mut m, Side::Home);
    assert_eq!(m.scoreboard().unit.index, 1);
    assert_eq!(timeouts(&m), (0, 0));
}

#[test]
fn no_timeouts_after_the_match() {
    let mut m = single(MatchFormat::Sets {});
    let rev = m.revision();
    m.apply(Event::Finish, rev).unwrap();
    assert_eq!(timeout(&mut m, Side::Home), Err(CommandError::Finished));
}
