//! Replaying the event log through the format rules.

use super::{Event, TableMatch};
use crate::competition::{Format, Outcome, Side};

/// Derived state after replaying the event log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    /// Goals per unit, home and away.
    pub scores: Vec<(u16, u16)>,
    /// Whether each unit is over (played, or skipped in a decided best-of game).
    pub done: Vec<bool>,
    /// The unit goals go to. After the match, the last unit played.
    pub current: usize,
    pub outcome: Option<Outcome>,
    /// Sets won, entered by hand (single games in sets).
    pub sets: (u16, u16),
    /// Who won each unit (set), entered by hand (MTFV set leagues).
    pub winners: Vec<Option<Side>>,
    /// Timeouts taken in the current set (segment in a race). They start
    /// at 0:0 whenever another set begins.
    pub timeouts: (u16, u16),
}

impl Progress {
    pub fn totals(&self) -> (u16, u16) {
        totals(&self.scores)
    }
}

fn totals(scores: &[(u16, u16)]) -> (u16, u16) {
    scores
        .iter()
        .fold((0, 0), |(h, a), (uh, ua)| (h + uh, a + ua))
}

fn add_goal(score: &mut (u16, u16), side: Side) {
    match side {
        Side::Home => score.0 += 1,
        Side::Away => score.1 += 1,
    }
}

impl TableMatch {
    pub(super) fn effective_events(&self) -> Vec<Event> {
        let mut stack = Vec::with_capacity(self.events.len());
        for event in &self.events {
            match event {
                Event::Undo => {
                    stack.pop();
                }
                other => stack.push(*other),
            }
        }
        stack
    }

    pub fn progress(&self) -> Progress {
        let n = self.units.len();
        let mut p = Progress {
            scores: vec![(0, 0); n],
            done: vec![false; n],
            current: 0,
            outcome: None,
            sets: (0, 0),
            winners: vec![None; n],
            timeouts: (0, 0),
        };
        // The set being played: the unit, and in a single game in sets the
        // sets entered so far. Timeouts count until it changes.
        let mut sets_entered = 0usize;
        let mut current_set = (p.current, sets_entered);
        for event in self.effective_events() {
            if p.outcome.is_some() {
                break;
            }
            match event {
                Event::Goal { side } => match self.format {
                    Format::Race { .. } => self.race_goal(&mut p, side),
                    Format::Sets { .. } | Format::ManualSets => {
                        add_goal(&mut p.scores[p.current], side)
                    }
                },
                Event::Select { unit } if unit < n => p.current = unit,
                Event::Select { .. } | Event::Undo => {}
                Event::Finish => p.outcome = Some(self.points_outcome(&p)),
                Event::Correct { home, away } => match self.format {
                    Format::Race { .. } => self.race_correct(&mut p, home, away),
                    Format::Sets { .. } | Format::ManualSets => p.scores[p.current] = (home, away),
                },
                Event::SetWon { side } => match self.format {
                    Format::Sets { .. } => self.set_won(&mut p, side),
                    _ => {
                        add_goal(&mut p.sets, side);
                        p.scores[p.current] = (0, 0);
                    }
                },
                Event::CorrectSets { home, away } => p.sets = (home, away),
                Event::Timeout { side } => add_goal(&mut p.timeouts, side),
                Event::CorrectTimeouts { home, away } => p.timeouts = (home, away),
            }
            if let Event::SetWon { .. } = event {
                sets_entered += 1;
            }
            let set = (p.current, sets_entered);
            if set != current_set {
                current_set = set;
                p.timeouts = (0, 0);
            }
        }
        if let Format::Race { .. } = self.format {
            let current = p.current;
            let over = p.outcome.is_some();
            for (i, done) in p.done.iter_mut().enumerate() {
                *done = i < current || (over && i == current);
            }
        }
        p
    }

    fn race_goal(&self, p: &mut Progress, side: Side) {
        let n = self.units.len();
        let (h, a) = p.totals();
        let cur = self.format.race_segment(h, a, n);
        add_goal(&mut p.scores[cur], side);
        let (h, a) = p.totals();
        match self.format.race_outcome(h, a) {
            Some(outcome) => {
                p.current = cur;
                p.outcome = Some(outcome);
            }
            None => p.current = self.format.race_segment(h, a, n),
        }
    }

    /// Replays the corrected totals as alternating goals, so segments and
    /// the outcome follow the same rules as counted goals.
    fn race_correct(&self, p: &mut Progress, home: u16, away: u16) {
        p.scores.iter_mut().for_each(|s| *s = (0, 0));
        p.current = 0;
        let (mut h, mut a) = (0, 0);
        while (h < home || a < away) && p.outcome.is_none() {
            if h < home && (h <= a || a >= away) {
                self.race_goal(p, Side::Home);
                h += 1;
            } else {
                self.race_goal(p, Side::Away);
                a += 1;
            }
        }
    }

    /// A set of an MTFV game ends by hand; its goals stay. The next set of
    /// the same game follows; the next game only by the operator (`select`).
    /// After the last set the match is over.
    fn set_won(&self, p: &mut Progress, side: Side) {
        let cur = p.current;
        p.winners[cur] = Some(side);
        p.done[cur] = true;
        if p.done.iter().all(|&d| d) {
            p.outcome = Some(self.points_outcome(p));
            return;
        }
        let same_game = (cur + 1 < self.units.len())
            && (self.units[cur + 1].home, self.units[cur + 1].away)
                == (self.units[cur].home, self.units[cur].away);
        if same_game && !p.done[cur + 1] {
            p.current = cur + 1;
        }
    }

    pub(super) fn sets_won(winners: &[Option<Side>]) -> (u16, u16) {
        winners.iter().fold((0, 0), |(h, a), w| match w {
            Some(Side::Home) => (h + 1, a),
            Some(Side::Away) => (h, a + 1),
            None => (h, a),
        })
    }

    /// Points that decide the match: goals in a race, sets won otherwise.
    pub fn match_points(&self, p: &Progress) -> (u16, u16) {
        match self.format {
            Format::Race { .. } => p.totals(),
            Format::Sets { .. } => Self::sets_won(&p.winners),
            Format::ManualSets => p.sets,
        }
    }

    fn points_outcome(&self, p: &Progress) -> Outcome {
        let (h, a) = self.match_points(p);
        Outcome::from_points(h, a)
    }
}
