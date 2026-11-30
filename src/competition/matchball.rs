//! Whether the next goal can win a Kickertool match or a set of it.

/// Goals that win a set.
const SET_GOALS: u16 = 5;
/// The deciding set needs a two-goal lead, but ends at this many goals.
const DECIDER_CAP: u16 = 8;

/// Goals in the current set and sets won, of one side.
#[derive(Debug, Clone, Copy)]
pub struct Standing {
    pub goals: u16,
    pub sets: u16,
}

/// What the next goal can win.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ball {
    /// The match, for at least one side.
    Match,
    /// The current set, but not the match.
    Set,
}

/// What a goal of either side would win; the match outranks the set. `None`
/// as well for a single set, which tournaments sometimes enter for matches
/// that are played differently.
pub fn ball(sets_to_win: u16, a: Standing, b: Standing) -> Option<Ball> {
    if sets_to_win < 2 || a.sets >= sets_to_win || b.sets >= sets_to_win {
        return None;
    }
    let last = sets_to_win - 1;
    let decider = a.sets == last && b.sets == last;
    let wins_set = |own: u16, other: u16| {
        if decider {
            own >= DECIDER_CAP || (own >= SET_GOALS && own >= other.saturating_add(2))
        } else {
            own >= SET_GOALS
        }
    };
    // A set already won waits to be entered.
    if wins_set(a.goals, b.goals) || wins_set(b.goals, a.goals) {
        return None;
    }
    let sides = [(a, b), (b, a)];
    let next_wins_set =
        |(own, other): &(Standing, Standing)| wins_set(own.goals.saturating_add(1), other.goals);
    if sides
        .iter()
        .any(|side| side.0.sets == last && next_wins_set(side))
    {
        Some(Ball::Match)
    } else {
        sides.iter().any(next_wins_set).then_some(Ball::Set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(sets_to_win: u16, sets: (u16, u16), goals: (u16, u16)) -> Option<Ball> {
        let a = Standing {
            goals: goals.0,
            sets: sets.0,
        };
        let b = Standing {
            goals: goals.1,
            sets: sets.1,
        };
        ball(sets_to_win, a, b)
    }

    const MATCH: Option<Ball> = Some(Ball::Match);
    const SET: Option<Ball> = Some(Ball::Set);

    #[test]
    fn best_of_three() {
        for (sets, goals, expected) in [
            ((0, 0), (3, 3), None),
            ((0, 0), (4, 2), SET),
            ((0, 0), (4, 4), SET),
            ((1, 0), (4, 2), MATCH),
            ((1, 0), (2, 4), SET),
            ((0, 1), (2, 4), MATCH),
            ((1, 0), (4, 4), MATCH),
            ((1, 1), (0, 0), None),
            ((1, 1), (4, 2), MATCH),
            ((1, 1), (4, 3), MATCH),
            ((1, 1), (4, 4), None),
            ((1, 1), (5, 4), MATCH),
            ((1, 1), (5, 5), None),
            ((1, 1), (6, 5), MATCH),
            ((1, 1), (6, 6), None),
            ((1, 1), (7, 6), MATCH),
            ((1, 1), (7, 7), MATCH),
        ] {
            assert_eq!(call(2, sets, goals), expected, "{sets:?} {goals:?}");
        }
    }

    #[test]
    fn best_of_five() {
        for (sets, goals, expected) in [
            ((1, 1), (4, 2), SET),
            ((2, 0), (2, 4), SET),
            ((2, 0), (4, 4), MATCH),
            ((2, 1), (4, 3), MATCH),
            ((2, 1), (3, 4), SET),
            ((2, 2), (4, 4), None),
            ((2, 2), (5, 4), MATCH),
            ((2, 2), (7, 7), MATCH),
        ] {
            assert_eq!(call(3, sets, goals), expected, "{sets:?} {goals:?}");
        }
    }

    #[test]
    fn nothing_for_a_single_set() {
        assert_eq!(call(1, (0, 0), (4, 3)), None);
        assert_eq!(call(0, (0, 0), (4, 0)), None);
    }

    #[test]
    fn nothing_once_the_set_or_match_is_won() {
        assert_eq!(call(2, (0, 0), (5, 4)), None, "set not yet entered");
        assert_eq!(call(2, (1, 0), (5, 4)), None);
        assert_eq!(call(2, (1, 1), (6, 4)), None);
        assert_eq!(call(2, (1, 1), (8, 7)), None);
        assert_eq!(call(2, (2, 0), (4, 0)), None, "match won");
    }
}
