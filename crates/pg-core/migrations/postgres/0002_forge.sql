-- Webhook deliveries already handled; forges retry, so each is processed once.
CREATE TABLE webhook_deliveries (
    id          TEXT PRIMARY KEY,
    received_at TEXT NOT NULL
);

-- Which run a merge request belongs to, so comments on it reach the run.
CREATE TABLE mr_links (
    forge       TEXT NOT NULL,
    project     TEXT NOT NULL,
    number      BIGINT NOT NULL,
    run_id      TEXT NOT NULL REFERENCES runs(id),
    PRIMARY KEY (forge, project, number)
);
