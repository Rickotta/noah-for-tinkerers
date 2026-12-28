use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use super::*;

const ACTIVE_LIMIT: usize = 2;
const HISTORY_LIMIT: usize = 32;

pub(super) fn session_reports(root: &Path, session: &str) -> PathBuf {
    root.join(format!("session-{:x}", Sha256::digest(session.as_bytes())))
}

pub(super) struct Job {
    id: String,
    session: String,
    path: String,
    cancelled: AtomicBool,
    outcome: Mutex<Option<Value>>,
}

impl Job {
    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn cancellation(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub(super) fn finish(&self, result: Value) {
        if let Ok(mut outcome) = self.outcome.lock() {
            *outcome = Some(result);
        }
    }

    fn active(&self) -> bool {
        self.outcome.lock().is_ok_and(|value| value.is_none())
    }

    fn status(&self, cancel: bool) -> Result<Value> {
        let outcome = self
            .outcome
            .lock()
            .map_err(|_| anyhow::anyhow!("Diagnostic state unavailable"))?;
        if let Some(result) = outcome.as_ref() {
            let mut result = result.clone();
            result["job"] = json!(self.id);
            return Ok(result);
        }
        if cancel {
            self.cancelled.store(true, Ordering::Release);
        }
        Ok(json!({
            "status": if self.cancelled.load(Ordering::Acquire) {"cancellation_requested"} else {"in_progress"},
            "job":self.id,"launch":"unconfirmed","diagnosis":"not_evaluated"
        }))
    }
}

#[derive(Default)]
pub(crate) struct Jobs(Mutex<VecDeque<Arc<Job>>>);

impl Jobs {
    pub(super) fn reserve(&self, session: &str, path: &str) -> Result<Option<Arc<Job>>> {
        let mut jobs = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Diagnostic state unavailable"))?;
        let path = path.replace('\\', "/").to_lowercase();
        if jobs.iter().filter(|job| job.active()).count() >= ACTIVE_LIMIT
            || jobs.iter().any(|job| job.path == path && job.active())
        {
            return Ok(None);
        }
        if jobs.len() >= HISTORY_LIMIT {
            if let Some(index) = jobs.iter().position(|job| !job.active()) {
                jobs.remove(index);
            }
        }
        let job = Arc::new(Job {
            id: format!("diagnostic-{}", uuid::Uuid::new_v4().simple()),
            session: session.to_owned(),
            path,
            cancelled: AtomicBool::new(false),
            outcome: Mutex::new(None),
        });
        jobs.push_back(Arc::clone(&job));
        Ok(Some(job))
    }

    pub(super) fn remove(&self, id: &str) {
        if let Ok(mut jobs) = self.0.lock() {
            jobs.retain(|job| job.id != id);
        }
    }

    pub(crate) fn cancel_session(&self, session: &str) {
        if let Ok(jobs) = self.0.lock() {
            for job in jobs
                .iter()
                .filter(|job| job.session == session && job.active())
            {
                job.cancelled.store(true, Ordering::Release);
            }
        }
    }

    fn lookup(&self, session: &str, id: &str) -> Result<Option<Arc<Job>>> {
        let jobs = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Diagnostic state unavailable"))?;
        Ok(jobs
            .iter()
            .find(|job| job.session == session && job.id == id)
            .cloned())
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        if let Ok(jobs) = self.0.get_mut() {
            for job in jobs.iter() {
                job.cancelled.store(true, Ordering::Release);
            }
        }
    }
}

pub(super) struct Control(pub Arc<Jobs>);

#[async_trait]
impl Tool for Control {
    fn name(&self) -> &str {
        "external_tool_job"
    }

    fn description(&self) -> &str {
        "Check a diagnostic job or request its cancellation using the job ID. Check once per user turn. For pending results, report that the job is in progress without making a diagnosis."
    }

    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{
            "job":{"type":"string"},
            "action":{"type":"string","enum":["status","cancel"]}
        },"required":["job"],"additionalProperties":false})
    }

    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }

    fn safety_tier_for_input(&self, input: &Value) -> SafetyTier {
        if input["action"] == "cancel" {
            SafetyTier::SafeAction
        } else {
            SafetyTier::ReadOnly
        }
    }

    async fn execute(&self, _input: &Value) -> Result<ToolResult> {
        bail!("A diagnostic job requires a session")
    }

    async fn execute_in_session(&self, input: &Value, session_id: &str) -> Result<ToolResult> {
        let job_id = input["job"].as_str().context("Missing diagnostic job ID")?;
        let data = match self.0.lookup(session_id, job_id)? {
            Some(job) => job.status(input["action"] == "cancel")?,
            None => json!({"status":"job_unavailable"}),
        };
        Ok(ToolResult::read_only(data.to_string(), data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancellation_is_scoped_and_completion_releases_the_executable() {
        let jobs = Arc::new(Jobs::default());
        let job = jobs.reserve("a", "Nested/program.exe").unwrap().unwrap();
        assert!(jobs.reserve("b", r"NESTED\program.exe").unwrap().is_none());
        let control = Control(jobs.clone());
        let request = json!({"job":job.id(),"action":"cancel"});
        assert_eq!(
            control
                .execute_in_session(&request, "b")
                .await
                .unwrap()
                .data["status"],
            "job_unavailable"
        );
        jobs.cancel_session("b");
        assert!(!job.cancellation().load(Ordering::Acquire));
        assert_eq!(
            control
                .execute_in_session(&request, "a")
                .await
                .unwrap()
                .data["status"],
            "cancellation_requested"
        );
        assert!(job.cancellation().load(Ordering::Acquire));
        job.finish(json!({"status":"cancelled","launch":"started","diagnosis":"not_evaluated"}));
        assert_eq!(
            control
                .execute_in_session(&request, "a")
                .await
                .unwrap()
                .data["status"],
            "cancelled"
        );
        assert!(jobs.reserve("b", "Nested/program.exe").unwrap().is_some());
        assert_ne!(
            session_reports(Path::new("Reports"), "../case"),
            session_reports(Path::new("Reports"), "case")
        );
    }
}
