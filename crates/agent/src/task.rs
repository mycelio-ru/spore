use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub struct Request {
    pub require_approval: bool,
    pub limits: crate::limits::Overrides,
    pub message: Arc<inference::llm::Message>,
    #[serde(with = "crate::json_field")]
    pub metadata: Value,
    pub priority: i32,
    pub detached: bool,
    pub tools: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Created,
    Submitted,
    Working,
    Paused,
    InputRequired,
    ApprovalRequired,
    AuthRequired,
    Rejected,
    Expired,
    Completed,
    Failed,
    Canceled,
}

impl Status {
    pub fn waiting(self) -> bool {
        matches!(
            self,
            Self::InputRequired | Self::ApprovalRequired | Self::AuthRequired | Self::Paused
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Submitted => "submitted",
            Self::Working => "working",
            Self::Paused => "paused",
            Self::InputRequired => "inputRequired",
            Self::ApprovalRequired => "approvalRequired",
            Self::AuthRequired => "authRequired",
            Self::Rejected => "rejected",
            Self::Expired => "expired",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }
}

pub struct Task {
    pub limits: crate::limits::Limits,
    pub id: String,
    pub owner_id: String,
    pub initiator: String,
    pub context_id: String,
    pub parent_id: Option<String>,
    pub created_at: u64,
    pub request: Arc<Request>,
    pub tools: Vec<String>,
}
