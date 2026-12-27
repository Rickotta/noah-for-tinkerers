use std::collections::{BTreeMap, HashSet};

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    contains_key, schema_violation, ApiRequest, ContentBlock, MessageContent, Provider,
    ReasoningReplay, Response, ResponseBlock, Usage,
};

pub(super) const FLASH_MODEL: &str = "deepseek-flash";

pub(super) fn request_body(
    provider: Provider,
    body: &ApiRequest,
    model: Option<&str>,
    thinking: bool,
    key: &str,
) -> Result<Value> {
    let mut instructions = body
        .system
        .iter()
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let nano_tools = provider == Provider::Mistral && is_mistral_nano(model) && !body.tools.is_empty();
    if nano_tools {
        instructions.push_str("\n\nTool arguments must be a JSON object matching the schema. Include required fields, omit unused optional fields, and use the exact JSON types and enum values. Keep technical keys in their original language.");
    }
    let mut messages = vec![json!({"role": "system", "content": redact(&instructions, key)})];

    // A resumed session or a manual provider/mode switch may have no DeepSeek
    // reasoning for older assistant messages. Keep that prefix as conversation
    // context, without inventing reasoning or treating it as system instructions.
    let replay_deepseek = provider == Provider::DeepSeek && thinking && !body.tools.is_empty();
    let first = if replay_deepseek {
        body.messages
            .iter()
            .rposition(|message| {
                message.role == "assistant"
                    && !matches!(message.reasoning, Some(ReasoningReplay::DeepSeek(_)))
            })
            .map_or(0, |index| index + 1)
    } else {
        0
    };
    if first > 0 {
        let previous = serde_json::to_string(&body.messages[..first])?;
        messages.push(json!({"role":"user","content":format!("Previous conversation context (JSON transcript):\n{}", redact(&previous, key))}));
    }

    let history = &body.messages[first..];
    let (call_ids, result_ids) = history
        .iter()
        .filter_map(|message| match &message.content {
            MessageContent::Blocks(blocks) => Some(blocks),
            MessageContent::Text(_) => None,
        })
        .flatten()
        .fold(
            (BTreeMap::new(), HashSet::new()),
            |(mut calls, mut results), block| {
                match block {
                    ContentBlock::ToolUse { id, name, .. } => {
                        calls.insert(id.as_str(), name.as_str());
                    }
                    ContentBlock::ToolResult { tool_use_id, .. } => {
                        results.insert(tool_use_id.as_str());
                    }
                    ContentBlock::Text { .. } => {}
                }
                (calls, results)
            },
        );
    let mut valid_ids: HashSet<_> = call_ids
        .keys()
        .filter(|id| valid_mistral_call_id(id))
        .map(|id| id.to_string())
        .collect();
    let mut next_id = 0;
    let mut mistral_ids = BTreeMap::new();
    if provider == Provider::Mistral {
        for &id in call_ids.keys().filter(|id| !valid_mistral_call_id(id)) {
            loop {
                next_id += 1;
                let candidate = format!("{next_id:09}");
                if valid_ids.insert(candidate.clone()) {
                    mistral_ids.insert(id, candidate);
                    break;
                }
            }
        }
    }
    let wire_id = |id: &str| {
        mistral_ids
            .get(id)
            .cloned()
            .unwrap_or_else(|| id.to_string())
    };
    let tool_message = |id: &str, name: &str, content: &str, error: bool| {
        let mut output = tool_output(&wire_id(id), content, error);
        if provider == Provider::Mistral {
            output["name"] = json!(name);
        }
        output
    };
    let mut recorded = HashSet::new();
    for message in history {
        let mut text = Vec::new();
        let mut calls = Vec::new();
        let mut outputs = Vec::new();
        match &message.content {
            MessageContent::Text(value) => text.push(redact(value, key)),
            MessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        ContentBlock::Text { text: value } => text.push(redact(value, key)),
                        ContentBlock::ToolUse { id, name, input } => {
                            let mut call = json!({"id": wire_id(id), "type":"function", "function":{
                                "name": name, "arguments": serde_json::to_string(input)?
                            }});
                            if provider == Provider::Mistral {
                                call["index"] = json!(calls.len());
                            }
                            calls.push(call);
                            if !result_ids.contains(id.as_str()) {
                                outputs.push(tool_message(
                                    id,
                                    name,
                                    "Execution stopped before a result was recorded.",
                                    true,
                                ));
                            }
                        }
                        ContentBlock::ToolResult {
                            tool_use_id,
                            content,
                            is_error,
                        } => {
                            if let Some(name) = call_ids.get(tool_use_id.as_str()) {
                                ensure!(
                                    recorded.insert(tool_use_id.as_str()),
                                    "Repeated tool result in chat history"
                                );
                                outputs.push(tool_message(
                                    tool_use_id,
                                    name,
                                    &redact(content, key),
                                    is_error.unwrap_or(false),
                                ));
                            } else {
                                // Compression may trim the corresponding assistant tool call.
                                text.push(format!("Earlier tool result: {}", redact(content, key)));
                            }
                        }
                    }
                }
            }
        }
        if message.role == "assistant" {
            let mut item = json!({"role":"assistant", "content":text.join("\n")});
            if !calls.is_empty() {
                item["tool_calls"] = json!(calls);
            }
            match &message.reasoning {
                Some(ReasoningReplay::DeepSeek(reasoning)) if replay_deepseek => {
                    item["reasoning_content"] = json!(reasoning);
                }
                Some(ReasoningReplay::Mistral(chunks))
                    if provider == Provider::Mistral && thinking =>
                {
                    item["content"] = json!(chunks);
                }
                _ => {}
            }
            messages.push(item);
        } else if !text.is_empty() {
            // Tool results must follow the assistant call before a user message.
            messages.append(&mut outputs);
            messages.push(json!({"role":"user", "content":text.join("\n")}));
        }
        messages.extend(outputs);
    }

    let mut payload = json!({
        "model": model.unwrap_or(if provider == Provider::Mistral { super::super::model_catalog::MISTRAL_DEFAULT } else { FLASH_MODEL }),
        "messages": messages,
        "max_tokens": body.max_tokens,
        "stream": false,
    });
    if !body.tools.is_empty() {
        let tools: Vec<_> = body
            .tools
            .iter()
            .map(|tool| {
                let mut function = json!({
                    "name":tool.name, "description":tool.description, "parameters":tool.input_schema
                });
                if nano_tools && tool.input_schema["properties"].as_object().is_some_and(|fields| fields.is_empty()) {
                    function["description"] = json!(format!("{} Call with {{}}.", tool.description));
                }
                if provider == Provider::Mistral {
                    function["strict"] = json!(false);
                }
                json!({"type":"function", "function":function})
            })
            .collect();
        payload["tools"] = json!(tools);
    }
    if provider == Provider::Mistral {
        // This optional field is model-specific. Match the regular Chat
        // Completions request unless reasoning was explicitly enabled.
        if thinking {
            payload["reasoning_effort"] = json!("high");
        }
    } else {
        payload["thinking"] = json!({"type": if thinking { "enabled" } else { "disabled" }});
        if thinking {
            payload["reasoning_effort"] = json!("low");
        }
    }
    ensure!(
        !contains_key(&payload, key),
        "A chat request field contains the API key"
    );
    Ok(payload)
}

fn redact(text: &str, key: &str) -> String {
    text.replace(key, "[REDACTED]")
}

fn valid_mistral_call_id(id: &str) -> bool {
    id.len() == 9 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn tool_output(id: &str, content: &str, is_error: bool) -> Value {
    let content = if is_error {
        format!("Tool error: {content}")
    } else {
        content.to_string()
    };
    json!({"role":"tool","tool_call_id":id,"content":content})
}

#[derive(Deserialize)]
struct Completion {
    id: String,
    model: String,
    choices: Vec<Choice>,
    usage: TokenUsage,
}

#[derive(Deserialize)]
struct Choice {
    finish_reason: String,
    message: AssistantMessage,
}

#[derive(Deserialize)]
struct AssistantMessage {
    role: String,
    content: Value,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<Call>>,
}

#[derive(Deserialize)]
struct Call {
    id: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    function: Function,
}

#[derive(Deserialize)]
struct Function {
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Deserialize)]
struct TokenUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
    prompt_cache_hit_tokens: Option<u32>,
    prompt_tokens_details: Option<InputTokens>,
    completion_tokens_details: Option<OutputTokens>,
}

#[derive(Deserialize)]
struct InputTokens {
    cached_tokens: Option<u32>,
}

#[derive(Deserialize)]
struct OutputTokens {
    reasoning_tokens: Option<u32>,
}

pub(super) fn is_mistral_nano(model: Option<&str>) -> bool {
    matches!(model, None | Some("mistral-5-nano" | "mistral-5-0-nano"))
}

#[derive(Debug)]
pub(super) struct ToolArgumentsError {
    pub(super) tool: String,
    pub(super) issue: String,
}

impl std::fmt::Display for ToolArgumentsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "The tool arguments do not match the tool schema ({}, {}).", self.tool, self.issue)
    }
}

impl std::error::Error for ToolArgumentsError {}

pub(super) fn parse_response(
    provider: Provider,
    payload: Value,
    body: &ApiRequest,
    thinking: bool,
    key: &str,
) -> Result<Response> {
    ensure!(
        payload["error"].is_null(),
        "The model could not complete the chat request"
    );
    ensure!(
        !contains_key(&payload, key),
        "The chat provider returned sensitive credential data"
    );
    let Completion {
        id,
        model,
        mut choices,
        usage,
    } = serde_json::from_value(payload)
        .map_err(|_| anyhow::anyhow!("Malformed chat completion response"))?;
    ensure!(choices.len() == 1, "Expected one chat completion choice");
    let Choice {
        finish_reason,
        message,
    } = choices.remove(0);
    ensure!(
        message.role == "assistant",
        "Invalid chat completion message role"
    );
    let calls = message.tool_calls.unwrap_or_default();
    let stop_reason = match (finish_reason.as_str(), calls.is_empty()) {
        ("stop", true) => "end_turn",
        ("tool_calls", false) => "tool_use",
        ("length", _) => bail!("The model reached the output token limit"),
        ("content_filter", _) => bail!("The model refused the request"),
        _ => bail!("The model returned an incomplete or inconsistent response"),
    };
    let mut reasoning = None;
    let mut content = Vec::new();
    if provider == Provider::DeepSeek && thinking {
        if !body.tools.is_empty() {
            ensure!(
                message.reasoning_content.is_some(),
                "DeepSeek omitted reasoning required for tool replay"
            );
        }
        reasoning = message.reasoning_content.map(ReasoningReplay::DeepSeek);
    }
    match message.content {
        Value::Null => {}
        Value::String(text) if text.trim().is_empty() => {}
        Value::String(text) => content.push(ResponseBlock::Text { text }),
        Value::Array(chunks) if provider == Provider::Mistral => {
            for chunk in &chunks {
                match chunk["type"].as_str() {
                    Some("text") => {
                        let text = chunk["text"]
                            .as_str()
                            .context("Malformed Mistral text chunk")?;
                        content.push(ResponseBlock::Text { text: text.into() });
                    }
                    Some("thinking") if chunk["thinking"].is_array() => {}
                    _ => bail!("Unexpected Mistral content chunk"),
                }
            }
            if thinking {
                reasoning = Some(ReasoningReplay::Mistral(chunks));
            }
        }
        _ => bail!("Malformed chat completion content"),
    }
    let mut ids = HashSet::new();
    for message in &body.messages {
        if let MessageContent::Blocks(blocks) = &message.content {
            for block in blocks {
                if let ContentBlock::ToolUse { id, .. } = block {
                    ids.insert(id.clone());
                }
            }
        }
    }
    for call in calls {
        ensure!(
            (call.kind.as_deref() == Some("function")
                || (provider == Provider::Mistral && call.kind.is_none()))
                && !call.id.trim().is_empty()
                && !(provider == Provider::Mistral && call.id == "null")
                && ids.insert(call.id.clone()),
            "Invalid or repeated tool call ID"
        );
        let tool = body
            .tools
            .iter()
            .find(|tool| tool.name == call.function.name)
            .context("The model requested an unavailable tool")?;
        let reject_arguments = |issue: String| ToolArgumentsError { tool: tool.name.clone(), issue };
        let input = match call.function.arguments {
            Value::String(arguments) => serde_json::from_str(&arguments)
                .map_err(|_| reject_arguments("$: arguments must encode a valid JSON object".into()))?,
            object @ Value::Object(_) if provider == Provider::Mistral => object,
            _ => return Err(reject_arguments("$: expected a JSON object or serialized JSON object".into()).into()),
        };
        ensure!(!contains_key(&input, key), "The chat provider returned sensitive credential data");
        if !input.is_object() {
            return Err(reject_arguments("$: expected a JSON object".into()).into());
        }
        if let Some(issue) = schema_violation(&input, &tool.input_schema, "$") {
            return Err(reject_arguments(issue).into());
        }
        content.push(ResponseBlock::ToolUse {
            id: call.id,
            name: call.function.name,
            input,
        });
    }
    ensure!(!content.is_empty(), "The chat provider returned no output");
    Ok(Response {
        id,
        response_type: "message".into(),
        role: "assistant".into(),
        content,
        model,
        stop_reason: Some(stop_reason.into()),
        usage: Usage {
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            cached_input_tokens: usage.prompt_cache_hit_tokens.or_else(|| {
                usage
                    .prompt_tokens_details
                    .and_then(|details| details.cached_tokens)
            }),
            reasoning_tokens: usage
                .completion_tokens_details
                .and_then(|details| details.reasoning_tokens),
        },
        reasoning,
    })
}

/// Mistral validation errors can echo prompts, tool inputs or credentials.
/// Report recognized field paths and reasons, using only application-owned text.
pub(super) fn mistral_error_detail(payload: &Value) -> Option<String> {
    let candidate = payload
        .get("error")
        .filter(|value| value.is_object())
        .unwrap_or(payload);
    let issue = candidate["detail"]
        .as_array()
        .and_then(|details| details.first());
    let field_names = [
        "reasoning_effort",
        "tool_call_id",
        "tool_calls",
        "parameters",
        "arguments",
        "tool_choice",
        "parallel_tool_calls",
        "strict",
        "max_tokens",
        "messages",
        "tools",
        "function",
        "model",
        "role",
        "content",
        "name",
        "type",
        "id",
    ];
    let path = issue
        .and_then(|issue| issue["loc"].as_array())
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| {
                    if let Some(name) = part.as_str().filter(|name| field_names.contains(name)) {
                        Some(name.to_string())
                    } else {
                        part.as_u64()
                            .filter(|index| *index < 10_000)
                            .map(|index| index.to_string())
                    }
                })
                .take(8)
                .collect::<Vec<_>>()
                .join(".")
        })
        .filter(|path| !path.is_empty());

    let message = [
        candidate["message"].as_str(),
        candidate["detail"].as_str(),
        issue.and_then(|issue| issue["msg"].as_str()),
    ]
    .into_iter()
    .flatten()
    .map(str::to_ascii_lowercase)
    .collect::<Vec<_>>()
    .join(" ");
    let field = path.or_else(|| {
        candidate["param"]
            .as_str()
            .filter(|name| field_names.contains(name))
            .or_else(|| {
                field_names.iter().copied().find(|field| {
                    // Short schema keys such as 'id' must come from a structured path.
                    field.len() >= 5 && message.contains(field)
                })
            })
            .map(str::to_string)
    });
    let issue_type = issue.and_then(|issue| issue["type"].as_str());
    let reason = match issue_type {
        Some("missing") => "a required field is missing",
        Some("extra_forbidden") => "the field is not accepted",
        Some("enum" | "literal_error") => "the field value is not accepted",
        Some("string_type" | "int_type" | "dict_type" | "list_type") => {
            "the field has the wrong type"
        }
        _ if message.contains("not supported") || message.contains("unsupported") => {
            "the selected model does not support this option"
        }
        _ if message.contains("invalid tool schema") || message.contains("json schema") => {
            "the tool definition did not pass JSON Schema validation"
        }
        _ if message.contains("not the same number of function calls and responses") => {
            "the tool calls and results do not match"
        }
        _ if message.contains("unexpected role") => "the message roles are in an invalid order",
        _ if message.contains("duplicate tool call id") => "a tool call ID was duplicated",
        _ if field.is_some() => "the field was rejected",
        _ => return None,
    };
    Some(match field {
        Some(field) => format!("{field} — {reason}"),
        None => reason.to_string(),
    })
}

pub(super) fn api_error(provider: Provider, status: reqwest::StatusCode) -> String {
    let (name, env) = if provider == Provider::Mistral {
        ("Mistral", "MISTRAL_API_KEY")
    } else {
        ("DeepSeek", "DEEPSEEK_API_KEY")
    };
    match status.as_u16() {
        401 => format!("401 · {name} rejected your API key. Check {env} and restart Noah."),
        402 => format!("402 · The {name} account has insufficient balance."),
        403 => format!("403 · The {name} API key does not have permission for this request."),
        429 => format!("429 · {name} rate limit reached. Wait a moment and try again."),
        500..=599 => format!("{status} · {name} is temporarily unavailable. Please try again."),
        _ => format!("{name} request failed ({status})."),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{system_text, AuthMode, LlmClient, Message, ModelPreferences, ToolDef};
    use super::*;
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, Request, ResponseTemplate,
    };

    fn request_body(
        body: &ApiRequest,
        model: Option<&str>,
        thinking: bool,
        key: &str,
    ) -> Result<Value> {
        super::request_body(Provider::DeepSeek, body, model, thinking, key)
    }

    fn parse_response(
        payload: Value,
        body: &ApiRequest,
        thinking: bool,
        key: &str,
    ) -> Result<Response> {
        super::parse_response(Provider::DeepSeek, payload, body, thinking, key)
    }

    const KEY: &str = "deepseek-test-key";

    fn body() -> ApiRequest {
        ApiRequest {
            model: "unused".into(),
            max_tokens: 300,
            system: system_text("Stable instructions"),
            messages: vec![Message {
                role: "user".into(),
                content: MessageContent::Text("Check the disk".into()),
                reasoning: None,
            }],
            tools: vec![ToolDef {
                name: "test_disk".into(),
                description: "Test function".into(),
                input_schema: json!({"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}),
            }],
        }
    }

    fn completion(finish: &str, message: Value) -> Value {
        json!({"id":"response","model":FLASH_MODEL,
            "choices":[{"finish_reason":finish, "message":message}],
            "usage":{"prompt_tokens":42,"completion_tokens":17,"prompt_cache_hit_tokens":30,
                "completion_tokens_details":{"reasoning_tokens":8}}})
    }

    fn call(id: &str, name: &str, arguments: &str) -> Value {
        json!({"id":id,"type":"function","function":{"name":name,"arguments":arguments}})
    }

    #[tokio::test]
    async fn mistral_first_turn_omits_optional_reasoning_and_surfaces_safe_validation_detail() {
        let server = MockServer::start().await;
        let client = LlmClient::with_test_auth(AuthMode::Mistral(KEY.into()), server.uri());
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(|request: &Request| {
                let payload: Value = request.body_json().unwrap();
                assert_eq!(payload["model"], "mistral-5-nano");
                assert!(payload.get("reasoning_effort").is_none());
                assert!(payload.get("thinking").is_none());
                assert_eq!(payload["messages"][0]["role"], "system");
                assert_eq!(payload["messages"][1]["role"], "user");
                assert_eq!(payload["messages"].as_array().unwrap().len(), 2);
                assert_eq!(payload["tools"][0]["type"], "function");
                assert_eq!(payload["tools"][0]["function"]["name"], "test_disk");
                assert_eq!(
                    payload["tools"][0]["function"]["parameters"]["type"],
                    "object"
                );
                assert_eq!(payload["tools"][0]["function"]["strict"], false);
                ResponseTemplate::new(400).set_body_json(json!({
                    "detail":[{
                        "loc":["body","tools",0,"function","parameters", KEY],
                        "type":"extra_forbidden",
                        "msg":format!("{KEY} and private log content"),
                        "input":{"system":"private prompt","path":"C:/Users/Example/private"}
                    }]
                }))
            })
            .expect(1)
            .mount(&server)
            .await;
        let body = body();
        let error = client
            .send_message(body.messages, body.tools, body.system, &mut 2, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("400 Bad Request"));
        assert!(error.contains("tools.0.function.parameters"));
        assert!(error.contains("the field is not accepted"));
        for sensitive in [KEY, "private log", "private prompt", "C:/Users"] {
            assert!(!error.contains(sensitive));
        }
    }

    #[tokio::test]
    async fn mistral_debug_captures_an_unrecognized_http_error_and_exports_the_tool_schema() {
        let server = MockServer::start().await;
        let mut client = LlmClient::with_test_auth(AuthMode::Mistral(KEY.into()), server.uri());
        let directory = tempfile::tempdir().unwrap();
        let body = body();
        client.enable_mistral_debug(directory.path().to_path_buf(), body.tools.clone());
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(|request: &Request| {
                let payload: Value = request.body_json().unwrap();
                assert!(payload["messages"][0]["content"].as_str().unwrap().starts_with("private system context"));
                ResponseTemplate::new(400).set_body_json(json!({
                    "error":{"message":"private vendor response","code":511}
                }))
            })
            .expect(1)
            .mount(&server)
            .await;
        let error = client
            .send_message(body.messages, body.tools.clone(), system_text("private system context"), &mut 2, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("mistral-chat-error.json"));
        let read = |file| std::fs::read_to_string(directory.path().join(file)).unwrap();
        let report_text = read("mistral-chat-error.json");
        for sensitive in [KEY, "private system context", "private vendor response"] {
            assert!(!report_text.contains(sensitive));
        }
        let report: Value = serde_json::from_str(&report_text).unwrap();
        assert_eq!(report["response"]["numeric_error_code"], 511);
        let fixture_text = read("mistral-probe.json");
        assert!(!fixture_text.contains("private system context"));
        let fixture: Value = serde_json::from_str(&fixture_text).unwrap();
        assert_eq!(fixture["tools"][0]["function"]["parameters"], body.tools[0].input_schema);
        assert_eq!(fixture["tools"][0]["function"]["strict"], false);
    }

    #[test]
    fn mistral_api_error_details_never_echo_free_text() {
        assert_eq!(
            super::mistral_error_detail(
                &json!({"message": format!("Unsupported reasoning_effort, private input {KEY}")})
            )
            .as_deref(),
            Some("reasoning_effort — the selected model does not support this option"),
        );
        assert!(super::mistral_error_detail(&json!({"message": "a private value"})).is_none());
    }

    #[tokio::test]
    async fn nano_repairs_invalid_arguments_without_replaying_them_and_shares_the_turn_budget() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let server = MockServer::start().await;
        let mut client = LlmClient::with_test_auth(AuthMode::Mistral(KEY.into()), server.uri());
        let directory = tempfile::tempdir().unwrap();
        client.enable_mistral_debug(directory.path().to_path_buf(), body().tools);
        let sequence = AtomicUsize::new(0);
        Mock::given(method("POST")).and(path("/v1/chat/completions"))
            .respond_with(move |request: &Request| {
                let payload: Value = request.body_json().unwrap();
                assert_eq!(payload["model"], "mistral-5-nano");
                assert_eq!(payload["messages"].as_array().unwrap().len(), 2);
                let system = payload["messages"][0]["content"].as_str().unwrap();
                assert!(!payload.to_string().contains("private echo"));
                assert!(system.matches("Regenerate your response").count() <= 1);
                let index = sequence.fetch_add(1, Ordering::SeqCst);
                let arguments = match index {
                    0 => {
                        assert!(!system.contains("Regenerate your response"));
                        json!({"name": ["private echo"]})
                    }
                    1 => {
                        assert!(system.contains("$.name: expected string, received array"));
                        json!("{}")
                    }
                    2 => {
                        assert!(system.contains("$.name: required field is missing"));
                        assert!(!system.contains("received array"));
                        json!("{\"name\":\"disk\"}")
                    }
                    _ => {
                        assert!(!system.contains("Regenerate your response"));
                        json!({"name": null})
                    }
                };
                ResponseTemplate::new(200).set_body_json(completion("tool_calls", json!({
                    "role":"assistant", "content":"",
                    "tool_calls":[{"id":"Abc123xYZ","function":{"name":"test_disk","arguments":arguments}}]
                })))
            }).expect(4).mount(&server).await;
        let mut budget = 2;
        let initial = body();
        let reply = client.send_message(initial.messages, initial.tools, initial.system, &mut budget, None)
            .await.unwrap();
        assert_eq!(budget, 0);
        assert!(matches!(&reply.content[0], ResponseBlock::ToolUse { input, .. } if input["name"] == "disk"));
        let retry = body();
        let error = client.send_message(retry.messages, retry.tools, retry.system, &mut budget, None)
            .await.unwrap_err();
        assert!(error.to_string().contains("$.name: expected string, received null"));
        let report = std::fs::read_to_string(directory.path().join("mistral-tool-rejection.json")).unwrap();
        assert!(report.contains("received null"));
        assert!(!report.contains("private echo"));
    }

    #[tokio::test]
    async fn flash_preserves_the_original_tool_flow_and_does_not_retry_invalid_calls() {
        let server = MockServer::start().await;
        let mut client = LlmClient::with_test_auth(AuthMode::Mistral(KEY.into()), server.uri());
        client.set_model_preferences(ModelPreferences { model: Some("mistral-5-flash".into()), reasoning: false });
        Mock::given(method("POST")).respond_with(|request: &Request| {
            let payload: Value = request.body_json().unwrap();
            assert_eq!(payload["model"], "mistral-5-flash");
            assert_eq!(payload["messages"][0]["content"], "Stable instructions");
            ResponseTemplate::new(200).set_body_json(completion("tool_calls", json!({
                "role":"assistant","content":"","tool_calls":[call("Abc123xYZ","test_disk","{}")]
            })))
        }).expect(1).mount(&server).await;
        let body = body();
        let mut budget = 2;
        let error = client.send_message(body.messages, body.tools, body.system, &mut budget, None)
            .await.unwrap_err();
        assert!(error.to_string().contains("required field is missing"));
        assert_eq!(budget, 2);
    }

    #[test]
    fn mistral_accepts_object_arguments_but_still_checks_tool_schema_and_ids() {
        let body = body();
        for (id, arguments, valid) in [
            ("Abc123xYZ", json!({"name":"disk"}), true),
            ("Abc123xYZ", json!({"name":123}), false),
            ("null", json!({"name":"disk"}), false),
        ] {
            let result = super::parse_response(
                Provider::Mistral,
                completion(
                    "tool_calls",
                    json!({
                        "role":"assistant", "content":"",
                        "tool_calls":[{"id":id,"type":"function","function":{"name":"test_disk","arguments":arguments}}]
                    }),
                ),
                &body,
                false,
                KEY,
            );
            assert_eq!(result.is_ok(), valid);
        }
    }

    #[test]
    fn mistral_replays_thinking_and_normalizes_foreign_tool_ids() {
        let chunks = json!([{"type":"thinking","thinking":[{"type":"text","text":"opaque continuation"}]},
            {"type":"text","text":"Checking"}]);
        let mut body = body();
        let response = super::parse_response(
            Provider::Mistral,
            completion(
                "tool_calls",
                json!({
                    "role":"assistant","content":chunks,
                    "tool_calls":[call("Abc123xYZ","test_disk",r#"{"name":"a"}"#)]
                }),
            ),
            &body,
            true,
            KEY,
        )
        .unwrap();
        assert!(!serde_json::to_string(&response)
            .unwrap()
            .contains("opaque continuation"));
        body.messages.push(Message {
            role: "assistant".into(),
            content: MessageContent::Blocks(vec![
                ContentBlock::Text {
                    text: "Checking".into(),
                },
                ContentBlock::ToolUse {
                    id: "Abc123xYZ".into(),
                    name: "test_disk".into(),
                    input: json!({"name":"a"}),
                },
                ContentBlock::ToolUse {
                    id: "foreign_tool_id".into(),
                    name: "test_disk".into(),
                    input: json!({"name":"b"}),
                },
            ]),
            reasoning: response.reasoning,
        });
        body.messages.push(Message {
            role: "user".into(),
            content: MessageContent::Blocks(vec![
                ContentBlock::ToolResult {
                    tool_use_id: "Abc123xYZ".into(),
                    content: "Done".into(),
                    is_error: None,
                },
                ContentBlock::ToolResult {
                    tool_use_id: "foreign_tool_id".into(),
                    content: "Denied".into(),
                    is_error: Some(true),
                },
            ]),
            reasoning: None,
        });
        let payload =
            super::request_body(Provider::Mistral, &body, Some("mistral-5-flash"), true, KEY)
                .unwrap();
        let messages = &payload["messages"];
        let mapped = messages[2]["tool_calls"][1]["id"].as_str().unwrap();
        assert!(super::valid_mistral_call_id(mapped));
        assert_eq!(messages[2]["tool_calls"][0]["id"], "Abc123xYZ");
        assert_eq!(messages[2]["tool_calls"][0]["index"], 0);
        assert_eq!(messages[2]["tool_calls"][1]["index"], 1);
        assert_eq!(messages[2]["content"], chunks);
        assert_eq!(
            messages[4],
            json!({"role":"tool","tool_call_id":mapped,"name":"test_disk","content":"Tool error: Denied"})
        );
        assert_eq!(payload["reasoning_effort"], "high");
        assert!(payload.get("thinking").is_none());
    }

    #[tokio::test]
    async fn mistral_nano_and_flash_share_the_official_transport_and_bounded_auxiliary_usage() {
        let server = MockServer::start().await;
        let mut client = LlmClient::with_test_auth(AuthMode::Mistral(KEY.into()), server.uri());
        Mock::given(method("POST")).and(path("/v1/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(|request: &Request| {
                assert!(!request.headers.contains_key("x-api-key"));
                let body: Value = request.body_json().unwrap();
                assert!(!contains_key(&body, KEY));
                let instructions = body["messages"][0]["content"].as_str().unwrap();
                let main = !body["tools"].is_null();
                assert_eq!(body["model"], if main { "mistral-5-flash" } else { "mistral-5-nano" });
                if main {
                    assert_eq!(body["reasoning_effort"], "high");
                } else {
                    assert!(body.get("reasoning_effort").is_none());
                }
                assert!(body.get("thinking").is_none());
                if !main {
                    assert!(body["max_tokens"].as_u64().unwrap() <= 500);
                }
                let text = if instructions.contains("health monitor") {
                    r#"{"noteworthy":true,"headline":"Disk","detail":"Disk is full."}"#
                } else if instructions.contains("auto-heal triage") {
                    r#"{"should_heal":true,"playbook_slug":"test","check_id":"disk","reason":"test"}"#
                } else { "Test text" };
                ResponseTemplate::new(200).set_body_json(json!({
                    "id":"completion","model":body["model"],"choices":[{"finish_reason":"stop",
                        "message":{"role":"assistant","content":text}}],
                    "usage":{"prompt_tokens":42,"completion_tokens":12,"prompt_tokens_details":{"cached_tokens":30}}
                }))
            }).expect(6).mount(&server).await;
        assert_eq!(client.generate_title("Test", None).await.unwrap(), "Test text");
        assert_eq!(
            client.generate_session_summary("Test").await.unwrap(),
            "Test text"
        );
        assert_eq!(
            client.generate_context_summary(None, "Test").await.unwrap(),
            "Test text"
        );
        assert!(
            client
                .analyze_diagnostics("disk", KEY)
                .await
                .unwrap()
                .noteworthy
        );
        assert!(
            client
                .triage_health_issues("{}", "[]")
                .await
                .unwrap()
                .should_heal
        );
        client.set_model_preferences(ModelPreferences {
            model: Some("mistral-5-flash".into()),
            reasoning: true,
        });
        let body = body();
        assert_eq!(
            client
                .send_message(body.messages, body.tools, body.system, &mut 2, None)
                .await
                .unwrap()
                .usage
                .cached_input_tokens,
            Some(30)
        );
    }

    #[tokio::test]
    async fn mistral_context_error_reaches_the_compression_path_without_retrying() {
        let server = MockServer::start().await;
        let client = LlmClient::with_test_auth(AuthMode::Mistral(KEY.into()), server.uri());
        Mock::given(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "message":"Prompt exceeds the maximum context length"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let body = body();
        let error = client
            .send_message(body.messages, body.tools, body.system, &mut 2, None)
            .await
            .unwrap_err();
        assert!(error.to_string().starts_with("Context limit exceeded:"));
    }

    #[test]
    fn replays_multiple_calls_and_errors_in_both_modes() {
        for thinking in [false, true] {
            let mut body = body();
            let response = parse_response(completion("tool_calls", json!({
                "role":"assistant","content":"Checking","reasoning_content":"opaque continuation",
                "tool_calls":[call("a","test_disk",r#"{"name":"a"}"#),call("b","test_disk",r#"{"name":"b"}"#)]
            })), &body, thinking, KEY).unwrap();
            assert_eq!(response.usage.cached_input_tokens, Some(30));
            assert_eq!(response.usage.reasoning_tokens, Some(8));
            assert_eq!(response.usage.input_tokens, 42);
            assert_eq!(response.usage.output_tokens, 17);
            assert!(!serde_json::to_string(&response)
                .unwrap()
                .contains("opaque continuation"));
            assert!(!format!("{response:?}").contains("opaque continuation"));
            body.messages.push(Message {
                role: "assistant".into(),
                content: MessageContent::Blocks(
                    response
                        .content
                        .into_iter()
                        .map(|block| match block {
                            ResponseBlock::Text { text } => ContentBlock::Text { text },
                            ResponseBlock::ToolUse { id, name, input } => {
                                ContentBlock::ToolUse { id, name, input }
                            }
                        })
                        .collect(),
                ),
                reasoning: response.reasoning,
            });
            body.messages.push(Message {
                role: "user".into(),
                content: MessageContent::Blocks(vec![
                    ContentBlock::ToolResult {
                        tool_use_id: "a".into(),
                        content: "Done".into(),
                        is_error: None,
                    },
                    ContentBlock::ToolResult {
                        tool_use_id: "b".into(),
                        content: format!("Denied {KEY}"),
                        is_error: Some(true),
                    },
                ]),
                reasoning: None,
            });
            let payload = request_body(&body, None, thinking, KEY).unwrap();
            assert_eq!(payload["max_tokens"], 300);
            assert_eq!(payload["messages"][2]["tool_calls"][1]["id"], "b");
            assert_eq!(
                payload["messages"][3],
                json!({"role":"tool","tool_call_id":"a","content":"Done"})
            );
            assert_eq!(
                payload["messages"][4],
                json!({"role":"tool","tool_call_id":"b","content":"Tool error: Denied [REDACTED]"})
            );
            if thinking {
                assert_eq!(
                    payload["messages"][2]["reasoning_content"],
                    "opaque continuation"
                );
                assert_eq!(payload["reasoning_effort"], "low");
            } else {
                assert!(payload["messages"][2]["reasoning_content"].is_null());
                assert_eq!(payload["thinking"]["type"], "disabled");
            }
        }
    }

    #[test]
    fn replays_final_reasoning_across_turns_and_formats_resumed_history_as_context() {
        let mut body = body();
        body.messages.push(Message {
            role: "assistant".into(),
            content: MessageContent::Text("A legacy answer".into()),
            reasoning: None,
        });
        body.messages.push(Message {
            role: "user".into(),
            content: MessageContent::Text("A new question".into()),
            reasoning: None,
        });
        body.messages.push(Message {
            role: "assistant".into(),
            content: MessageContent::Text("A previous answer".into()),
            reasoning: Some(ReasoningReplay::DeepSeek(
                "opaque final continuation".into(),
            )),
        });
        body.messages.push(Message {
            role: "user".into(),
            content: MessageContent::Text("A follow-up question".into()),
            reasoning: None,
        });
        let payload = request_body(&body, None, true, KEY).unwrap();
        assert_eq!(payload["messages"][1]["role"], "user");
        assert!(payload["messages"][1]["content"]
            .as_str()
            .unwrap()
            .contains("A legacy answer"));
        assert_eq!(
            payload["messages"][3]["reasoning_content"],
            "opaque final continuation"
        );
        assert_eq!(payload["messages"][4]["content"], "A follow-up question");
    }

    #[tokio::test]
    async fn authentication_errors_are_not_retried_or_logged_with_the_key() {
        let server = MockServer::start().await;
        let client = LlmClient::with_test_auth(AuthMode::DeepSeek(KEY.into()), server.uri());
        Mock::given(path("/chat/completions"))
            .respond_with(ResponseTemplate::new(401).set_body_string(KEY))
            .expect(1)
            .mount(&server)
            .await;
        let body = body();
        let error = client
            .send_message(body.messages, body.tools, body.system, &mut 2, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("DEEPSEEK_API_KEY"));
        assert!(!error.contains(KEY));
    }

    #[test]
    fn fails_closed_on_invalid_or_incomplete_tool_calls() {
        let body = body();
        for bad in [
            call("a", "test_disk", r#"{"name":"duplicate"}"#),
            call("b", "unknown", "{}"),
            call("b", "test_disk", "{"),
            call("b", "test_disk", r#"{"name":1}"#),
            call("", "test_disk", r#"{"name":"a"}"#),
        ] {
            let payload = completion(
                "tool_calls",
                json!({
                    "role":"assistant","content":null,"reasoning_content":"opaque continuation",
                    "tool_calls":[call("a","test_disk",r#"{"name":"a"}"#),bad]
                }),
            );
            assert!(parse_response(payload, &body, true, KEY).is_err());
        }
        let message = json!({"role":"assistant","content":"text"});
        assert!(parse_response(completion("length", message.clone()), &body, false, KEY).is_err());
        assert!(parse_response(completion("stop", message), &body, true, KEY).is_err());
    }

    #[tokio::test]
    async fn all_six_flows_use_the_official_deepseek_route_and_bounded_usage() {
        let server = MockServer::start().await;
        let mut client = LlmClient::with_test_auth(AuthMode::DeepSeek(KEY.into()), server.uri());
        client.set_model_preferences(ModelPreferences {
            model: Some(FLASH_MODEL.into()),
            reasoning: true,
        });
        Mock::given(method("POST")).and(path("/chat/completions"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(|request: &Request| {
                assert!(!request.headers.contains_key("x-api-key"));
                assert!(!request.headers.contains_key("anthropic-version"));
                let body: Value = request.body_json().unwrap();
                assert_eq!(body["model"], FLASH_MODEL);
                assert!(!contains_key(&body, KEY));
                let instructions = body["messages"][0]["content"].as_str().unwrap();
                let main = !body["tools"].is_null();
                assert_eq!(body["thinking"]["type"], if main { "enabled" } else { "disabled" });
                if !main {
                    assert!(body["max_tokens"].as_u64().unwrap() <= 500);
                }
                let text = if instructions.contains("health monitor") {
                    r#"{"noteworthy":true,"headline":"Disk","detail":"Disk is full."}"#
                } else if instructions.contains("auto-heal triage") {
                    r#"{"should_heal":true,"playbook_slug":"test","check_id":"disk","reason":"test"}"#
                } else {
                    "Test text"
                };
                ResponseTemplate::new(200).set_body_json(completion("stop", json!({
                    "role":"assistant","content":text,"reasoning_content":if main { Some("opaque continuation") } else { None }
                })))
            }).expect(6).mount(&server).await;
        assert_eq!(client.generate_title("Test", None).await.unwrap(), "Test text");
        assert_eq!(
            client.generate_session_summary("Test").await.unwrap(),
            "Test text"
        );
        assert_eq!(
            client
                .generate_context_summary(Some("Earlier"), "Test")
                .await
                .unwrap(),
            "Test text"
        );
        assert!(
            client
                .analyze_diagnostics("disk", KEY)
                .await
                .unwrap()
                .noteworthy
        );
        assert!(
            client
                .triage_health_issues("{}", "[]")
                .await
                .unwrap()
                .should_heal
        );
        let body = body();
        assert_eq!(
            client
                .send_message(body.messages, body.tools, body.system, &mut 2, None)
                .await
                .unwrap()
                .usage
                .cached_input_tokens,
            Some(30)
        );
    }
}
