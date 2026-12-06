//! Debugging what is on air: `GET /api/debug` shows the match, the overlay
//! view, the tracker phones and the latest changes with who made them, in
//! one JSON. `POST /api/debug/feedback` stores what is really on the table
//! (any JSON object, e.g. goals, sets and timeouts per team and a note)
//! together with a snapshot of that JSON, one line per entry in
//! `feedback.jsonl` next to the log. `GET /debug` is a page for both.

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;

use super::{OverlayFeed, Trackers};

const PAGE: &str = include_str!("../../assets/debug.html");
/// Activity entries in `GET /api/debug`, newest first.
const ACTIVITY_SHOWN: usize = 60;
/// Feedback entries in `GET /api/debug`, newest first.
const FEEDBACK_SHOWN: usize = 10;

#[derive(Clone)]
pub struct DebugState {
    pub overlay: OverlayFeed,
    pub trackers: Trackers,
    /// `feedback.jsonl`.
    pub feedback: PathBuf,
}

/// `/api/debug` and `/api/debug/feedback`, to nest under `/api`.
pub fn api(state: DebugState) -> Router {
    Router::new()
        .route("/debug", get(get_debug))
        .route("/debug/feedback", axum::routing::post(post_feedback))
        .with_state(Arc::new(state))
}

/// The page at `/debug`.
pub fn page() -> Router {
    Router::new().route("/debug", get(|| async { Html(PAGE) }))
}

fn snapshot(state: &DebugState) -> Value {
    let scoreboard = state.overlay.store().scoreboard();
    let side = |s: &crate::competition::SideView| {
        json!({
            "team": s.team,
            "players": s.players.iter().map(|p| p.display_name()).collect::<Vec<_>>(),
            "goals": s.score,
            "sets": s.game_sets,
            "timeouts": s.timeouts,
        })
    };
    let overlay = state.overlay.subscribe().borrow().clone();
    json!({
        "time": chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "version": env!("CARGO_PKG_VERSION"),
        "match": scoreboard.as_ref().map(|sb| json!({
            "competition": sb.competition,
            "title": sb.title,
            "revision": sb.revision,
            "format": sb.format,
            "outcome": sb.outcome,
            "home": side(&sb.home),
            "away": side(&sb.away),
        })),
        "overlay": {
            "sides_swapped": state.overlay.sides_swapped(),
            "template": state.overlay.subscribe_selected_template().borrow().clone(),
            "fields": overlay.map(|v| v.fields),
        },
        "tracker_home_end": state.trackers.home_end(),
        "trackers": state.trackers.snapshot(),
        "activity": state
            .overlay
            .store()
            .activity()
            .into_iter()
            .take(ACTIVITY_SHOWN)
            .collect::<Vec<_>>(),
    })
}

/// The last `n` feedback entries, newest first. Unreadable lines are skipped.
fn read_feedback(path: &PathBuf, n: usize) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .map(|mut entry| {
            // The list shows what was reported; the snapshot is in the file.
            if let Some(obj) = entry.as_object_mut() {
                obj.remove("snapshot");
            }
            entry
        })
        .take(n)
        .collect()
}

async fn get_debug(State(state): State<Arc<DebugState>>) -> Json<Value> {
    let mut body = snapshot(&state);
    body["feedback"] = json!(read_feedback(&state.feedback, FEEDBACK_SHOWN));
    body["feedback_file"] = json!(state.feedback.display().to_string());
    Json(body)
}

async fn post_feedback(
    State(state): State<Arc<DebugState>>,
    Json(feedback): Json<Value>,
) -> Response {
    if !feedback.is_object() {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({ "error": "feedback must be a JSON object" })),
        )
            .into_response();
    }
    let snapshot = snapshot(&state);
    let entry = json!({
        "time": snapshot["time"],
        "feedback": feedback,
        "snapshot": snapshot,
    });
    let written = std::fs::create_dir_all(state.feedback.parent().unwrap_or(&PathBuf::from(".")))
        .and_then(|()| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&state.feedback)?;
            writeln!(file, "{entry}")
        });
    match written {
        Ok(()) => {
            tracing::info!("Debug feedback: {}", entry["feedback"]);
            (StatusCode::CREATED, Json(json!({ "saved": entry["time"] }))).into_response()
        }
        Err(e) => {
            tracing::error!(
                "Failed to save feedback to {}: {e}",
                state.feedback.display()
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::competition::test_support::sample_match;
    use crate::competition::{Event, Side};
    use crate::services::MatchStore;
    use crate::test_support::{TempDir, call};

    /// The debug API on a match with one goal for away, made by "test",
    /// and its feedback file.
    struct Fixture {
        app: Router,
        feedback: PathBuf,
        _dir: TempDir,
    }

    async fn fixture() -> Fixture {
        let store = MatchStore::in_memory();
        store.replace(Some(sample_match())).await;
        crate::services::match_store::ORIGIN
            .scope(
                "test".into(),
                store.apply(Event::Goal { side: Side::Away }, 0),
            )
            .await
            .unwrap();
        let dir = TempDir::new("debug");
        let feedback = dir.join("feedback.jsonl");
        let app = api(DebugState {
            overlay: OverlayFeed::new(store, "/nonexistent".into()),
            trackers: Trackers::default(),
            feedback: feedback.clone(),
        });
        Fixture {
            app,
            feedback,
            _dir: dir,
        }
    }

    fn report() -> Value {
        json!({ "home": { "goals": 0 }, "away": { "goals": 2 }, "note": "B scored twice" })
    }

    #[tokio::test]
    async fn shows_the_match_and_the_overlay() {
        let f = fixture().await;
        let (status, body) = call(&f.app, "GET", "/debug", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["match"]["away"]["goals"], 1);
        assert_eq!(body["overlay"]["sides_swapped"], false);
    }

    #[tokio::test]
    async fn shows_the_latest_changes_first_with_who_made_them() {
        let f = fixture().await;
        let (_, body) = call(&f.app, "GET", "/debug", None).await;
        let latest = &body["activity"][0];
        assert_eq!(latest["origin"], "test");
        assert_eq!(latest["action"][0]["type"], "goal");
        assert_eq!(latest["away"][0], 1, "goals afterwards");
        assert!(body["activity"][1]["action"]["new_match"].is_string());
    }

    #[tokio::test]
    async fn feedback_is_stored_with_a_snapshot() {
        let f = fixture().await;
        let (status, _) = call(&f.app, "POST", "/debug/feedback", Some(report())).await;
        assert_eq!(status, StatusCode::CREATED);
        let line = std::fs::read_to_string(&f.feedback).unwrap();
        let saved: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(saved["feedback"], report());
        assert_eq!(saved["snapshot"]["match"]["away"]["goals"], 1);
    }

    #[tokio::test]
    async fn feedback_is_listed_without_its_snapshot() {
        let f = fixture().await;
        call(&f.app, "POST", "/debug/feedback", Some(report())).await;
        let (_, body) = call(&f.app, "GET", "/debug", None).await;
        assert_eq!(body["feedback"][0]["feedback"]["note"], "B scored twice");
        assert!(body["feedback"][0].get("snapshot").is_none());
    }

    #[tokio::test]
    async fn feedback_must_be_an_object() {
        let f = fixture().await;
        let (status, _) = call(&f.app, "POST", "/debug/feedback", Some(json!([1, 2]))).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!f.feedback.exists());
    }
}
