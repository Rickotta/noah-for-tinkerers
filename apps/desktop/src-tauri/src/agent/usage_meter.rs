use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::Serialize;
use serde_json::Value;

use super::llm_client::Provider;
use super::model_catalog::{valid_model_id, ModelCatalog};

tokio::task_local! {
    static INTERVENTION: UsageMeter;
}

#[derive(Clone)]
pub(crate) struct UsageMeter {
    started: Instant,
    catalog: Arc<ModelCatalog>,
    requests: Arc<Mutex<Vec<RequestUsage>>>,
}

#[derive(Clone, Serialize)]
struct RequestUsage {
    provider: Provider,
    model: String,
    tokens: Option<Tokens>,
    estimated_usd: Option<f64>,
}

#[derive(Clone, Serialize)]
struct Tokens {
    input: u64,
    cached_input: u64,
    cache_write: u64,
    output: u64,
    reasoning: Option<u64>,
}

#[derive(Serialize)]
pub(crate) struct InterventionUsage {
    pub duration_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_usd: Option<f64>,
    pub known_cost_usd: f64,
    pub requests_without_usage: usize,
    pub unpriced_requests: usize,
    requests: Vec<RequestUsage>,
}

impl UsageMeter {
    pub fn new(catalog: Arc<ModelCatalog>) -> Self {
        Self {
            started: Instant::now(),
            catalog,
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub async fn scope<T>(&self, future: impl Future<Output = T>) -> T {
        INTERVENTION.scope(self.clone(), future).await
    }

    pub fn finish(&self) -> InterventionUsage {
        let requests = self
            .requests
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default();
        let mut summary = InterventionUsage {
            duration_ms: self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            input_tokens: 0,
            output_tokens: 0,
            estimated_usd: None,
            known_cost_usd: 0.0,
            requests_without_usage: 0,
            unpriced_requests: 0,
            requests,
        };
        for request in &summary.requests {
            if let Some(tokens) = &request.tokens {
                summary.input_tokens = summary.input_tokens.saturating_add(tokens.input);
                summary.output_tokens = summary.output_tokens.saturating_add(tokens.output);
            } else {
                summary.requests_without_usage += 1;
            }
            if let Some(cost) = request.estimated_usd {
                summary.known_cost_usd += cost;
            } else {
                summary.unpriced_requests += 1;
            }
        }
        if summary.unpriced_requests == 0 {
            summary.estimated_usd = Some(summary.known_cost_usd);
        }
        summary
    }
}

fn read_tokens(provider: Provider, usage: &Value) -> Option<Tokens> {
    let (input, cached_input, cache_write, output, reasoning) = match provider {
        Provider::Anthropic => {
            let hits = usage["cache_read_input_tokens"].as_u64().unwrap_or(0);
            let writes = usage["cache_creation_input_tokens"].as_u64().unwrap_or(0);
            (
                usage["input_tokens"]
                    .as_u64()?
                    .checked_add(hits)?
                    .checked_add(writes)?,
                hits,
                writes,
                usage["output_tokens"].as_u64()?,
                None,
            )
        }
        Provider::OpenAi => (
            usage["input_tokens"].as_u64()?,
            usage["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or(0),
            usage["input_tokens_details"]["cache_write_tokens"]
                .as_u64()
                .unwrap_or(0),
            usage["output_tokens"].as_u64()?,
            usage["output_tokens_details"]["reasoning_tokens"].as_u64(),
        ),
        Provider::DeepSeek | Provider::Mistral => (
            usage["prompt_tokens"].as_u64()?,
            usage["prompt_cache_hit_tokens"]
                .as_u64()
                .or_else(|| usage["prompt_tokens_details"]["cached_tokens"].as_u64())
                .unwrap_or(0),
            0,
            usage["completion_tokens"].as_u64()?,
            usage["completion_tokens_details"]["reasoning_tokens"].as_u64(),
        ),
    };
    (cached_input <= input && cache_write <= input - cached_input).then_some(Tokens {
        input,
        cached_input,
        cache_write,
        output,
        reasoning,
    })
}

pub(crate) fn record(provider: Provider, requested: &str, payload: &Value) {
    let _ = INTERVENTION.try_with(|meter| {
        let reported = payload["model"]
            .as_str()
            .filter(|id| meter.catalog.rates(provider, id).is_some());
        let model = reported
            .or_else(|| valid_model_id(requested).then_some(requested))
            .unwrap_or("unknown");
        let tokens = read_tokens(provider, &payload["usage"]);
        let rates = meter.catalog.rates(provider, model);
        let estimated_usd = tokens.as_ref().zip(rates).and_then(|(tokens, rates)| {
            let write_rate = if tokens.cache_write == 0 {
                0.0
            } else {
                rates.cache_write?
            };
            let regular = tokens.input - tokens.cached_input - tokens.cache_write;
            Some(
                (regular as f64 * rates.input
                    + tokens.cached_input as f64 * rates.cached_input
                    + tokens.cache_write as f64 * write_rate
                    + tokens.output as f64 * rates.output)
                    / 1_000_000.0,
            )
        });
        if let Ok(mut requests) = meter.requests.lock() {
            requests.push(RequestUsage {
                provider,
                model: model.to_string(),
                tokens,
                estimated_usd,
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn usage_meter_prices_cached_and_reasoning_tokens_without_double_counting() {
        let meter = UsageMeter::new(Arc::new(ModelCatalog::default()));
        meter.scope(async {
            record(Provider::Mistral, "mistral-5-nano", &json!({
                "model":"mistral-5-0-nano","usage":{"prompt_tokens":1000,"prompt_tokens_details":{"cached_tokens":600},
                    "completion_tokens":120,"completion_tokens_details":{"reasoning_tokens":20}}
            }));
            record(Provider::Anthropic, "claude-sonnet-4-20250514", &json!({
                "usage":{"input_tokens":100,"cache_read_input_tokens":50,"cache_creation_input_tokens":20,"output_tokens":10}
            }));
        }).await;
        let totals = meter.finish();
        assert_eq!((totals.input_tokens, totals.output_tokens), (1170, 130));
        let expected = (400.0 * 0.105
            + 600.0 * 0.0125
            + 120.0 * 0.30
            + 100.0 * 3.0
            + 50.0 * 0.3
            + 20.0 * 3.75
            + 10.0 * 15.0)
            / 1_000_000.0;
        assert!((totals.estimated_usd.unwrap() - expected).abs() < 1e-12);
        assert!(serde_json::to_value(&totals).unwrap()["requests"][0]["tokens"]["reasoning"] == 20);
    }

    #[tokio::test]
    async fn usage_meter_marks_failed_requests_as_unknown_and_persists_the_intervention() {
        let meter = UsageMeter::new(Arc::new(ModelCatalog::default()));
        meter
            .scope(async {
                record(Provider::Mistral, "mistral-5-flash", &Value::Null);
            })
            .await;
        let totals = meter.finish();
        assert_eq!(totals.requests_without_usage, 1);
        assert!(totals.estimated_usd.is_none());
        let conn = crate::safety::journal::init_db(":memory:").unwrap();
        crate::safety::journal::create_session_record(&conn, "session", "2026-12-27T00:00:00Z")
            .unwrap();
        crate::safety::journal::save_intervention_usage(
            &conn, "session", "turn", "failed", &totals,
        )
        .unwrap();
        let (duration, stored): (u64, String) = conn.query_row(
            "SELECT duration_ms, usage_json FROM llm_interventions WHERE session_id = 'session'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).unwrap();
        assert_eq!(duration, totals.duration_ms);
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap()["requests_without_usage"],
            1
        );
        crate::safety::journal::delete_session(&conn, "session").unwrap();
        crate::safety::journal::save_intervention_usage(
            &conn, "session", "turn", "failed", &totals,
        )
        .unwrap();
        let count: u64 = conn
            .query_row("SELECT COUNT(*) FROM llm_interventions", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
    }
}
