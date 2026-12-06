use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Table {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub number: i32,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "currentMatchId")]
    pub current_match_id: Option<String>,
}

impl std::fmt::Display for Table {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.name.is_empty() {
            write!(f, "Table {}", self.number)
        } else {
            write!(f, "{}", self.name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_with_name() {
        let t = Table {
            name: "Main Table".into(),
            number: 1,
            ..Default::default()
        };
        assert_eq!(t.to_string(), "Main Table");
    }

    #[test]
    fn display_without_name() {
        let t = Table {
            name: String::new(),
            number: 3,
            ..Default::default()
        };
        assert_eq!(t.to_string(), "Table 3");
    }

    #[test]
    fn reads_the_api_field_names() {
        let json = r#"{"id": "t1", "number": 2, "name": "Finals", "currentMatchId": "m1"}"#;
        let t: Table = serde_json::from_str(json).unwrap();
        assert_eq!(t.id, "t1");
        assert_eq!(t.number, 2);
        assert_eq!(t.name, "Finals");
        assert_eq!(t.current_match_id, Some("m1".into()));
    }
}
