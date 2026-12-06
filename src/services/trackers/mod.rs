//! Health reports of the tracker phones, one per table end, which read the
//! score counters with the camera.
//!
//! `POST /trackers`: a phone's report, about every 5 s. `GET /trackers`: the
//! latest report per phone with `last_seen_s`. Only kept in memory. Its
//! counters go to the match: once two reports in a row from a phone read the
//! same count, that count is the goals (sets, timeouts) of the phone's team.
//! The phones send goals as intents too, but only when the count changes;
//! the reports give a new match the counters at once.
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
use serde_json::json;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::MatchStore;
use crate::competition::Side;

mod counters;
mod report;
#[cfg(test)]
mod tests;

use counters::apply_counters;
pub use counters::take_readings;
pub use report::{Battery, Reading, TrackerReport, TrackerStatus};

/// A phone that has not reported for this long is shown as offline.
pub const OFFLINE_AFTER: Duration = Duration::from_secs(15);
/// A phone that has not reported for this long is forgotten.
const FORGET_AFTER: Duration = Duration::from_secs(10 * 60);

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
        let side = self.counts_for(&report);
        // Two phones counting one team would overwrite each other's
        // counters: neither counts until one of them is set up again.
        let shared = side.is_some_and(|side| {
            phones.iter().any(|(id, (other, seen))| {
                *id != report.id
                    && now.duration_since(*seen) <= OFFLINE_AFTER
                    && self.counts_for(other) == Some(side)
            })
        });
        let steady = side
            .filter(|_| !shared)
            .and_then(|side| steady(phones.get(&report.id).map(|(r, _)| r), &report, side));
        if shared {
            tracing::debug!("Tracker {}: another phone counts the same team", report.id);
        }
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
    /// The match the phones' counters correct.
    store: MatchStore,
}

/// Routes to nest under `/api`.
pub fn router(trackers: Trackers, store: MatchStore) -> Router {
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
    if let Some(steady) = state.trackers.report(report) {
        apply_counters(&state.store, steady).await;
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn list(State(state): State<TrackerState>) -> Json<Vec<TrackerStatus>> {
    Json(state.trackers.snapshot())
}
