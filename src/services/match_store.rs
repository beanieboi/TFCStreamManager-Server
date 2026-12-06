//! The match on the table (ADR 0006, 0007, 0012), the one state: mutations
//! go through here, are persisted, and every change is published (SSE).

use serde::Serialize;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Mutex, watch};

use super::match_log::MatchLog;
use crate::competition::{
    CommandError, Event, Labels, MatchFormat, Scoreboard, Side, Slot, TableMatch,
};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("no match on the table")]
    NoMatch,
    #[error(transparent)]
    Command(#[from] CommandError),
}

tokio::task_local! {
    /// Who a mutation comes from, for the activity log: set per HTTP request
    /// (client address and app) and by the server UI.
    pub static ORIGIN: String;
}

/// How many entries the activity log keeps.
const ACTIVITY_LEN: usize = 300;

/// One mutation of the match on the table, or a refused one, for
/// `/api/debug`. Only kept in memory.
#[derive(Debug, Clone, Serialize)]
pub struct Activity {
    pub time: String,
    pub origin: String,
    /// The events appended, a new match, or another change (lineup, setup).
    pub action: serde_json::Value,
    /// Why it was refused, if it was.
    pub error: Option<String>,
    /// `[goals, sets, timeouts]` per side afterwards.
    pub home: Option<[Option<u16>; 3]>,
    pub away: Option<[Option<u16>; 3]>,
}

fn counters(sb: &Scoreboard) -> ([Option<u16>; 3], [Option<u16>; 3]) {
    let side = |s: &crate::competition::SideView| [Some(s.score), s.game_sets, Some(s.timeouts)];
    (side(&sb.home), side(&sb.away))
}

#[derive(Clone)]
pub struct MatchStore {
    inner: Arc<Inner>,
}

struct Inner {
    table_match: Mutex<Option<TableMatch>>,
    tx: watch::Sender<Option<Scoreboard>>,
    path: Option<PathBuf>,
    log: Option<MatchLog>,
    activity: std::sync::Mutex<VecDeque<Activity>>,
}

impl MatchStore {
    /// Restores the match persisted at `path`, if any. An unreadable file
    /// is moved aside to `<path>.unreadable`, so the next match does not
    /// overwrite it. Matches and score changes go to `log`, if given.
    pub fn open(path: PathBuf, log: Option<MatchLog>) -> Self {
        let table_match = match std::fs::read_to_string(&path) {
            Ok(json) => match serde_json::from_str::<TableMatch>(&json) {
                Ok(table_match) => Some(table_match),
                Err(e) => {
                    let aside = unreadable_path(&path);
                    tracing::warn!(
                        "Unreadable {} ({e}), moved to {}",
                        path.display(),
                        aside.display()
                    );
                    if let Err(e) = std::fs::rename(&path, &aside) {
                        tracing::warn!("Failed to move it: {e}");
                    }
                    None
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                tracing::warn!("Failed to read {}: {}", path.display(), e);
                None
            }
        };
        if let (Some(log), Some(table_match)) = (&log, &table_match) {
            log.restored(table_match, &table_match.scoreboard());
        }
        Self::build(table_match, Some(path), log)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::build(None, None, None)
    }

    fn build(
        table_match: Option<TableMatch>,
        path: Option<PathBuf>,
        log: Option<MatchLog>,
    ) -> Self {
        let tx = watch::Sender::new(table_match.as_ref().map(TableMatch::scoreboard));
        Self {
            inner: Arc::new(Inner {
                table_match: Mutex::new(table_match),
                tx,
                path,
                log,
                activity: Default::default(),
            }),
        }
    }

    /// Yields the current scoreboard first, then every change.
    pub fn subscribe(&self) -> watch::Receiver<Option<Scoreboard>> {
        self.inner.tx.subscribe()
    }

    pub fn scoreboard(&self) -> Option<Scoreboard> {
        self.inner.tx.borrow().clone()
    }

    /// The latest mutations, newest first.
    pub fn activity(&self) -> Vec<Activity> {
        let log = self
            .inner
            .activity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        log.iter().rev().cloned().collect()
    }

    fn record(
        &self,
        action: serde_json::Value,
        error: Option<String>,
        scoreboard: Option<&Scoreboard>,
    ) {
        let origin = ORIGIN
            .try_with(Clone::clone)
            .unwrap_or_else(|_| "app".to_owned());
        let (home, away) = scoreboard.map(counters).unzip();
        let entry = Activity {
            time: chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
            origin,
            action,
            error,
            home,
            away,
        };
        let mut log = self
            .inner
            .activity
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if log.len() == ACTIVITY_LEN {
            log.pop_front();
        }
        log.push_back(entry);
    }

    pub async fn current(&self) -> Option<TableMatch> {
        self.inner.table_match.lock().await.clone()
    }

    /// Replaces the match on the table. The previous event log is
    /// discarded.
    pub async fn replace(&self, table_match: Option<TableMatch>) {
        match &table_match {
            Some(m) => tracing::info!(
                "On the table: {} {} – {} ({})",
                m.competition.kind().key(),
                m.home.name,
                m.away.name,
                m.labels.title()
            ),
            None => tracing::info!("Table cleared"),
        }
        let mut guard = self.inner.table_match.lock().await;
        *guard = table_match;
        let scoreboard = self.commit(&guard);
        if let Some(log) = &self.inner.log {
            match (guard.as_ref(), &scoreboard) {
                (Some(m), Some(sb)) => log.called(m, sb),
                _ => log.cleared(),
            }
        }
        let action = match guard.as_ref() {
            Some(m) => serde_json::json!({
                "new_match": format!("{} – {}", m.home.name, m.away.name)
            }),
            None => serde_json::json!("table cleared"),
        };
        self.record(action, None, scoreboard.as_ref());
    }

    pub async fn apply(
        &self,
        event: Event,
        expected_revision: u64,
    ) -> Result<Scoreboard, StoreError> {
        self.mutate(|m| m.apply(event, expected_revision)).await
    }

    pub async fn set_lineup(
        &self,
        side: Side,
        slot: Slot,
        player_ids: Vec<String>,
        expected_revision: u64,
    ) -> Result<Scoreboard, StoreError> {
        self.mutate(|m| m.set_lineup(side, slot, player_ids, expected_revision))
            .await
    }

    pub async fn set_setup(
        &self,
        labels: Option<Labels>,
        home: Option<String>,
        away: Option<String>,
        expected_revision: u64,
    ) -> Result<Scoreboard, StoreError> {
        self.mutate(|m| m.set_setup(labels, home, away, expected_revision))
            .await
    }

    pub async fn set_format(
        &self,
        format: MatchFormat,
        expected_revision: u64,
    ) -> Result<Scoreboard, StoreError> {
        self.mutate(|m| m.set_format(format, expected_revision))
            .await
    }

    /// Runs a command against the current revision, for inputs that hold no
    /// revision of their own: the `/scores` adapter, the tracker phones and
    /// the server UI.
    pub async fn mutate_current(
        &self,
        f: impl FnOnce(&mut TableMatch, u64) -> Result<(), CommandError>,
    ) -> Result<Scoreboard, StoreError> {
        self.mutate(|m| {
            let revision = m.revision();
            f(m, revision)
        })
        .await
    }

    async fn mutate(
        &self,
        f: impl FnOnce(&mut TableMatch) -> Result<(), CommandError>,
    ) -> Result<Scoreboard, StoreError> {
        let mut guard = self.inner.table_match.lock().await;
        let table_match = guard.as_mut().ok_or(StoreError::NoMatch)?;
        let (logged, revision) = (table_match.events().len(), table_match.revision());
        if let Err(e) = f(table_match) {
            let sb = table_match.scoreboard();
            self.record(serde_json::Value::Null, Some(e.to_string()), Some(&sb));
            return Err(e.into());
        }
        let action = match &table_match.events()[logged.min(table_match.events().len())..] {
            [] if table_match.revision() == revision => None,
            [] => Some(serde_json::json!("lineup, setup or format")),
            events => Some(serde_json::to_value(events).unwrap_or_default()),
        };
        let scoreboard = self.commit(&guard).expect("a match is on the table");
        if let (Some(log), Some(table_match)) = (&self.inner.log, guard.as_ref()) {
            log.changed(table_match, &scoreboard);
        }
        if let Some(action) = action {
            self.record(action, None, Some(&scoreboard));
        }
        Ok(scoreboard)
    }

    /// Persists and publishes; returns the scoreboard published. Called with
    /// the lock held, so writes and notifications happen in mutation order.
    fn commit(&self, table_match: &Option<TableMatch>) -> Option<Scoreboard> {
        if let Some(path) = &self.inner.path
            && let Err(e) = persist(path, table_match)
        {
            tracing::error!(
                "Failed to save the match on the table to {}: {}",
                path.display(),
                e
            );
        }
        let scoreboard = table_match.as_ref().map(TableMatch::scoreboard);
        self.inner.tx.send_replace(scoreboard.clone());
        scoreboard
    }
}

fn persist(path: &PathBuf, table_match: &Option<TableMatch>) -> std::io::Result<()> {
    let Some(table_match) = table_match else {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(table_match)?)?;
    std::fs::rename(tmp, path)
}

/// Where an unreadable match file is kept.
fn unreadable_path(path: &std::path::Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".unreadable");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competition::test_support::sample_match;

    #[tokio::test]
    async fn apply_without_a_match() {
        let store = MatchStore::in_memory();
        assert_eq!(store.apply(Event::Undo, 0).await, Err(StoreError::NoMatch));
    }

    #[tokio::test]
    async fn changes_are_published() {
        let store = MatchStore::in_memory();
        let mut rx = store.subscribe();
        assert!(rx.borrow_and_update().is_none());

        store.replace(Some(sample_match())).await;
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update().as_ref().unwrap().revision, 0);

        let sb = store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();
        assert_eq!(sb.home.score, 1);
        assert_eq!(rx.borrow_and_update().as_ref(), Some(&sb));
    }

    #[tokio::test]
    async fn stale_revision_is_a_conflict_and_not_published() {
        let store = MatchStore::in_memory();
        store.replace(Some(sample_match())).await;
        store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();
        let mut rx = store.subscribe();
        rx.borrow_and_update();

        let err = store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap_err();
        assert_eq!(
            err,
            StoreError::Command(CommandError::Conflict { current: 1, got: 0 })
        );
        assert!(!rx.has_changed().unwrap());
    }

    #[tokio::test]
    async fn persists_and_restores() {
        let dir = crate::test_support::TempDir::new("store");
        let path = dir.join("table_match.json");

        let store = MatchStore::open(path.clone(), None);
        assert!(store.scoreboard().is_none());
        store.replace(Some(sample_match())).await;
        store
            .apply(Event::Goal { side: Side::Away }, 0)
            .await
            .unwrap();

        let restored = MatchStore::open(path.clone(), None);
        let sb = restored.scoreboard().unwrap();
        assert_eq!((sb.revision, sb.away.score), (1, 1));

        restored.replace(None).await;
        assert!(!path.exists());
        assert!(MatchStore::open(path, None).scoreboard().is_none());
    }

    #[tokio::test]
    async fn an_unreadable_match_is_kept_aside() {
        let dir = crate::test_support::TempDir::new("store-unreadable");
        let path = dir.join("table_match.json");
        std::fs::write(&path, "{ torn").unwrap();

        let store = MatchStore::open(path.clone(), None);
        assert!(store.scoreboard().is_none());
        store.replace(Some(sample_match())).await;
        assert_eq!(
            std::fs::read_to_string(unreadable_path(&path)).unwrap(),
            "{ torn",
            "not overwritten by the next match"
        );
    }
}
