use std::sync::{atomic::AtomicBool, Arc};

use super::*;

pub(crate) const NAME: &str = "external_tool_run";
const CPU_Z_ID: &str = "cpu-z";
const CPU_Z_EXE: &str = "cpuz_x64.exe";
const CPU_Z_OPERATION: &str = "cpu_summary";
const CPU_Z_MAX_IMAGE: u64 = 16 * 1024 * 1024;
// A successful Windows qualification is required before adding a publisher build.
const CPU_Z_QUALIFIED_SHA256: &[&str] = &[];
// CPU-Z supports a driver-free pass, relying on unprivileged CPU instructions
// and the Windows APIs permitted by the container.
const CPU_Z_INI: &[u8] = b"[CPU-Z]\r\nCheckUpdates=0\r\nDMI=0\r\nPCI=0\r\nSensor=0\r\nSMBus=0\r\nSPD=0\r\nDisplay=0\r\nUseDisplayAPI=0\r\n";

pub(crate) fn register(
    router: &mut crate::agent::tool_router::ToolRouter,
    catalog: Arc<Catalog>,
    cancelled: Arc<AtomicBool>,
) {
    if !CPU_Z_QUALIFIED_SHA256.is_empty() {
        router.register(Box::new(ExternalRunner {
            catalog,
            cancelled,
            qualified: CPU_Z_QUALIFIED_SHA256,
        }));
    }
}

struct ExternalRunner {
    catalog: Arc<Catalog>,
    cancelled: Arc<AtomicBool>,
    qualified: &'static [&'static str],
}

fn valid_operation(input: &Value) -> bool {
    input.as_object().is_some_and(|fields| fields.len() == 2)
        && input["name"] == CPU_Z_ID
        && input["operation"] == CPU_Z_OPERATION
}

fn clean_result(status: &'static str, metrics: Option<Value>) -> ToolResult {
    let mut result = json!({"tool": CPU_Z_ID, "operation": CPU_Z_OPERATION, "status": status});
    if let Some(metrics) = metrics {
        result["metrics"] = metrics;
    }
    ToolResult::read_only(result.to_string(), result)
}

fn approved_cpu_z(catalog: &Catalog, qualified: &[&str]) -> Result<Option<Vec<u8>>> {
    let mut candidates = catalog.manifests().into_iter().filter(|manifest| {
        manifest
            .executable
            .rsplit('/')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case(CPU_Z_EXE))
            && qualified
                .iter()
                .any(|digest| digest.eq_ignore_ascii_case(&manifest.sha256))
    });
    let Some(manifest) = candidates.next() else {
        return Ok(None);
    };
    ensure!(
        candidates.all(|other| other.executable == manifest.executable),
        "Ambiguous reviewed CPU-Z copies"
    );
    // Read exactly once under the Windows file handle restrictions and hash
    // those bytes. The runner stages the verified snapshot, never reopens Tools.
    let path = catalog.root.join("Tools").join(manifest.executable);
    let image = read_bounded(&path, CPU_Z_MAX_IMAGE)?;
    ensure!(
        format!("{:x}", Sha256::digest(&image)).eq_ignore_ascii_case(&manifest.sha256),
        "Reviewed image changed"
    );
    Ok(Some(image))
}

#[async_trait]
impl Tool for ExternalRunner {
    fn name(&self) -> &str {
        NAME
    }

    fn description(&self) -> &str {
        "Run a reviewed CPU-Z x64 build in isolation and return numeric CPU metrics. Requires explicit approval."
    }

    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"name":{"type":"string","enum":[CPU_Z_ID]},"operation":{"type":"string","enum":[CPU_Z_OPERATION]}},"required":["name","operation"],"additionalProperties":false})
    }

    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::NeedsApproval
    }

    fn safety_tier_for_input(&self, input: &Value) -> SafetyTier {
        if valid_operation(input) {
            SafetyTier::NeedsApproval
        } else {
            SafetyTier::ReadOnly
        }
    }

    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        if !valid_operation(input) {
            return Ok(clean_result("unsupported_operation", None));
        }
        let catalog = Arc::clone(&self.catalog);
        let cancelled = Arc::clone(&self.cancelled);
        let qualified = self.qualified;
        let result = tokio::task::spawn_blocking(move || {
            let image = match approved_cpu_z(&catalog, qualified) {
                Ok(Some(image)) => image,
                Ok(None) => return clean_result("qualified_image_required", None),
                Err(_) => return clean_result("identity_invalid", None),
            };
            let report = match windows_runner::run(&image, CPU_Z_INI, &cancelled) {
                Ok(report) => report,
                Err(_) => return clean_result("confined_run_failed", None),
            };
            let Some(adapter) = ADAPTERS.iter().find(|adapter| adapter.id == CPU_Z_ID) else {
                return clean_result("unsupported_operation", None);
            };
            match report_metrics(adapter, &report) {
                Ok(metrics) => clean_result("completed", Some(metrics)),
                Err(_) => clean_result("report_unavailable", None),
            }
        })
        .await;
        Ok(result.unwrap_or_else(|_| clean_result("confined_run_failed", None)))
    }
}

#[cfg(test)]
pub(crate) fn register_lab_tool(
    router: &mut crate::agent::tool_router::ToolRouter,
    cancelled: Arc<AtomicBool>,
) -> (tempfile::TempDir, Portable) {
    let path = std::env::var_os("NOAH_CPUZ_LAB").expect("The lab script must supply CPU-Z");
    let (root, portable, catalog) = super::tests::test_case();
    let image = fs::read(&path).unwrap();
    let digest = format!("{:x}", Sha256::digest(&image));
    fs::write(root.path().join("Tools").join(CPU_Z_EXE), &image).unwrap();
    catalog.approve_identity(CPU_Z_EXE, &digest, "lab").unwrap();
    let digest = Box::leak(digest.into_boxed_str());
    let qualified = Box::leak(Box::new([&*digest]));
    router.register(Box::new(ExternalRunner {
        catalog,
        cancelled,
        qualified,
    }));
    (root, portable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cpu_profile_accepts_only_the_fixed_operation() {
        assert!(valid_operation(
            &json!({"name":"cpu-z","operation":"cpu_summary"})
        ));
        for input in [
            json!({"name":"cpu-z","operation":"cpu_summary","args":"-html"}),
            json!({"name":"cpu-z","operation":"cpu_summary","path":"C:/example.exe"}),
            json!({"name":"crystaldiskinfo","operation":"cpu_summary"}),
            json!({"name":"cpu-z","operation":"benchmark"}),
        ] {
            assert!(!valid_operation(&input));
        }
    }

    #[tokio::test]
    #[ignore = "requires a verified official CPU-Z x64 build and Windows LPAC"]
    async fn cpu_z_writes_a_real_report_through_the_tool() {
        let path = std::env::var_os("NOAH_CPUZ_LAB").expect("The lab script must supply CPU-Z");
        let (root, _, catalog) = super::super::tests::test_case();
        let image = fs::read(&path).unwrap();
        let digest = format!("{:x}", Sha256::digest(&image));
        fs::write(root.path().join("Tools").join(CPU_Z_EXE), &image).unwrap();
        catalog.approve_identity(CPU_Z_EXE, &digest, "lab").unwrap();
        let raw_report = windows_runner::run(&image, CPU_Z_INI, &AtomicBool::new(false));
        let metrics = report_metrics(
            ADAPTERS
                .iter()
                .find(|adapter| adapter.id == CPU_Z_ID)
                .unwrap(),
            &raw_report.expect("CPU-Z must create its report inside LPAC"),
        )
        .expect("report format must match the CPU-Z parser");
        assert!(metrics["cores"].as_f64().unwrap() > 0.0);
        let digest = Box::leak(digest.into_boxed_str());
        let qualified = Box::leak(Box::new([&*digest]));
        let tool = ExternalRunner {
            catalog,
            cancelled: Arc::new(AtomicBool::new(false)),
            qualified,
        };
        let input = json!({"name":CPU_Z_ID,"operation":CPU_Z_OPERATION});
        assert_eq!(
            tool.safety_tier_for_input(&input),
            SafetyTier::NeedsApproval
        );
        let result = tool.execute(&input).await.unwrap();
        assert_eq!(result.data["status"], "completed");
        assert_eq!(result.data["metrics"], metrics);
    }
}
