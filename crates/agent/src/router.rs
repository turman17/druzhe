//! Per-tier model choice: each tier is either fixed by the user or `auto`, which picks the
//! cheapest configured model that meets the tier (ADR 0005).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};

use bagent_core::Tier;
use bagent_llm::{LlmProvider, pricing};

/// What a model is good for. `top`: strong enough to plan and to take over failed steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub top: bool,
    pub vision: bool,
}

impl Caps {
    /// Best guess from the model id; override with [`Model::with_caps`] for anything else.
    pub fn guess(model: &str) -> Self {
        let id = model.rsplit('/').next().unwrap_or(model);
        let top = ["opus", "fable", "sonnet", "gpt-6", "gemini-4", "-pro"]
            .iter()
            .any(|m| id.contains(m))
            && !id.contains("flash");
        let vision = ["claude-", "gpt-", "gemini-"]
            .iter()
            .any(|m| id.starts_with(m));
        Self { top, vision }
    }

    fn meets(&self, tier: Tier) -> bool {
        match tier {
            Tier::Replay => false,
            Tier::Cheap => true,
            Tier::Top => self.top,
            Tier::Vision => self.top && self.vision,
        }
    }
}

#[derive(Clone)]
pub struct Model {
    pub provider: Arc<dyn LlmProvider>,
    pub model: String,
    pub caps: Caps,
    /// The provider's endpoint is on this machine (Ollama on localhost), so it costs nothing.
    pub local: bool,
}

impl Model {
    pub fn new(provider: Arc<dyn LlmProvider>, model: &str) -> Self {
        Self {
            provider,
            model: model.into(),
            caps: Caps::guess(model),
            local: false,
        }
    }

    pub fn with_caps(mut self, caps: Caps) -> Self {
        self.caps = caps;
        self
    }

    /// Where the provider is served. `LlmProvider` doesn't expose its base URL, so the caller
    /// passes the same one here; a localhost or 127.0.0.1 host marks the model as local.
    pub fn with_base_url(mut self, base_url: &str) -> Self {
        let host = base_url
            .split_once("://")
            .map_or(base_url, |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
        self.local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
        self
    }

    /// List price of a million input plus a million output tokens. A model missing from the
    /// pricing table is free when local and otherwise `None`: auto never picks it, since its
    /// real cost is unknown.
    fn price(&self) -> Option<f64> {
        match pricing(&self.model) {
            Some(p) => Some(p.input + p.output),
            None if self.local => Some(0.0),
            None => {
                warn_unpriced(&self.model);
                None
            }
        }
    }
}

impl std::fmt::Debug for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Model")
            .field("model", &self.model)
            .field("caps", &self.caps)
            .field("local", &self.local)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct Router {
    models: Vec<Model>,
    fixed: Vec<(Tier, Model)>,
}

impl Router {
    /// Every tier on `auto` over `models`.
    pub fn new(models: Vec<Model>) -> Self {
        Self {
            models,
            fixed: Vec::new(),
        }
    }

    /// Pins `tier` to `model` instead of `auto`.
    pub fn fixed(mut self, tier: Tier, model: Model) -> Self {
        self.fixed.retain(|(t, _)| *t != tier);
        self.fixed.push((tier, model));
        self
    }

    pub fn pick(&self, tier: Tier) -> Option<&Model> {
        if let Some((_, m)) = self.fixed.iter().find(|(t, _)| *t == tier) {
            return Some(m);
        }
        self.models
            .iter()
            .filter(|m| m.caps.meets(tier))
            .filter_map(|m| m.price().map(|p| (p, m)))
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, m)| m)
    }
}

/// Warns once per process for each remote model with no known price.
fn warn_unpriced(model: &str) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let mut seen = SEEN
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if seen.insert(model.to_string()) {
        tracing::warn!(
            model,
            "no price known for model; auto routing will not pick it"
        );
    }
}
