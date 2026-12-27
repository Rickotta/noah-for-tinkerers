use std::path::Path;

use serde::{Deserialize, Serialize};

use super::llm_client::Provider;

pub const MISTRAL_DEFAULT: &str = "mistral-5-nano";

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct TokenRates {
    pub input: f64,
    pub cached_input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_write: Option<f64>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct ModelEntry {
    pub provider: Provider,
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub rates: Option<TokenRates>,
}

pub struct ModelCatalog {
    entries: Vec<ModelEntry>,
}

pub fn valid_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 150
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:/".contains(&byte))
}

impl Default for ModelCatalog {
    fn default() -> Self {
        Self {
            entries: serde_json::from_str(include_str!("model-catalog.json"))
                .expect("Built-in model catalog must be valid JSON"),
        }
    }
}

impl ModelCatalog {
    pub fn load(app_dir: &Path) -> Self {
        let mut catalog = Self::default();
        let path = app_dir.join("llm-models.json");
        match std::fs::read_to_string(path) {
            Ok(raw) => {
                if catalog.apply_overrides(&raw).is_err() {
                    eprintln!("[warn] Ignored invalid LLM model catalog.");
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("[warn] Could not load LLM model catalog: {error}"),
        }
        catalog
    }

    fn apply_overrides(&mut self, raw: &str) -> anyhow::Result<()> {
        let entries: Vec<ModelEntry> = serde_json::from_str(raw)?;
        for entry in &entries {
            anyhow::ensure!(
                valid_model_id(&entry.id)
                    && entry.aliases.iter().all(|id| valid_model_id(id))
                    && !entry.label.trim().is_empty()
                    && entry.label.len() <= 150
                    && entry.rates.is_none_or(|rates| {
                        [
                            Some(rates.input),
                            Some(rates.cached_input),
                            Some(rates.output),
                            rates.cache_write,
                        ]
                        .into_iter()
                        .flatten()
                        .all(|rate| (0.0..=1_000_000.0).contains(&rate))
                    }),
                "Invalid model ID, label or token rates"
            );
        }
        for entry in entries {
            if let Some(index) = self
                .entries
                .iter()
                .position(|existing| existing.provider == entry.provider && existing.id == entry.id)
            {
                self.entries[index] = entry;
            } else {
                self.entries.push(entry);
            }
        }
        Ok(())
    }

    pub fn options(&self, provider: Provider) -> impl Iterator<Item = &ModelEntry> {
        self.entries
            .iter()
            .filter(move |entry| entry.provider == provider)
    }

    pub fn selectable(&self, provider: Provider, id: &str) -> Option<&ModelEntry> {
        self.options(provider).find(|entry| entry.id == id)
    }

    pub fn rates(&self, provider: Provider, id: &str) -> Option<TokenRates> {
        self.selectable(provider, id)
            .or_else(|| {
                self.options(provider)
                    .find(|entry| entry.aliases.iter().any(|alias| alias == id))
            })
            .and_then(|entry| entry.rates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_catalog_adds_compatible_models_and_overrides_rates() {
        let mut catalog = ModelCatalog::default();
        assert_eq!(
            catalog
                .rates(Provider::Mistral, "mistral-5-0-nano")
                .unwrap()
                .input,
            0.105
        );
        catalog.apply_overrides(r#"[
            {"provider":"mistral","id":"mistral-5-nano","label":"Nano","rates":{"input":1,"cached_input":0.1,"output":2}},
            {"provider":"mistral","id":"compatible-model","label":"Custom","reasoning":true}
        ]"#).unwrap();
        assert_eq!(
            catalog
                .rates(Provider::Mistral, "mistral-5-nano")
                .unwrap()
                .input,
            1.0
        );
        assert!(
            catalog
                .selectable(Provider::Mistral, "compatible-model")
                .unwrap()
                .reasoning
        );
        assert!(catalog
            .selectable(Provider::DeepSeek, "compatible-model")
            .is_none());
        assert!(catalog
            .apply_overrides(r#"[{"provider":"mistral","id":"https://bad?","label":"Bad"}]"#)
            .is_err());
    }
}
