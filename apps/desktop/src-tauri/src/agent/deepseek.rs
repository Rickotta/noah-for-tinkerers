use std::collections::HashSet;

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use super::{
    contains_key, schema_matches, ApiRequest, ContentBlock, DeepSeekReasoning, MessageContent,
    Response, ResponseBlock, Usage,
};

pub(super) const FLASH_MODEL: &str = "deepseek-flash";

pub(super) fn request_body(
    body: &ApiRequest,
    model: Option<&str>,
    thinking: bool,
    key: &str,
) -> Result<Value> {
    let instructions = body
        .system
        .iter()
        .map(|block| block.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut messages = vec![json!({"role": "system", "content": redact(&instructions, key)})];

    // A resumed session or a manual provider/mode switch may have no DeepSeek
    // reasoning for older assistant messages. Keep that prefix as conversation
    // context, without inventing reasoning or treating it as system instructions.
    let replay_reasoning = thinking && !body.tools.is_empty();
    let first = if replay_reasoning {
        body.messages
            .iter()
            .rposition(|message| message.role == "assistant" && message.reasoning.is_none())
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
            (HashSet::new(), HashSet::new()),
            |(mut calls, mut results), block| {
                match block {
                    ContentBlock::ToolUse { id, .. } => {
                        calls.insert(id.as_str());
                    }
                    ContentBlock::ToolResult { tool_use_id, .. } => {
                        results.insert(tool_use_id.as_str());
                    }
                    ContentBlock::Text { .. } => {}
                }
                (calls, results)
            },
        );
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
                            calls.push(json!({"id": id, "type":"function", "function":{
                                "name": name, "arguments": serde_json::to_string(input)?
                            }}));
                            if !result_ids.contains(id.as_str()) {
                                outputs.push(tool_output(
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
                            if call_ids.contains(tool_use_id.as_str()) {
                                ensure!(
                                    recorded.insert(tool_use_id.as_str()),
                                    "Repeated DeepSeek tool result in history"
                                );
                                outputs.push(tool_output(
                                    tool_use_id,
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
            if replay_reasoning {
                item["reasoning_content"] = json!(
                    message
                        .reasoning
                        .as_ref()
                        .context("Missing DeepSeek reasoning in session history")?
                        .0
                );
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
        "model": model.unwrap_or(FLASH_MODEL),
        "messages": messages,
        "max_tokens": body.max_tokens,
        "thinking": {"type": if thinking { "enabled" } else { "disabled" }},
        "stream": false,
    });
    if !body.tools.is_empty() {
        payload["tools"] =
            json!(body.tools.iter().map(|tool| json!({
            "type":"function", "function":{
                "name":tool.name, "description":tool.description, "parameters":tool.input_schema
            }
        })).collect::<Vec<_>>());
    }
    if thinking {
        payload["reasoning_effort"] = json!("low");
    }
    ensure!(
        !contains_key(&payload, key),
        "A DeepSeek request field contains the API key"
    );
    Ok(payload)
}

fn redact(text: &str, key: &str) -> String {
    text.replace(key, "[REDACTED]")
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
    content: Option<String>,
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<Call>>,
}

#[derive(Deserialize)]
struct Call {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    function: Function,
}

#[derive(Deserialize)]
struct Function {
    name: String,
    arguments: String,
}

#[derive(Deserialize)]
struct TokenUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
    prompt_cache_hit_tokens: Option<u32>,
    completion_tokens_details: Option<OutputTokens>,
}

#[derive(Deserialize)]
struct OutputTokens {
    reasoning_tokens: Option<u32>,
}

pub(super) fn parse_response(
    payload: Value,
    body: &ApiRequest,
    thinking: bool,
    key: &str,
) -> Result<Response> {
    ensure!(
        payload["error"].is_null(),
        "DeepSeek could not complete the request"
    );
    ensure!(
        !contains_key(&payload, key),
        "DeepSeek returned sensitive credential data"
    );
    let Completion {
        id,
        model,
        mut choices,
        usage,
    } = serde_json::from_value(payload)
        .map_err(|_| anyhow::anyhow!("Malformed DeepSeek response"))?;
    ensure!(choices.len() == 1, "Expected one DeepSeek response choice");
    let Choice {
        finish_reason,
        message,
    } = choices.remove(0);
    ensure!(message.role == "assistant", "Invalid DeepSeek message role");
    let calls = message.tool_calls.unwrap_or_default();
    let stop_reason = match (finish_reason.as_str(), calls.is_empty()) {
        ("stop", true) => "end_turn",
        ("tool_calls", false) => "tool_use",
        ("length", _) => bail!("DeepSeek reached the output token limit"),
        ("content_filter", _) => bail!("DeepSeek refused the request"),
        _ => bail!("DeepSeek returned an incomplete or inconsistent response"),
    };
    if thinking && !body.tools.is_empty() {
        ensure!(
            message.reasoning_content.is_some(),
            "DeepSeek omitted reasoning required for tool replay"
        );
    }
    let reasoning = message
        .reasoning_content
        .filter(|_| thinking)
        .map(DeepSeekReasoning);
    let mut content = Vec::new();
    if let Some(text) = message.content.filter(|text| !text.trim().is_empty()) {
        content.push(ResponseBlock::Text { text });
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
            call.kind == "function" && !call.id.trim().is_empty() && ids.insert(call.id.clone()),
            "Invalid or repeated DeepSeek tool call ID"
        );
        let tool = body
            .tools
            .iter()
            .find(|tool| tool.name == call.function.name)
            .context("DeepSeek requested an unavailable tool")?;
        let input: Value = serde_json::from_str(&call.function.arguments)
            .map_err(|_| anyhow::anyhow!("Invalid DeepSeek tool arguments"))?;
        ensure!(
            input.is_object()
                && schema_matches(&input, &tool.input_schema)
                && !contains_key(&input, key),
            "DeepSeek tool arguments do not match the tool schema"
        );
        content.push(ResponseBlock::ToolUse {
            id: call.id,
            name: call.function.name,
            input,
        });
    }
    ensure!(!content.is_empty(), "DeepSeek returned no output");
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
            cached_input_tokens: usage.prompt_cache_hit_tokens,
            reasoning_tokens: usage
                .completion_tokens_details
                .and_then(|details| details.reasoning_tokens),
        },
        reasoning,
    })
}

pub(super) fn api_error(status: reqwest::StatusCode) -> String {
    match status.as_u16() {
        401 => {
            "401 · DeepSeek rejected your API key. Check DEEPSEEK_API_KEY and restart Noah.".into()
        }
        402 => "402 · The DeepSeek account has insufficient balance.".into(),
        403 => "403 · The DeepSeek API key does not have permission for this request.".into(),
        429 => "429 · DeepSeek rate limit reached. Wait a moment and try again.".into(),
        500..=599 => format!("{status} · DeepSeek is temporarily unavailable. Please try again."),
        _ => format!("DeepSeek request failed ({status})."),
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
            reasoning: Some(DeepSeekReasoning("opaque final continuation".into())),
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
            .send_message(body.messages, body.tools, body.system, None)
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
        let body = body();
        assert_eq!(
            client
                .send_message(body.messages, body.tools, body.system, None)
                .await
                .unwrap()
                .usage
                .cached_input_tokens,
            Some(30)
        );
    }
}
