use super::{ApiRequest, ContentBlock, MessageContent, Response, ResponseBlock, Usage};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;

const MAIN_MODEL: &str = "gpt-5.4";
const AUX_MODEL: &str = "gpt-5.4-mini";

pub(super) fn request_body(body: &ApiRequest, main: bool, key: &str) -> Result<Value> {
    let (model_var, default_model) = if main {
        ("NOAH_OPENAI_MODEL", MAIN_MODEL)
    } else {
        ("NOAH_OPENAI_AUX_MODEL", AUX_MODEL)
    };
    let model = std::env::var(model_var)
        .ok()
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| default_model.to_string());
    encode_request(body, &model, key)
}

fn encode_request(body: &ApiRequest, model: &str, key: &str) -> Result<Value> {
    let instructions = body
        .system
        .iter()
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let result_ids: HashSet<_> = history_blocks(body)
        .filter_map(|block| match block {
            ContentBlock::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();
    let mut input = Vec::new();
    let mut pending = HashSet::new();
    for message in &body.messages {
        let text_item = |text: &str| json!({"role": message.role, "content": redact(text, key)});
        match &message.content {
            MessageContent::Text(text) => input.push(text_item(text)),
            MessageContent::Blocks(blocks) => {
                for block in blocks {
                    match block {
                        ContentBlock::Text { text } => input.push(text_item(text)),
                        ContentBlock::ToolUse {
                            id,
                            name,
                            input: arguments,
                        } => {
                            ensure!(
                                !id.is_empty() && pending.insert(id.as_str()),
                                "Invalid tool call in OpenAI history"
                            );
                            input.push(json!({
                                "type": "function_call",
                                "call_id": id,
                                "name": name,
                                "arguments": serde_json::to_string(arguments)?,
                            }));
                            // A stopped turn can leave a call in history with no result.
                            // Replay that fact without executing anything.
                            if !result_ids.contains(id.as_str()) {
                                pending.remove(id.as_str());
                                input.push(tool_output(
                                    id,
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
                            ensure!(
                                pending.remove(tool_use_id.as_str()),
                                "Unmatched tool result in OpenAI history"
                            );
                            input.push(tool_output(
                                tool_use_id,
                                &redact(content, key),
                                is_error.unwrap_or(false),
                            ));
                        }
                    }
                }
            }
        }
    }

    let tools: Vec<_> = body
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "name": tool.name,
                "description": tool.description,
                "parameters": tool.input_schema,
                "strict": false,
            })
        })
        .collect();
    let payload = json!({
        "model": model,
        "instructions": redact(&instructions, key),
        "input": input,
        "tools": tools,
        "max_output_tokens": body.max_tokens,
        "store": false,
        "truncation": "disabled",
    });
    ensure!(
        !contains_key(&payload, key),
        "An OpenAI request field contains the API key"
    );
    Ok(payload)
}

fn history_blocks(body: &ApiRequest) -> impl Iterator<Item = &ContentBlock> {
    body.messages
        .iter()
        .filter_map(|message| match &message.content {
            MessageContent::Blocks(blocks) => Some(blocks),
            MessageContent::Text(_) => None,
        })
        .flatten()
}

fn tool_output(id: &str, content: &str, is_error: bool) -> Value {
    // The Responses API accepts a string output and has no is_error field.
    let output = if is_error {
        format!("Tool error: {content}")
    } else {
        content.to_string()
    };
    json!({"type": "function_call_output", "call_id": id, "output": output})
}

fn redact(text: &str, key: &str) -> String {
    text.replace(key, "[REDACTED]")
}

fn contains_key(value: &Value, key: &str) -> bool {
    match value {
        Value::String(text) => text.contains(key),
        Value::Array(values) => values.iter().any(|value| contains_key(value, key)),
        Value::Object(fields) => fields
            .iter()
            .any(|(name, value)| name.contains(key) || contains_key(value, key)),
        _ => false,
    }
}

#[derive(Deserialize)]
struct OpenAiResponse {
    id: String,
    model: String,
    output: Vec<OutputItem>,
    usage: Option<Usage>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OutputItem {
    Message {
        role: String,
        status: String,
        content: Vec<OutputContent>,
    },
    FunctionCall {
        call_id: String,
        name: String,
        arguments: String,
        status: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum OutputContent {
    OutputText { text: String },
    Refusal {},
}

pub(super) fn parse_response(payload: Value, body: &ApiRequest, key: &str) -> Result<Response> {
    ensure!(
        payload["status"] == "completed",
        "OpenAI did not complete the response"
    );
    ensure!(
        !contains_key(&payload, key),
        "OpenAI returned sensitive credential data"
    );
    let response: OpenAiResponse = serde_json::from_value(payload)
        .map_err(|_| anyhow::anyhow!("Malformed OpenAI response"))?;
    let mut content = Vec::new();
    let mut calls: HashSet<_> = history_blocks(body)
        .filter_map(|block| match block {
            ContentBlock::ToolUse { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let mut has_tools = false;
    for item in &response.output {
        match item {
            OutputItem::Message {
                role,
                status,
                content: parts,
            } => {
                ensure!(
                    role == "assistant" && status == "completed",
                    "Invalid OpenAI message"
                );
                for part in parts {
                    let text = match part {
                        OutputContent::OutputText { text } => text,
                        OutputContent::Refusal {} => anyhow::bail!("OpenAI refused the request"),
                    };
                    content.push(ResponseBlock::Text { text: text.clone() });
                }
            }
            OutputItem::FunctionCall {
                call_id,
                name,
                arguments,
                status,
            } => {
                ensure!(
                    status.as_deref().is_none_or(|status| status == "completed")
                        && !call_id.trim().is_empty()
                        && calls.insert(call_id.as_str()),
                    "Invalid or repeated OpenAI tool call ID"
                );
                let tool = body
                    .tools
                    .iter()
                    .find(|tool| &tool.name == name)
                    .context("OpenAI requested an unavailable tool")?;
                let input: Value = serde_json::from_str(arguments)
                    .map_err(|_| anyhow::anyhow!("Invalid OpenAI tool arguments"))?;
                ensure!(
                    input.is_object()
                        && schema_matches(&input, &tool.input_schema)
                        && !contains_key(&input, key),
                    "OpenAI tool arguments do not match the tool schema"
                );
                content.push(ResponseBlock::ToolUse {
                    id: call_id.clone(),
                    name: name.clone(),
                    input,
                });
                has_tools = true;
            }
        }
    }
    ensure!(!content.is_empty(), "OpenAI returned no output");
    Ok(Response {
        id: response.id,
        model: response.model,
        response_type: "message".into(),
        role: "assistant".into(),
        content,
        stop_reason: Some(if has_tools { "tool_use" } else { "end_turn" }.into()),
        usage: response.usage.context("Missing OpenAI token usage")?,
    })
}

// Validate the schema constraints used in Noah's tool definitions. Domain and
// safety checks still run in the orchestrator and tools.
fn schema_matches(value: &Value, schema: &Value) -> bool {
    let type_matches = match schema["type"].as_str() {
        Some("object") => value.is_object(),
        Some("array") => value.is_array(),
        Some("string") => value.is_string(),
        Some("integer") => value.is_i64() || value.is_u64(),
        Some("number") => value.is_number(),
        Some("boolean") => value.is_boolean(),
        None => true,
        Some(_) => false,
    };
    if !type_matches
        || schema["enum"]
            .as_array()
            .is_some_and(|options| !options.contains(value))
    {
        return false;
    }
    if let Some(fields) = value.as_object() {
        if schema["required"].as_array().is_some_and(|required| {
            required
                .iter()
                .any(|name| !name.as_str().is_some_and(|name| fields.contains_key(name)))
        }) {
            return false;
        }
        return fields
            .iter()
            .all(|(name, value)| match schema["properties"].get(name) {
                Some(property) => schema_matches(value, property),
                None => schema["additionalProperties"] != false,
            });
    }
    if let Some(items) = value.as_array() {
        return length_matches(items.len(), schema, "minItems", "maxItems")
            && (schema["items"].is_null()
                || items
                    .iter()
                    .all(|item| schema_matches(item, &schema["items"])));
    }
    if let Some(text) = value.as_str() {
        return length_matches(text.chars().count(), schema, "minLength", "maxLength");
    }
    if let Some(number) = value.as_f64() {
        return schema["minimum"].as_f64().is_none_or(|min| number >= min)
            && schema["maximum"].as_f64().is_none_or(|max| number <= max);
    }
    true
}

fn length_matches(len: usize, schema: &Value, min: &str, max: &str) -> bool {
    schema[min].as_u64().is_none_or(|bound| len as u64 >= bound)
        && schema[max].as_u64().is_none_or(|bound| len as u64 <= bound)
}

pub(super) fn api_error(status: reqwest::StatusCode) -> String {
    match status.as_u16() {
        401 => "401 · OpenAI rejected your API key. Check OPENAI_API_KEY and restart Noah.".into(),
        403 => "403 · Check that your OpenAI API key has access to the selected model.".into(),
        429 => "429 · OpenAI rate limit or quota reached. Check your OpenAI account or try again later.".into(),
        500..=599 => format!("{status} · OpenAI is temporarily unavailable. Please try again."),
        _ => format!("OpenAI request failed ({status}). Check your model configuration in Noah."),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{system_text, AuthMode, LlmClient, Message, ToolDef};
    use super::*;
    use wiremock::{
        matchers::{header, method, path},
        Mock, MockServer, Request, ResponseTemplate,
    };

    const KEY: &str = "openai-test-credential";
    const ANTHROPIC_KEY: &str = "anthropic-test-credential";

    fn tool() -> ToolDef {
        ToolDef {
            name: "test_tool".into(),
            description: "Test function".into(),
            input_schema: json!({"type":"object","properties":{"name":{"type":"string"}},"required":["name"]}),
        }
    }

    fn completed(output: Value) -> Value {
        json!({
            "status":"completed", "id":"resp_1", "model": MAIN_MODEL,
            "usage":{"input_tokens":42,"output_tokens":17}, "output":output
        })
    }

    fn message(text: &str) -> Value {
        json!({"type":"message","role":"assistant","status":"completed",
            "content":[{"type":"output_text","text":text}]})
    }

    fn call(id: &str, name: &str, arguments: &str) -> Value {
        json!({"type":"function_call","call_id":id,"name":name,"arguments":arguments,
            "status":"completed"})
    }

    fn chat_request() -> ApiRequest {
        ApiRequest {
            model: "claude".into(),
            max_tokens: 4096,
            system: system_text("Use local tools."),
            messages: vec![Message {
                role: "user".into(),
                content: MessageContent::Text("Check the disk.".into()),
            }],
            tools: vec![tool()],
        }
    }

    #[test]
    fn replays_ordered_text_calls_and_results() {
        let mut body = chat_request();
        let response = parse_response(
            completed(json!([
                message("Checking"),
                call("call_a", "test_tool", r#"{"name":"a"}"#),
                call("call_b", "test_tool", r#"{"name":"b"}"#),
            ])),
            &body,
            KEY,
        )
        .unwrap();
        assert_eq!(response.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(response.usage.input_tokens, 42);
        assert_eq!(response.usage.output_tokens, 17);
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
        });
        body.messages.push(Message {
            role: "user".into(),
            content: MessageContent::Blocks(vec![
                ContentBlock::ToolResult {
                    tool_use_id: "call_a".into(),
                    content: "Done".into(),
                    is_error: None,
                },
                ContentBlock::ToolResult {
                    tool_use_id: "call_b".into(),
                    content: format!("Denied {KEY}"),
                    is_error: Some(true),
                },
            ]),
        });
        let payload = encode_request(&body, "configured-model", KEY).unwrap();
        assert_eq!(payload["model"], "configured-model");
        assert_eq!(payload["instructions"], "Use local tools.");
        assert_eq!(payload["tools"][0]["parameters"], tool().input_schema);
        assert_eq!(payload["tools"][0]["strict"], false);
        assert_eq!(
            payload["input"],
            json!([
                {"role":"user","content":"Check the disk."},
                {"role":"assistant","content":"Checking"},
                {"type":"function_call","call_id":"call_a","name":"test_tool","arguments":"{\"name\":\"a\"}"},
                {"type":"function_call","call_id":"call_b","name":"test_tool","arguments":"{\"name\":\"b\"}"},
                {"type":"function_call_output","call_id":"call_a","output":"Done"},
                {"type":"function_call_output","call_id":"call_b","output":"Tool error: Denied [REDACTED]"}
            ])
        );
    }

    #[test]
    fn rejects_the_batch_if_any_call_is_invalid() {
        let body = chat_request();
        for bad in [
            call("call_a", "test_tool", r#"{"name":"duplicate"}"#),
            call("call_b", "unknown", "{}"),
            call("call_b", "test_tool", "{"),
            call("call_b", "test_tool", "[]"),
            call("call_b", "test_tool", "{}"),
            call("call_b", "test_tool", r#"{"name":1}"#),
            call("", "test_tool", r#"{"name":"a"}"#),
        ] {
            let payload = completed(json!([call("call_a", "test_tool", r#"{"name":"a"}"#), bad]));
            assert!(parse_response(payload, &body, KEY).is_err());
        }
        let mut payload = completed(json!([call("call_a", "test_tool", r#"{"name":"a"}"#)]));
        payload["status"] = json!("incomplete");
        assert!(parse_response(payload, &body, KEY).is_err());
        assert!(parse_response(completed(json!([message(KEY)])), &body, KEY).is_err());
    }

    async fn local_client(auth: AuthMode) -> (MockServer, LlmClient) {
        let server = MockServer::start().await;
        let mut client = LlmClient::with_auth(auth);
        client.api_url_override = Some(server.uri());
        // Ignore development proxies for local test traffic.
        client.client = reqwest::Client::builder().no_proxy().build().unwrap();
        (server, client)
    }

    #[tokio::test]
    async fn routes_all_six_entry_points_and_isolates_credentials() {
        let (server, mut client) = local_client(AuthMode::OpenAi(KEY.into())).await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .and(header("authorization", format!("Bearer {KEY}").as_str()))
            .respond_with(|request: &Request| {
                assert!(!request.headers.contains_key("x-api-key"));
                assert!(!request.headers.contains_key("anthropic-version"));
                let body: Value = request.body_json().unwrap();
                assert_eq!(body["store"], false);
                assert_eq!(body["truncation"], "disabled");
                assert!(!contains_key(&body, KEY));
                let instructions = body["instructions"].as_str().unwrap();
                let text = if instructions.contains("health monitor") {
                    r#"{"noteworthy":true,"headline":"Disk","detail":"Disk is full."}"#
                } else if instructions.contains("auto-heal triage") {
                    r#"{"should_heal":true,"playbook_slug":"test","check_id":"disk","reason":"test"}"#
                } else {
                    "Test text"
                };
                ResponseTemplate::new(200).set_body_json(completed(json!([message(text)])))
            })
            .expect(6)
            .mount(&server).await;
        assert_eq!(client.generate_title("Test").await.unwrap(), "Test text");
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
        let body = chat_request();
        assert_eq!(
            client
                .send_message(body.messages, body.tools, body.system, None)
                .await
                .unwrap()
                .usage
                .input_tokens,
            42
        );
        let requests = server.received_requests().await.unwrap();
        for (request, (var, default)) in requests.iter().zip(
            [("NOAH_OPENAI_AUX_MODEL", AUX_MODEL); 5]
                .into_iter()
                .chain([("NOAH_OPENAI_MODEL", MAIN_MODEL)]),
        ) {
            let body: Value = request.body_json().unwrap();
            let model = std::env::var(var)
                .ok()
                .filter(|model| !model.trim().is_empty())
                .unwrap_or_else(|| default.to_string());
            assert_eq!(body["model"], model);
        }
        client.set_auth(AuthMode::ApiKey(ANTHROPIC_KEY.into()));
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", ANTHROPIC_KEY))
            .and(header("anthropic-version", "2023-06-01"))
            .respond_with(|request: &Request| {
                assert!(!request.headers.contains_key("authorization"));
                ResponseTemplate::new(200).set_body_json(json!({
                    "id":"msg_1","type":"message","role":"assistant","model":"claude",
                    "content":[{"type":"text","text":"Claude title"}],
                    "usage":{"input_tokens":1,"output_tokens":1}
                }))
            })
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(client.generate_title("Test").await.unwrap(), "Claude title");
    }

    #[tokio::test]
    async fn handles_http_errors_without_exposing_provider_bodies() {
        for (status, expected, message) in [
            (401, "API key", KEY),
            (403, "access", KEY),
            (429, "rate limit", KEY),
            (503, "temporarily unavailable", KEY),
            (400, "Context limit exceeded:", "context_length_exceeded"),
        ] {
            let (server, client) = local_client(AuthMode::OpenAi(KEY.into())).await;
            Mock::given(path("/v1/responses"))
                .respond_with(ResponseTemplate::new(status).set_body_string(message))
                .expect(1)
                .mount(&server)
                .await;
            let error = client.generate_title("Test").await.unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
            assert!(!error.contains(message));
        }
    }

    #[tokio::test]
    async fn retries_transient_main_request_and_rejects_incomplete_response() {
        let (server, client) = local_client(AuthMode::OpenAi(KEY.into())).await;
        Mock::given(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        let mut incomplete = completed(json!([call("call_a", "test_tool", r#"{"name":"a"}"#)]));
        incomplete["status"] = json!("incomplete");
        Mock::given(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(200).set_body_json(incomplete))
            .expect(1)
            .mount(&server)
            .await;
        let body = chat_request();
        let error = client
            .send_message(body.messages, body.tools, body.system, None)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "OpenAI did not complete the response");
    }

    #[tokio::test]
    async fn does_not_follow_openai_redirects() {
        let (server, client) = local_client(AuthMode::OpenAi(KEY.into())).await;
        let other_server = MockServer::start().await;
        Mock::given(path("/v1/responses"))
            .respond_with(
                ResponseTemplate::new(307).insert_header("location", other_server.uri().as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert!(client.generate_title("Test").await.is_err());
        assert!(other_server.received_requests().await.unwrap().is_empty());
    }
}
