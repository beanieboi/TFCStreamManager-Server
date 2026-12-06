use serde::Deserialize;

/// A page of a list from tournament.io. `limit` and `offset` are not read:
/// they are what was asked for, and the API may leave them out.
#[derive(Debug, Deserialize)]
pub struct PaginatedResponse<T> {
    pub data: T,
    /// 0 when absent: unknown.
    #[serde(default, rename = "totalCount")]
    pub total_count: usize,
}
