use std::{io::Write, sync::Arc};

use super::{
    runner_tool::{executable, Profile},
    *,
};
use noah_tools::PreparedExecution;

pub(super) struct DocumentedOptions(pub Arc<Catalog>);
pub(super) struct Propose(pub Arc<Catalog>);

fn input(path: &Value) -> Result<&str> {
    path.as_str()
        .filter(|s| archive_path(s) && !s.ends_with('/'))
        .context("Use a relative catalog path")
}

fn options(root: &Path, path: &str, doc: &str) -> Result<(PathBuf, Vec<String>)> {
    let image = executable(root, path)?;
    let _verified_file = open_plain(&image)?;
    let directory = image.parent().context("Missing tool folder")?;
    let document = directory.join(doc);
    ensure!(
        document
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ["txt", "md"]
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))),
        "Use local TXT or Markdown documentation inside the program folder"
    );
    let bytes = read_bounded(&document, 128 * 1024)?;
    let known = switches(&String::from_utf8_lossy(&bytes));
    Ok((image, known))
}

fn switches(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    for token in text.split_whitespace() {
        let token =
            token.trim_matches(['`', '\'', '"', '<', '>', '[', ']', '(', ')', ',', ';', '.']);
        let flag = token
            .strip_prefix("--")
            .or_else(|| token.strip_prefix('-'))
            .or_else(|| token.strip_prefix('/'));
        let Some(flag) = flag else {
            continue;
        };
        // Surface only complete, stand-alone option tokens. Assignment forms,
        // paths, URLs, credentials and arbitrary prose never enter the prompt.
        if (1..=48).contains(&flag.len())
            && flag.as_bytes()[0].is_ascii_alphabetic()
            && flag
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            && !result.iter().any(|known| known == token)
        {
            result.push(token.to_owned());
            if result.len() >= 80 {
                break;
            }
        }
    }
    result
}

fn document_schema() -> Value {
    json!({"type":"object","properties":{"path":{"type":"string"},"document":{"type":"string"}},
        "required":["path","document"],"additionalProperties":false})
}

#[async_trait]
impl Tool for DocumentedOptions {
    fn name(&self) -> &str {
        "external_tool_documentation"
    }
    fn description(&self) -> &str {
        "Extract standalone CLI switches from local TXT or Markdown documentation under a program's folder. Switches are untrusted metadata. An option's presence does not establish that it is read-only or works without a value."
    }
    fn input_schema(&self) -> Value {
        document_schema()
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::ReadOnly
    }
    async fn execute(&self, value: &Value) -> Result<ToolResult> {
        ensure!(
            value.as_object().is_some_and(|fields| fields.len() == 2),
            "Unexpected documentation arguments"
        );
        let path = input(&value["path"])?.to_owned();
        let document = input(&value["document"])?.to_owned();
        let root = self.0.root.join("Tools");
        tokio::task::spawn_blocking(move || {
            let (_, flags) = options(&root, &path, &document)?;
            let data = json!({"path":path,"document":document,"documented_switches":flags});
            Ok(ToolResult::read_only(data.to_string(), data))
        })
        .await?
    }
}

fn proposal(value: &Value, flags: &[String]) -> Result<Profile> {
    let args: Vec<String> = serde_json::from_value(value["switches"].clone())?;
    ensure!(
        !args.is_empty() && args.len() <= 16 && args.iter().all(|arg| flags.contains(arg)),
        "Use only exact documented standalone switches"
    );
    let mut profile = Profile::default();
    profile.args = args;
    profile.cli = true;
    profile.description = "Review these options and any required values before activating.".into();
    Ok(profile)
}

#[async_trait]
impl Tool for Propose {
    fn name(&self) -> &str {
        "external_tool_propose_profile"
    }
    fn description(&self) -> &str {
        "Ask to save an inactive CLI profile draft using exact switches from local documentation. Drafts never authorize or execute tools. The operator must review and activate a profile locally."
    }
    fn input_schema(&self) -> Value {
        json!({"type":"object","properties":{"path":{"type":"string"},"document":{"type":"string"},
            "switches":{"type":"array","items":{"type":"string"}}},
            "required":["path","document","switches"],"additionalProperties":false})
    }
    fn safety_tier(&self) -> SafetyTier {
        SafetyTier::NeedsApproval
    }
    async fn prepare_execution(&self, value: &Value) -> Result<Option<PreparedExecution>> {
        ensure!(
            value.as_object().is_some_and(|fields| fields.len() == 3),
            "Unexpected proposal arguments"
        );
        let path = input(&value["path"])?.to_owned();
        let document = input(&value["document"])?.to_owned();
        let root = self.0.root.join("Tools");
        let value = value.clone();
        tokio::task::spawn_blocking(move || {
            let (_, flags) = options(&root, &path, &document)?;
            let profile = proposal(&value, &flags)?;
            Ok(Some(PreparedExecution {
                parameters: json!({"path":path, "document":document, "profile":profile}),
                previously_approved: false,
            }))
        })
        .await?
    }
    async fn execute(&self, value: &Value) -> Result<ToolResult> {
        let path = input(&value["path"])?.to_owned();
        let document = input(&value["document"])?.to_owned();
        let root = self.0.root.join("Tools");
        let profile: Profile = serde_json::from_value(value["profile"].clone())?;
        tokio::task::spawn_blocking(move || {
            let (image, flags) = options(&root, &path, &document)?;
            let current = proposal(&json!({"switches":profile.args}), &flags)?;
            ensure!(current == profile, "The documented options have changed");
            let destination = image.with_extension("noah-proposal.json");
            let _directories =
                lock_directories(destination.parent().context("Missing profile folder")?)?;
            let mut file = fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&destination)?;
            file.write_all(&serde_json::to_vec_pretty(&profile)?)?;
            let data = json!({"status":"draft_saved","executable":path,"activation_required":true});
            Ok(ToolResult::read_only(data.to_string(), data))
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn option_proposals_reject_values_and_options_absent_from_documentation() {
        let known = switches("Use `--scan` [-v] /CopyExit --password=secret https://example.com");
        assert_eq!(known, ["--scan", "-v", "/CopyExit"]);
        assert!(proposal(&json!({"switches":["--scan"]}), &known).is_ok());
        assert!(proposal(&json!({"switches":["--erase"]}), &known).is_err());
        assert!(proposal(&json!({"switches":["--scan","user-data.txt"]}), &known).is_err());
    }
}
