//! What clients display, derived from the match.

use serde::Serialize;

use super::{CompetitionKind, Labels, Player, TableMatch};
use crate::competition::modus::{SlotKind, game_groups};
use crate::competition::{Format, MatchFormat, Outcome, Side, Slot};

impl TableMatch {
    /// A lineup entry is a roster id, or else a typed name.
    fn resolve_players(&self, side: Side, slot: Slot) -> Vec<Player> {
        let roster = &self.team(side).roster;
        self.lineups
            .get(side, slot)
            .iter()
            .map(|entry| {
                roster
                    .iter()
                    .find(|p| &p.id == entry)
                    .cloned()
                    .unwrap_or_else(|| Player {
                        id: String::new(),
                        first_name: entry.clone(),
                        last_name: String::new(),
                    })
            })
            .collect()
    }

    /// Everything a client needs to display the current state.
    pub fn scoreboard(&self) -> Scoreboard {
        let p = self.progress();
        let unit = self.units[p.current];
        let (match_home, match_away) = self.match_points(&p);

        let (score, game_sets, set_in_game, sets_in_game) = match self.format {
            Format::Race { .. } => (p.totals(), None, None, None),
            Format::ManualSets => (p.scores[p.current], Some(p.sets), None, None),
            Format::Sets { .. } => {
                let group = game_groups(&self.units)
                    .into_iter()
                    .find(|g| g.contains(&p.current))
                    .unwrap_or(p.current..p.current + 1);
                let won = Self::sets_won(&p.winners[group.clone()]);
                let position = (p.current - group.start + 1) as u16;
                (
                    p.scores[p.current],
                    Some(won),
                    Some(position),
                    Some(group.len() as u16),
                )
            }
        };

        let side_view = |side: Side| {
            let pick = |(h, a): (u16, u16)| if side == Side::Home { h } else { a };
            SideView {
                team: self.team(side).name.clone(),
                score: pick(score),
                match_points: pick((match_home, match_away)),
                game_sets: game_sets.map(pick),
                timeouts: pick(p.timeouts),
                slot: unit.slot(side),
                players: self.resolve_players(side, unit.slot(side)),
            }
        };

        Scoreboard {
            sets_to_win: self.sets_to_win,
            revision: self.revision,
            competition: self.competition.kind(),
            title: self.labels.title(),
            labels: self.labels.clone(),
            format: self.format,
            match_format: self.match_format(),
            segment: {
                let (h, a) = p.totals();
                self.format.race_segment_of(h, a)
            },
            home: side_view(Side::Home),
            away: side_view(Side::Away),
            unit: UnitView {
                index: p.current,
                count: self.units.len(),
                singles: unit.home.kind == SlotKind::Singles,
                set_in_game,
                sets_in_game,
                game: game_groups(&self.units)
                    .iter()
                    .position(|g| g.contains(&p.current))
                    .map_or(1, |i| i + 1),
                games: game_groups(&self.units).len(),
                game_over: p.outcome.is_none()
                    && matches!(self.format, Format::Sets { .. })
                    && p.done[p.current],
            },
            outcome: p.outcome,
            units: self
                .units
                .iter()
                .zip(p.scores.iter().zip(&p.done))
                .map(|(u, (&(home, away), &done))| UnitResult {
                    home_slot: u.home,
                    away_slot: u.away,
                    home,
                    away,
                    done,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scoreboard {
    pub revision: u64,
    pub competition: CompetitionKind,
    /// Tournament and round, joined.
    pub title: String,
    pub labels: Labels,
    /// Set for Kickertool and Frei matches.
    pub match_format: Option<MatchFormat>,
    /// The race segment, 1-based, and how many there are.
    pub segment: Option<(u16, u16)>,
    pub format: Format,
    pub home: SideView,
    pub away: SideView,
    pub unit: UnitView,
    pub sets_to_win: Option<u16>,
    pub outcome: Option<Outcome>,
    pub units: Vec<UnitResult>,
}

impl Scoreboard {
    /// Home and away swapped, for a tracker phone that counts the other team
    /// than it thinks. Only the two sides; the rest stays as it is.
    pub fn mirrored(mut self) -> Self {
        std::mem::swap(&mut self.home, &mut self.away);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SideView {
    pub team: String,
    /// Goals in the current set, or the running total in a race.
    pub score: u16,
    /// Sets won over the match day, or the running total in a race.
    pub match_points: u16,
    /// Sets won in the current game. Absent in a race.
    pub game_sets: Option<u16>,
    /// Timeouts taken in the current set (segment in a race).
    pub timeouts: u16,
    pub slot: Slot,
    pub players: Vec<Player>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitView {
    pub index: usize,
    pub count: usize,
    pub singles: bool,
    /// 1-based set number within the current game. Absent in a race.
    pub set_in_game: Option<u16>,
    pub sets_in_game: Option<u16>,
    /// 1-based game (a run of units of one slot pair), and how many.
    pub game: usize,
    pub games: usize,
    /// The current game's sets are all entered; the operator moves on.
    pub game_over: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnitResult {
    pub home_slot: Slot,
    pub away_slot: Slot,
    pub home: u16,
    pub away: u16,
    pub done: bool,
}
