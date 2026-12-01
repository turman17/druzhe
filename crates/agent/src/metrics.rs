use bagent_llm::Usage;

/// What a run cost in model calls. Replays without a heal stay at zero.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Metrics {
    pub llm_calls: u32,
    pub usage: Usage,
    /// USD; models missing from the pricing table add nothing.
    pub cost_usd: f64,
}

impl Metrics {
    pub fn add(&mut self, model: &str, u: &Usage) {
        self.llm_calls += 1;
        self.usage.input_tokens += u.input_tokens;
        self.usage.output_tokens += u.output_tokens;
        self.usage.cache_read_tokens += u.cache_read_tokens;
        self.usage.cache_write_tokens += u.cache_write_tokens;
        self.cost_usd += u.cost(model).unwrap_or(0.0);
    }

    pub fn merge(&mut self, o: &Metrics) {
        self.llm_calls += o.llm_calls;
        self.usage.input_tokens += o.usage.input_tokens;
        self.usage.output_tokens += o.usage.output_tokens;
        self.usage.cache_read_tokens += o.usage.cache_read_tokens;
        self.usage.cache_write_tokens += o.usage.cache_write_tokens;
        self.cost_usd += o.cost_usd;
    }

    /// Every token billed: uncached input, output, cache reads and writes.
    pub fn tokens(&self) -> u64 {
        let u = &self.usage;
        u.input_tokens + u.output_tokens + u.cache_read_tokens + u.cache_write_tokens
    }
}
