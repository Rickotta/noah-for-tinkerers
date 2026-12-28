use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;

use crate::types::{SafetyTier, ToolResult};

/// A local operation resolved from model input before requesting consent.
pub struct PreparedExecution {
    pub parameters: Value,
    pub approval_key: Option<String>,
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn input_schema(&self) -> Value;
    fn safety_tier(&self) -> SafetyTier;

    /// Determine the safety tier based on the specific input.
    /// Override this to implement input-dependent safety checks (e.g.,
    /// auto-approve safe shell commands but block dangerous ones).
    fn safety_tier_for_input(&self, _input: &Value) -> SafetyTier {
        self.safety_tier()
    }

    async fn prepare_execution(&self, _input: &Value) -> Result<Option<PreparedExecution>> {
        Ok(None)
    }

    async fn execute(&self, input: &Value) -> Result<ToolResult>;
}
