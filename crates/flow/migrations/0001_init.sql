-- Flows, their versioned steps, and replay runs (ADR 0004).
-- Rollback: first migration on a fresh database, so delete the db file
-- (~/.config/browser-agent) and the _sqlx_migrations row; there is no data to keep.

-- `version` is the current version; older versions stay in `steps` so a bad patch can be inspected.
-- url_patterns and vars are JSON arrays: matching is a glob done in Rust, so no index would help.
CREATE TABLE flows (
    id           TEXT PRIMARY KEY NOT NULL,
    name         TEXT NOT NULL UNIQUE,
    version      INTEGER NOT NULL CHECK (version >= 1),
    url_patterns TEXT NOT NULL DEFAULT '[]',
    vars         TEXT NOT NULL DEFAULT '[]',
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);

-- One row per step per version; `step` is a serialized bagent_core::Step.
CREATE TABLE steps (
    flow_id TEXT NOT NULL REFERENCES flows (id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    idx     INTEGER NOT NULL,
    step    TEXT NOT NULL,
    PRIMARY KEY (flow_id, version, idx)
);

CREATE TABLE runs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id      TEXT NOT NULL REFERENCES flows (id) ON DELETE CASCADE,
    flow_version INTEGER NOT NULL,
    started_at   INTEGER NOT NULL,
    finished_at  INTEGER,
    ok           INTEGER NOT NULL DEFAULT 0,
    llm_calls    INTEGER NOT NULL DEFAULT 0,
    tokens       INTEGER NOT NULL DEFAULT 0,
    cost_usd     REAL NOT NULL DEFAULT 0,
    healed_steps INTEGER NOT NULL DEFAULT 0,
    error        TEXT
);

CREATE INDEX runs_flow_id ON runs (flow_id, started_at);
