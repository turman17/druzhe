//! Standalone agent (ADR 0001): replays a saved flow when one fits, else plans on the top
//! tier, runs one action per step on the cheapest tier that works (cheap -> top -> vision),
//! verifies each step, and records the run as a flow. Every action goes through the guard
//! (ADR 0006); model usage is metered per run (ADR 0005).

mod agent;
mod metrics;
mod prompt;
mod record;
mod router;

pub use agent::{
    Agent, AgentError, AgentOpts, RunReport, RunStatus, Screenshot, Task, interactive, new_id,
    unix_now,
};
pub use bagent_guard::{Guard, Guarded};
pub use metrics::Metrics;
pub use record::{
    derive_postcondition, fill_params, locators_for, template, url_pattern, vars_used, with_target,
};
pub use router::{Caps, Model, Router};
