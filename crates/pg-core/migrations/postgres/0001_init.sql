CREATE TABLE runs (
    id          TEXT PRIMARY KEY,
    repo        TEXT NOT NULL,
    base_ref    TEXT NOT NULL,
    spec_id     TEXT,
    status      TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE steps (
    run_id      TEXT NOT NULL REFERENCES runs(id),
    position    BIGINT NOT NULL,
    kind        TEXT NOT NULL,
    status      TEXT NOT NULL,
    attempts    BIGINT NOT NULL DEFAULT 0,
    started_at  TEXT,
    finished_at TEXT,
    output      TEXT,
    error       TEXT,
    PRIMARY KEY (run_id, kind)
);

-- payload is TEXT rather than JSONB so SQLite and Postgres share one query path.
CREATE TABLE events (
    seq         BIGSERIAL PRIMARY KEY,
    run_id      TEXT NOT NULL REFERENCES runs(id),
    step        TEXT,
    kind        TEXT NOT NULL,
    payload     TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

CREATE INDEX events_by_run ON events (run_id, seq);

-- Reports are rebuilt from events, so history must not be rewritten.
CREATE FUNCTION proofgate_events_append_only() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'events are append-only';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER events_no_update_delete BEFORE UPDATE OR DELETE ON events
    FOR EACH ROW EXECUTE FUNCTION proofgate_events_append_only();

CREATE TRIGGER events_no_truncate BEFORE TRUNCATE ON events
    FOR EACH STATEMENT EXECUTE FUNCTION proofgate_events_append_only();
