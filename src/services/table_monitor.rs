//! The Kickertool source (ADR 0012): polls the selected table and puts its
//! current match on the table. Scores are entered, not polled; tournament.io
//! has none.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::{RwLock, watch};
use tokio::task::JoinHandle;
use tokio::time::{Duration, interval};

use super::{MatchStore, Settings};
use crate::competition::{Competition, MatchFormat};
use crate::models::{CHECK_IN, Match, Table, Tournament, TournamentDetails, Translations, Waiting};

/// What the poll reads from Kickertool. [`super::KickertoolApiService`] in
/// the app, a fake in the tests.
pub trait KickertoolSource: Send + Sync + 'static {
    /// A table (court) with the id of its current match.
    fn table(
        &self,
        tournament: &str,
        table: &str,
    ) -> impl Future<Output = anyhow::Result<Table>> + Send;

    fn match_data(
        &self,
        tournament: &str,
        id: &str,
    ) -> impl Future<Output = anyhow::Result<Match>> + Send;

    /// The tournament with its match configurations.
    fn details(
        &self,
        tournament: &str,
    ) -> impl Future<Output = anyhow::Result<TournamentDetails>> + Send;
}

pub struct TableMonitor<A = super::KickertoolApiService> {
    api_service: Arc<A>,
    store: MatchStore,
    settings: Arc<RwLock<Settings>>,
    translations_path: PathBuf,
    /// Tournament and table while no match is called to the table.
    waiting: watch::Sender<Option<Waiting>>,
    task_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl<A> Clone for TableMonitor<A> {
    fn clone(&self) -> Self {
        Self {
            api_service: Arc::clone(&self.api_service),
            store: self.store.clone(),
            settings: Arc::clone(&self.settings),
            translations_path: self.translations_path.clone(),
            waiting: self.waiting.clone(),
            task_handle: Arc::clone(&self.task_handle),
        }
    }
}

impl<A: KickertoolSource> TableMonitor<A> {
    pub fn new(
        api_service: Arc<A>,
        store: MatchStore,
        settings: Arc<RwLock<Settings>>,
        translations_path: PathBuf,
        waiting: watch::Sender<Option<Waiting>>,
    ) -> Self {
        Self {
            api_service,
            store,
            settings,
            translations_path,
            waiting,
            task_handle: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn start_monitoring(&self, tournament: Tournament, table_id: String) {
        self.stop_monitoring().await;

        let refresh_interval = self.settings.read().await.refresh_interval;
        tracing::info!(
            "Started monitoring table {} in tournament {} (refresh: {}s)",
            table_id,
            tournament.name,
            refresh_interval
        );

        // Read on every start, so edits apply when the table is reselected.
        let translations = Translations::load_or_bundled(&self.translations_path);

        let poll = Poll {
            api: Arc::clone(&self.api_service),
            store: self.store.clone(),
            tournament,
            table_id,
            translations,
            waiting: self.waiting.clone(),
        };
        let task = tokio::spawn(async move {
            let mut ticker = interval(Duration::from_secs(u64::from(refresh_interval)));
            // The match last put on the table. Only a new one replaces the
            // match, so entered scores survive polls and a match loaded
            // elsewhere (e.g. by the tablet) is not overwritten.
            let mut last_match: Option<String> = None;
            loop {
                ticker.tick().await;
                if let Err(e) = poll.run(&mut last_match).await {
                    tracing::warn!("Kickertool poll failed: {e:#}");
                }
            }
        });

        *self
            .task_handle
            .lock()
            .expect("table monitor lock poisoned") = Some(task);
    }

    pub async fn stop_monitoring(&self) {
        let handle = self
            .task_handle
            .lock()
            .expect("table monitor lock poisoned")
            .take();
        if let Some(handle) = handle {
            handle.abort();
            // A poll still running must not report "waiting" afterwards.
            let _ = handle.await;
            self.waiting.send_replace(None);
            tracing::info!("Stopped monitoring");
        }
    }
}

/// One table of one tournament, polled.
struct Poll<A> {
    api: Arc<A>,
    store: MatchStore,
    tournament: Tournament,
    table_id: String,
    translations: Translations,
    waiting: watch::Sender<Option<Waiting>>,
}

impl<A: KickertoolSource> Poll<A> {
    async fn run(&self, last_match: &mut Option<String>) -> anyhow::Result<()> {
        let tournament = &self.tournament;
        let table = self.api.table(&tournament.id, &self.table_id).await?;

        // A free table keeps its own last match on air, with its final score.
        // A match from another table or tournament goes.
        let Some(match_id) = table.current_match_id.clone() else {
            tracing::debug!("No active match");
            let own = self.store.current().await.is_some_and(|m| {
                is_kickertool_table(&m.competition, &tournament.id, &self.table_id)
            });
            if !own && self.store.scoreboard().is_some() {
                self.store.replace(None).await;
            }
            let check_in = self.in_check_in().await;
            self.waiting.send_replace(Some(Waiting {
                tournament: tournament.name.clone(),
                table: table.to_string(),
                check_in,
            }));
            return Ok(());
        };
        if last_match.as_deref() == Some(match_id.as_str()) {
            return Ok(());
        }
        // Already on the table: after a restart of the app, or when the
        // table is selected again. Replacing it would reset its score.
        if self
            .store
            .current()
            .await
            .is_some_and(|m| is_kickertool_match(&m.competition, &tournament.id, &match_id))
        {
            tracing::info!("Match {match_id} is already on the table, keeping its score");
            self.waiting.send_replace(None);
            *last_match = Some(match_id);
            return Ok(());
        }

        let match_data = self.api.match_data(&tournament.id, &match_id).await?;
        tracing::info!(
            "New match on the table: {} vs {}",
            match_data.team_a(),
            match_data.team_b()
        );

        // Sets are entered by hand (ADR 0012).
        let mut table_match =
            match_data.to_table_match(&table, tournament, &self.translations, MatchFormat::Sets {});
        table_match.sets_to_win = self.sets_to_win(&match_data.group_id).await;
        self.store.replace(Some(table_match)).await;
        self.waiting.send_replace(None);
        *last_match = Some(match_id);
        Ok(())
    }

    /// Whether the tournament is still in check-in. The state known from the
    /// selection is out of date once it starts, so it is read again.
    async fn in_check_in(&self) -> bool {
        if self.tournament.state != CHECK_IN {
            return false;
        }
        match self.api.details(&self.tournament.id).await {
            Ok(details) => details.state == CHECK_IN,
            Err(e) => {
                tracing::warn!("Failed to read the tournament state: {e:#}");
                // As shown so far; at first, as selected.
                self.waiting.borrow().as_ref().is_none_or(|w| w.check_in)
            }
        }
    }

    /// Sets needed to win in the match's group. Only the overlay footer needs
    /// it, so a failed request does not hold the match back.
    async fn sets_to_win(&self, group_id: &str) -> Option<u16> {
        match self.api.details(&self.tournament.id).await {
            Ok(details) => {
                let sets = details.sets_to_win(group_id);
                tracing::info!("Sets to win for group {group_id:?}: {sets:?}");
                sets
            }
            Err(e) => {
                tracing::warn!("Failed to read the match configuration: {e:#}");
                None
            }
        }
    }
}

/// Whether a match came from this Kickertool table.
pub fn is_kickertool_table(competition: &Competition, tournament: &str, table: &str) -> bool {
    matches!(
        competition,
        Competition::Kickertool { tournament_id, table_id, .. }
            if tournament_id == tournament && table_id == table
    )
}

/// Whether a match is this Kickertool match.
fn is_kickertool_match(competition: &Competition, tournament: &str, id: &str) -> bool {
    matches!(
        competition,
        Competition::Kickertool { tournament_id, match_id, .. }
            if tournament_id == tournament && match_id == id
    )
}

/// Whether a match came from this Kickertool tournament.
pub fn is_kickertool_tournament(competition: &Competition, tournament: &str) -> bool {
    matches!(
        competition,
        Competition::Kickertool { tournament_id, .. } if tournament_id == tournament
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competition::test_support::sample_match;
    use crate::competition::{Event, Side};
    use anyhow::Context;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Tournament "t" with table "c1": its current match, the matches by id,
    /// and the details, which fail when there are none.
    #[derive(Default)]
    struct FakeKickertool {
        current: Mutex<Option<String>>,
        down: std::sync::atomic::AtomicBool,
        matches: Mutex<std::collections::HashMap<String, Match>>,
        details: Option<serde_json::Value>,
        match_requests: AtomicUsize,
    }

    impl FakeKickertool {
        fn add_match(&self, id: &str, home: &str, away: &str) {
            let m = serde_json::from_value(json!({
                "id": id,
                "groupId": "g",
                "roundName": "Round 1",
                "entries": [
                    {"name": home, "entries": [{"name": "Max"}, {"name": "Moritz"}]},
                    {"name": away, "entries": [{"name": "Ann"}, {"name": "Bea"}]}
                ]
            }))
            .unwrap();
            self.matches.lock().unwrap().insert(id.into(), m);
        }

        fn call(&self, id: Option<&str>) {
            *self.current.lock().unwrap() = id.map(Into::into);
        }
    }

    impl KickertoolSource for FakeKickertool {
        async fn table(&self, tournament: &str, table: &str) -> anyhow::Result<Table> {
            assert_eq!((tournament, table), ("t", "c1"));
            anyhow::ensure!(!self.down.load(Ordering::SeqCst), "offline");
            Ok(Table {
                id: "c1".into(),
                number: 1,
                name: "Tisch 1".into(),
                current_match_id: self.current.lock().unwrap().clone(),
            })
        }

        async fn match_data(&self, _: &str, id: &str) -> anyhow::Result<Match> {
            self.match_requests.fetch_add(1, Ordering::SeqCst);
            let m = self.matches.lock().unwrap().get(id).cloned();
            m.ok_or_else(|| anyhow::anyhow!("no match {id}"))
        }

        async fn details(&self, _: &str) -> anyhow::Result<TournamentDetails> {
            let details = self.details.clone().context("forbidden")?;
            Ok(serde_json::from_value(details)?)
        }
    }

    fn poll(api: FakeKickertool) -> (Poll<FakeKickertool>, MatchStore) {
        let store = MatchStore::in_memory();
        let poll = Poll {
            api: Arc::new(api),
            store: store.clone(),
            tournament: serde_json::from_value(json!({"id": "t", "name": "Cup"})).unwrap(),
            table_id: "c1".into(),
            translations: Translations::fixture(),
            waiting: watch::channel(None).0,
        };
        (poll, store)
    }

    fn best_of_three() -> serde_json::Value {
        json!({"disciplines": [{"stages": [{"groups": [
            {"id": "g", "options": {"matchConfigurations": [{"numSets": 2}]}}
        ]}]}]})
    }

    fn tournament_and_teams(sb: &crate::competition::Scoreboard) -> (String, String, String) {
        (
            sb.labels.tournament.clone(),
            sb.home.team.clone(),
            sb.away.team.clone(),
        )
    }

    #[tokio::test]
    async fn the_called_match_goes_on_the_table() {
        let api = FakeKickertool {
            details: Some(best_of_three()),
            ..Default::default()
        };
        api.add_match("m1", "Blau", "Rot");
        api.call(Some("m1"));
        let (poll, store) = poll(api);

        poll.run(&mut None).await.unwrap();
        let m = store.current().await.unwrap();
        assert!(is_kickertool_match(&m.competition, "t", "m1"));
        assert!(is_kickertool_table(&m.competition, "t", "c1"));
        assert_eq!(m.sets_to_win, Some(2));
        let sb = store.scoreboard().unwrap();
        assert_eq!(
            tournament_and_teams(&sb),
            ("Cup".into(), "Blau".into(), "Rot".into())
        );
        assert_eq!(sb.labels.table, "Tisch 1");
        assert_eq!(sb.labels.round, "R1", "translated");
        let names: Vec<_> = sb.home.players.iter().map(|p| p.display_name()).collect();
        assert_eq!(names, ["Max", "Moritz"]);
    }

    #[tokio::test]
    async fn entered_scores_survive_the_next_polls() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.call(Some("m1"));
        let (poll, store) = poll(api);
        let mut last = None;
        poll.run(&mut last).await.unwrap();
        store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();

        poll.run(&mut last).await.unwrap();
        assert_eq!(store.scoreboard().unwrap().home.score, 1);
        assert_eq!(
            poll.api.match_requests.load(Ordering::SeqCst),
            1,
            "not fetched again"
        );
    }

    #[tokio::test]
    async fn after_a_restart_the_match_on_the_table_keeps_its_score() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.call(Some("m1"));
        let (poll, store) = poll(api);
        poll.run(&mut None).await.unwrap();
        store
            .apply(Event::Goal { side: Side::Away }, 0)
            .await
            .unwrap();

        // A new monitor: it has not seen the match yet.
        let mut last = None;
        poll.run(&mut last).await.unwrap();
        assert_eq!(store.scoreboard().unwrap().away.score, 1);
        assert_eq!(last.as_deref(), Some("m1"));
        assert_eq!(poll.api.match_requests.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_next_match_replaces_the_last() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.add_match("m2", "Grün", "Gelb");
        api.call(Some("m1"));
        let (poll, store) = poll(api);
        let mut last = None;
        poll.run(&mut last).await.unwrap();
        store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();

        poll.api.call(Some("m2"));
        poll.run(&mut last).await.unwrap();
        let sb = store.scoreboard().unwrap();
        assert_eq!(sb.home.team, "Grün");
        assert_eq!(sb.home.score, 0);
    }

    #[tokio::test]
    async fn a_free_table_keeps_its_last_match_with_the_final_score() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.call(Some("m1"));
        let (poll, store) = poll(api);
        let mut last = None;
        poll.run(&mut last).await.unwrap();
        store
            .apply(Event::Goal { side: Side::Home }, 0)
            .await
            .unwrap();

        poll.api.call(None);
        poll.run(&mut last).await.unwrap();
        let sb = store.scoreboard().unwrap();
        assert_eq!((sb.home.team.as_str(), sb.home.score), ("Blau", 1));
    }

    #[tokio::test]
    async fn waits_until_a_match_is_called() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.down.store(true, Ordering::SeqCst);
        let (poll, _store) = poll(api);
        let mut last = None;
        assert!(poll.run(&mut last).await.is_err());
        assert!(poll.waiting.borrow().is_none(), "not known while offline");

        poll.api.down.store(false, Ordering::SeqCst);
        poll.run(&mut last).await.unwrap();
        let waiting = poll.waiting.borrow().clone().unwrap();
        assert_eq!(
            (waiting.tournament.as_str(), waiting.table.as_str()),
            ("Cup", "Tisch 1")
        );

        poll.api.call(Some("m1"));
        poll.run(&mut last).await.unwrap();
        assert!(poll.waiting.borrow().is_none());
    }

    #[tokio::test]
    async fn check_in_ends_when_the_tournament_moves_on() {
        let check_in =
            |poll: &Poll<FakeKickertool>| poll.waiting.borrow().clone().unwrap().check_in;
        for (state, expected) in [("check-in", true), ("ready", false), ("running", false)] {
            let (mut poll, _store) = poll(FakeKickertool {
                details: Some(json!({"state": state})),
                ..Default::default()
            });
            poll.tournament.state = "check-in".into();
            poll.run(&mut None).await.unwrap();
            assert_eq!(check_in(&poll), expected, "{state}");
        }

        // Without an answer it stays as it was.
        let (mut poll, _store) = poll(FakeKickertool::default());
        poll.tournament.state = "check-in".into();
        poll.run(&mut None).await.unwrap();
        assert!(check_in(&poll), "as selected");
        poll.waiting.send_replace(Some(Waiting::default()));
        poll.run(&mut None).await.unwrap();
        assert!(!check_in(&poll));
    }

    #[tokio::test]
    async fn stopping_the_monitor_ends_the_wait() {
        let waiting = watch::channel(None).0;
        let monitor = TableMonitor::new(
            Arc::new(FakeKickertool::default()),
            MatchStore::in_memory(),
            Arc::new(RwLock::new(Settings::default())),
            "/nonexistent".into(),
            waiting.clone(),
        );
        let tournament = serde_json::from_value(json!({"id": "t", "name": "Cup"})).unwrap();
        monitor.start_monitoring(tournament, "c1".into()).await;
        let mut rx = waiting.subscribe();
        crate::test_support::within_2s(rx.wait_for(|w| w.is_some()))
            .await
            .unwrap();
        monitor.stop_monitoring().await;
        assert!(waiting.borrow().is_none());
    }

    #[tokio::test]
    async fn a_free_table_clears_a_match_from_elsewhere() {
        let (poll, store) = poll(FakeKickertool::default());
        store.replace(Some(sample_match())).await;
        poll.run(&mut None).await.unwrap();
        assert!(store.scoreboard().is_none());
    }

    #[tokio::test]
    async fn without_the_match_configuration_the_match_still_goes_on() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.call(Some("m1"));
        let (poll, store) = poll(api);
        poll.run(&mut None).await.unwrap();
        assert_eq!(store.scoreboard().unwrap().home.team, "Blau");
        assert_eq!(store.current().await.unwrap().sets_to_win, None);
    }

    #[tokio::test]
    async fn a_failed_poll_changes_nothing_and_is_retried() {
        let api = FakeKickertool::default();
        api.add_match("m1", "Blau", "Rot");
        api.call(Some("m1"));
        api.down.store(true, Ordering::SeqCst);
        let (poll, store) = poll(api);
        store.replace(Some(sample_match())).await;
        let mut last = None;

        assert!(poll.run(&mut last).await.is_err());
        assert_eq!(
            store.scoreboard().unwrap().home.team,
            sample_match().home.name
        );
        assert_eq!(last, None);

        poll.api.down.store(false, Ordering::SeqCst);
        poll.run(&mut last).await.unwrap();
        assert_eq!(store.scoreboard().unwrap().home.team, "Blau");
    }

    #[test]
    fn match_origin_by_tournament_and_table() {
        let c = crate::competition::test_support::kickertool();
        assert!(is_kickertool_table(&c, "t", "c"));
        assert!(!is_kickertool_table(&c, "t", "c2"));
        assert!(!is_kickertool_table(&c, "t2", "c"));
        assert!(is_kickertool_tournament(&c, "t"));
        assert!(!is_kickertool_tournament(&c, "t2"));
        assert!(!is_kickertool_tournament(&Competition::Manual, "t"));
        assert!(is_kickertool_match(&c, "t", "m"));
        assert!(!is_kickertool_match(&c, "t", "m2"));
        assert!(!is_kickertool_match(&c, "t2", "m"));
        assert!(!is_kickertool_match(&Competition::Manual, "t", "m"));
    }
}
