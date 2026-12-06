//! A log of the matches on the table, for cutting the stream recording into
//! games afterwards (`streamcutter plan`). One JSON object per line, appended
//! to `matches-YYYY-MM-DD.jsonl` (local date). Every line is complete on its
//! own: it carries the whole state of the match after the event, so a reader
//! never has to look back.
//!
//! - `called`: a new match is on the table.
//! - `restored`: the match on the table after a restart of the server; the
//!   same match as before if its `match` key is the same.
//! - `score`: goals or sets changed.
//! - `finished`: the match has an outcome.
//! - `setup`: anything else changed: teams, players, labels, the game.
//! - `cleared`: the table was cleared; the state is that of the match that
//!   was on it.
//!
//! Every line has `time` (RFC 3339, local offset, milliseconds), `event`,
//! `match` (the key, see [`match_key`]), the labels (`tournament`, `round`,
//! `group`, `discipline`, `table`), `home` and `away` with their `players`,
//! `goals` and `sets` (current set and game; in a race the totals), `points`
//! (sets or games won over the match; in a race the totals), `game` (the
//! current game, 1-based, and how many) and `finished`. Writing is best
//! effort: a failure is logged and the match goes on.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Local, SecondsFormat};
use serde_json::{Map, Value, json};

use crate::competition::{Competition, Scoreboard, SideView, TableMatch};

/// The state of the match as a line shows it, without `time` and `event`.
#[derive(Debug, Clone, PartialEq)]
struct State {
    goals: (u16, u16),
    sets: (u16, u16),
    finished: bool,
    fields: Map<String, Value>,
}

impl State {
    fn of(table_match: &TableMatch, sb: &Scoreboard) -> Self {
        let sets = |s: &SideView| s.game_sets.unwrap_or(s.match_points);
        let players = |s: &SideView| {
            s.players
                .iter()
                .map(|p| p.display_name())
                .collect::<Vec<_>>()
        };
        let goals = (sb.home.score, sb.away.score);
        let sets = (sets(&sb.home), sets(&sb.away));
        let finished = sb.outcome.is_some();
        let l = &sb.labels;
        let Value::Object(fields) = json!({
            "match": match_key(&table_match.competition),
            "tournament": l.tournament,
            "round": l.round,
            "group": l.group,
            "discipline": l.discipline,
            "table": l.table,
            "home": sb.home.team,
            "away": sb.away.team,
            "players": [players(&sb.home), players(&sb.away)],
            "goals": [goals.0, goals.1],
            "sets": [sets.0, sets.1],
            "points": [sb.home.match_points, sb.away.match_points],
            "game": [sb.unit.game, sb.unit.games],
            "finished": finished,
        }) else {
            unreachable!("an object")
        };
        Self {
            goals,
            sets,
            finished,
            fields,
        }
    }
}

pub struct MatchLog {
    dir: PathBuf,
    /// The state last logged, to log only changes.
    last: Mutex<Option<State>>,
    #[cfg(test)]
    now: Mutex<Option<DateTime<Local>>>,
}

impl MatchLog {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            last: Mutex::new(None),
            #[cfg(test)]
            now: Mutex::new(None),
        }
    }

    /// `sb` is the scoreboard of `table_match`, which the caller has at hand.
    pub fn called(&self, table_match: &TableMatch, sb: &Scoreboard) {
        self.start("called", State::of(table_match, sb));
    }

    pub fn restored(&self, table_match: &TableMatch, sb: &Scoreboard) {
        self.start("restored", State::of(table_match, sb));
    }

    pub fn cleared(&self) {
        let last = self.lock().take();
        let fields = last.map(|s| s.fields).unwrap_or_default();
        self.write("cleared", &fields);
    }

    /// Logs a change of the score, the outcome or anything else shown, if
    /// there is one.
    pub fn changed(&self, table_match: &TableMatch, sb: &Scoreboard) {
        let now = State::of(table_match, sb);
        let Some(before) = self.lock().replace(now.clone()) else {
            return;
        };
        let score = (now.goals, now.sets) != (before.goals, before.sets);
        let finished = now.finished && !before.finished;
        if score {
            self.write("score", &now.fields);
        }
        if finished {
            self.write("finished", &now.fields);
        }
        if !score && !finished && now.fields != before.fields {
            self.write("setup", &now.fields);
        }
    }

    fn start(&self, event: &str, state: State) {
        self.write(event, &state.fields);
        *self.lock() = Some(state);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<State>> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn time(&self) -> DateTime<Local> {
        #[cfg(test)]
        if let Some(t) = *self.now.lock().unwrap() {
            return t;
        }
        Local::now()
    }

    fn write(&self, event: &str, fields: &Map<String, Value>) {
        let time = self.time();
        let mut line = Map::new();
        line.insert(
            "time".into(),
            time.to_rfc3339_opts(SecondsFormat::Millis, false).into(),
        );
        line.insert("event".into(), event.into());
        line.extend(fields.clone());
        let line = Value::Object(line);
        let path = self.path(&time);
        if let Err(e) = append(&path, &line) {
            tracing::warn!("Failed to write the match log {}: {}", path.display(), e);
        }
    }

    fn path(&self, time: &DateTime<Local>) -> PathBuf {
        self.dir
            .join(format!("matches-{}.jsonl", time.format("%Y-%m-%d")))
    }
}

fn append(path: &Path, line: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut buf = serde_json::to_vec(line)?;
    buf.push(b'\n');
    // One write per line, so a crash leaves at most a torn last line.
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(&buf)
}

/// Identifies the match across restarts. Frei matches have no id.
fn match_key(c: &Competition) -> String {
    match c {
        Competition::Manual => "manual".to_owned(),
        Competition::Kickertool {
            tournament_id,
            match_id,
            ..
        } => format!("kickertool:{tournament_id}:{match_id}"),
        Competition::Mtfv {
            veranstaltung_id,
            begegnung_id,
            ..
        } => format!("mtfv:{veranstaltung_id}:{begegnung_id}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competition::test_support::sample_match;
    use crate::competition::{Event, Side};
    use crate::test_support::TempDir;
    use chrono::TimeZone;

    fn lines(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn noon() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, 6, 12, 0, 0).unwrap()
    }

    fn at_noon(log: &MatchLog) {
        *log.now.lock().unwrap() = Some(noon());
    }

    /// A log at a fixed time in a new folder, and the file it writes to.
    fn log_at_noon(name: &str) -> (TempDir, MatchLog, PathBuf) {
        let tmp = TempDir::new(name);
        let dir = tmp.join("log");
        let log = MatchLog::new(dir.clone());
        at_noon(&log);
        (tmp, log, dir.join("matches-2026-12-06.jsonl"))
    }

    #[test]
    fn logs_calls_and_changes_only() {
        let (_tmp, log, file) = log_at_noon("match-log-changes");

        let mut table_match = sample_match();
        log.called(&table_match, &table_match.scoreboard());
        log.changed(&table_match, &table_match.scoreboard()); // nothing changed
        table_match
            .apply(Event::Goal { side: Side::Away }, 0)
            .unwrap();
        log.changed(&table_match, &table_match.scoreboard());
        log.cleared();

        let got = lines(&file);
        let events: Vec<_> = got.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["called", "score", "cleared"]);
        assert_eq!(
            got[0]["time"],
            noon().to_rfc3339_opts(SecondsFormat::Millis, false)
        );
        assert_eq!(got[1]["goals"], json!([0, 1]));
        assert_eq!(got[2]["goals"], json!([0, 1]), "cleared: the last state");
    }

    #[test]
    fn every_line_is_complete() {
        let (_tmp, log, file) = log_at_noon("match-log-complete");

        let mut table_match = sample_match();
        log.called(&table_match, &table_match.scoreboard());
        table_match
            .apply(Event::Goal { side: Side::Home }, 0)
            .unwrap();
        log.changed(&table_match, &table_match.scoreboard());

        let got = lines(&file);
        let keys = |l: &Value| {
            let mut k: Vec<_> = l.as_object().unwrap().keys().cloned().collect();
            k.sort();
            k
        };
        assert_eq!(keys(&got[0]), keys(&got[1]));
        assert_eq!(got[1]["match"], "manual");
        assert_eq!(got[1]["home"], table_match.home.name);
        assert_eq!(got[1]["tournament"], "Test");
        assert_eq!(got[1]["game"], json!([1, 2]));
    }

    #[test]
    fn names_entered_later_are_logged_as_setup() {
        let (_tmp, log, file) = log_at_noon("match-log-setup");

        let mut table_match = sample_match();
        log.called(&table_match, &table_match.scoreboard());
        table_match
            .set_setup(None, Some("Blau".into()), None, 0)
            .unwrap();
        log.changed(&table_match, &table_match.scoreboard());

        let got = lines(&file);
        let events: Vec<_> = got.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["called", "setup"]);
        assert_eq!(got[1]["home"], "Blau");
    }

    #[test]
    fn a_set_is_a_score_and_the_end_is_logged_once() {
        use crate::competition::MatchFormat;
        use crate::competition::test_support::{apply, frei, won};
        let (_tmp, log, file) = log_at_noon("match-log-finished");
        let mut m = frei(MatchFormat::Sets {}, false);
        log.called(&m, &m.scoreboard());
        won(&mut m, Side::Away);
        log.changed(&m, &m.scoreboard());
        apply(&mut m, Event::Finish).unwrap();
        log.changed(&m, &m.scoreboard());
        log.changed(&m, &m.scoreboard());

        let got = lines(&file);
        let events: Vec<_> = got.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["called", "score", "finished"]);
        assert_eq!(got[1]["sets"], json!([0, 1]), "the goals did not change");
        assert_eq!(got[2]["finished"], true);
    }

    #[test]
    fn changes_before_a_call_are_not_logged() {
        let tmp = TempDir::new("match-log-uncalled");
        let dir = tmp.join("log");
        let log = MatchLog::new(dir.clone());
        let table_match = sample_match();
        log.changed(&table_match, &table_match.scoreboard());
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn the_store_logs_calls_goals_and_restarts() {
        use crate::services::MatchStore;
        let tmp = TempDir::new("match-log-store");
        let dir = tmp.join("log");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("table_match.json");
        let log_dir = dir.join("log");
        // A fixed time, so both runs write the same file even across
        // midnight.
        let open = || {
            let log = MatchLog::new(log_dir.clone());
            at_noon(&log);
            MatchStore::open(state.clone(), Some(log))
        };

        let store = open();
        store.replace(Some(sample_match())).await;
        store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();
        drop(store);
        let store = open();
        store
            .apply(Event::Goal { side: Side::Home }, 1)
            .await
            .unwrap();

        let got = lines(&log_dir.join("matches-2026-12-06.jsonl"));
        let events: Vec<_> = got.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["called", "score", "restored", "score"]);
        assert_eq!(got[2]["goals"], json!([1, 0]));
        assert_eq!(got[3]["goals"], json!([2, 0]));
    }

    /// streamcutter groups the lines of one match by this key.
    #[test]
    fn match_keys_name_the_match_not_the_table() {
        use crate::competition::test_support::kickertool;
        assert_eq!(match_key(&kickertool()), "kickertool:t:m");
        assert_eq!(match_key(&Competition::Manual), "manual");
        let mtfv = Competition::Mtfv {
            veranstaltung_id: 7,
            begegnung_id: 42,
            teamspiel_ids: vec![1, 2],
        };
        assert_eq!(match_key(&mtfv), "mtfv:7:42");
    }
}
