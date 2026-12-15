use serde::{Deserialize, Serialize};

/// How much review a suggested fix needs (§17.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Applicability {
    Safe,
    Review,
    Placeholder,
}
