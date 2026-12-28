use std::{
    io,
    ptr::null,
    time::{Duration, Instant},
};

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use noah_tools::{ChangeRecord, PreparedExecution, SafetyTier, Tool, ToolResult};
use serde_json::{json, Value};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_PAUSED,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
};

const SPOOLER: &[u16] = &[83, 112, 111, 111, 108, 101, 114, 0];
const WAIT: Duration = Duration::from_secs(20);

struct ServiceHandle(SC_HANDLE);

impl ServiceHandle {
    fn new(handle: SC_HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn spooler(access: u32) -> io::Result<Self> {
        let manager = Self::new(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) })?;
        Self::new(unsafe { OpenServiceW(manager.0, SPOOLER.as_ptr(), access) })
    }

    fn state(&self) -> io::Result<u32> {
        let mut status = SERVICE_STATUS::default();
        checked(unsafe { QueryServiceStatus(self.0, &mut status) })?;
        Ok(status.dwCurrentState)
    }

    fn wait_for(&self, expected: u32, pending: u32) -> io::Result<bool> {
        let started = Instant::now();
        loop {
            let state = self.state()?;
            if state == expected {
                return Ok(true);
            }
            if state != pending || started.elapsed() >= WAIT {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    fn stop(&self) -> io::Result<()> {
        let mut status = SERVICE_STATUS::default();
        checked(unsafe { ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) })
    }

    fn start(&self) -> io::Result<()> {
        checked(unsafe { StartServiceW(self.0, 0, null()) })
    }
}

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn state_name(value: u32) -> &'static str {
    match value {
        SERVICE_RUNNING => "running",
        SERVICE_STOPPED => "stopped",
        SERVICE_PAUSED => "paused",
        SERVICE_START_PENDING | SERVICE_STOP_PENDING => "pending",
        _ => "unknown",
    }
}

fn status() -> io::Result<u32> {
    ServiceHandle::spooler(SERVICE_QUERY_STATUS)?.state()
}

fn schema() -> Value {
    json!({"type":"object","properties":{},"additionalProperties":false})
}

fn no_args(input: &Value) -> Result<()> {
    ensure!(
        input.as_object().is_some_and(|fields| fields.is_empty()),
        "Expected empty arguments"
    );
    Ok(())
}

pub(super) struct SpoolerStatus;

#[async_trait]
impl Tool for SpoolerStatus {
    fn name(&self) -> &str {
        "win_spooler_status"
    }
    fn description(&self) -> &str {
        "Read the native Windows Print Spooler service state. Does not read print jobs, printer or document names. Repeat after a repair and ask the user to test printing."
    }
    fn input_schema(&self) -> Value {
        schema()
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }
    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        no_args(input)?;
        let state = tokio::task::spawn_blocking(status).await?;
        let data = match state {
            Ok(state) => json!({"status":"observed","service":"Spooler","state":state_name(state)}),
            Err(error) => {
                json!({"status":"unavailable","service":"Spooler","windows_error":error.raw_os_error()})
            }
        };
        Ok(ToolResult::read_only(data.to_string(), data))
    }
}

pub(super) struct RestartSpooler;

#[async_trait]
impl Tool for RestartSpooler {
    fn name(&self) -> &str {
        "win_restart_spooler"
    }
    fn description(&self) -> &str {
        "With explicit approval, start or restart the Windows Print Spooler. Restarting may interrupt active print jobs. Check win_spooler_status before and after the operation."
    }
    fn input_schema(&self) -> Value {
        schema()
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::NeedsApproval
    }
    async fn prepare_execution(&self, input: &Value) -> Result<Option<PreparedExecution>> {
        no_args(input)?;
        let state = tokio::task::spawn_blocking(status).await??;
        ensure!(
            matches!(state, SERVICE_RUNNING | SERVICE_STOPPED),
            "The spooler is not ready for a start or restart"
        );
        Ok(Some(PreparedExecution {
            parameters: json!({"service":"Spooler","observed_state":state_name(state),
                "operation":if state == SERVICE_RUNNING {"restart"} else {"start"}}),
            previously_approved: false,
        }))
    }
    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        let expected = match input["observed_state"]
            .as_str()
            .context("Missing approved spooler state")?
        {
            "running" => SERVICE_RUNNING,
            "stopped" => SERVICE_STOPPED,
            _ => anyhow::bail!("Invalid approved spooler state"),
        };
        tokio::task::spawn_blocking(move || Ok(run_repair(expected))).await?
    }
}

fn run_repair(expected: u32) -> ToolResult {
    let mut changed = false;
    let operation = || -> io::Result<&'static str> {
        let service = ServiceHandle::spooler(SERVICE_QUERY_STATUS | SERVICE_STOP | SERVICE_START)?;
        if service.state()? != expected {
            return Ok("state_changed");
        }
        if expected == SERVICE_RUNNING {
            service.stop()?;
            changed = true;
            if !service.wait_for(SERVICE_STOPPED, SERVICE_STOP_PENDING)? {
                return Ok("stop_unconfirmed");
            }
        }
        service.start()?;
        changed = true;
        if service.wait_for(SERVICE_RUNNING, SERVICE_START_PENDING)? {
            Ok("running_after_change")
        } else {
            Ok("start_unconfirmed")
        }
    };
    let mut operation = operation;
    let data = match operation() {
        Ok(status) => json!({"status":status,"service":"Spooler","printing_verified":false}),
        Err(error) => json!({"status":if changed {"repair_incomplete"} else {"repair_failed"},
            "service":"Spooler","printing_verified":false,"windows_error":error.raw_os_error()}),
    };
    let changes = if changed {
        vec![ChangeRecord {
            description: "Requested a state change to the Windows Print Spooler".into(),
            undo_tool: String::new(),
            undo_input: Value::Null,
        }]
    } else {
        Vec::new()
    };
    ToolResult::with_changes(data.to_string(), data, changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spooler_observation_is_separate_from_a_repair_and_filters_metadata() {
        let data = SpoolerStatus.execute(&json!({})).await.unwrap();
        assert!(data.changes.is_empty());
        assert_eq!(data.data["service"], "Spooler");
        match data.data["status"].as_str() {
            Some("observed") => assert!(data.data["state"].is_string()),
            Some("unavailable") => assert!(data.data["windows_error"].is_number()),
            other => panic!("Unexpected spooler status: {other:?}"),
        }
        assert!(RestartSpooler.execute(&json!({})).await.is_err());
        assert_eq!(RestartSpooler.safety_tier(), SafetyTier::NeedsApproval);
    }
}
