use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

use super::*;
use noah_tools::PreparedExecution;

pub(crate) fn register(
    router: &mut crate::agent::tool_router::ToolRouter,
    catalog: Arc<Catalog>,
    reports: PathBuf,
    db: Arc<tokio::sync::Mutex<rusqlite::Connection>>,
    jobs: Arc<super::jobs::Jobs>,
) {
    router.register(Box::new(Inventory(Arc::clone(&catalog))));
    router.register(Box::new(super::profiles::DocumentedOptions(Arc::clone(
        &catalog,
    ))));
    router.register(Box::new(super::profiles::Propose(Arc::clone(&catalog))));
    router.register(Box::new(super::profiles::Activate(Arc::clone(&catalog))));
    router.register(Box::new(Import(Arc::clone(&catalog))));
    router.register(Box::new(EvidenceReader(reports.clone())));
    router.register(Box::new(super::jobs::Control(Arc::clone(&jobs))));
    router.register(Box::new(Runner {
        catalog,
        reports,
        jobs,
        db,
    }));
}

struct EvidenceReader(PathBuf);

fn evidence_page(
    reports: &Path,
    capture: &str,
    source: &str,
    metric: Option<&str>,
    offset: usize,
) -> Result<Value> {
    ensure!(
        capture
            .strip_prefix("diagnostic-")
            .is_some_and(|id| id.len() == 32
                && id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))),
        "Invalid diagnostic capture"
    );
    let folder = reports.join(capture);
    let _guard = lock_directories(&folder)?;
    let (format, bytes) = match source {
        "stdout" | "stderr" => {
            let bytes = read_bounded(
                &folder.join(format!("{source}.txt")),
                windows_runner::CAPTURE_LIMIT,
            )?;
            (super::report_analysis::detect(&bytes), bytes)
        }
        "report" => ["txt", "json", "csv", "xml", "html", "htm"]
            .into_iter()
            .find_map(|format| {
                read_bounded(
                    &folder.join(format!("report.{format}")),
                    windows_runner::CAPTURE_LIMIT,
                )
                .ok()
                .map(|bytes| (format, bytes))
            })
            .context("No captured report")?,
        _ => anyhow::bail!("Invalid evidence source"),
    };
    let mut data = super::report_analysis::analyze(format, &bytes)?.page(metric, offset, 12);
    data["capture"] = json!(capture);
    data["source"] = json!(source);
    Ok(data)
}

#[async_trait]
impl Tool for EvidenceReader {
    fn name(&self) -> &str {
        "external_tool_evidence"
    }

    fn description(&self) -> &str {
        "Read filtered diagnostic measurements from a capture. Use next_offset for more or metric to filter. Device numbers are local to each source."
    }

    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{
            "capture":{"type":"string"},
            "source":{"type":"string","enum":["stdout","stderr","report"]},
            "metric":{"type":"string"},
            "offset":{"type":"integer","minimum":0}
        },"required":["capture","source"],"additionalProperties":false})
    }

    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }

    async fn execute(&self, _input: &Value) -> Result<ToolResult> {
        anyhow::bail!("Evidence requires a diagnostic session")
    }

    async fn execute_in_session(&self, input: &Value, session_id: &str) -> Result<ToolResult> {
        let capture = input["capture"]
            .as_str()
            .context("Missing capture")?
            .to_owned();
        let source = input["source"]
            .as_str()
            .context("Missing source")?
            .to_owned();
        let metric = input["metric"].as_str().map(str::to_owned);
        let offset = input["offset"].as_u64().unwrap_or(0).min(4000) as usize;
        let reports = super::jobs::session_reports(&self.0, session_id);
        tokio::task::spawn_blocking(move || {
            // Filesystem errors can contain private absolute paths.
            let data = evidence_page(&reports, &capture, &source, metric.as_deref(), offset)
                .unwrap_or_else(|_| json!({"status":"evidence_unavailable"}));
            Ok(ToolResult::read_only(data.to_string(), data))
        })
        .await?
    }
}

fn status(status: &str) -> ToolResult {
    let data = json!({"status":status});
    ToolResult::read_only(data.to_string(), data)
}

fn validated_path(input: &Value, suffix: &str) -> Result<String> {
    let path = input
        .get("path")
        .and_then(Value::as_str)
        .context("Provide a catalog path")?;
    ensure!(
        input.as_object().is_some_and(|o| o.len() == 1)
            && archive_path(path)
            && path.to_ascii_lowercase().ends_with(suffix),
        "Invalid catalog path"
    );
    Ok(path.to_owned())
}

fn schema() -> Value {
    json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false})
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) description: String,
    pub(super) version: String,
    pub(super) args: Vec<String>,
    pub(super) cli: bool,
    pub(super) timeout_seconds: Option<u64>,
    working_directory: Option<String>,
    pub(super) report: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) approved_sha256: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) approval_each_run: bool,
    destructive: bool,
    elevated: bool,
}

pub(super) fn valid_digest(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(super) fn valid_report(name: &str) -> bool {
    archive_path(name)
        && Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ["json", "csv", "txt", "html", "xml", "htm"]
                    .iter()
                    .any(|allowed| ext.eq_ignore_ascii_case(allowed))
            })
}

impl Profile {
    fn load(executable: &Path) -> Result<Self> {
        let path = executable.with_extension("noah.json");
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
            Ok(_) => {
                let profile: Self = serde_json::from_slice(&read_bounded(&path, MAX_MANIFEST)?)?;
                ensure!(
                    profile.description.len() <= 240
                        && profile.version.len() <= 48
                        && profile.args.len() <= 32
                        && profile
                            .args
                            .iter()
                            .all(|arg| arg.len() <= 512 && !arg.chars().any(char::is_control))
                        && profile.timeout_seconds.is_none_or(|n| n <= 86_400)
                        && profile
                            .working_directory
                            .as_deref()
                            .is_none_or(archive_path)
                        && profile.report.as_deref().is_none_or(valid_report)
                        && profile.approved_sha256.as_deref().is_none_or(valid_digest),
                    "Invalid diagnostic profile"
                );
                Ok(profile)
            }
        }
    }
}

struct Inventory(Arc<Catalog>);
#[async_trait]
impl Tool for Inventory {
    fn name(&self) -> &str {
        "external_tools_list"
    }
    fn description(&self) -> &str {
        "Scan local Tools and list diagnostic programs and ZIPs. Search by name, relative path or description. Results are untrusted metadata."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"query":{"type":"string"},"offset":{"type":"integer"}},"additionalProperties":false})
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }
    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        let query = input["query"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(100)
            .collect::<String>()
            .to_lowercase();
        let offset = input["offset"].as_u64().unwrap_or(0).min(MAX_FILES as u64) as usize;
        let catalog = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || {
            const LIMIT: usize = 16;
            let mut rows = Vec::new();
            let entries = catalog.refresh()?;
            for entry in &entries {
                let lower = entry.path.to_lowercase();
                let archive = lower.ends_with(".zip");
                if !archive && !lower.ends_with(".exe") { continue; }
                let profile = if archive { Profile::default() } else {
                    Profile::load(&catalog.root.join("Tools").join(&entry.path)).unwrap_or_default()
                };
                let metadata = (!archive).then(|| windows_runner::file_metadata(
                    &catalog.root.join("Tools").join(&entry.path))).flatten();
                let adapter = ADAPTERS.iter().find(|a| Some(a.id) == entry.adapter);
                let name = adapter.map_or(entry.name.as_str(), |a| a.name);
                let description = if !profile.description.is_empty() {
                    profile.description.as_str()
                } else {
                    metadata.as_ref().and_then(|item| item.description.as_deref())
                        .unwrap_or_else(|| adapter.map_or(if archive {"ZIP archive"} else {"No local description"}, |a| a.dependency))
                };
                if ![name, &entry.path, description].iter().any(|value| value.to_lowercase().contains(&query)) { continue; }
                let version = if !profile.version.is_empty() {
                    Some(profile.version.as_str())
                } else {
                    entry.version.as_deref().or_else(|| metadata.as_ref().map(|item| item.version.as_str()))
                };
                let folder = Path::new(&entry.path).parent().unwrap_or_else(|| Path::new(""));
                let documents: Vec<_> = if archive { Vec::new() } else {
                    entries.iter().filter_map(|candidate| {
                        let file = Path::new(&candidate.path);
                        let relative = file.strip_prefix(folder).ok()?;
                        let extension = file.extension()?.to_str()?;
                        (["md","txt"].iter().any(|ext| extension.eq_ignore_ascii_case(ext))
                            && (relative.components().count() == 1
                                || relative.starts_with("docs"))).then_some(relative)
                    }).take(8).collect()
                };
                rows.push(json!({"name":name,"path":entry.path,"version":version,"description":description,
                    "kind":if archive {"zip"} else {"exe"},"has_profile":!profile.args.is_empty() || profile.cli,"documents":documents}));
            }
            let more = rows.len() > offset + LIMIT;
            let data = json!({"tools":rows.into_iter().skip(offset).take(LIMIT).collect::<Vec<_>>(),
                "next_offset":more.then_some(offset + LIMIT)});
            Ok(ToolResult::read_only(data.to_string(), data))
        }).await?
    }
}

struct Import(Arc<Catalog>);
#[async_trait]
impl Tool for Import {
    fn name(&self) -> &str {
        "external_tool_import"
    }
    fn description(&self) -> &str {
        "Ask to extract a ZIP from Tools. Extracted executables still require their own first-use approval."
    }
    fn input_schema(&self) -> Value {
        schema()
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::NeedsApproval
    }
    async fn prepare_execution(&self, input: &Value) -> Result<Option<PreparedExecution>> {
        let path = validated_path(input, ".zip")?;
        let root = self.0.root.join("Tools");
        tokio::task::spawn_blocking(move || {
            let source = root.join(&path);
            let length = plain_file(&source)?.len();
            let limits = ZipLimits::load(
                &root
                    .parent()
                    .context("Missing catalog root")?
                    .join("Config"),
            )?;
            ensure!(
                length <= limits.compressed(),
                "Archive exceeds its size limit"
            );
            let (sha, safe) = inspect(&source, length, Some(limits))?;
            ensure!(safe, "Unsupported or unsafe ZIP archive");
            Ok(Some(PreparedExecution {
                parameters: json!({"path":path,"sha256":sha}),
                previously_approved: false,
            }))
        })
        .await?
    }
    async fn execute(&self, input: &Value) -> Result<ToolResult> {
        let path = input["path"]
            .as_str()
            .context("Missing approved ZIP path")?
            .to_owned();
        let digest = input["sha256"]
            .as_str()
            .context("Missing approved ZIP identity")?
            .to_owned();
        let catalog = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || {
            catalog.import_archive(&path, &digest)?;
            Ok(status("imported"))
        })
        .await?
    }
}

struct Runner {
    catalog: Arc<Catalog>,
    reports: PathBuf,
    jobs: Arc<super::jobs::Jobs>,
    db: Arc<tokio::sync::Mutex<rusqlite::Connection>>,
}

#[derive(Deserialize, Serialize, Clone)]
pub(super) struct Plan {
    path: String,
    sha256: String,
    profile: Profile,
}

const CONSENT: &[u8] = b"noah-native-approved-v1";

fn receipt(root: &Path, parameters: &Value) -> Result<PathBuf> {
    let hash = Sha256::digest(serde_json::to_vec(parameters)?);
    Ok(root
        .join("Config")
        .join(format!("{hash:x}.native-approved")))
}

fn remembered(root: &Path, parameters: &Value) -> Result<bool> {
    Ok(read_bounded(&receipt(root, parameters)?, 64).is_ok_and(|bytes| bytes == CONSENT))
}

pub(super) fn executable(root: &Path, path: &str) -> Result<PathBuf> {
    let basename = path
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    ensure!(
        archive_path(path)
            && basename.ends_with(".exe")
            && ![
                "cmd.exe",
                "powershell.exe",
                "pwsh.exe",
                "wscript.exe",
                "cscript.exe",
                "mshta.exe",
                "rundll32.exe",
                "regsvr32.exe",
                "python.exe",
                "pythonw.exe",
                "wsl.exe",
                "bash.exe",
                "wt.exe",
                "msiexec.exe",
                "reg.exe",
                "diskpart.exe",
                "bcdedit.exe"
            ]
            .contains(&basename.as_str()),
        "Select a diagnostic executable in Tools"
    );
    Ok(root.join(path))
}

pub(super) fn digest(file: &mut File) -> Result<String> {
    let len = file.metadata()?.len();
    ensure!(
        len <= MAX_BINARY,
        "Diagnostic executable exceeds its size limit"
    );
    let mut sha = Sha256::new();
    ensure!(
        std::io::copy(&mut file.take(len + 1), &mut sha)? == len,
        "Executable changed"
    );
    Ok(format!("{:x}", sha.finalize()))
}

impl Plan {
    pub(super) fn requires_elevation(&self) -> bool {
        self.profile.elevated
    }

    fn approval_each_run(&self) -> bool {
        self.profile.destructive || self.profile.elevated || self.profile.approval_each_run
    }

    fn working_directory(&self, exe: &Path) -> Result<PathBuf> {
        let folder = exe.parent().context("Missing program directory")?;
        Ok(self
            .profile
            .working_directory
            .as_ref()
            .map_or_else(|| folder.to_owned(), |path| folder.join(path)))
    }

    fn timeout(&self) -> Option<Duration> {
        let seconds =
            self.profile
                .timeout_seconds
                .unwrap_or(if self.profile.cli { 120 } else { 0 });
        (seconds > 0).then(|| Duration::from_secs(seconds))
    }
}

pub(super) fn run_verified(
    tools: &Path,
    plan: &Plan,
    capture: &Path,
    cancelled: impl Fn() -> bool,
) -> Result<windows_runner::Outcome> {
    let exe = executable(tools, &plan.path)?;
    let _folder = lock_directories(exe.parent().context("Missing program directory")?)?;
    let cwd = plan.working_directory(&exe)?;
    let _working = lock_directories(&cwd)?;
    let mut image = open_plain(&exe)?;
    if digest(&mut image)? != plan.sha256
        || Profile::load(&exe)? != plan.profile
        || plan
            .profile
            .approved_sha256
            .as_deref()
            .is_some_and(|hash| hash != plan.sha256)
    {
        return Ok(windows_runner::Outcome::not_launched("identity_invalid"));
    }
    if windows_runner::elevated()? != plan.profile.elevated {
        return Ok(windows_runner::Outcome::not_launched(
            if plan.profile.elevated {
                "elevation_required"
            } else {
                "standard_token_required"
            },
        ));
    }
    windows_runner::run(
        &exe,
        &plan.profile.args,
        &cwd,
        capture,
        !plan.profile.cli,
        plan.timeout(),
        cancelled,
    )
}

fn fingerprint(path: &Path) -> Option<(SystemTime, String)> {
    let time = plain_file(path).ok()?.modified().ok()?;
    let data = read_bounded(path, windows_runner::CAPTURE_LIMIT).ok()?;
    Some((time, format!("{:x}", Sha256::digest(data))))
}

#[async_trait]
impl Tool for Runner {
    fn name(&self) -> &str {
        "external_tool_run"
    }
    fn description(&self) -> &str {
        "Launch a native Windows diagnostic from Tools by exact relative path. Uses its local profile, or opens with no arguments. First use needs consent."
    }
    fn input_schema(&self) -> Value {
        schema()
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::NeedsApproval
    }

    async fn prepare_execution(&self, input: &Value) -> Result<Option<PreparedExecution>> {
        let path = validated_path(input, ".exe")?;
        let local = self.catalog.root.clone();
        tokio::task::spawn_blocking(move || {
            let exe = executable(&local.join("Tools"), &path)?;
            let plan = Plan {
                path,
                sha256: digest(&mut open_plain(&exe)?)?,
                profile: Profile::load(&exe)?,
            };
            ensure!(
                plan.profile
                    .approved_sha256
                    .as_deref()
                    .is_none_or(|hash| hash == plan.sha256),
                "The executable changed after profile activation. Review its profile locally."
            );
            let parameters = serde_json::to_value(&plan)?;
            let previously_approved = !plan.approval_each_run() && remembered(&local, &parameters)?;
            Ok(Some(PreparedExecution {
                parameters,
                previously_approved,
            }))
        })
        .await?
    }

    async fn record_approval(&self, parameters: &Value) -> Result<()> {
        use std::io::Write;
        let plan: Plan = serde_json::from_value(parameters.clone())?;
        if plan.approval_each_run() {
            return Ok(());
        }
        let root = self.catalog.root.clone();
        let parameters = parameters.clone();
        tokio::task::spawn_blocking(move || {
            let target = receipt(&root, &parameters)?;
            let config = target.parent().context("Missing approval directory")?;
            crate::portable::ensure_dir(config)?;
            let _guard = lock_directories(config)?;
            if remembered(&root, &parameters)? {
                return Ok(());
            }
            if target.symlink_metadata().is_ok() {
                plain_file(&target)?;
            }
            let staged = config.join(format!(".approval-{}", uuid::Uuid::new_v4()));
            let written = (|| -> Result<()> {
                let mut file = fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&staged)?;
                file.write_all(CONSENT)?;
                file.sync_all()?;
                drop(file);
                fs::rename(&staged, &target)?;
                Ok(())
            })();
            if written.is_err() {
                let _ = fs::remove_file(staged);
            }
            written
        })
        .await?
    }

    async fn execute(&self, _input: &Value) -> Result<ToolResult> {
        anyhow::bail!("A diagnostic run requires a session")
    }

    async fn execute_in_session(&self, input: &Value, session_id: &str) -> Result<ToolResult> {
        use crate::safety::journal;

        let plan: Plan = serde_json::from_value(input.clone())?;
        let root = self.catalog.root.join("Tools");
        let reports = super::jobs::session_reports(&self.reports, session_id);
        let db = Arc::clone(&self.db);
        let Some(job) = self.jobs.reserve(session_id, &plan.path)? else {
            return Ok(status("busy"));
        };
        let id = job.id().to_owned();
        let data =
            json!({"status":"queued","job":id,"launch":"pending","diagnosis":"not_evaluated"});
        let audit = json!({"local_operation":"external_tool_run","job":id}).to_string();
        {
            let conn = db.lock().await;
            if let Err(error) =
                journal::save_llm_trace(&conn, session_id, &audit, &data.to_string())
            {
                self.jobs.remove(&id);
                return Err(error);
            }
        }
        let session_id = session_id.to_owned();
        tokio::spawn(async move {
            let worker = Arc::clone(&job);
            let result = tokio::task::spawn_blocking(move || {
                run_capture(&root, &reports, &plan, worker.id(), worker.cancellation())
            })
            .await;
            let mut outcome = match result {
                Ok(Ok(result)) => result.data,
                _ => json!({"status":"execution_error","diagnosis":"not_evaluated"}),
            };
            let audit_outcome = json!({
                "status":outcome["status"],"launch":outcome["launch"],
                "execution":outcome["execution"],"acquisition":outcome["acquisition"],
                "exit_code":outcome["exit_code"]
            });
            {
                let conn = db.lock().await;
                if journal::save_llm_trace(&conn, &session_id, &audit, &audit_outcome.to_string())
                    .is_err()
                {
                    outcome["audit"] = json!("write_failed");
                }
            }
            job.finish(outcome);
        });
        Ok(ToolResult::read_only(data.to_string(), data))
    }
}

fn run_capture(
    root: &Path,
    reports: &Path,
    plan: &Plan,
    id: &str,
    cancelled: &AtomicBool,
) -> Result<ToolResult> {
    let exe = executable(root, &plan.path)?;
    let cwd = plan.working_directory(&exe)?;
    if cancelled.load(Ordering::Acquire) {
        return Ok(summarize_run(
            windows_runner::Outcome::not_launched("cancelled"),
            None,
            None,
            reports,
            id,
            &exe,
        ));
    }
    // Reject stale plans before opening the UAC prompt; the launch
    // worker checks again while holding the image open.
    if digest(&mut open_plain(&exe)?)? != plan.sha256 || Profile::load(&exe)? != plan.profile {
        return Ok(summarize_run(
            windows_runner::Outcome::not_launched("identity_invalid"),
            None,
            None,
            reports,
            id,
            &exe,
        ));
    }
    let reports_root = reports.parent().context("Missing reports root")?;
    crate::portable::ensure_dir(reports_root)?;
    let _reports_root = lock_directories(reports_root)?;
    crate::portable::ensure_dir(reports)?;
    let _reports = lock_directories(reports)?;
    let capture = reports.join(id);
    fs::create_dir(&capture)?;
    let _capture = lock_directories(&capture)?;
    let report = plan.profile.report.as_ref().map(|name| cwd.join(name));
    let previous_report = report.as_ref().and_then(|path| fingerprint(path));
    let result = if plan.requires_elevation() && !windows_runner::elevated()? {
        super::elevation::launch(root, plan, &capture, cancelled)
    } else {
        run_verified(root, plan, &capture, || cancelled.load(Ordering::Acquire))
    }
    .unwrap_or_else(|_| windows_runner::Outcome::not_launched("launch_failed"));
    Ok(summarize_run(
        result,
        report.as_deref(),
        previous_report,
        &capture,
        id,
        &exe,
    ))
}

fn summarize_run(
    result: windows_runner::Outcome,
    report: Option<&Path>,
    previous_report: Option<(SystemTime, String)>,
    capture: &Path,
    id: &str,
    exe: &Path,
) -> ToolResult {
    use super::report_analysis::{analyze, detect};

    let mut acquired = serde_json::Map::new();
    if result.launched {
        for (stream, filename) in [("stdout", "stdout.txt"), ("stderr", "stderr.txt")] {
            if let Ok(bytes) = read_bounded(&capture.join(filename), windows_runner::CAPTURE_LIMIT)
            {
                if bytes.is_empty() {
                    continue;
                }
                let format = detect(&bytes);
                let mut summary = json!({"bytes":bytes.len(),"format":format});
                if let Ok(value) = analyze(format, &bytes) {
                    summary["analysis"] = value.page(None, 0, 4);
                } else {
                    summary["analysis_status"] = json!("invalid_or_incomplete");
                }
                acquired.insert(stream.into(), summary);
            }
        }
        if let Some(path) = report {
            let fresh = fingerprint(path).is_some_and(|stamp| Some(stamp) != previous_report);
            if fresh {
                if let Ok(bytes) = windows_runner::copy_report(path, capture) {
                    let format = windows_runner::report_format(path);
                    let mut summary = json!({"bytes": bytes.len(), "format":format});
                    if let Ok(value) = analyze(&format, &bytes) {
                        summary["analysis"] = value.page(None, 0, 4);
                    } else {
                        summary["analysis_status"] = json!("invalid_or_incomplete");
                    }
                    if let Some(adapter) = ADAPTERS.iter().find(|a| {
                        exe.file_name()
                            .is_some_and(|f| f.eq_ignore_ascii_case(a.executable))
                    }) {
                        if let Ok(metrics) = report_metrics(adapter, &bytes) {
                            summary["adapter_metrics"] = metrics;
                        }
                    }
                    acquired.insert("report".into(), summary);
                }
            }
        }
    }
    let acquisition = if !result.launched {
        "not_attempted"
    } else if acquired.is_empty() {
        "empty"
    } else {
        "captured"
    };
    let data = json!({
        "status": result.status,
        "launch": if result.launched { "started" } else { "not_started" },
        "execution": if result.launched { result.status.as_str() } else { "not_started" },
        "exit_code": result.exit_code,
        "acquisition": acquisition,
        "diagnosis": "not_evaluated",
        "capture": result.launched.then_some(id),
        "output_truncated": result.output_truncated,
        "results": acquired,
    });
    ToolResult::read_only(data.to_string(), data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_code_alone_is_never_a_diagnosis() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("stdout.txt"),
            "valid but unstructured output",
        )
        .unwrap();
        let result = summarize_run(
            windows_runner::Outcome {
                status: "exited".into(),
                launched: true,
                exit_code: Some(0),
                output_truncated: false,
            },
            None,
            None,
            root.path(),
            "sample",
            Path::new("program.exe"),
        );
        assert_eq!(result.data["launch"], "started");
        assert_eq!(result.data["acquisition"], "captured");
        assert_eq!(result.data["diagnosis"], "not_evaluated");
        assert!(!result.data.to_string().contains("unstructured output"));
        let missing = summarize_run(
            windows_runner::Outcome::not_launched("elevation_denied"),
            None,
            None,
            root.path(),
            "sample",
            Path::new("program.exe"),
        );
        assert_eq!(missing.data["launch"], "not_started");
        assert_eq!(missing.data["acquisition"], "not_attempted");
    }

    #[test]
    fn evidence_is_paged_only_from_the_current_report_root() {
        let root = tempfile::tempdir().unwrap();
        let reports = root.path().join("Reports");
        let id = "diagnostic-0123456789abcdef0123456789abcdef";
        let capture = reports.join(id);
        fs::create_dir_all(&capture).unwrap();
        fs::write(
            capture.join("report.json"),
            r#"{"voltage":"1.0 V","secret":"PRIVATE"}"#,
        )
        .unwrap();
        fs::write(capture.join("stdout.txt"), "temperature: 43").unwrap();

        let page = evidence_page(&reports, id, "report", Some("custom_1"), 0).unwrap();
        assert_eq!(page["source"], "report");
        assert_eq!(page["capture"], id);
        assert_eq!(page["evidence"][0]["unit"], "V");
        assert!(!page.to_string().contains("PRIVATE"));
        assert_eq!(
            evidence_page(&reports, id, "stdout", None, 1).unwrap()["evidence"],
            json!([])
        );
        assert!(evidence_page(&reports, "../Reports", "report", None, 0).is_err());
        assert!(evidence_page(&reports, id, "../report", None, 0).is_err());
        assert!(evidence_page(root.path(), id, "report", None, 0).is_err());
    }

    #[tokio::test]
    #[ignore = "requires the native CLI and GUI fixtures built by test-portable-runner.ps1"]
    async fn native_jobs_capture_evidence_and_cancel_without_blocking_a_chat() {
        use super::super::jobs::{Control, Jobs};

        let fixtures = PathBuf::from(std::env::var_os("NOAH_NATIVE_FIXTURES").unwrap());
        let root = tempfile::tempdir().unwrap();
        let tools = root.path().join("Tools");
        let reports = root.path().join("Reports");
        fs::create_dir(&tools).unwrap();
        let db_path = root.path().join("journal.sqlite");
        let db = Arc::new(tokio::sync::Mutex::new(
            crate::safety::journal::init_db(db_path.to_str().unwrap()).unwrap(),
        ));
        let elevated = windows_runner::elevated().unwrap();
        for (name, cli, argument, report) in [
            ("gui.exe", false, "sleep", None),
            ("probe.exe", true, "evidence", Some("sample.json")),
        ] {
            fs::copy(fixtures.join(name), tools.join(name)).unwrap();
            let profile = json!({"args":[argument],"cli":cli,"elevated":elevated,"report":report});
            fs::write(
                tools.join(name).with_extension("noah.json"),
                profile.to_string(),
            )
            .unwrap();
        }
        let jobs = Arc::new(Jobs::default());
        let runner = Runner {
            catalog: Arc::new(Catalog::at_root(root.path())),
            reports: reports.clone(),
            jobs: Arc::clone(&jobs),
            db: Arc::clone(&db),
        };
        let control = Control(jobs);
        let start = |name: &str| {
            let runner = &runner;
            let input = json!({"path":name});
            async move {
                let plan = runner.prepare_execution(&input).await.unwrap().unwrap();
                let data = tokio::time::timeout(
                    Duration::from_secs(3),
                    runner.execute_in_session(&plan.parameters, "a"),
                )
                .await
                .unwrap()
                .unwrap()
                .data;
                assert_eq!(data["status"], "queued");
                data["job"].as_str().unwrap().to_owned()
            }
        };
        let wait_for = |job: String| {
            let control = &control;
            async move {
                tokio::time::timeout(Duration::from_secs(10), async {
                    loop {
                        let data = control
                            .execute_in_session(&json!({"job":job}), "a")
                            .await
                            .unwrap()
                            .data;
                        if data["execution"].is_string() || data["status"] == "execution_error" {
                            return data;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap()
            }
        };
        let gui = start("gui.exe").await;
        let cli = start("probe.exe").await;
        let result = wait_for(cli.clone()).await;
        assert_eq!(result["execution"], "exited", "{result}");
        assert_eq!(result["acquisition"], "captured");
        assert_eq!(result["diagnosis"], "not_evaluated");
        let page = EvidenceReader(reports)
            .execute_in_session(
                &json!({
                    "capture":cli,"source":"report","metric":"temperature_c"
                }),
                "a",
            )
            .await
            .unwrap()
            .data;
        assert_eq!(page["evidence"][0]["value"], 43.);
        let request = json!({"job":gui,"action":"cancel"});
        assert_eq!(
            control
                .execute_in_session(&request, "a")
                .await
                .unwrap()
                .data["status"],
            "cancellation_requested"
        );
        assert_eq!(wait_for(gui).await["execution"], "cancelled");
        let conn = db.lock().await;
        let records: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM llm_traces WHERE session_id = 'a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(records, 4);
    }

    #[test]
    fn timeouts_can_be_overridden_without_a_default_gui_deadline() {
        let mut plan = Plan {
            path: "gui.exe".into(),
            sha256: String::new(),
            profile: Profile::default(),
        };
        assert_eq!(plan.timeout(), None);
        plan.profile.cli = true;
        assert_eq!(plan.timeout(), Some(Duration::from_secs(120)));
        plan.profile.timeout_seconds = Some(0);
        assert_eq!(plan.timeout(), None);
        plan.profile.timeout_seconds = Some(3600);
        assert_eq!(plan.timeout(), Some(Duration::from_secs(3600)));
    }

    #[tokio::test]
    async fn catalog_refresh_and_approval_follow_exe_and_profile_changes() {
        let root = tempfile::tempdir().unwrap();
        let tools = root.path().join("Tools");
        fs::create_dir_all(tools.join("Nested")).unwrap();
        let catalog = Arc::new(Catalog::at_root(root.path()));
        let list = Inventory(Arc::clone(&catalog));
        assert_eq!(
            list.execute(&json!({})).await.unwrap().data["tools"],
            json!([])
        );
        fs::write(tools.join("Nested/diagnostic.exe"), b"version 1").unwrap();
        let input = json!({"path":"Nested/diagnostic.exe"});
        assert_eq!(
            list.execute(&json!({"query":"diagnostic"}))
                .await
                .unwrap()
                .data["tools"][0]["path"],
            input["path"]
        );
        let runner = Runner {
            catalog,
            reports: root.path().join("Reports"),
            jobs: Arc::new(super::super::jobs::Jobs::default()),
            db: Arc::new(tokio::sync::Mutex::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
        };
        let run_stale_plan = |parameters: &Value| {
            let plan = serde_json::from_value(parameters.clone()).unwrap();
            run_capture(
                &tools,
                &runner.reports,
                &plan,
                "sample",
                &AtomicBool::new(false),
            )
            .unwrap()
            .data
        };
        let first = runner.prepare_execution(&input).await.unwrap().unwrap();
        assert_eq!(first.parameters["profile"]["args"], json!([]));
        assert!(!first.previously_approved);
        runner.record_approval(&first.parameters).await.unwrap();
        assert!(
            runner
                .prepare_execution(&input)
                .await
                .unwrap()
                .unwrap()
                .previously_approved
        );
        fs::write(
            tools.join("Nested/diagnostic.noah.json"),
            r#"{"args":["--read"],"version":"1.0","description":"Read-only test"}"#,
        )
        .unwrap();
        assert_eq!(
            run_stale_plan(&first.parameters)["status"],
            "identity_invalid"
        );
        let second = runner.prepare_execution(&input).await.unwrap().unwrap();
        assert!(!second.previously_approved);
        runner.record_approval(&second.parameters).await.unwrap();
        fs::write(tools.join("Nested/diagnostic.exe"), b"version 2").unwrap();
        assert_eq!(
            run_stale_plan(&second.parameters)["status"],
            "identity_invalid"
        );
        let third = runner.prepare_execution(&input).await.unwrap().unwrap();
        assert!(!third.previously_approved);
        assert!(runner
            .prepare_execution(&json!({"path":"Nested/diagnostic.exe","args":["bad"]}))
            .await
            .is_err());
    }
}
