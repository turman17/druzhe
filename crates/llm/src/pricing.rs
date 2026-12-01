//! List prices in USD per million tokens, checked 2026-12-01 against anthropic.com,
//! openai.com/api/pricing and ai.google.dev pricing. Long-context surcharges (Gemini Pro
//! above 200k, OpenAI above 272k, Haiku 5.5 above 100k) are not modelled.

use crate::Usage;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    /// Anthropic 5-minute TTL write (1.25x input). Other providers don't bill writes.
    pub cache_write: f64,
}

impl Pricing {
    pub fn cost(&self, u: &Usage) -> f64 {
        (u.input_tokens as f64 * self.input
            + u.output_tokens as f64 * self.output
            + u.cache_read_tokens as f64 * self.cache_read
            + u.cache_write_tokens as f64 * self.cache_write)
            / 1_000_000.0
    }
}

const fn anthropic(input: f64, output: f64, cache_read: f64) -> Pricing {
    Pricing {
        input,
        output,
        cache_read,
        cache_write: input * 1.25,
    }
}

const fn implicit(input: f64, output: f64, cache_read: f64) -> Pricing {
    Pricing {
        input,
        output,
        cache_read,
        cache_write: input,
    }
}

const TABLE: &[(&str, Pricing)] = &[
    ("claude-fable-5-1", anthropic(10.0, 50.0, 0.25)),
    ("claude-fable-5", anthropic(10.0, 50.0, 1.0)),
    ("claude-opus-5-5", anthropic(4.0, 20.0, 0.20)),
    ("claude-opus-5", anthropic(5.0, 25.0, 0.50)),
    ("claude-opus-4-8", anthropic(5.0, 25.0, 0.50)),
    ("claude-opus-4-7", anthropic(5.0, 25.0, 0.50)),
    ("claude-opus-4-6", anthropic(5.0, 25.0, 0.50)),
    ("claude-sonnet-5-5", anthropic(2.0, 10.0, 0.20)),
    ("claude-sonnet-5", anthropic(2.0, 10.0, 0.20)),
    ("claude-sonnet-4-6", anthropic(3.0, 15.0, 0.30)),
    ("claude-haiku-5-5", anthropic(0.10, 0.50, 0.01)),
    ("claude-haiku-4-5", anthropic(1.0, 5.0, 0.10)),
    ("gpt-6.2-astra", implicit(8.0, 40.0, 0.40)),
    ("gpt-6.2-sol", implicit(2.0, 10.0, 0.10)),
    ("gemini-4-carbon", implicit(4.0, 20.0, 0.20)),
    ("gemini-4-argon", implicit(4.0, 20.0, 0.20)),
    ("gemini-4-neon", implicit(3.0, 15.0, 0.15)),
    ("gemini-4-hydrogen", implicit(1.50, 7.50, 0.075)),
    // Rises to 1.50 / 7.50 / 0.15 on 2027-01-01.
    ("gemini-3.8-flash", implicit(0.75, 3.75, 0.075)),
    ("gemini-3.1-pro-preview", implicit(2.0, 12.0, 0.20)),
];

/// Looks up a model id. Accepts OpenRouter-style `vendor/model` ids and dated suffixes
/// (`gpt-6.2-sol-2026-10-01`) by taking the longest known prefix.
pub fn pricing(model: &str) -> Option<Pricing> {
    let id = model.rsplit('/').next().unwrap_or(model);
    TABLE
        .iter()
        .filter(|(name, _)| id == *name || id.strip_prefix(name).is_some_and(is_date_suffix))
        .max_by_key(|(name, _)| name.len())
        .map(|(_, p)| *p)
}

/// `-20261001` or `-2026-10-01`; anything else is a different model, not a snapshot.
fn is_date_suffix(rest: &str) -> bool {
    rest.strip_prefix('-')
        .is_some_and(|d| d.len() >= 8 && d.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_longest_match_so_opus_5_5_is_not_priced_as_opus_5() {
        assert_eq!(pricing("claude-opus-5-5").map(|p| p.input), Some(4.0));
        assert_eq!(pricing("claude-opus-5").map(|p| p.input), Some(5.0));
    }

    #[test]
    fn strips_vendor_prefix_and_date_suffix() {
        assert_eq!(
            pricing("anthropic/claude-sonnet-5-5").map(|p| p.output),
            Some(10.0)
        );
        assert_eq!(
            pricing("gpt-6.2-sol-2026-10-01").map(|p| p.input),
            Some(2.0)
        );
    }

    #[test]
    fn unknown_models_have_no_price() {
        assert_eq!(pricing("llama3.3"), None);
        assert_eq!(pricing("claude-opus-5-55"), None);
    }

    #[test]
    fn cost_counts_each_token_class_at_its_rate() {
        let u = Usage {
            input_tokens: 1_000_000,
            output_tokens: 100_000,
            cache_read_tokens: 2_000_000,
            cache_write_tokens: 400_000,
        };
        // 4.00 + 2.00 + 0.40 + 2.00
        let cost = u.cost("claude-opus-5-5").unwrap_or_default();
        assert!((cost - 8.40).abs() < 1e-9, "{cost}");
    }
}
