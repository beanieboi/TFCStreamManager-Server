use super::Discipline;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tournament {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub disciplines: Vec<Discipline>,
    #[serde(default)]
    pub date: Option<DateTime<Utc>>,
    #[serde(default)]
    pub state: String,
    #[serde(default, rename = "numPlayers")]
    pub num_players: i32,
    #[serde(default, rename = "numTeams")]
    pub num_teams: i32,
}

impl std::fmt::Display for Tournament {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name)
    }
}

/// The part of `GET tournaments/{id}` that holds the match configurations
/// (https://tournament.app/manual/api/tournaments/get-tournaments-id/).
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TournamentDetails {
    disciplines: Vec<DisciplineDetails>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct DisciplineDetails {
    stages: Vec<Stage>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Stage {
    groups: Vec<Group>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Group {
    id: String,
    options: GroupOptions,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GroupOptions {
    match_configurations: Vec<MatchConfiguration>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MatchConfiguration {
    /// Won sets needed to win the match.
    num_sets: Option<u16>,
    draw: Option<bool>,
}

impl TournamentDetails {
    /// "Best of N" in a group. A match does not say which of several
    /// configurations it uses, so they have to agree. `None` as well for a
    /// single set and for matches that can end in a draw.
    pub fn best_of(&self, group_id: &str) -> Option<u16> {
        let group = self
            .disciplines
            .iter()
            .flat_map(|d| &d.stages)
            .flat_map(|s| &s.groups)
            .find(|g| g.id == group_id)?;
        let mut configurations = group.options.match_configurations.iter().map(|c| {
            c.num_sets
                .filter(|&sets| sets > 1 && c.draw != Some(true))
                .and_then(|sets| sets.checked_mul(2))
                .map(|twice| twice - 1)
        });
        let first = configurations.next()??;
        configurations
            .all(|other| other == Some(first))
            .then_some(first)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display() {
        let t = Tournament {
            id: "1".into(),
            name: "World Cup 2025".into(),
            disciplines: vec![],
            date: None,
            state: "running".into(),
            num_players: 16,
            num_teams: 8,
        };
        assert_eq!(t.to_string(), "World Cup 2025");
    }

    #[test]
    fn deserialize_from_api_json() {
        let json = r#"{
            "id": "abc",
            "name": "Test Tournament",
            "state": "running",
            "numPlayers": 32,
            "numTeams": 16,
            "disciplines": [
                {"_id": "d1", "shortName": "OS", "name": "Open Singles", "modes": ["se"], "entryType": "player"}
            ],
            "date": "2025-06-01T09:00:00Z"
        }"#;
        let t: Tournament = serde_json::from_str(json).unwrap();
        assert_eq!(t.id, "abc");
        assert_eq!(t.name, "Test Tournament");
        assert_eq!(t.num_players, 32);
        assert_eq!(t.num_teams, 16);
        assert_eq!(t.disciplines.len(), 1);
        assert_eq!(t.disciplines[0].short_name, "OS");
        assert!(t.date.is_some());
    }

    #[test]
    fn best_of_from_the_group_of_the_match() {
        let details: TournamentDetails = serde_json::from_str(
            r#"{"disciplines": [{"id": "d", "stages": [{"id": "s", "groups": [
                {"id": "three", "options": {"matchConfigurations": [{"numSets": 2, "draw": false}]}},
                {"id": "five", "options": {"matchConfigurations": [{"numSets": 3}, {"numSets": 3}]}},
                {"id": "mixed", "options": {"matchConfigurations": [{"numSets": 2}, {"numSets": 3}]}},
                {"id": "single", "options": {"matchConfigurations": [{"numSets": 1}]}},
                {"id": "draw", "options": {"matchConfigurations": [{"numSets": 2, "draw": true}]}},
                {"id": "bare"}
            ]}]}]}"#,
        )
        .unwrap();
        assert_eq!(details.best_of("three"), Some(3));
        assert_eq!(details.best_of("five"), Some(5));
        for group in ["mixed", "single", "draw", "bare", "unknown", ""] {
            assert_eq!(details.best_of(group), None, "{group}");
        }
    }

    #[test]
    fn deserialize_minimal() {
        let json = r#"{"id": "x", "name": "Minimal"}"#;
        let t: Tournament = serde_json::from_str(json).unwrap();
        assert_eq!(t.id, "x");
        assert!(t.disciplines.is_empty());
        assert_eq!(t.num_players, 0);
    }
}
