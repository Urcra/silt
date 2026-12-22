//! Version one of the local automation protocol. Operation IDs are unique across
//! creates and prompts. A dispatch ID identifies an assignment across reminders.
use crate::{Client, Error};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
pub use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Create {
    pub workspace: String,
    pub agent: String,
    pub title: Option<String>,
    pub settings: BTreeMap<String, String>,
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Operation {
    Create(Create),
    Prompt { thread: String, dispatch: Uuid, text: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Sent,
    Started,
    Queued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Plan,
    Prepare,
    Start,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Outcome {
    Unknown,
    Created { thread: String },
    Delivered { thread: String, dispatch: Uuid, run: Uuid, disposition: Delivery },
    Rejected { thread: Option<String>, phase: Phase, startup: Option<silt_proto::StartErrorKind>, diagnostic: String },
    Conflict,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Receipt {
    pub operation: Uuid,
    pub result: Outcome,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub workspace_id: String,
    pub thread_id: String,
    pub dispatch_id: Uuid,
    pub run_id: Uuid,
}

impl Client {
    pub async fn create_unprompted(&self, operation: Uuid, spec: Create) -> Result<Receipt, Error> {
        self.execute(operation, Operation::Create(spec)).await
    }

    pub async fn prompt(&self, thread: &str, dispatch: Uuid, operation: Uuid, text: &str) -> Result<Receipt, Error> {
        self.execute(operation, Operation::Prompt { thread: thread.into(), dispatch, text: text.into() }).await
    }

    /// A possibly delivered request is reconciled by ID. No automatic retries.
    pub async fn execute(&self, operation: Uuid, work: Operation) -> Result<Receipt, Error> {
        if !self.automation {
            return Err(Error::Unsupported);
        }
        let mut started = false;
        match self.exchange(json!({"request":"automation_execute","operation":operation,"work":work}), &mut started).await {
            Ok(result) => Ok(Receipt { operation, result }),
            Err(err) if !started => Err(err),
            Err(_) => Ok(Receipt { operation, result: Outcome::Unknown }),
        }
    }

    pub async fn reconcile(&self, operation: Uuid) -> Result<Receipt, Error> {
        if !self.automation {
            return Err(Error::Unsupported);
        }
        let result = self.call(json!({"request":"automation_receipt","operation":operation})).await?;
        Ok(Receipt { operation, result })
    }
    pub async fn dispatch(&self, dispatch: Uuid) -> Result<Option<Binding>, Error> {
        if !self.automation {
            return Err(Error::Unsupported);
        }
        self.call(json!({"request":"automation_binding","dispatch":dispatch})).await
    }
    pub fn supports_automation(&self) -> bool {
        self.automation
    }
}
