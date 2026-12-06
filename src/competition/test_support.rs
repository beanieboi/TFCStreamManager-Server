//! Matches and moves shared by the tests of several modules.

use super::parse_modus;
use super::{
    CommandError, Competition, Event, Format, Labels, MatchFormat, Player, Side, TableMatch, Team,
};

/// The MTFV Landesliga: a race of seven games.
pub const LANDESLIGA: &str = "D1D1,D2D2,E1E1,D3D3,E2E2,D4D4,D5D5";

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

/// A Frei match A against B: one game, singles or doubles.
pub fn frei(format: MatchFormat, singles: bool) -> TableMatch {
    TableMatch::single_game(
        Competition::Manual,
        Labels::default(),
        Team::named("A"),
        Team::named("B"),
        singles,
        format,
    )
}

/// A race of two games, D1 and D2, on the table as Frei, with rosters.
pub fn sample_match() -> TableMatch {
    TableMatch::new(
        Labels {
            tournament: "Test".into(),
            ..Default::default()
        },
        team("h", &[("1", "A")]),
        team("a", &[("2", "B")]),
        Format::mtfv_race(),
        parse_modus("D1D1,D2D2").unwrap(),
        Competition::Manual,
    )
    .unwrap()
}

/// Applies `event` at the current revision.
pub fn apply(m: &mut TableMatch, event: Event) -> Result<(), CommandError> {
    let rev = m.revision();
    m.apply(event, rev)
}

pub fn goal(m: &mut TableMatch, side: Side) {
    apply(m, Event::Goal { side }).unwrap();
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

/// A match of the units in `modus`, with rosters, as Frei.
pub fn with_modus(format: Format, modus: &str) -> TableMatch {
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

/// `side` wins the current set, entered by hand.
pub fn won(m: &mut TableMatch, side: Side) {
    apply(m, Event::SetWon { side }).unwrap();
}

/// A Kickertool match id: tournament `t`, table `c`, match `m`.
pub fn kickertool() -> Competition {
    Competition::Kickertool {
        tournament_id: "t".into(),
        table_id: "c".into(),
        match_id: "m".into(),
    }
}
