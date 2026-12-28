use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Concurrency {
    #[default]
    Sequential,
    Parallel,
    Reject,
}

impl Concurrency {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sequential => "sequential",
            Self::Parallel => "parallel",
            Self::Reject => "reject",
        }
    }
}

pub struct Context {
    pub id: String,
    pub owner_id: String,
    pub initiator: String,
    pub concurrency: Concurrency,
}
