//! What a phone reports, and its status as listed.

use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::time::Duration;

use super::OFFLINE_AFTER;
use crate::competition::Side;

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
    /// On external power. False: on battery, the camera goes off after a
    /// minute and the phone shuts down below 70 %.
    pub plugged: Option<bool>,
    /// Set while the battery is too low to track: the level at which the
    /// camera comes back on. The phone charges first and reads nothing.
    pub camera_off_until: Option<u8>,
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
