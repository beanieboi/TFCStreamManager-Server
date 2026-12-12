use anyhow::{Context, Result};
use reqwest::{Client, header};
use serde::de::DeserializeOwned;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::SettingsService;
use super::table_monitor::KickertoolSource;
use crate::models::{CHECK_IN, Match, PaginatedResponse, Table, Tournament, TournamentDetails};

const BASE_URL: &str = "https://api.tournament.io/v1/public/";

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("The Kickertool API key is invalid or expired.")]
    Unauthorized,
    #[error("The Kickertool API key does not have access to this resource.")]
    Forbidden,
    #[error("API request failed with status {status}: {body}")]
    RequestFailed {
        status: reqwest::StatusCode,
        body: String,
    },
}

pub struct KickertoolApiService {
    client: Client,
    api_key: Arc<RwLock<Option<String>>>,
}

impl KickertoolApiService {
    fn status_error(status: reqwest::StatusCode, body: String) -> ApiError {
        match status {
            reqwest::StatusCode::UNAUTHORIZED => ApiError::Unauthorized,
            reqwest::StatusCode::FORBIDDEN => ApiError::Forbidden,
            _ => ApiError::RequestFailed { status, body },
        }
    }

    pub fn new(settings_service: Arc<SettingsService>) -> Result<Self> {
        let api_key = settings_service.load_api_key();

        let mut headers = header::HeaderMap::new();
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );

        let client = Client::builder().default_headers(headers).build()?;

        Ok(Self {
            client,
            api_key: Arc::new(RwLock::new(api_key)),
        })
    }

    pub async fn update_api_key(&self, api_key: String) {
        let mut key = self.api_key.write().await;
        if api_key.is_empty() {
            *key = None;
        } else {
            *key = Some(api_key);
        }
    }

    async fn get_auth_header(&self) -> Option<String> {
        self.api_key.read().await.clone()
    }

    /// The body of a successful GET of `endpoint`.
    async fn get_text(&self, endpoint: &str) -> Result<String> {
        let mut request = self.client.get(format!("{BASE_URL}{endpoint}"));
        if let Some(api_key) = self.get_auth_header().await {
            request = request.bearer_auth(api_key);
        }
        let response = request.send().await.context("Failed to send request")?;
        let status = response.status();
        if !status.is_success() {
            let error_text = response.text().await.unwrap_or_default();
            anyhow::bail!(Self::status_error(status, error_text));
        }
        Ok(response.text().await?)
    }

    async fn get<T: DeserializeOwned>(&self, endpoint: &str) -> Result<T> {
        let text = self.get_text(endpoint).await?;
        serde_json::from_str(&text).context("Failed to parse response")
    }

    async fn get_all_paginated<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        page_size: usize,
    ) -> Result<Vec<T>> {
        let separator = if endpoint.contains('?') { "&" } else { "?" };
        read_pages(page_size, |offset| {
            let page = format!("{endpoint}{separator}limit={page_size}&offset={offset}");
            async move { self.get_text(&page).await }
        })
        .await
        .with_context(|| format!("Failed to read the pages of {endpoint}"))
    }

    pub async fn load_tournaments_with_tables(
        &self,
    ) -> Result<(
        Vec<Tournament>,
        std::collections::HashMap<String, Vec<Table>>,
    )> {
        let tournaments = selectable(
            self.get_all_paginated::<Tournament>("tournaments", 50)
                .await?,
        );

        let mut all_tables = std::collections::HashMap::new();
        for tournament in &tournaments {
            if let Ok(tournament_tables) = self
                .get::<Vec<Table>>(&format!("tournaments/{}/courts", tournament.id))
                .await
            {
                let mut sorted = tournament_tables;
                sorted.sort_by_key(|t| t.number);
                all_tables.insert(tournament.id.clone(), sorted);
            }
        }

        Ok((tournaments, all_tables))
    }
}

/// The states of the tournaments to choose from: check-in and ready as well,
/// so that the table can be set up before the first match.
const SELECTABLE_STATES: [&str; 3] = [CHECK_IN, "ready", "running"];

/// The tournaments being played or about to start. None of them is an empty
/// list, not all tournaments.
fn selectable(tournaments: Vec<Tournament>) -> Vec<Tournament> {
    tournaments
        .into_iter()
        .filter(|t| SELECTABLE_STATES.contains(&t.state.as_str()))
        .collect()
}

/// More pages than any list of tournaments has: a server that ignores the
/// offset must not keep the loop going.
const MAX_PAGES: usize = 100;

/// Reads a list page by page. `fetch` gets the offset and returns the page:
/// a plain array, or `{"data": [...], "totalCount": n}`. The list ends with
/// a page shorter than `page_size`, or once `totalCount` items are read.
async fn read_pages<T, F, Fut>(page_size: usize, mut fetch: F) -> Result<Vec<T>>
where
    T: DeserializeOwned,
    F: FnMut(usize) -> Fut,
    Fut: Future<Output = Result<String>>,
{
    let mut items = Vec::new();
    for _ in 0..MAX_PAGES {
        let text = fetch(items.len()).await?;
        let (page, total): (Vec<T>, usize) = if text.trim_start().starts_with('[') {
            (serde_json::from_str(&text)?, 0)
        } else {
            let page: PaginatedResponse<Vec<T>> = serde_json::from_str(&text)?;
            (page.data, page.total_count)
        };
        let short = page.len() < page_size.max(1);
        items.extend(page);
        if short || (total > 0 && items.len() >= total) {
            return Ok(items);
        }
    }
    anyhow::bail!("more than {MAX_PAGES} pages")
}

impl KickertoolSource for KickertoolApiService {
    async fn table(&self, tournament: &str, table: &str) -> Result<Table> {
        self.get(&format!("tournaments/{tournament}/courts/{table}"))
            .await
    }

    async fn match_data(&self, tournament: &str, id: &str) -> Result<Match> {
        self.get(&format!("tournaments/{tournament}/matches/{id}"))
            .await
    }

    async fn details(&self, tournament: &str) -> Result<TournamentDetails> {
        self.get(&format!("tournaments/{tournament}")).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Serves `pages` in order and records the offsets asked for.
    async fn read(pages: &[&str], page_size: usize) -> (Result<Vec<u32>>, Vec<usize>) {
        let offsets = RefCell::new(Vec::new());
        let result = read_pages(page_size, |offset| {
            let n = offsets.borrow().len();
            offsets.borrow_mut().push(offset);
            let page = pages.get(n).map(|p| p.to_string());
            async move { page.ok_or_else(|| anyhow::anyhow!("no page {n}")) }
        })
        .await;
        (result, offsets.into_inner())
    }

    #[tokio::test]
    async fn pages_until_the_total_is_read() {
        let (items, offsets) = read(
            &[
                r#"{"data": [1, 2], "totalCount": 4}"#,
                r#"{"data": [3, 4], "totalCount": 4}"#,
            ],
            2,
        )
        .await;
        assert_eq!(items.unwrap(), [1, 2, 3, 4]);
        assert_eq!(offsets, [0, 2]);
    }

    /// Without `limit` and `offset` in the answer, the old loop never ended.
    #[tokio::test]
    async fn pages_without_limit_and_offset_end() {
        let (items, _) = read(
            &[
                r#"{"data": [1, 2], "totalCount": 3}"#,
                r#"{"data": [3], "totalCount": 3}"#,
            ],
            2,
        )
        .await;
        assert_eq!(items.unwrap(), [1, 2, 3]);
    }

    #[tokio::test]
    async fn a_short_page_ends_the_list_without_a_total() {
        let (items, offsets) = read(&["[1, 2]", "[3]"], 2).await;
        assert_eq!(items.unwrap(), [1, 2, 3]);
        assert_eq!(offsets, [0, 2]);
        let (items, offsets) = read(&["[1, 2]", "[]"], 2).await;
        assert_eq!(items.unwrap(), [1, 2]);
        assert_eq!(offsets.len(), 2);
    }

    #[tokio::test]
    async fn a_server_ignoring_the_offset_is_stopped() {
        let full = r#"{"data": [1, 2]}"#;
        let (items, offsets) = read(&[full; MAX_PAGES + 1], 2).await;
        assert!(items.is_err());
        assert_eq!(offsets.len(), MAX_PAGES);
    }

    #[test]
    fn only_running_and_starting_tournaments_are_listed() {
        let tournament = |id: &str, state: &str| -> Tournament {
            serde_json::from_value(serde_json::json!({"id": id, "name": id, "state": state}))
                .unwrap()
        };
        let all = vec![
            tournament("old", "finished"),
            tournament("now", "running"),
            tournament("starting", "ready"),
            tournament("arriving", "check-in"),
            tournament("open", "pre-registration"),
            tournament("soon", "planned"),
            tournament("off", "cancelled"),
        ];
        let ids: Vec<_> = selectable(all).into_iter().map(|t| t.id).collect();
        assert_eq!(ids, ["now", "starting", "arriving"]);
        assert!(selectable(vec![tournament("old", "finished")]).is_empty());
    }

    #[tokio::test]
    async fn a_failed_page_fails_the_list() {
        let (items, _) = read(&[r#"{"data": [1, 2], "totalCount": 9}"#], 2).await;
        assert!(items.is_err());
    }
}
