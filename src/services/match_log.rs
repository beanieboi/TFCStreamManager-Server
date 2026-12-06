//! A log of the matches on the table, for cutting the stream recording into
//! games afterwards (`streamcutter plan`). One JSON object per line, appended
//! to `matches-YYYY-MM-DD.jsonl` (local date):
//!
//! - `called`: a new match is on the table, with its labels and teams.
//! - `restored`: the match on the table after a restart of the server; the
//!   same match as before if its `match` key is the same.
//! - `score`: goals and sets after every change of either.
//! - `finished`: the match has an outcome.
//! - `cleared`: the table was cleared.
//!
//! Every line has `time` (RFC 3339, local offset, milliseconds) and `event`.
//! Writing is best effort: a failure is logged and the match goes on.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Local, SecondsFormat};
use serde_json::{Value, json};

use crate::competition::{Competition, Scoreboard, TableMatch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counters {
    goals: (u16, u16),
    sets: (u16, u16),
    finished: bool,
}

impl Counters {
    fn of(sb: &Scoreboard) -> Self {
        let sets = |s: &crate::competition::SideView| s.game_sets.unwrap_or(s.match_points);
        Self {
            goals: (sb.home.score, sb.away.score),
            sets: (sets(&sb.home), sets(&sb.away)),
            finished: sb.outcome.is_some(),
        }
    }
}

pub struct MatchLog {
    dir: PathBuf,
    /// The counters last logged, to log only changes.
    last: Mutex<Option<Counters>>,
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
        self.start("called", table_match, sb);
    }

    pub fn restored(&self, table_match: &TableMatch, sb: &Scoreboard) {
        self.start("restored", table_match, sb);
    }

    pub fn cleared(&self) {
        *self.lock() = None;
        self.write(json!({ "event": "cleared" }));
    }

    /// Logs the score and the outcome, if either changed.
    pub fn changed(&self, sb: &Scoreboard) {
        let now = Counters::of(sb);
        let before = self.lock().replace(now);
        let Some(before) = before else {
            return;
        };
        if (now.goals, now.sets) != (before.goals, before.sets) {
            self.write(json!({
                "event": "score",
                "goals": [now.goals.0, now.goals.1],
                "sets": [now.sets.0, now.sets.1],
            }));
        }
        if now.finished && !before.finished {
            self.write(json!({ "event": "finished" }));
        }
    }

    fn start(&self, event: &str, table_match: &TableMatch, sb: &Scoreboard) {
        let counters = Counters::of(sb);
        *self.lock() = Some(counters);
        let l = &table_match.labels;
        self.write(json!({
            "event": event,
            "match": match_key(&table_match.competition),
            "tournament": l.tournament,
            "round": l.round,
            "group": l.group,
            "discipline": l.discipline,
            "table": l.table,
            "home": table_match.home.name,
            "away": table_match.away.name,
            "goals": [counters.goals.0, counters.goals.1],
            "sets": [counters.sets.0, counters.sets.1],
        }));
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Counters>> {
        self.last.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn time(&self) -> DateTime<Local> {
        #[cfg(test)]
        if let Some(t) = *self.now.lock().unwrap() {
            return t;
        }
        Local::now()
    }

    fn write(&self, mut entry: Value) {
        let time = self.time();
        let mut line = json!({ "time": time.to_rfc3339_opts(SecondsFormat::Millis, false) });
        line.as_object_mut()
            .unwrap()
            .append(entry.as_object_mut().unwrap());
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
    use crate::competition::{Event, Side};
    use crate::services::match_store::tests::sample_match;
    use chrono::TimeZone;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tfc-match-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn lines(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn logs_calls_and_changes_only() {
        let dir = temp_dir("changes");
        let log = MatchLog::new(dir.clone());
        let t = Local.with_ymd_and_hms(2026, 12, 6, 14, 3, 12).unwrap();
        *log.now.lock().unwrap() = Some(t);

        let mut table_match = sample_match();
        log.called(&table_match, &table_match.scoreboard());
        log.changed(&table_match.scoreboard()); // nothing changed
        table_match
            .apply(Event::Goal { side: Side::Away }, 0)
            .unwrap();
        log.changed(&table_match.scoreboard());
        log.cleared();

        let got = lines(&dir.join("matches-2026-12-06.jsonl"));
        let events: Vec<_> = got.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["called", "score", "cleared"]);
        assert_eq!(got[0]["match"], "manual");
        assert_eq!(got[0]["home"], table_match.home.name);
        assert_eq!(
            got[0]["time"],
            t.to_rfc3339_opts(SecondsFormat::Millis, false)
        );
        assert_eq!(got[1]["goals"], json!([0, 1]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn changes_before_a_call_are_not_logged() {
        let dir = temp_dir("uncalled");
        let log = MatchLog::new(dir.clone());
        log.changed(&sample_match().scoreboard());
        assert!(!dir.exists());
    }

    #[tokio::test]
    async fn the_store_logs_calls_goals_and_restarts() {
        use crate::services::MatchStore;
        let dir = temp_dir("store");
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("table_match.json");
        let log_dir = dir.join("log");

        let store = MatchStore::open(state.clone(), Some(MatchLog::new(log_dir.clone())));
        store.replace(Some(sample_match())).await;
        store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();
        drop(store);
        let store = MatchStore::open(state, Some(MatchLog::new(log_dir.clone())));
        store
            .apply(Event::Goal { side: Side::Home }, 1)
            .await
            .unwrap();

        let file = std::fs::read_dir(&log_dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let got = lines(&file);
        let events: Vec<_> = got.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["called", "score", "restored", "score"]);
        assert_eq!(got[2]["goals"], json!([1, 0]));
        assert_eq!(got[3]["goals"], json!([2, 0]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn match_keys() {
        let k = Competition::Kickertool {
            tournament_id: "t".into(),
            table_id: "x".into(),
            match_id: "m".into(),
        };
        assert_eq!(match_key(&k), "kickertool:t:m");
    }
}
