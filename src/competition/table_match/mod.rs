//! The match on the table (ADR 0007, 0012): two sides, the games, lineups
//! and an append-only event log (ADR 0004, 0006). A Kickertool or Frei match
//! is one game; an MTFV Begegnung has the games of its `modus`.
//!
//! Scores are never stored directly. They are derived by replaying the event
//! log through the format rules, so undo works across set and segment
//! boundaries and a restart only needs the log.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::modus::game_groups;
use super::{Format, MatchFormat, Side, Slot, UnitSpec};

mod progress;
mod scoreboard;
#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
pub use scoreboard::UnitView;
pub use scoreboard::{Scoreboard, SideView};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Player {
    pub id: String,
    pub first_name: String,
    pub last_name: String,
}

impl Player {
    pub fn display_name(&self) -> String {
        format!("{} {}", self.first_name, self.last_name)
            .trim()
            .to_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Team {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub roster: Vec<Player>,
}

impl Team {
    /// A team known only by name, e.g. a Kickertool entry or typed in.
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            name: name.into(),
            roster: Vec::new(),
        }
    }
}

/// What the overlay shows around the score. Filled by the competition or
/// entered (ADR 0012).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Labels {
    pub tournament: String,
    pub round: String,
    pub group: String,
    pub discipline: String,
    pub table: String,
}

impl Labels {
    pub fn title(&self) -> String {
        [self.tournament.as_str(), self.round.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Goal {
        side: Side,
    },
    /// Cancels the latest event that is not already cancelled.
    Undo,
    /// Operator jumps to a unit (set-based formats only).
    Select {
        unit: usize,
    },
    /// Operator ends the match by hand.
    Finish,
    /// Sets the score of the current set; in a race, the running totals.
    Correct {
        home: u16,
        away: u16,
    },
    /// A set entered by hand: one more for `side`, the next set starts at
    /// 0:0 (manual sets only).
    SetWon {
        side: Side,
    },
    /// Sets the sets won (manual sets only).
    CorrectSets {
        home: u16,
        away: u16,
    },
    /// A timeout taken by `side`. Counted per set (per segment in a race).
    Timeout {
        side: Side,
    },
    /// Sets the timeouts of the current set.
    CorrectTimeouts {
        home: u16,
        away: u16,
    },
}

impl Event {
    /// The same event with home and away swapped.
    pub fn mirrored(self) -> Self {
        let other = |side| match side {
            Side::Home => Side::Away,
            Side::Away => Side::Home,
        };
        match self {
            Event::Goal { side } => Event::Goal { side: other(side) },
            Event::SetWon { side } => Event::SetWon { side: other(side) },
            Event::Timeout { side } => Event::Timeout { side: other(side) },
            Event::Correct { home, away } => Event::Correct {
                home: away,
                away: home,
            },
            Event::CorrectSets { home, away } => Event::CorrectSets {
                home: away,
                away: home,
            },
            Event::CorrectTimeouts { home, away } => Event::CorrectTimeouts {
                home: away,
                away: home,
            },
            Event::Undo | Event::Select { .. } | Event::Finish => self,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Competition {
    /// "Frei" in the UI: everything is entered.
    Manual,
    Kickertool {
        tournament_id: String,
        table_id: String,
        match_id: String,
    },
    Mtfv {
        veranstaltung_id: u32,
        begegnung_id: u32,
        /// `teamspiel_id` per unit, in unit order.
        teamspiel_ids: Vec<u64>,
    },
}

/// What is played (ADR 0012): chosen in the main window, and the kind of
/// the match on the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompetitionKind {
    Kickertool,
    Mtfv,
    /// "Frei" in the UI.
    Manual,
}

impl CompetitionKind {
    /// The name overlay templates list in `tfc:sources` (ADR 0010).
    pub fn key(self) -> &'static str {
        match self {
            CompetitionKind::Kickertool => "kickertool",
            CompetitionKind::Mtfv => "mtfv",
            CompetitionKind::Manual => "manual",
        }
    }

    /// As shown in the app.
    pub fn label(self) -> &'static str {
        match self {
            CompetitionKind::Kickertool => "Kickertool",
            CompetitionKind::Mtfv => "MTFV",
            CompetitionKind::Manual => "Frei",
        }
    }
}

impl Competition {
    pub fn kind(&self) -> CompetitionKind {
        match self {
            Competition::Manual => CompetitionKind::Manual,
            Competition::Kickertool { .. } => CompetitionKind::Kickertool,
            Competition::Mtfv { .. } => CompetitionKind::Mtfv,
        }
    }

    /// Kickertool and Frei matches are one game in a format the operator
    /// sets; an MTFV format comes from the league.
    pub fn is_single_game(&self) -> bool {
        !matches!(self, Competition::Mtfv { .. })
    }
}

/// Per slot, roster ids or typed names (ADR 0012).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lineups {
    pub home: BTreeMap<Slot, Vec<String>>,
    pub away: BTreeMap<Slot, Vec<String>>,
}

impl Lineups {
    pub fn get(&self, side: Side, slot: Slot) -> &[String] {
        let map = match side {
            Side::Home => &self.home,
            Side::Away => &self.away,
        };
        map.get(&slot).map(Vec::as_slice).unwrap_or_default()
    }

    fn side_mut(&mut self, side: Side) -> &mut BTreeMap<Slot, Vec<String>> {
        match side {
            Side::Home => &mut self.home,
            Side::Away => &mut self.away,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    #[error("stale revision {got}, current is {current}")]
    Conflict { current: u64, got: u64 },
    #[error("the match is over")]
    Finished,
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("unit {0} does not exist")]
    NoSuchUnit(usize),
    #[error("unit {0} is already played")]
    UnitDone(usize),
    #[error("units cannot be selected in a race")]
    SelectInRace,
    #[error("slot {0} is not part of this match day")]
    NoSuchSlot(Slot),
    #[error("slot {slot} takes at most {max} players")]
    TooManyPlayers { slot: Slot, max: usize },
    #[error("the format of this match comes from its league")]
    FormatFixed,
    #[error("sets are only entered by hand in a set format without rules")]
    SetsNotManual,
    #[error("the game is over; continue with the next one")]
    GameOver,
    #[error("only the set finished last can be taken back")]
    NotLastSet,
    #[error("the match is not a race")]
    NotARace,
    #[error("a match day needs at least one unit")]
    NoUnits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableMatch {
    pub labels: Labels,
    pub home: Team,
    pub away: Team,
    pub format: Format,
    pub units: Vec<UnitSpec>,
    pub lineups: Lineups,
    pub competition: Competition,
    /// Sets needed to win a Kickertool match (`numSets` of the tournament),
    /// for "Best of N" and "Matchball" on the overlay. Sets are still
    /// entered by hand.
    #[serde(default)]
    pub sets_to_win: Option<u16>,
    events: Vec<Event>,
    revision: u64,
}

impl TableMatch {
    pub fn new(
        labels: Labels,
        home: Team,
        away: Team,
        format: Format,
        units: Vec<UnitSpec>,
        competition: Competition,
    ) -> Result<Self, CommandError> {
        if units.is_empty() {
            return Err(CommandError::NoUnits);
        }
        Ok(Self::with_units(
            labels,
            home,
            away,
            format,
            units,
            competition,
        ))
    }

    fn with_units(
        labels: Labels,
        home: Team,
        away: Team,
        format: Format,
        units: Vec<UnitSpec>,
        competition: Competition,
    ) -> Self {
        Self {
            labels,
            home,
            away,
            format,
            units,
            lineups: Lineups::default(),
            competition,
            sets_to_win: None,
            events: Vec::new(),
            revision: 0,
        }
    }

    /// A Kickertool or Frei match: one game, singles or doubles.
    pub fn single_game(
        competition: Competition,
        labels: Labels,
        home: Team,
        away: Team,
        singles: bool,
        format: MatchFormat,
    ) -> Self {
        let slot = if singles {
            Slot::singles(1)
        } else {
            Slot::doubles(1)
        };
        let unit = UnitSpec {
            home: slot,
            away: slot,
            flag: None,
        };
        Self::with_units(labels, home, away, format.format(), vec![unit], competition)
    }

    /// The operator's format, for a Kickertool or Frei match.
    pub fn match_format(&self) -> Option<MatchFormat> {
        self.competition
            .is_single_game()
            .then(|| MatchFormat::from_format(self.format))
    }

    /// Changes target and segment length of a race (a setting for the day).
    /// A draw stays one goal before the target. The log is replayed.
    pub fn set_race(
        &mut self,
        target: u16,
        segment: u16,
        expected_revision: u64,
    ) -> Result<(), CommandError> {
        self.check_revision(expected_revision)?;
        let Format::Race { draw_at, .. } = self.format else {
            return Err(CommandError::NotARace);
        };
        let target = target.max(1);
        self.format = Format::Race {
            target,
            segment,
            draw_at: draw_at.map(|_| target - 1),
        };
        self.revision += 1;
        Ok(())
    }

    /// Changes the format of a single game. The event log is kept and
    /// replayed under the new rules.
    pub fn set_format(
        &mut self,
        format: MatchFormat,
        expected_revision: u64,
    ) -> Result<(), CommandError> {
        self.check_revision(expected_revision)?;
        if !self.competition.is_single_game() {
            return Err(CommandError::FormatFixed);
        }
        self.format = format.format();
        self.revision += 1;
        Ok(())
    }

    /// Replaces the labels and team names given; `None` keeps them.
    pub fn set_setup(
        &mut self,
        labels: Option<Labels>,
        home: Option<String>,
        away: Option<String>,
        expected_revision: u64,
    ) -> Result<(), CommandError> {
        self.check_revision(expected_revision)?;
        if let Some(labels) = labels {
            self.labels = labels;
        }
        if let Some(name) = home {
            self.home.name = name;
        }
        if let Some(name) = away {
            self.away.name = name;
        }
        self.revision += 1;
        Ok(())
    }

    /// The slot a side plays in the current unit.
    pub fn current_slot(&self, side: Side) -> Slot {
        self.units[self.progress().current].slot(side)
    }

    /// Changes with every mutation. Clients send it back with each command.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The event log, undos included.
    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn team(&self, side: Side) -> &Team {
        match side {
            Side::Home => &self.home,
            Side::Away => &self.away,
        }
    }

    fn check_revision(&self, expected: u64) -> Result<(), CommandError> {
        if expected != self.revision {
            return Err(CommandError::Conflict {
                current: self.revision,
                got: expected,
            });
        }
        Ok(())
    }

    /// Validates and appends an event.
    pub fn apply(&mut self, event: Event, expected_revision: u64) -> Result<(), CommandError> {
        self.check_revision(expected_revision)?;
        let progress = self.progress();
        let sets_league = matches!(self.format, Format::Sets { .. });
        match event {
            Event::SetWon { .. } if matches!(self.format, Format::Race { .. }) => {
                return Err(CommandError::SetsNotManual);
            }
            Event::CorrectSets { .. } if self.format != Format::ManualSets => {
                return Err(CommandError::SetsNotManual);
            }
            Event::Goal { .. }
            | Event::Correct { .. }
            | Event::SetWon { .. }
            | Event::Timeout { .. }
            | Event::CorrectTimeouts { .. }
                if sets_league && progress.outcome.is_none() && progress.done[progress.current] =>
            {
                return Err(CommandError::GameOver);
            }
            Event::Goal { .. }
            | Event::Finish
            | Event::Correct { .. }
            | Event::SetWon { .. }
            | Event::CorrectSets { .. }
            | Event::Timeout { .. }
            | Event::CorrectTimeouts { .. }
                if progress.outcome.is_some() =>
            {
                return Err(CommandError::Finished);
            }
            Event::Undo if self.effective_events().is_empty() => {
                return Err(CommandError::NothingToUndo);
            }
            Event::Select { .. } if matches!(self.format, Format::Race { .. }) => {
                return Err(CommandError::SelectInRace);
            }
            Event::Select { .. } if progress.outcome.is_some() => {
                return Err(CommandError::Finished);
            }
            Event::Select { unit } if unit >= self.units.len() => {
                return Err(CommandError::NoSuchUnit(unit));
            }
            Event::Select { unit } if progress.done[unit] => {
                return Err(CommandError::UnitDone(unit));
            }
            _ => {}
        }
        self.events.push(event);
        self.revision += 1;
        Ok(())
    }

    /// Takes back the set finished last, if `side` won it and nothing was
    /// entered since (MTFV set leagues and single games).
    pub fn reopen_set(&mut self, side: Side, expected_revision: u64) -> Result<(), CommandError> {
        self.check_revision(expected_revision)?;
        if self.effective_events().last() != Some(&Event::SetWon { side }) {
            return Err(CommandError::NotLastSet);
        }
        self.events.push(Event::Undo);
        self.revision += 1;
        Ok(())
    }

    /// The first unit of the game after the current one, once the current
    /// game is over (MTFV set leagues).
    pub fn next_game(&self) -> Option<usize> {
        let p = self.progress();
        if p.outcome.is_some() || !p.done[p.current] {
            return None;
        }
        game_groups(&self.units)
            .into_iter()
            .filter(|g| g.start > p.current)
            .map(|g| g.start)
            .find(|&start| !p.done[start])
    }

    /// Sets the players for one side's slot: roster ids or typed names. An
    /// empty list clears it.
    pub fn set_lineup(
        &mut self,
        side: Side,
        slot: Slot,
        players: Vec<String>,
        expected_revision: u64,
    ) -> Result<(), CommandError> {
        self.check_revision(expected_revision)?;
        let player_ids: Vec<String> = players
            .into_iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        self.validate_lineup(side, slot, &player_ids)?;
        let map = self.lineups.side_mut(side);
        if player_ids.is_empty() {
            map.remove(&slot);
        } else {
            map.insert(slot, player_ids);
        }
        self.revision += 1;
        Ok(())
    }

    fn validate_lineup(
        &self,
        side: Side,
        slot: Slot,
        player_ids: &[String],
    ) -> Result<(), CommandError> {
        if !self.units.iter().any(|u| u.slot(side) == slot) {
            return Err(CommandError::NoSuchSlot(slot));
        }
        let max = slot.kind.players();
        if player_ids.len() > max {
            return Err(CommandError::TooManyPlayers { slot, max });
        }
        Ok(())
    }

    /// Fills a lineup from the source without validation against the roster
    /// and without bumping the revision. Used while building a match day.
    pub(crate) fn prefill_lineup(&mut self, side: Side, slot: Slot, player_ids: Vec<String>) {
        if !player_ids.is_empty() {
            self.lineups
                .side_mut(side)
                .entry(slot)
                .or_insert(player_ids);
        }
    }
}
