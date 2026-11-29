//! Health reports of the tracker phones, one per table end, which read the
//! score counters with the camera.
//!
//! `POST /trackers`: a phone's report, about every 5 s. `GET /trackers`: the
//! latest report per phone with `last_seen_s`. Only kept in memory. Its
//! counters go to the match: once two reports in a row from a phone read the
//! same count, that count is the goals (sets, timeouts) of the phone's team.
//! The phones send goals as intents too, but only when the count changes. So a new match gets the counters at once,
//! not only when a phone's reading changes.
//!
//! Which team a phone counts is set here, not on the phone: [`Trackers::home_end`]
//! is the table end the home team plays at, so the phone at that end counts
//! home and the other one away. A phone whose own `side` setting says
//! otherwise is answered mirrored (see [`Trackers::mirrors`]): it sees home
//! and away swapped in the scoreboard, and its intents are swapped back.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::MatchStore;
use crate::competition::{Event, Side};

/// A phone that has not reported for this long is shown as offline.
pub const OFFLINE_AFTER: Duration = Duration::from_secs(15);
/// A phone that has not reported for this long is forgotten.
const FORGET_AFTER: Duration = Duration::from_secs(10 * 60);

/// What a phone reports. Everything but `id` may be missing or null, and
/// unknown fields are ignored: the phone app evolves on its own.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct TrackerReport {
    /// Stable per phone (Android ANDROID_ID).
    pub id: String,
    pub name: Option<String>,
    pub app_version: Option<String>,
    pub ip: Option<String>,
    pub debug_url: Option<String>,
    pub uptime_s: Option<u64>,
    pub battery: Option<Battery>,
    /// dBm.
    pub wifi_rssi: Option<i32>,
    /// The end of the table the phone found itself at: "A" or "B".
    pub table_end: Option<String>,
    /// The team this end's goal counter counts: "home" or "away".
    pub side: Option<String>,
    pub reading: Option<Reading>,
    pub camera: Option<Camera>,
    pub calibration: Option<String>,
    pub sync: Option<String>,
    /// Where the report came from, set by the server: what the phone's
    /// intents come from too, should it send a different `ip`.
    #[serde(default, skip_deserializing)]
    pub remote_ip: Option<IpAddr>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Battery {
    /// 0..100.
    pub level: Option<u8>,
    pub charging: Option<bool>,
    pub temperature_c: Option<f64>,
}

/// The counters as the camera reads them.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Reading {
    pub goals: Option<u32>,
    pub sets: Option<u32>,
    pub timeouts: Option<u32>,
    pub confidence: Option<f64>,
    #[serde(default)]
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Camera {
    pub fps: Option<f64>,
    pub zoom: Option<f64>,
    pub rotation: Option<i32>,
    pub exposure_ns: Option<u64>,
    pub iso: Option<u32>,
    pub stone_luma: Option<f64>,
    pub target_luma: Option<f64>,
    pub read_ms: Option<f64>,
}

impl TrackerReport {
    /// The name, or the id for a phone that sent none.
    pub fn label(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

/// A phone's latest report and how long ago it arrived.
#[derive(Debug, Clone, Serialize)]
pub struct TrackerStatus {
    #[serde(flatten)]
    pub report: TrackerReport,
    /// The team this phone's counters go to, by its table end (or its own
    /// `side` setting when it sends no end).
    pub counts_for: Option<Side>,
    #[serde(rename = "last_seen_s", serialize_with = "as_secs")]
    pub last_seen: Duration,
}

impl TrackerStatus {
    pub fn online(&self) -> bool {
        self.last_seen <= OFFLINE_AFTER
    }
}

fn as_secs<S: serde::Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_f64(d.as_secs_f64())
}

/// The latest report per phone. Shared by the web server and the UI; the
/// lock is held only to copy, so a std mutex does on both sides.
#[derive(Clone, Default)]
pub struct Trackers {
    inner: Arc<Mutex<HashMap<String, (TrackerReport, Instant)>>>,
    /// The home team plays at end B (else at end A).
    home_at_b: Arc<AtomicBool>,
}

impl Trackers {
    /// The table end the home team plays at: "A" or "B".
    pub fn home_end(&self) -> &'static str {
        if self.home_at_b.load(Ordering::Relaxed) {
            "B"
        } else {
            "A"
        }
    }

    /// Sets the table end of the home team; anything but "B" is A.
    pub fn set_home_end(&self, end: &str) {
        let at_b = end.eq_ignore_ascii_case("B");
        if self.home_at_b.swap(at_b, Ordering::Relaxed) != at_b {
            tracing::info!("Tracker: home team plays at end {}", self.home_end());
        }
    }

    /// The team a phone counts: by its table end, else by its own setting.
    fn counts_for(&self, report: &TrackerReport) -> Option<Side> {
        match report.table_end.as_deref().map(str::to_ascii_uppercase) {
            Some(end) if end == "A" || end == "B" => Some(if end == self.home_end() {
                Side::Home
            } else {
                Side::Away
            }),
            _ => own_side(report),
        }
    }

    /// Whether the phone at `ip` counts the other team than its own `side`
    /// setting says: then the scoreboard it reads and the intents it sends
    /// are mirrored, so its setting does not matter.
    pub fn mirrors(&self, ip: IpAddr) -> bool {
        let now = Instant::now();
        let phones = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        phones
            .values()
            .filter(|(_, seen)| now.duration_since(*seen) <= FORGET_AFTER)
            .filter(|(report, _)| {
                report.remote_ip == Some(ip)
                    || report.ip.as_deref().and_then(|v| v.parse().ok()) == Some(ip)
            })
            .max_by_key(|(_, seen)| *seen)
            .is_some_and(|(report, _)| {
                matches!((own_side(report), self.counts_for(report)), (Some(own), Some(counts)) if own != counts)
            })
    }

    /// Records a report. Returns the phone's counters that two reports in a
    /// row read the same.
    pub fn report(&self, report: TrackerReport) -> Option<Steady> {
        self.report_at(report, Instant::now())
    }

    /// The latest report per phone, by name then id.
    pub fn snapshot(&self) -> Vec<TrackerStatus> {
        self.snapshot_at(Instant::now())
    }

    fn report_at(&self, report: TrackerReport, now: Instant) -> Option<Steady> {
        let mut phones = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        forget_old(&mut phones, now);
        // Every 5 s per phone is too much for the log; arriving and coming
        // back are what the operator needs to see.
        let ip = report.ip.as_deref().unwrap_or("?");
        match phones.get(&report.id) {
            None => tracing::info!(
                "Tracker {} ({}) reports from {ip}",
                report.label(),
                report.id
            ),
            Some((_, seen)) if now.duration_since(*seen) > OFFLINE_AFTER => tracing::info!(
                "Tracker {} ({}) is back after {} s, at {ip}",
                report.label(),
                report.id,
                now.duration_since(*seen).as_secs()
            ),
            Some(_) => {}
        }
        let steady = self
            .counts_for(&report)
            .and_then(|side| steady(phones.get(&report.id).map(|(r, _)| r), &report, side));
        phones.insert(report.id.clone(), (report, now));
        steady
    }

    fn snapshot_at(&self, now: Instant) -> Vec<TrackerStatus> {
        let mut phones = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        forget_old(&mut phones, now);
        let mut all: Vec<_> = phones
            .values()
            .map(|(report, seen)| TrackerStatus {
                counts_for: self.counts_for(report),
                report: report.clone(),
                last_seen: now.duration_since(*seen),
            })
            .collect();
        drop(phones);
        all.sort_by(|a, b| (&a.report.name, &a.report.id).cmp(&(&b.report.name, &b.report.id)));
        all
    }
}

/// What a phone read the same in two reports in a row, for its side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steady {
    pub side: Side,
    pub goals: Option<u16>,
    pub sets: Option<u16>,
    pub timeouts: Option<u16>,
}

/// The phone's own `side` setting.
fn own_side(report: &TrackerReport) -> Option<Side> {
    match report.side.as_deref()? {
        "home" => Some(Side::Home),
        "away" => Some(Side::Away),
        _ => None,
    }
}

/// The counters of `report` that the phone's previous report read the same,
/// for `side`. One frame with a hand on the counter is not taken.
fn steady(previous: Option<&TrackerReport>, report: &TrackerReport, side: Side) -> Option<Steady> {
    let now = report.reading.as_ref()?;
    let before = previous?.reading.as_ref()?;
    let same =
        |a: Option<u32>, b: Option<u32>| a.filter(|_| a == b).and_then(|v| u16::try_from(v).ok());
    let steady = Steady {
        side,
        goals: same(now.goals, before.goals),
        sets: same(now.sets, before.sets),
        timeouts: same(now.timeouts, before.timeouts),
    };
    (steady.goals.is_some() || steady.sets.is_some() || steady.timeouts.is_some()).then_some(steady)
}

/// Puts a tracker's steady sets and timeouts into the match on the table,
/// where they differ. Refusals (no match, match over, sets not entered by
/// hand) are only logged.
async fn apply_counters(store: &MatchStore, steady: Steady) {
    let side = steady.side;
    let pick = |(home, away): (u16, u16)| if side == Side::Home { home } else { away };
    let with = |(home, away): (u16, u16), value: u16| match side {
        Side::Home => (value, away),
        Side::Away => (home, value),
    };
    let sets_of = |sb: &crate::competition::Scoreboard| sb.home.game_sets.zip(sb.away.game_sets);
    let timeouts_of = |sb: &crate::competition::Scoreboard| (sb.home.timeouts, sb.away.timeouts);
    let goals_of = |sb: &crate::competition::Scoreboard| (sb.home.score, sb.away.score);
    let differs = |sb: &crate::competition::Scoreboard| {
        let goals = steady.goals.is_some_and(|want| pick(goals_of(sb)) != want);
        let sets = steady
            .sets
            .zip(sets_of(sb))
            .is_some_and(|(want, shown)| pick(shown) != want);
        let timeouts = steady
            .timeouts
            .is_some_and(|want| pick(timeouts_of(sb)) != want);
        (goals, sets, timeouts)
    };
    // Reports come every few seconds; most change nothing.
    if store
        .scoreboard()
        .is_none_or(|sb| differs(&sb) == (false, false, false))
    {
        return;
    }
    let result = store
        .mutate_current(|m, _| {
            // Each on its own: sets refused (e.g. an MTFV set league) still
            // let the timeouts through.
            let (goals, _, _) = differs(&m.scoreboard());
            if goals && let Some(want) = steady.goals {
                let (home, away) = with(goals_of(&m.scoreboard()), want);
                if let Err(e) = m.apply(Event::Correct { home, away }, m.revision()) {
                    tracing::debug!("Tracker goals {side:?} {want} not taken: {e}");
                }
            }
            let sb = m.scoreboard();
            let (_, sets, timeouts) = differs(&sb);
            if sets && let (Some(want), Some(shown)) = (steady.sets, sets_of(&sb)) {
                let (home, away) = with(shown, want);
                if let Err(e) = m.apply(Event::CorrectSets { home, away }, m.revision()) {
                    tracing::debug!("Tracker sets {side:?} {want} not taken: {e}");
                }
            }
            if timeouts && let Some(want) = steady.timeouts {
                let (home, away) = with(timeouts_of(&m.scoreboard()), want);
                if let Err(e) = m.apply(Event::CorrectTimeouts { home, away }, m.revision()) {
                    tracing::debug!("Tracker timeouts {side:?} {want} not taken: {e}");
                }
            }
            Ok(())
        })
        .await;
    match result {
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
/// waiting for the counters to change. Refusals are only logged.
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
        readings
            .iter()
            .find(|(s, _)| *s == side)
            .and_then(|(_, r)| get(r))
            .and_then(|v| u16::try_from(v).ok())
    };
    let pair = |shown: (u16, u16), get: fn(&Reading) -> Option<u32>| {
        (
            value(Side::Home, get).unwrap_or(shown.0),
            value(Side::Away, get).unwrap_or(shown.1),
        )
    };
    let result = store
        .mutate_current(|m, _| {
            let sb = m.scoreboard();
            let goals = pair((sb.home.score, sb.away.score), |r| r.goals);
            if goals != (sb.home.score, sb.away.score)
                && let Err(e) = m.apply(
                    Event::Correct {
                        home: goals.0,
                        away: goals.1,
                    },
                    m.revision(),
                )
            {
                tracing::debug!("Tracker goals {goals:?} not taken: {e}");
            }
            let sb = m.scoreboard();
            if let Some(shown) = sb.home.game_sets.zip(sb.away.game_sets) {
                let sets = pair(shown, |r| r.sets);
                if sets != shown
                    && let Err(e) = m.apply(
                        Event::CorrectSets {
                            home: sets.0,
                            away: sets.1,
                        },
                        m.revision(),
                    )
                {
                    tracing::debug!("Tracker sets {sets:?} not taken: {e}");
                }
            }
            let sb = m.scoreboard();
            let shown = (sb.home.timeouts, sb.away.timeouts);
            let timeouts = pair(shown, |r| r.timeouts);
            if timeouts != shown
                && let Err(e) = m.apply(
                    Event::CorrectTimeouts {
                        home: timeouts.0,
                        away: timeouts.1,
                    },
                    m.revision(),
                )
            {
                tracing::debug!("Tracker timeouts {timeouts:?} not taken: {e}");
            }
            Ok(())
        })
        .await;
    match result {
        Ok(_) => tracing::info!(
            "Tracker readings taken for home at end {}",
            trackers.home_end()
        ),
        Err(e) => tracing::debug!("Tracker readings not taken: {e}"),
    }
}

fn forget_old(phones: &mut HashMap<String, (TrackerReport, Instant)>, now: Instant) {
    phones.retain(|id, (report, seen)| {
        let keep = now.duration_since(*seen) <= FORGET_AFTER;
        if !keep {
            tracing::info!(
                "Tracker {} ({id}) forgotten, gone for 10 min",
                report.label()
            );
        }
        keep
    });
}

#[derive(Clone)]
struct TrackerState {
    trackers: Trackers,
    /// Where the phones' timeouts go; `None` keeps reports apart from any
    /// match.
    store: Option<MatchStore>,
}

/// Routes to nest under `/api`.
pub fn router(trackers: Trackers, store: Option<MatchStore>) -> Router {
    Router::new()
        .route("/trackers", get(list).post(post_report))
        .with_state(TrackerState { trackers, store })
}

/// A missing `id` is already a 422 from the `Json` extractor; an empty one
/// would merge every such phone into one row.
async fn post_report(
    State(state): State<TrackerState>,
    client: Option<axum::Extension<axum::extract::ConnectInfo<std::net::SocketAddr>>>,
    Json(mut report): Json<TrackerReport>,
) -> Response {
    report.remote_ip = client.map(|axum::Extension(axum::extract::ConnectInfo(addr))| addr.ip());
    if report.id.trim().is_empty() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "id is empty" })),
        )
            .into_response();
    }
    if let (Some(steady), Some(store)) = (state.trackers.report(report), &state.store) {
        apply_counters(store, steady).await;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn list(State(state): State<TrackerState>) -> Json<Vec<TrackerStatus>> {
    Json(state.trackers.snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use tower::ServiceExt;

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<&str>,
    ) -> (StatusCode, serde_json::Value) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(body.map(|b| Body::from(b.to_owned())).unwrap_or_default())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
        (status, json)
    }

    async fn post(app: &Router, body: serde_json::Value) -> StatusCode {
        call(app, "POST", "/trackers", Some(&body.to_string()))
            .await
            .0
    }

    fn full_report() -> serde_json::Value {
        json!({
            "id": "3f9a1c2b4d5e6f70",
            "name": "TrebleDroid_vanilla",
            "app_version": "0.1",
            "ip": "192.168.1.48",
            "debug_url": "http://192.168.1.48:8081/",
            "uptime_s": 1234,
            "battery": { "level": 87, "charging": true, "temperature_c": 31.5 },
            "wifi_rssi": -69,
            "table_end": "A",
            "side": "home",
            "reading": { "goals": 2, "sets": 0, "timeouts": 1, "confidence": 0.8, "problems": [] },
            "camera": { "fps": 24.9, "zoom": 2.75, "rotation": 180, "exposure_ns": 10000000,
                        "iso": 400, "stone_luma": 196.0, "target_luma": 200.0, "read_ms": 12.3 },
            "calibration": "done: rotation 180°, zoom 2.75",
            "sync": "sent home goals 2 sets 0"
        })
    }

    #[tokio::test]
    async fn full_report_is_listed_with_last_seen() {
        let app = router(Trackers::default(), None);
        assert_eq!(post(&app, full_report()).await, StatusCode::NO_CONTENT);

        let (status, body) = call(&app, "GET", "/trackers", None).await;
        assert_eq!(status, StatusCode::OK);
        let phone = &body[0];
        assert_eq!(body.as_array().unwrap().len(), 1);
        assert_eq!(phone["id"], "3f9a1c2b4d5e6f70");
        assert_eq!(phone["battery"]["level"], 87);
        assert_eq!(phone["reading"]["timeouts"], 1);
        assert_eq!(phone["camera"]["rotation"], 180);
        assert_eq!(phone["debug_url"], "http://192.168.1.48:8081/");
        let last_seen = phone["last_seen_s"].as_f64().unwrap();
        assert!((0.0..5.0).contains(&last_seen), "{last_seen}");
    }

    #[tokio::test]
    async fn minimal_report_and_nulls_are_accepted() {
        let app = router(Trackers::default(), None);
        assert_eq!(
            post(&app, json!({"id": "a", "name": "Pixel"})).await,
            StatusCode::NO_CONTENT
        );
        let nulls = json!({
            "id": "b", "battery": {"level": null, "charging": null, "temperature_c": null},
            "wifi_rssi": null, "table_end": null,
            "reading": {"goals": null, "sets": null, "timeouts": null, "confidence": null},
            "camera": {"fps": null}
        });
        assert_eq!(post(&app, nulls).await, StatusCode::NO_CONTENT);
        let (_, body) = call(&app, "GET", "/trackers", None).await;
        assert_eq!(body[1]["name"], "Pixel");
        assert!(body[1]["battery"].is_null());
    }

    #[tokio::test]
    async fn unknown_fields_are_ignored() {
        let app = router(Trackers::default(), None);
        let mut report = full_report();
        report["thermal"] = json!({"state": "light"});
        report["battery"]["voltage_mv"] = json!(4100);
        assert_eq!(post(&app, report).await, StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn missing_or_empty_id_is_422() {
        let app = router(Trackers::default(), None);
        assert_eq!(
            post(&app, json!({"name": "Pixel"})).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            post(&app, json!({"id": " ", "name": "Pixel"})).await,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(call(&app, "GET", "/trackers", None).await.1, json!([]));
    }

    #[tokio::test]
    async fn a_new_report_replaces_the_last_and_phones_are_sorted() {
        let app = router(Trackers::default(), None);
        post(&app, json!({"id": "2", "name": "Pixel"})).await;
        post(&app, json!({"id": "1", "name": "Pixel"})).await;
        post(
            &app,
            json!({"id": "9", "name": "Galaxy", "reading": {"goals": 1}}),
        )
        .await;
        post(
            &app,
            json!({"id": "9", "name": "Galaxy", "reading": {"goals": 2}}),
        )
        .await;

        let (_, body) = call(&app, "GET", "/trackers", None).await;
        let ids: Vec<_> = body
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["9", "1", "2"]);
        assert_eq!(body[0]["reading"]["goals"], 2);
    }

    #[test]
    fn phones_go_offline_then_are_forgotten() {
        let trackers = Trackers::default();
        let start = Instant::now();
        trackers.report_at(
            TrackerReport {
                id: "a".into(),
                ..Default::default()
            },
            start,
        );
        let at = |secs| trackers.snapshot_at(start + Duration::from_secs(secs));
        assert!(at(15)[0].online());
        assert!(!at(16)[0].online());
        assert_eq!(at(600).len(), 1);
        assert!(at(601).is_empty());
    }

    fn timeout_report(id: &str, side: &str, timeouts: Option<u32>) -> serde_json::Value {
        json!({ "id": id, "side": side, "reading": { "goals": 0, "timeouts": timeouts } })
    }

    #[tokio::test]
    async fn steady_sets_go_to_a_new_match_at_once() {
        use crate::competition::{Competition, Labels, MatchFormat, TableMatch, Team};
        let store = MatchStore::in_memory();
        let new_match = || {
            TableMatch::single_game(
                Competition::Manual,
                Labels::default(),
                Team::named("A"),
                Team::named("B"),
                false,
                MatchFormat::Sets {},
            )
        };
        store.replace(Some(new_match())).await;
        let app = router(Trackers::default(), Some(store.clone()));
        let report = json!({ "id": "b", "side": "away", "reading": { "sets": 1, "timeouts": 2 } });
        post(&app, report.clone()).await;
        post(&app, report.clone()).await;
        let counters = || {
            let sb = store.scoreboard().unwrap();
            (sb.away.game_sets, sb.away.timeouts, sb.home.game_sets)
        };
        assert_eq!(counters(), (Some(1), 2, Some(0)));

        store.replace(Some(new_match())).await;
        assert_eq!(counters(), (Some(0), 0, Some(0)));
        post(&app, report).await;
        assert_eq!(
            counters(),
            (Some(1), 2, Some(0)),
            "the next report fills it in"
        );
    }

    #[tokio::test]
    async fn steady_timeouts_go_to_the_phones_side() {
        use crate::services::match_store::tests::sample_day;
        let store = MatchStore::in_memory();
        store.replace(Some(sample_day())).await;
        let app = router(Trackers::default(), Some(store.clone()));
        let timeouts = || {
            let sb = store.scoreboard().unwrap();
            (sb.home.timeouts, sb.away.timeouts)
        };

        post(&app, timeout_report("a", "away", Some(1))).await;
        assert_eq!(timeouts(), (0, 0), "one report is not enough");
        post(&app, timeout_report("a", "away", Some(1))).await;
        assert_eq!(timeouts(), (0, 1));

        post(&app, timeout_report("h", "home", Some(2))).await;
        post(&app, timeout_report("h", "home", None)).await;
        post(&app, timeout_report("h", "home", Some(2))).await;
        assert_eq!(timeouts(), (0, 1), "an unreadable frame breaks the run");
        post(&app, timeout_report("h", "home", Some(2))).await;
        assert_eq!(timeouts(), (2, 1));

        let revision = store.scoreboard().unwrap().revision;
        post(&app, timeout_report("h", "home", Some(2))).await;
        assert_eq!(
            store.scoreboard().unwrap().revision,
            revision,
            "an unchanged count changes nothing"
        );
    }

    #[tokio::test]
    async fn the_server_decides_which_team_a_phone_counts() {
        use crate::services::match_store::tests::sample_day;
        let store = MatchStore::in_memory();
        store.replace(Some(sample_day())).await;
        let trackers = Trackers::default();
        let app = router(trackers.clone(), Some(store.clone()));
        let phone_b = || {
            json!({ "id": "b", "ip": "192.168.1.228", "table_end": "B", "side": "away",
                    "reading": { "timeouts": 1 } })
        };
        let timeouts = || {
            let sb = store.scoreboard().unwrap();
            (sb.home.timeouts, sb.away.timeouts)
        };
        let ip = "192.168.1.228".parse().unwrap();

        post(&app, phone_b()).await;
        post(&app, phone_b()).await;
        assert_eq!(timeouts(), (0, 1), "home at end A: end B counts away");
        assert!(!trackers.mirrors(ip), "the phone already thinks away");

        trackers.set_home_end("B");
        assert_eq!(trackers.snapshot()[0].counts_for, Some(Side::Home));
        assert!(trackers.mirrors(ip), "the phone thinks away, counts home");
        assert!(!trackers.mirrors("192.168.1.80".parse().unwrap()));
        post(&app, phone_b()).await;
        assert_eq!(timeouts(), (1, 1), "its timeouts now go to home");

        let no_end = json!({ "id": "x", "ip": "192.168.1.9", "side": "away" });
        post(&app, no_end).await;
        assert!(
            !trackers.mirrors("192.168.1.9".parse().unwrap()),
            "no end: its own setting"
        );
    }

    #[tokio::test]
    async fn switching_the_home_end_takes_the_readings_at_once() {
        use crate::services::match_store::tests::sample_day;
        let store = MatchStore::in_memory();
        store.replace(Some(sample_day())).await;
        let trackers = Trackers::default();
        let app = router(trackers.clone(), None);
        let phone = |id: &str, end: &str, goals: u32, timeouts: u32| {
            json!({ "id": id, "table_end": end, "side": "home",
                    "reading": { "goals": goals, "timeouts": timeouts } })
        };
        post(&app, phone("a", "A", 3, 1)).await;
        post(&app, phone("b", "B", 1, 0)).await;
        let counters = || {
            let sb = store.scoreboard().unwrap();
            (
                sb.home.score,
                sb.away.score,
                sb.home.timeouts,
                sb.away.timeouts,
            )
        };

        take_readings(&trackers, &store).await;
        assert_eq!(counters(), (3, 1, 1, 0));
        trackers.set_home_end("B");
        take_readings(&trackers, &store).await;
        assert_eq!(counters(), (1, 3, 0, 1));
    }
}
