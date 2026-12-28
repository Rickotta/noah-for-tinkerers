use std::sync::{Arc, Mutex};
use std::time::Instant;
use std::{future::Future, io::Read, path::Path};

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::llm_client::Provider;
use super::model_catalog::{valid_model_id, ModelCatalog};

tokio::task_local! {
    static INTERVENTION: UsageMeter;
}

#[derive(Clone, Copy, Default, Serialize)]
pub(crate) struct Quota {
    pub calls: u64,
    pub tokens: u64,
    pub iterations: u64,
}

impl Quota {
    fn plus(self, other: Self) -> Self {
        Self {
            calls: self.calls.saturating_add(other.calls),
            tokens: self.tokens.saturating_add(other.tokens),
            iterations: self.iterations.saturating_add(other.iterations),
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Budget {
    calls: u64,
    tokens: u64,
    iterations: u64,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            calls: 64,
            tokens: 300_000,
            iterations: 40,
        }
    }
}

impl Budget {
    fn load(config: &Path) -> Result<Self> {
        let path = config.join("diagnostic-budget.json");
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error).context("Could not read the diagnostic budget"),
        };
        ensure!(
            metadata.is_file() && !crate::portable::is_reparse(&metadata),
            "Expected an ordinary diagnostic budget file"
        );
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(4097)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 4096,
            "Diagnostic budget file exceeds 4096 bytes"
        );
        let budget: Self = serde_json::from_slice(&bytes).context("Invalid diagnostic budget")?;
        ensure!(
            (1..=1000).contains(&budget.calls)
                && (1..=50_000_000).contains(&budget.tokens)
                && (1..=1000).contains(&budget.iterations),
            "Diagnostic budget values outside supported range"
        );
        Ok(budget)
    }
}

#[derive(Debug)]
pub(crate) struct BudgetExceeded(&'static str);

impl std::fmt::Display for BudgetExceeded {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "Session diagnostic budget reached ({})", self.0)
    }
}

impl std::error::Error for BudgetExceeded {}

#[derive(Clone)]
pub(crate) struct UsageMeter {
    started: Instant,
    catalog: Arc<ModelCatalog>,
    budget: Budget,
    previous: Quota,
    quota: Arc<Mutex<Quota>>,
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
    quota: Quota,
    requests: Vec<RequestUsage>,
}

impl UsageMeter {
    #[cfg(test)]
    fn new(catalog: Arc<ModelCatalog>) -> Self {
        Self::with_budget(catalog, Budget::default(), Quota::default())
    }

    pub(crate) fn for_session(
        catalog: Arc<ModelCatalog>,
        config: &Path,
        conn: &rusqlite::Connection,
        session_id: &str,
    ) -> Result<Self> {
        Ok(Self::with_budget(
            catalog,
            Budget::load(config)?,
            crate::safety::journal::diagnostic_quota(conn, session_id)?,
        ))
    }

    fn with_budget(catalog: Arc<ModelCatalog>, budget: Budget, previous: Quota) -> Self {
        Self {
            started: Instant::now(),
            catalog,
            budget,
            previous,
            quota: Arc::new(Mutex::new(Quota::default())),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn reserve(&self, delta: Quota) -> Result<()> {
        let mut quota = self
            .quota
            .lock()
            .map_err(|_| anyhow::anyhow!("Diagnostic budget unavailable"))?;
        let total = self.previous.plus(*quota).plus(delta);
        for (used, limit, field) in [
            (total.calls, self.budget.calls, "calls"),
            (total.tokens, self.budget.tokens, "tokens"),
            (total.iterations, self.budget.iterations, "iterations"),
        ] {
            if used > limit {
                return Err(BudgetExceeded(field).into());
            }
        }
        *quota = quota.plus(delta);
        Ok(())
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
            quota: self.quota.lock().map(|quota| *quota).unwrap_or_default(),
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

pub(crate) fn reserve_iteration() -> Result<()> {
    INTERVENTION
        .try_with(|meter| {
            meter.reserve(Quota {
                iterations: 1,
                ..Quota::default()
            })
        })
        .unwrap_or(Ok(()))
}

pub(crate) fn reserve_request(bytes: usize, max_output: u32) -> Result<u64> {
    // Encoded request size gives a portable estimate across providers and models.
    // Provider token receipts replace this estimate after the request finishes.
    let tokens = (bytes.div_ceil(3) as u64)
        .saturating_add(u64::from(max_output))
        .saturating_add(512);
    INTERVENTION
        .try_with(|meter| {
            meter.reserve(Quota {
                calls: 1,
                tokens,
                ..Quota::default()
            })
        })
        .unwrap_or(Ok(()))?;
    Ok(tokens)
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

pub(crate) fn record(provider: Provider, requested: &str, payload: &Value, reserved: u64) {
    let _ = INTERVENTION.try_with(|meter| {
        let reported = payload["model"]
            .as_str()
            .filter(|id| meter.catalog.rates(provider, id).is_some());
        let model = reported
            .or_else(|| valid_model_id(requested).then_some(requested))
            .unwrap_or("unknown");
        let tokens = read_tokens(provider, &payload["usage"]);
        if let Some(tokens) = &tokens {
            if let Ok(mut quota) = meter.quota.lock() {
                quota.tokens = quota
                    .tokens
                    .saturating_sub(reserved)
                    .saturating_add(tokens.input)
                    .saturating_add(tokens.output);
            }
        }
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
            }), 0);
            record(Provider::Anthropic, "claude-sonnet-4-6", &json!({
                "usage":{"input_tokens":100,"cache_read_input_tokens":50,"cache_creation_input_tokens":20,"output_tokens":10}
            }), 0);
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
                record(Provider::Mistral, "mistral-5-flash", &Value::Null, 0);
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

    #[tokio::test]
    async fn budget_reconciles_usage_then_enforces_persisted_limits_per_session() {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            config.path().join("diagnostic-budget.json"),
            r#"{"calls":2,"tokens":1000,"iterations":2}"#,
        )
        .unwrap();
        let db = crate::safety::journal::init_db(":memory:").unwrap();
        crate::safety::journal::create_session_record(&db, "a", "2026-01-01T00:00:00Z").unwrap();
        let catalog = Arc::new(ModelCatalog::default());
        let next =
            |id| UsageMeter::for_session(Arc::clone(&catalog), config.path(), &db, id).unwrap();
        let first = next("a");
        first
            .scope(async {
                reserve_iteration().unwrap();
                let reservation = reserve_request(300, 100).unwrap();
                assert!(reserve_request(300, 100)
                    .unwrap_err()
                    .is::<BudgetExceeded>());
                record(
                    Provider::Mistral,
                    "mistral-5-nano",
                    &json!({"usage":{"prompt_tokens":50,"completion_tokens":10}}),
                    reservation,
                );
            })
            .await;
        crate::safety::journal::save_intervention_usage(
            &db,
            "a",
            "turn",
            "completed",
            &first.finish(),
        )
        .unwrap();
        let second = next("a");
        second
            .scope(async {
                reserve_iteration().unwrap();
                let reservation = reserve_request(300, 100).unwrap();
                record(
                    Provider::Mistral,
                    "mistral-5-nano",
                    &Value::Null,
                    reservation,
                );
                assert!(reserve_request(0, 0)
                    .unwrap_err()
                    .to_string()
                    .contains("calls"));
                assert!(reserve_iteration()
                    .unwrap_err()
                    .to_string()
                    .contains("iterations"));
            })
            .await;
        assert_eq!(second.finish().quota.tokens, 712);
        next("b")
            .scope(async {
                reserve_request(300, 100).unwrap();
            })
            .await;
    }

    #[tokio::test]
    async fn http_budget_stops_wiremock_retry_before_sending_it() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(503))
            .expect(1)
            .mount(&server)
            .await;
        let meter = UsageMeter::with_budget(
            Arc::new(ModelCatalog::default()),
            Budget {
                calls: 1,
                ..Budget::default()
            },
            Quota::default(),
        );
        let client = super::super::llm_client::LlmClient::with_test_auth(
            super::super::llm_client::AuthMode::Mistral("synthetic-key".into()),
            server.uri(),
        );
        meter
            .scope(async {
                let error = client
                    .send_message(vec![], vec![], vec![], &mut 2, None)
                    .await
                    .unwrap_err();
                assert!(error.is::<BudgetExceeded>(), "{error}");
            })
            .await;
        assert_eq!(meter.finish().quota.calls, 1);
    }
}
