use std::{path::PathBuf, sync::Mutex};

use serde_json::{json, Value};

use super::{chat_completions, ApiRequest, Message, MessageContent, Provider, ToolDef, MAX_TOKENS};

/// Opt-in local diagnostics. The report is built from an allowlist, never by
/// serializing the wire body or attempting to scrub its free-form strings.
pub(super) struct MistralDebug {
    directory: PathBuf,
    write_lock: Mutex<()>,
}

impl MistralDebug {
    pub(super) fn new(directory: PathBuf, tools: Vec<ToolDef>) -> Self {
        let debug = Self {
            directory,
            write_lock: Mutex::new(()),
        };
        // Tool definitions come from the compiled router. The fixture never
        // reads a session, local catalog, system snapshot or knowledge files.
        let fixture = ApiRequest {
            model: String::new(),
            max_tokens: MAX_TOKENS,
            system: crate::agent::prompts::system_prompt_blocks(
                "Synthetic Windows x64 test machine.",
                "",
                None,
                "default",
            ),
            messages: vec![Message {
                role: "user".into(),
                content: MessageContent::Text("Reply with just OK. Do not call tools.".into()),
                reasoning: None,
            }],
            tools,
        };
        if let Ok(payload) = chat_completions::request_body(
            Provider::Mistral,
            &fixture,
            None,
            false,
            "synthetic-debug-key",
        ) {
            debug.write("mistral-probe.json", &payload);
        }
        debug
    }

    pub(super) fn record(
        &self,
        request: &Value,
        main: bool,
        status: Option<u16>,
        response: &Value,
    ) {
        let file = match (main, status) {
            (true, Some(200..=299)) => "mistral-chat-response.json",
            (true, _) => "mistral-chat-error.json",
            (false, _) => "mistral-auxiliary.json",
        };
        self.write(file, &report(request, status, response));
    }

    pub(super) fn record_tool_rejection(&self, rejection: &chat_completions::ToolArgumentsError, repairing: bool) {
        let file = if repairing { "mistral-tool-repair-rejection.json" } else { "mistral-tool-rejection.json" };
        self.write(file, &json!({
            "build_commit": option_env!("NOAH_BUILD_COMMIT"),
            "tool": rejection.tool,
            "issue": rejection.issue,
            "during_repair": repairing,
        }));
    }

    fn write(&self, file: &str, data: &Value) {
        let Ok(_guard) = self.write_lock.lock() else {
            return;
        };
        let result = serde_json::to_vec_pretty(data)
            .map_err(std::io::Error::other)
            .and_then(|bytes| std::fs::write(self.directory.join(file), bytes));
        if result.is_err() {
            eprintln!("Could not write a Mistral diagnostic report.");
        }
    }
}

fn message_shape(message: &Value) -> Value {
    let role = match message["role"].as_str() {
        Some("assistant") => "assistant",
        Some("system") => "system",
        Some("user") => "user",
        Some("tool") => "tool",
        _ => "other",
    };
    let content = match &message["content"] {
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Null => "null",
        _ => "other",
    };
    let calls: Vec<_> = message["tool_calls"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|call| {
            json!({
                "valid_id": call["id"].as_str().is_some_and(valid_id),
                "index": call["index"].as_u64(),
                "argument_format": match &call["function"]["arguments"] {
                    Value::String(_) => "string",
                    Value::Object(_) => "object",
                    _ => "other",
                },
            })
        })
        .collect();
    json!({
        "role": role,
        "content_type": content,
        "content_bytes": message["content"].as_str().map(str::len),
        "content_items": message["content"].as_array().map(Vec::len),
        "tool_calls": calls,
        "tool_result_id_valid": message["tool_call_id"].as_str().map(valid_id),
    })
}

fn valid_id(id: &str) -> bool {
    id.len() == 9 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn report(request: &Value, status: Option<u16>, response: &Value) -> Value {
    let details = response
        .get("error")
        .filter(|item| item.is_object())
        .unwrap_or(response);
    let request_messages: Vec<_> = request["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .map(message_shape)
        .collect();
    let response_messages: Vec<_> = response["choices"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|choice| message_shape(&choice["message"]))
        .collect();
    json!({
        "build_commit": option_env!("NOAH_BUILD_COMMIT"),
        "request": {
            "model": match request["model"].as_str() {
                Some("mistral-5-nano") => "mistral-5-nano",
                Some("mistral-5-flash") => "mistral-5-flash",
                _ => "custom",
            },
            "max_tokens": request["max_tokens"].as_u64(),
            "stream": request["stream"].as_bool(),
            "reasoning_effort": request["reasoning_effort"].as_str().filter(|value| *value == "high"),
            "messages": request_messages,
            "tool_count": request["tools"].as_array().map(Vec::len),
            "strict_flags": request["tools"].as_array().map(|tools| tools.iter()
                .map(|tool| tool["function"]["strict"].as_bool()).collect::<Vec<_>>()),
        },
        "response": {
            "http_status": status,
            "json_object": response.is_object(),
            "error_object": response["error"].is_object(),
            "error_as_text": response["error"].is_string(),
            "message_present": details["message"].is_string(),
            "validation_issue_count": details["detail"].as_array().map(Vec::len),
            "numeric_error_code": details["code"].as_u64(),
            "validation": status.filter(|status| *status >= 400)
                .and_then(|_| chat_completions::mistral_error_detail(response)),
            "messages": response_messages,
            "prompt_tokens": response["usage"]["prompt_tokens"].as_u64(),
            "completion_tokens": response["usage"]["completion_tokens"].as_u64(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_never_includes_free_form_values_or_unknown_fields() {
        let private = "private-key-user-host-path";
        let request = json!({
            "model": private, "max_tokens":4096,
            "messages":[{"role":"user","content":private}, {"role":private,"tool_call_id":private}],
            "tools":[{"function":{"name":private,"parameters":{private:private},"strict":false}}]
        });
        let response = json!({"error":{"message":private,"code":private,"detail":[
            {"loc":["tools",0,"parameters",private],"msg":private,"input":private}
        ]},"choices":[{"message":{"role":"assistant","content":private}}]});
        let diagnostic = report(&request, Some(400), &response);
        assert!(!diagnostic.to_string().contains(private));
        assert_eq!(diagnostic["request"]["model"], "custom");
        assert_eq!(diagnostic["request"]["strict_flags"], json!([false]));
        assert_eq!(diagnostic["response"]["http_status"], 400);
        assert_eq!(
            diagnostic["response"]["validation"],
            "tools.0.parameters — the field was rejected"
        );
        assert_eq!(
            diagnostic["response"]["messages"][0]["content_type"],
            "string"
        );
    }
}
