//! HTTP API for the match on the table (ADR 0006, 0012).
//!
//! Reads: `GET /match` (setup), `GET /scoreboard`, `GET /events` (SSE).
//! Commands, each with the revision the client last saw (a stale one is
//! answered with 409 and the current scoreboard): `POST /intents` (score),
//! `PUT /lineups`, `PUT /setup` (labels, team names), `PUT /format`.
//! Starting a match: `POST /match` (an MTFV Begegnung or a Frei match),
//! `DELETE /match`, `GET /mtfv/fixtures`.
//! Tracker phone health: `POST /trackers`, `GET /trackers` (see `trackers`).
//! A tracker phone that counts the other team than its own setting says gets
//! `/scoreboard` and `/intents` mirrored (see `Trackers::mirrors`).

use super::sse;
use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response, sse::Sse},
    routing::{get, post, put},
};
use chrono::NaiveDate;
use futures_util::Stream;
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::{RwLock, watch};

use super::match_store::{MatchStore, StoreError};
use super::{Settings, Trackers};
use crate::competition::{
    CommandError, Competition, Event, Labels, MatchFormat, Side, Slot, TableMatch, Team,
};
use crate::mtfv::{FormatRules, MtfvClient, fixtures_on};

/// What the match API works on: the store and the competition source.
#[derive(Clone)]
pub struct MatchServices {
    pub store: MatchStore,
    pub mtfv: Arc<MtfvClient>,
    /// For the MTFV race target.
    pub settings: Arc<RwLock<Settings>>,
    /// The tracker phones. Here because the phones use this API; their
    /// steady counters correct the match.
    pub trackers: Trackers,
}

struct ApiState {
    store: MatchStore,
    mtfv: Arc<MtfvClient>,
    settings: Arc<RwLock<Settings>>,
    trackers: Trackers,
    shutdown: watch::Receiver<bool>,
}

/// The client's address, set by the web server (absent in tests).
type Client = Option<Extension<ConnectInfo<SocketAddr>>>;

impl ApiState {
    /// Whether `client` is a tracker phone to answer mirrored.
    fn mirrors(&self, client: &Client) -> bool {
        client
            .as_ref()
            .is_some_and(|Extension(ConnectInfo(addr))| self.trackers.mirrors(addr.ip()))
    }
}

/// Routes to nest under `/api`. Open SSE streams end when `shutdown` turns
/// true, so a graceful shutdown does not wait for them forever.
pub fn router(services: MatchServices, shutdown: watch::Receiver<bool>) -> Router {
    let trackers = super::trackers::router(services.trackers.clone(), services.store.clone());
    Router::new()
        .route(
            "/match",
            get(get_match).post(load_match).delete(clear_match),
        )
        .route("/scoreboard", get(get_scoreboard))
        .route("/events", get(events))
        .route("/intents", post(post_intent))
        .route("/lineups", put(put_lineup))
        .route("/setup", put(put_setup))
        .route("/format", put(put_format))
        .route("/mtfv/fixtures", get(mtfv_fixtures))
        .with_state(Arc::new(ApiState {
            store: services.store,
            mtfv: services.mtfv,
            settings: services.settings,
            trackers: services.trackers,
            shutdown,
        }))
        .merge(trackers)
}

fn error(status: StatusCode, message: impl ToString) -> Response {
    (status, Json(json!({ "error": message.to_string() }))).into_response()
}

impl IntoResponse for StoreError {
    fn into_response(self) -> Response {
        match self {
            StoreError::NoMatch => error(StatusCode::NOT_FOUND, self),
            StoreError::Command(CommandError::Conflict { .. }) => error(StatusCode::CONFLICT, self),
            StoreError::Command(_) => error(StatusCode::UNPROCESSABLE_ENTITY, self),
        }
    }
}

/// A 409 carries the current scoreboard, so the client needs no refetch.
fn command_result(
    store: &MatchStore,
    result: Result<crate::competition::Scoreboard, StoreError>,
) -> Response {
    mirrored_result(store, result, false)
}

/// [`command_result`], with home and away swapped when `mirror`.
fn mirrored_result(
    store: &MatchStore,
    result: Result<crate::competition::Scoreboard, StoreError>,
    mirror: bool,
) -> Response {
    let view = |sb: crate::competition::Scoreboard| if mirror { sb.mirrored() } else { sb };
    match result {
        Ok(scoreboard) => Json(view(scoreboard)).into_response(),
        Err(e @ StoreError::Command(CommandError::Conflict { .. })) => (
            StatusCode::CONFLICT,
            Json(json!({ "error": e.to_string(), "scoreboard": store.scoreboard().map(view) })),
        )
            .into_response(),
        Err(e) => e.into_response(),
    }
}

async fn get_match(State(state): State<Arc<ApiState>>) -> Response {
    match state.store.current().await {
        Some(table_match) => Json(table_match).into_response(),
        None => StoreError::NoMatch.into_response(),
    }
}

async fn get_scoreboard(State(state): State<Arc<ApiState>>, client: Client) -> Response {
    match state.store.scoreboard() {
        Some(scoreboard) if state.mirrors(&client) => Json(scoreboard.mirrored()).into_response(),
        Some(scoreboard) => Json(scoreboard).into_response(),
        None => StoreError::NoMatch.into_response(),
    }
}

/// One `scoreboard` event with the current state on connect, then one per
/// change. `null` means there is no match on the table.
async fn events(State(state): State<Arc<ApiState>>) -> Sse<impl Stream<Item = sse::Events>> {
    let updates = sse::watch_events(state.store.subscribe(), "scoreboard", true, |v| {
        serde_json::to_string(v).ok()
    });
    sse::respond(updates, state.shutdown.clone())
}

#[derive(Deserialize)]
struct Intent {
    revision: u64,
    #[serde(flatten)]
    event: Event,
}

async fn post_intent(
    State(state): State<Arc<ApiState>>,
    client: Client,
    Json(intent): Json<Intent>,
) -> Response {
    let mirror = state.mirrors(&client);
    let event = if mirror {
        tracing::debug!("Tracker intent {:?} mirrored", intent.event);
        intent.event.mirrored()
    } else {
        intent.event
    };
    let result = state.store.apply(event, intent.revision).await;
    mirrored_result(&state.store, result, mirror)
}

#[derive(Deserialize)]
struct LineupChange {
    revision: u64,
    side: Side,
    slot: Slot,
    players: Vec<String>,
}

async fn put_lineup(
    State(state): State<Arc<ApiState>>,
    Json(change): Json<LineupChange>,
) -> Response {
    let result = state
        .store
        .set_lineup(change.side, change.slot, change.players, change.revision)
        .await;
    command_result(&state.store, result)
}

#[derive(Deserialize)]
struct SetupChange {
    revision: u64,
    labels: Option<Labels>,
    home: Option<String>,
    away: Option<String>,
}

async fn put_setup(
    State(state): State<Arc<ApiState>>,
    Json(change): Json<SetupChange>,
) -> Response {
    let result = state
        .store
        .set_setup(change.labels, change.home, change.away, change.revision)
        .await;
    command_result(&state.store, result)
}

#[derive(Deserialize)]
struct FormatChange {
    revision: u64,
    format: MatchFormat,
}

async fn put_format(
    State(state): State<Arc<ApiState>>,
    Json(change): Json<FormatChange>,
) -> Response {
    let result = state.store.set_format(change.format, change.revision).await;
    command_result(&state.store, result)
}

#[derive(Deserialize)]
struct FixturesQuery {
    date: Option<NaiveDate>,
}

async fn mtfv_fixtures(
    State(state): State<Arc<ApiState>>,
    Query(query): Query<FixturesQuery>,
) -> Response {
    let date = query
        .date
        .unwrap_or_else(|| chrono::Local::now().date_naive());
    match state.mtfv.season().await {
        Ok(season) => Json(fixtures_on(&season, date)).into_response(),
        Err(e) => error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StartMatch {
    Mtfv {
        veranstaltung_id: u32,
        begegnung_id: u32,
    },
    Frei {
        #[serde(default)]
        labels: Labels,
        #[serde(default)]
        home: String,
        #[serde(default)]
        away: String,
        #[serde(default)]
        singles: bool,
        #[serde(default)]
        format: MatchFormat,
    },
}

/// Puts a new match on the table: a Begegnung from mtfv.de, or a Frei match.
async fn load_match(State(state): State<Arc<ApiState>>, Json(start): Json<StartMatch>) -> Response {
    let (veranstaltung_id, begegnung_id) = match start {
        StartMatch::Mtfv {
            veranstaltung_id,
            begegnung_id,
        } => (veranstaltung_id, begegnung_id),
        StartMatch::Frei {
            labels,
            home,
            away,
            singles,
            format,
        } => {
            let table_match = TableMatch::single_game(
                Competition::Manual,
                labels,
                Team::named(home),
                Team::named(away),
                singles,
                format,
            );
            state.store.replace(Some(table_match)).await;
            return created(&state.store);
        }
    };
    // From the season overview: the Begegnung exists there before any
    // result is entered (ADR 0012).
    let season = match state.mtfv.season().await {
        Ok(season) => season,
        Err(e) => return error(StatusCode::BAD_GATEWAY, format!("{e:#}")),
    };
    let Some(league) = season.iter().find(|l| l.id() == veranstaltung_id) else {
        return error(
            StatusCode::NOT_FOUND,
            format!("league {veranstaltung_id} is not in the season"),
        );
    };
    let rules = {
        let settings = state.settings.read().await;
        FormatRules::race_to(settings.race_target, settings.race_segment)
    };
    let table_match = match league.table_match(begegnung_id, &rules) {
        Ok(table_match) => table_match,
        Err(e) => return error(StatusCode::UNPROCESSABLE_ENTITY, e),
    };
    state.store.replace(Some(table_match)).await;
    created(&state.store)
}

fn created(store: &MatchStore) -> Response {
    match store.scoreboard() {
        Some(scoreboard) => (StatusCode::CREATED, Json(scoreboard)).into_response(),
        None => StoreError::NoMatch.into_response(),
    }
}

async fn clear_match(State(state): State<Arc<ApiState>>) -> StatusCode {
    state.store.replace(None).await;
    StatusCode::NO_CONTENT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{SseReader, call, json_request, match_services, send};
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use crate::competition::{
        Competition, Format, Labels, TableMatch, parse_modus,
        test_support::{sample_match, team},
    };

    fn app() -> (Router, MatchStore, watch::Sender<bool>) {
        let store = MatchStore::in_memory();
        let (tx, rx) = watch::channel(false);
        (router(match_services(store.clone()), rx), store, tx)
    }

    const SEASON: &str = include_str!("../../tests/fixtures/mtfv/season.json");

    /// The API with mtfv.de on a local port, answering every request with
    /// `season`, or with a 500 without one. The day's race: to 36 in sixes.
    async fn with_mtfv(season: Option<&'static str>) -> (Router, MatchStore) {
        use axum::response::IntoResponse;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let fake = Router::new().fallback(move || async move {
            match season {
                Some(body) => body.into_response(),
                None => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        });
        tokio::spawn(async move { axum::serve(listener, fake).await });

        let store = MatchStore::in_memory();
        let settings = crate::services::Settings {
            race_target: 36,
            race_segment: 6,
            ..Default::default()
        };
        let services = MatchServices {
            mtfv: Arc::new(MtfvClient::with_base_url(&url).unwrap()),
            settings: Arc::new(tokio::sync::RwLock::new(settings)),
            ..match_services(store.clone())
        };
        let (tx, rx) = watch::channel(false);
        std::mem::forget(tx);
        (router(services, rx), store)
    }

    #[tokio::test]
    async fn a_begegnung_goes_on_the_table_with_the_days_race() {
        let (app, store) = with_mtfv(Some(SEASON)).await;
        let start = json!({"veranstaltung_id": 71, "begegnung_id": 3080});
        let (status, body) = call(&app, "POST", "/match", Some(start)).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["competition"], "mtfv");
        assert_eq!(body["labels"]["tournament"], "Landesliga");
        let m = store.current().await.unwrap();
        assert!(
            matches!(
                m.format,
                Format::Race {
                    target: 36,
                    segment: 6,
                    ..
                }
            ),
            "{:?}",
            m.format
        );
    }

    #[tokio::test]
    async fn fixtures_of_a_day() {
        let (app, _) = with_mtfv(Some(SEASON)).await;
        let (status, body) = call(&app, "GET", "/mtfv/fixtures?date=2026-04-18", None).await;
        assert_eq!(status, StatusCode::OK);
        let fixtures = body.as_array().unwrap();
        assert!(!fixtures.is_empty());
        assert!(
            fixtures
                .iter()
                .all(|f| f["time"].as_str().unwrap().starts_with("2026-04-18"))
        );
        assert!(fixtures.iter().any(|f| f["begegnung_id"] == 3079));
    }

    /// No match is touched when the Begegnung cannot be loaded.
    #[tokio::test]
    async fn a_begegnung_that_cannot_be_loaded() {
        let cases = [
            (Some(SEASON), 99, 3080, StatusCode::NOT_FOUND),
            (Some(SEASON), 71, 1, StatusCode::UNPROCESSABLE_ENTITY),
            (None, 71, 3080, StatusCode::BAD_GATEWAY),
        ];
        for (season, league, begegnung, expected) in cases {
            let (app, store) = with_mtfv(season).await;
            store.replace(Some(sample_match())).await;
            let start = json!({"veranstaltung_id": league, "begegnung_id": begegnung});
            let (status, body) = call(&app, "POST", "/match", Some(start)).await;
            assert_eq!(status, expected, "{league}/{begegnung}: {body}");
            assert!(body["error"].is_string());
            assert_eq!(store.current().await.unwrap(), sample_match());
        }
        let (app, _) = with_mtfv(None).await;
        let (status, _) = call(&app, "GET", "/mtfv/fixtures", None).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
    }

    async fn load(store: &MatchStore) {
        let table_match = TableMatch::new(
            Labels {
                tournament: "Test".into(),
                ..Default::default()
            },
            team("h", &[("1", "A"), ("2", "B")]),
            team("a", &[("3", "C")]),
            Format::mtfv_race(),
            parse_modus("D1D1,E1E1").unwrap(),
            Competition::Mtfv {
                veranstaltung_id: 71,
                begegnung_id: 1,
                teamspiel_ids: vec![],
            },
        )
        .unwrap();
        store.replace(Some(table_match)).await;
    }

    #[tokio::test]
    async fn reads_are_404_without_a_match() {
        let (app, _, _) = app();
        assert_eq!(
            call(&app, "GET", "/scoreboard", None).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&app, "GET", "/match", None).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, _) = call(
            &app,
            "POST",
            "/intents",
            Some(json!({"revision":0,"type":"undo"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn goal_then_stale_retry_conflicts() {
        let (app, store, _) = app();
        load(&store).await;
        let goal = json!({"revision": 0, "type": "goal", "side": "home"});

        let (status, body) = call(&app, "POST", "/intents", Some(goal.clone())).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["revision"], 1);
        assert_eq!(body["home"]["score"], 1);

        let (status, body) = call(&app, "POST", "/intents", Some(goal)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["scoreboard"]["revision"], 1);
        assert_eq!(body["scoreboard"]["home"]["score"], 1);
    }

    /// The domain resolves players (roster ids, typed names); here only the
    /// request reaching it.
    #[tokio::test]
    async fn lineup_is_set() {
        let (app, store, _) = app();
        load(&store).await;
        let (status, body) = call(
            &app,
            "PUT",
            "/lineups",
            Some(json!({"revision":0,"side":"home","slot":"D1","players":["1","2"]})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["home"]["players"][1]["first_name"], "B");
        assert_eq!(body["revision"], 1);
    }

    /// Every command endpoint answers a refusal with 422 and the reason, and
    /// changes nothing.
    #[tokio::test]
    async fn refused_commands_are_422_with_the_reason() {
        let (app, store, _) = app();
        load(&store).await;
        let cases = [
            (
                "POST",
                "/intents",
                json!({"revision": 0, "type": "undo"}),
                "nothing to undo",
            ),
            (
                "POST",
                "/intents",
                json!({"revision": 0, "type": "select", "unit": 1}),
                "units cannot be selected in a race",
            ),
            (
                "PUT",
                "/lineups",
                json!({"revision": 0, "side": "away", "slot": "E1", "players": ["A", "B"]}),
                "slot E1 takes at most 1 players",
            ),
            (
                "PUT",
                "/format",
                json!({"revision": 0, "format": {"kind": "race", "target": 4}}),
                "the format of this match comes from its league",
            ),
        ];
        for (method, uri, body, reason) in cases {
            let (status, answer) = call(&app, method, uri, Some(body)).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{method} {uri}");
            assert_eq!(answer["error"], reason, "{method} {uri}");
        }
        assert_eq!(store.scoreboard().unwrap().revision, 0);
    }

    #[tokio::test]
    async fn frei_match_setup_correction_and_format() {
        let (app, store, _) = app();
        let (status, body) = call(
            &app,
            "POST",
            "/match",
            Some(json!({"home": "A", "away": "B", "format": {"kind": "race", "target": 5}})),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(body["competition"], "manual");
        assert_eq!(
            body["match_format"],
            json!({"kind": "race", "target": 5, "segment": 0})
        );

        let (status, body) = call(
            &app,
            "PUT",
            "/setup",
            Some(json!({"revision": 0, "labels": {"tournament": "Cup"}, "home": "Ann"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["labels"]["tournament"], "Cup");
        assert_eq!(body["home"]["team"], "Ann");
        assert_eq!(body["away"]["team"], "B");

        let (status, body) = call(
            &app,
            "POST",
            "/intents",
            Some(json!({"revision": 1, "type": "correct", "home": 4, "away": 2})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (body["home"]["score"].clone(), body["away"]["score"].clone()),
            (json!(4), json!(2))
        );

        let (status, body) = call(
            &app,
            "PUT",
            "/format",
            Some(json!({"revision": 2, "format": {"kind": "race", "target": 4}})),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["match_format"]["target"], 4);
        assert_eq!(store.scoreboard().unwrap().revision, 3);
    }

    #[tokio::test]
    async fn clear_removes_the_match() {
        let (app, store, _) = app();
        load(&store).await;
        assert_eq!(
            call(&app, "DELETE", "/match", None).await.0,
            StatusCode::NO_CONTENT
        );
        assert!(store.scoreboard().is_none());
    }

    #[tokio::test]
    async fn sse_sends_current_state_then_changes_and_ends_on_shutdown() {
        let (app, store, shutdown) = app();
        load(&store).await;
        let res = app
            .oneshot(Request::get("/events").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.headers()["content-type"], "text/event-stream");
        let mut events = SseReader::new(res.into_body());
        let mut scoreboard = async || {
            let (name, data) = events.next().await.unwrap();
            assert_eq!(name, "scoreboard");
            serde_json::from_str::<serde_json::Value>(&data).unwrap()
        };

        assert_eq!(scoreboard().await["revision"], 0);
        store
            .apply(Event::Goal { side: Side::Away }, 0)
            .await
            .unwrap();
        let second = scoreboard().await;
        assert_eq!(second["revision"], 1);
        assert_eq!(second["away"]["score"], 1);
        store.replace(None).await;
        assert!(scoreboard().await.is_null());

        shutdown.send(true).unwrap();
        assert!(events.next().await.is_none(), "the stream ends");
    }

    #[tokio::test]
    async fn a_tracker_counting_the_other_team_is_answered_mirrored() {
        use serde_json::Value;
        let store = MatchStore::in_memory();
        let (_tx, rx) = watch::channel(false);
        let trackers = Trackers::default();
        let app = router(
            MatchServices {
                trackers: trackers.clone(),
                ..match_services(store.clone())
            },
            rx,
        );
        load(&store).await;
        // Requests from the phone's address.
        let from_phone = async |ip: [u8; 4], method: &str, uri: &str, body: Option<Value>| {
            let mut request = json_request(method, uri, body);
            request
                .extensions_mut()
                .insert(ConnectInfo(SocketAddr::from((ip, 40000))));
            send(&app, request).await
        };
        // The phone at end B thinks it counts away.
        let report = json!({ "id": "b", "ip": "10.0.0.7", "table_end": "B", "side": "away" });
        from_phone([10, 0, 0, 7], "POST", "/trackers", Some(report)).await;
        let phone = [10, 0, 0, 7];
        let goals = || {
            let sb = store.scoreboard().unwrap();
            (sb.home.score, sb.away.score)
        };
        let revision = || store.scoreboard().unwrap().revision;

        let goal = json!({ "revision": revision(), "type": "goal", "side": "away" });
        from_phone(phone, "POST", "/intents", Some(goal)).await;
        assert_eq!(goals(), (0, 1), "home at end A: as sent");

        trackers.set_home_end("B");
        let (_, board) = from_phone(phone, "GET", "/scoreboard", None).await;
        assert_eq!(
            (&board["home"]["score"], &board["away"]["score"]),
            (&json!(1), &json!(0))
        );
        // It sets "its" away goals to 3, keeping home as it reads it.
        let correct = json!({ "revision": revision(), "type": "correct", "home": 1, "away": 3 });
        let (status, board) = from_phone(phone, "POST", "/intents", Some(correct)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(goals(), (3, 1), "went to home, the team at end B");
        assert_eq!(board["away"]["score"], 3, "the phone sees what it sent");

        let (_, board) = from_phone([10, 0, 0, 1], "GET", "/scoreboard", None).await;
        assert_eq!(board["home"]["score"], 3, "anyone else: not mirrored");
        let stale = json!({ "revision": 0, "type": "goal", "side": "away" });
        let (status, board) = from_phone(phone, "POST", "/intents", Some(stale)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(board["scoreboard"]["away"]["score"], 3);
    }
}
