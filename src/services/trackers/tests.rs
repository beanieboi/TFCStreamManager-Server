use super::*;
use crate::competition::MatchFormat;
use crate::competition::test_support::frei;
use crate::test_support::call;

async fn post(app: &Router, body: serde_json::Value) -> StatusCode {
    call(app, "POST", "/trackers", Some(body)).await.0
}

fn full_report() -> serde_json::Value {
    json!({
        "id": "3f9a1c2b4d5e6f70",
        "name": "TrebleDroid_vanilla",
        "app_version": "0.1",
        "ip": "192.168.1.48",
        "debug_url": "http://192.168.1.48:8081/",
        "uptime_s": 1234,
        "battery": { "level": 87, "charging": true, "temperature_c": 31.5,
                     "plugged": true, "camera_off_until": 15 },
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
    let app = router(Trackers::default(), MatchStore::in_memory());
    assert_eq!(post(&app, full_report()).await, StatusCode::NO_CONTENT);

    let (status, body) = call(&app, "GET", "/trackers", None).await;
    assert_eq!(status, StatusCode::OK);
    let phone = &body[0];
    assert_eq!(body.as_array().unwrap().len(), 1);
    assert_eq!(phone["id"], "3f9a1c2b4d5e6f70");
    assert_eq!(phone["battery"]["level"], 87);
    assert_eq!(phone["battery"]["plugged"], true);
    assert_eq!(phone["battery"]["camera_off_until"], 15);
    assert_eq!(phone["reading"]["timeouts"], 1);
    assert_eq!(phone["camera"]["rotation"], 180);
    assert_eq!(phone["debug_url"], "http://192.168.1.48:8081/");
    let last_seen = phone["last_seen_s"].as_f64().unwrap();
    assert!((0.0..5.0).contains(&last_seen), "{last_seen}");
}

#[tokio::test]
async fn minimal_report_and_nulls_are_accepted() {
    let app = router(Trackers::default(), MatchStore::in_memory());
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
    // By name: the one without comes first.
    assert_eq!(body[0]["id"], "b");
    assert!(body[0]["reading"]["goals"].is_null());
    assert!(body[0]["counts_for"].is_null(), "no end, no side");
    assert_eq!(body[1]["name"], "Pixel");
    assert!(body[1]["battery"].is_null());
}

#[tokio::test]
async fn unknown_fields_are_ignored() {
    let app = router(Trackers::default(), MatchStore::in_memory());
    let mut report = full_report();
    report["thermal"] = json!({"state": "light"});
    report["battery"]["voltage_mv"] = json!(4100);
    assert_eq!(post(&app, report).await, StatusCode::NO_CONTENT);
    let (_, body) = call(&app, "GET", "/trackers", None).await;
    assert_eq!(
        body[0]["battery"]["level"], 87,
        "the known fields still count"
    );
    assert!(body[0].get("thermal").is_none());
}

#[tokio::test]
async fn missing_or_empty_id_is_422() {
    let app = router(Trackers::default(), MatchStore::in_memory());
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
    let app = router(Trackers::default(), MatchStore::in_memory());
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
    let store = MatchStore::in_memory();
    let new_match = || frei(MatchFormat::Sets {}, false);
    store.replace(Some(new_match())).await;
    let app = router(Trackers::default(), store.clone());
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
    use crate::competition::test_support::sample_match;
    let store = MatchStore::in_memory();
    store.replace(Some(sample_match())).await;
    let app = router(Trackers::default(), store.clone());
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
    use crate::competition::test_support::sample_match;
    let store = MatchStore::in_memory();
    store.replace(Some(sample_match())).await;
    let trackers = Trackers::default();
    let app = router(trackers.clone(), store.clone());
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
    use crate::competition::test_support::sample_match;
    let store = MatchStore::in_memory();
    store.replace(Some(sample_match())).await;
    let trackers = Trackers::default();
    // One report per phone: nothing steady yet, the match stays as it is
    // until the readings are taken.
    let app = router(trackers.clone(), store.clone());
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

#[tokio::test]
async fn a_team_counted_by_two_phones_takes_neither() {
    use crate::competition::test_support::sample_match;
    let store = MatchStore::in_memory();
    store.replace(Some(sample_match())).await;
    let app = router(Trackers::default(), store.clone());
    let home =
        |id: &str, goals: u32| json!({ "id": id, "side": "home", "reading": { "goals": goals } });
    let goals = || store.scoreboard().unwrap().home.score;

    post(&app, home("a", 2)).await;
    post(&app, home("a", 2)).await;
    assert_eq!(goals(), 2, "one phone counts");

    post(&app, home("b", 5)).await;
    post(&app, home("b", 5)).await;
    post(&app, home("a", 3)).await;
    post(&app, home("a", 3)).await;
    assert_eq!(goals(), 2, "two phones: neither");
}

#[tokio::test]
async fn readings_skip_a_team_counted_by_two_phones() {
    use crate::competition::test_support::sample_match;
    let store = MatchStore::in_memory();
    store.replace(Some(sample_match())).await;
    let trackers = Trackers::default();
    let app = router(trackers.clone(), MatchStore::in_memory());
    let phone = |id: &str, end: &str, goals: u32| json!({ "id": id, "table_end": end, "side": "home", "reading": { "goals": goals } });
    post(&app, phone("a", "A", 3)).await;
    post(&app, phone("b", "A", 1)).await;
    post(&app, phone("c", "B", 2)).await;

    take_readings(&trackers, &store).await;
    let sb = store.scoreboard().unwrap();
    assert_eq!((sb.home.score, sb.away.score), (0, 2));
}
