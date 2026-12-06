//! Helpers shared by the unit tests of several modules.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A fresh, empty folder under the system temp dir, removed when dropped:
/// also when the test fails. Unique per test, so tests run in parallel.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "tfc-test-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub fn path_buf(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads server-sent events from a response body, one at a time. Every
/// read fails the test after 2 s instead of hanging it.
pub struct SseReader {
    stream: axum::body::BodyDataStream,
    text: String,
}

impl SseReader {
    pub fn new(body: axum::body::Body) -> Self {
        Self {
            stream: body.into_data_stream(),
            text: String::new(),
        }
    }

    /// The next event's name and data; `None` when the stream ended.
    pub async fn next(&mut self) -> Option<(String, String)> {
        use futures_util::StreamExt;
        loop {
            if let Some(end) = self.text.find("\n\n") {
                let frame: String = self.text.drain(..end + 2).collect();
                let field = |name: &str| {
                    frame
                        .lines()
                        .find_map(|l| l.strip_prefix(name))
                        .map(str::to_owned)
                };
                if let (Some(event), Some(data)) = (field("event: "), field("data: ")) {
                    return Some((event, data));
                }
                continue; // a keep-alive comment
            }
            let chunk = tokio::time::timeout(std::time::Duration::from_secs(2), self.stream.next())
                .await
                .expect("an event within 2 s")?
                .unwrap();
            self.text.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    }
}

/// A JSON request; `body` is sent as is.
pub fn json_request(
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> axum::http::Request<axum::body::Body> {
    axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(body.map(|b| b.to_string().into()).unwrap_or_default())
        .unwrap()
}

/// Sends `request` and returns the status with the body as text.
pub async fn send_text(
    app: &axum::Router,
    request: axum::http::Request<axum::body::Body>,
) -> (axum::http::StatusCode, String) {
    use tower::ServiceExt;
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

/// A page or file: GET `uri`, the body as text.
pub async fn get_text(app: &axum::Router, uri: &str) -> (axum::http::StatusCode, String) {
    send_text(app, json_request("GET", uri, None)).await
}

/// Sends `request` and returns the status with the body as JSON (`null`
/// when it is none).
pub async fn send(
    app: &axum::Router,
    request: axum::http::Request<axum::body::Body>,
) -> (axum::http::StatusCode, serde_json::Value) {
    let (status, text) = send_text(app, request).await;
    (status, serde_json::from_str(&text).unwrap_or_default())
}

/// [`send`] of a [`json_request`].
pub async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (axum::http::StatusCode, serde_json::Value) {
    send(app, json_request(method, uri, body)).await
}

/// The match services on `store`, with an MTFV client that reaches nothing.
pub fn match_services(store: crate::services::MatchStore) -> crate::services::MatchServices {
    crate::services::MatchServices {
        store,
        mtfv: std::sync::Arc::new(
            crate::mtfv::MtfvClient::with_base_url("http://127.0.0.1:9").unwrap(),
        ),
        settings: Default::default(),
        trackers: Default::default(),
    }
}

/// `future`'s output, or a failed test after 2 s instead of a hanging one.
pub async fn within_2s<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(std::time::Duration::from_secs(2), future)
        .await
        .expect("done within 2 s")
}
