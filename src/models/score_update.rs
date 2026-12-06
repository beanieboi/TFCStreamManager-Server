use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreUpdate {
    #[serde(rename = "teamAScore")]
    pub team_a_score: Option<i32>,
    #[serde(rename = "teamBScore")]
    pub team_b_score: Option<i32>,
    #[serde(rename = "teamAName")]
    pub team_a_name: Option<String>,
    #[serde(rename = "teamBName")]
    pub team_b_name: Option<String>,
    #[serde(rename = "teamAPlayer")]
    pub team_a_player: Option<String>,
    #[serde(rename = "teamBPlayer")]
    pub team_b_player: Option<String>,
    #[serde(rename = "eventName")]
    pub event_name: Option<String>,
}
