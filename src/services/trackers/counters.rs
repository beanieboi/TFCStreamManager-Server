//! The phones' counters into the match on the table.

use super::{Reading, Steady, TrackerStatus, Trackers};
use crate::competition::{Event, Scoreboard, Side, TableMatch};
use crate::services::MatchStore;

/// Counters to put into the match, home and away; `None` leaves one as it
/// is.
#[derive(Debug, Default)]
struct Wanted {
    goals: (Option<u16>, Option<u16>),
    sets: (Option<u16>, Option<u16>),
    timeouts: (Option<u16>, Option<u16>),
}

impl Wanted {
    /// The wanted values, the shown ones where none is wanted.
    fn fill(want: (Option<u16>, Option<u16>), shown: (u16, u16)) -> (u16, u16) {
        (want.0.unwrap_or(shown.0), want.1.unwrap_or(shown.1))
    }

    /// Whether the scoreboard shows other counters than wanted.
    fn differs(&self, sb: &Scoreboard) -> bool {
        let goals = (sb.home.score, sb.away.score);
        let timeouts = (sb.home.timeouts, sb.away.timeouts);
        Self::fill(self.goals, goals) != goals
            || sets_of(sb).is_some_and(|sets| Self::fill(self.sets, sets) != sets)
            || Self::fill(self.timeouts, timeouts) != timeouts
    }

    /// Corrects goals, sets and timeouts where they differ, each on its own:
    /// sets refused (e.g. an MTFV set league) still let the timeouts
    /// through. Refusals are only logged.
    fn correct(&self, m: &mut TableMatch) {
        let apply = |m: &mut TableMatch, what: &str, event: Event| {
            if let Err(e) = m.apply(event, m.revision()) {
                tracing::debug!("Tracker {what} {event:?} not taken: {e}");
            }
        };
        let sb = m.scoreboard();
        let shown = (sb.home.score, sb.away.score);
        let (home, away) = Self::fill(self.goals, shown);
        if (home, away) != shown {
            apply(m, "goals", Event::Correct { home, away });
        }
        let sb = m.scoreboard();
        if let Some(shown) = sets_of(&sb) {
            let (home, away) = Self::fill(self.sets, shown);
            if (home, away) != shown {
                apply(m, "sets", Event::CorrectSets { home, away });
            }
        }
        let sb = m.scoreboard();
        let shown = (sb.home.timeouts, sb.away.timeouts);
        let (home, away) = Self::fill(self.timeouts, shown);
        if (home, away) != shown {
            apply(m, "timeouts", Event::CorrectTimeouts { home, away });
        }
    }
}

fn sets_of(sb: &Scoreboard) -> Option<(u16, u16)> {
    sb.home.game_sets.zip(sb.away.game_sets)
}

/// Puts a tracker's steady goals, sets and timeouts into the match on the
/// table, where they differ. Refusals (no match, match over, sets not
/// entered by hand) are only logged.
pub(super) async fn apply_counters(store: &MatchStore, steady: Steady) {
    let side = steady.side;
    let for_side = |value: Option<u16>| match side {
        Side::Home => (value, None),
        Side::Away => (None, value),
    };
    let wanted = Wanted {
        goals: for_side(steady.goals),
        sets: for_side(steady.sets),
        timeouts: for_side(steady.timeouts),
    };
    // Reports come every few seconds; most change nothing.
    if store.scoreboard().is_none_or(|sb| !wanted.differs(&sb)) {
        return;
    }
    match store
        .mutate_current(|m, _| {
            wanted.correct(m);
            Ok(())
        })
        .await
    {
        Ok(_) => tracing::info!(
            "Tracker {side:?}: goals {:?}, sets {:?}, timeouts {:?}",
            steady.goals,
            steady.sets,
            steady.timeouts
        ),
        Err(e) => tracing::debug!("Tracker counters {steady:?} not taken: {e}"),
    }
}

/// After the home end changed: every online phone's latest reading (goals,
/// sets, timeouts) goes to the team it counts for now, at once, instead of
/// waiting for the counters to change. A team counted by two phones takes
/// neither. Refusals are only logged.
pub async fn take_readings(trackers: &Trackers, store: &MatchStore) {
    let readings: Vec<(Side, Reading)> = trackers
        .snapshot()
        .into_iter()
        .filter(TrackerStatus::online)
        .filter_map(|p| Some((p.counts_for?, p.report.reading?)))
        .collect();
    if readings.is_empty() {
        return;
    }
    let value = |side: Side, get: fn(&Reading) -> Option<u32>| {
        let mut counting = readings.iter().filter(|(s, _)| *s == side);
        match (counting.next(), counting.next()) {
            (Some((_, r)), None) => get(r).and_then(|v| u16::try_from(v).ok()),
            _ => None,
        }
    };
    let pair = |get: fn(&Reading) -> Option<u32>| (value(Side::Home, get), value(Side::Away, get));
    let wanted = Wanted {
        goals: pair(|r| r.goals),
        sets: pair(|r| r.sets),
        timeouts: pair(|r| r.timeouts),
    };
    match store
        .mutate_current(|m, _| {
            wanted.correct(m);
            Ok(())
        })
        .await
    {
        Ok(_) => tracing::info!(
            "Tracker readings taken for home at end {}",
            trackers.home_end()
        ),
        Err(e) => tracing::debug!("Tracker readings not taken: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competition::test_support::{apply, frei, with_modus};
    use crate::competition::{Format, MatchFormat};

    fn counters(m: &TableMatch) -> [(u16, u16); 3] {
        let sb = m.scoreboard();
        [
            (sb.home.score, sb.away.score),
            sets_of(&sb).unwrap_or_default(),
            (sb.home.timeouts, sb.away.timeouts),
        ]
    }

    #[test]
    fn only_the_wanted_counters_change() {
        let mut m = frei(MatchFormat::Sets {}, false);
        apply(&mut m, Event::Correct { home: 3, away: 2 }).unwrap();
        let wanted = Wanted {
            goals: (None, Some(5)),
            timeouts: (Some(1), None),
            ..Default::default()
        };
        assert!(wanted.differs(&m.scoreboard()));
        wanted.correct(&mut m);
        assert_eq!(counters(&m), [(3, 5), (0, 0), (1, 0)]);
        assert!(!wanted.differs(&m.scoreboard()));
        let revision = m.revision();
        wanted.correct(&mut m);
        assert_eq!(m.revision(), revision, "nothing to correct, no event");
    }

    /// An MTFV set league derives its sets; the phone's timeouts count all
    /// the same.
    #[test]
    fn refused_sets_still_let_the_timeouts_through() {
        let mut m = with_modus(Format::mtfv_sets(), "D1D1,D1D1");
        let wanted = Wanted {
            sets: (Some(1), None),
            timeouts: (Some(2), None),
            ..Default::default()
        };
        wanted.correct(&mut m);
        assert_eq!(counters(&m), [(0, 0), (0, 0), (2, 0)]);
    }

    #[test]
    fn a_race_has_no_sets_to_compare() {
        let m = with_modus(
            Format::mtfv_race(),
            crate::competition::test_support::LANDESLIGA,
        );
        let wanted = Wanted {
            sets: (Some(1), Some(1)),
            ..Default::default()
        };
        assert!(!wanted.differs(&m.scoreboard()));
    }
}
