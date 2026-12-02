//! Proof for SQL migrations: run the new migration on a real Postgres in
//! the sandbox, with synthetic rows in every table, then its down script,
//! and see what survives. "Up then down loses the data in users.email" is a
//! fact, not an opinion.
//!
//! Covers migration tools that keep plain SQL up and down scripts next to
//! each other: golang-migrate (`N_name.up.sql` / `.down.sql`), dbmate
//! (`-- migrate:up` / `-- migrate:down` in one file) and Flyway (`V`/`U`).

use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum MigrationVerdict {
    /// Up and down ran; schema and data came back as they were.
    RoundTrips,
    /// The up script failed on a database with rows.
    UpFails {
        error: String,
    },
    /// The down script failed.
    DownFails {
        error: String,
    },
    /// After up and down, the schema differs.
    SchemaNotRestored {
        before: String,
        after: String,
    },
    /// After up and down, the data differs in these tables.
    DataLost {
        tables: Vec<String>,
    },
    /// No down script; only the up script was run.
    UpOnly,
    Skipped {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationProof {
    pub file: String,
    #[serde(flatten)]
    pub verdict: MigrationVerdict,
}

/// One migration: its up and (optional) down SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    pub name: String,
    pub up: String,
    pub down: Option<String>,
}

/// Splits a dbmate file into its up and down parts.
fn dbmate(text: &str) -> Option<(String, Option<String>)> {
    let up_at = text.find("-- migrate:up")?;
    let down_at = text.find("-- migrate:down");
    let up = match down_at {
        Some(d) if d > up_at => &text[up_at + 13..d],
        _ => &text[up_at + 13..],
    };
    let down = down_at
        .map(|d| text[d + 15..].to_owned())
        .filter(|d| !d.trim().is_empty());
    Some((up.to_owned(), down))
}

/// The migrations in `dir` of a checkout, oldest first.
pub fn migrations_in(root: &Path, dir: &str) -> Vec<Migration> {
    let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let read = |n: &str| std::fs::read_to_string(root.join(dir).join(n)).ok();
    let mut out = Vec::new();
    for n in &names {
        if let Some(stem) = n.strip_suffix(".up.sql") {
            let down = read(&format!("{stem}.down.sql"));
            if let Some(up) = read(n) {
                out.push(Migration {
                    name: n.clone(),
                    up,
                    down,
                });
            }
        } else if n.starts_with('V') && n.contains("__") && n.ends_with(".sql") {
            let undo = format!("U{}", &n[1..]);
            if let Some(up) = read(n) {
                out.push(Migration {
                    name: n.clone(),
                    up,
                    down: read(&undo),
                });
            }
        } else if n.ends_with(".sql") && !n.ends_with(".down.sql") && !n.starts_with('U') {
            if let Some((up, down)) = read(n).as_deref().and_then(dbmate) {
                out.push(Migration {
                    name: n.clone(),
                    up,
                    down,
                });
            }
        }
    }
    out
}

/// Fills every table with rows that fit its column types, skipping columns
/// that have defaults and tables with types it does not know.
const SEED: &str = r#"
DO $$
DECLARE t record; c record; cols text; vals text; ok boolean;
BEGIN
  FOR t IN SELECT table_name FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE' LOOP
    cols := ''; vals := ''; ok := true;
    FOR c IN SELECT column_name, data_type, is_nullable, column_default FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = t.table_name ORDER BY ordinal_position LOOP
      IF c.column_default IS NOT NULL THEN CONTINUE; END IF;
      cols := cols || quote_ident(c.column_name) || ',';
      vals := vals || CASE
        WHEN c.data_type IN ('integer','bigint','smallint') THEN 'g'
        WHEN c.data_type IN ('numeric','real','double precision') THEN 'g * 1.5'
        WHEN c.data_type IN ('text','character varying','character') THEN '''v'' || g'
        WHEN c.data_type = 'boolean' THEN 'g % 2 = 0'
        WHEN c.data_type LIKE 'timestamp%' THEN 'timestamp ''2024-01-01'' + g * interval ''1 hour'''
        WHEN c.data_type = 'date' THEN 'date ''2024-01-01'' + g'
        WHEN c.data_type = 'uuid' THEN 'md5(g::text)::uuid'
        WHEN c.data_type IN ('json','jsonb') THEN '(''{"n":'' || g || ''}'')::' || c.data_type
        ELSE NULL END || ',';
      IF vals IS NULL THEN ok := false; EXIT; END IF;
    END LOOP;
    IF ok AND cols <> '' THEN
      EXECUTE format('INSERT INTO %I (%s) SELECT %s FROM generate_series(1, 25) g',
                     t.table_name, rtrim(cols, ','), rtrim(vals, ','));
    END IF;
  END LOOP;
END $$;
"#;

/// Schema and per-table data fingerprints, one line each, sorted.
const SNAPSHOT: &str = r#"
\o /work/.pg-mig/SNAPFILE
SELECT 'schema ' || table_name || '.' || column_name || ' ' || data_type || ' ' || is_nullable
  FROM information_schema.columns WHERE table_schema = 'public' ORDER BY 1;
DO $$
DECLARE t record; h text;
BEGIN
  CREATE TEMP TABLE IF NOT EXISTS pg_mig_snap (line text);
  FOR t IN SELECT table_name FROM information_schema.tables WHERE table_schema = 'public' AND table_type = 'BASE TABLE' LOOP
    EXECUTE format('SELECT count(*) || '' '' || coalesce(md5(string_agg(x::text, ''|'' ORDER BY x::text)), '''') FROM %I x', t.table_name) INTO h;
    INSERT INTO pg_mig_snap VALUES ('data ' || t.table_name || ' ' || h);
  END LOOP;
END $$;
SELECT line FROM pg_mig_snap ORDER BY 1;
\o
"#;

fn script(earlier: &[Migration], m: &Migration) -> String {
    let mut s = String::from("set -e\nmkdir -p /work/.pg-mig\ncd /work/.pg-mig\nfor i in $(seq 120); do pg_isready -q -h db -U postgres && break; sleep 0.5; done\n");
    s.push_str("export PGHOST=db PGUSER=postgres PGDATABASE=postgres\nPSQL='psql -X -q -t -A -v ON_ERROR_STOP=1'\n");
    for i in 0..earlier.len() {
        s.push_str(&format!("$PSQL -f earlier_{i}.sql > /dev/null 2> earlier.err || {{ echo EARLIER_FAILED; exit 0; }}\n"));
    }
    s.push_str("$PSQL -f seed.sql > /dev/null\n");
    s.push_str("$PSQL -f snap_before.sql > /dev/null\n");
    s.push_str("if ! $PSQL -f up.sql > /dev/null 2> up.err; then echo UP_FAILED; exit 0; fi\n");
    if m.down.is_some() {
        s.push_str(
            "if ! $PSQL -f down.sql > /dev/null 2> down.err; then echo DOWN_FAILED; exit 0; fi\n",
        );
        s.push_str("$PSQL -f snap_after.sql > /dev/null\n");
    }
    s.push_str("echo DONE\n");
    s
}

fn diff_lines(before: &str, after: &str, prefix: &str) -> Vec<String> {
    let b: std::collections::BTreeSet<&str> =
        before.lines().filter(|l| l.starts_with(prefix)).collect();
    let a: std::collections::BTreeSet<&str> =
        after.lines().filter(|l| l.starts_with(prefix)).collect();
    b.symmetric_difference(&a).map(|s| s.to_string()).collect()
}

/// Runs `m` after `earlier` on a fresh Postgres and judges the round trip.
pub async fn prove(
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    image: &str,
    earlier: &[Migration],
    m: &Migration,
) -> Result<MigrationVerdict, crate::QualityError> {
    use attestmr_sandbox::{Limits, Network, SandboxSpec, ServiceSpec};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join(".pg-mig");
    std::fs::create_dir_all(&dir)?;
    for (i, e) in earlier.iter().enumerate() {
        std::fs::write(dir.join(format!("earlier_{i}.sql")), &e.up)?;
    }
    std::fs::write(dir.join("seed.sql"), SEED)?;
    std::fs::write(
        dir.join("snap_before.sql"),
        SNAPSHOT.replace("SNAPFILE", "before.txt"),
    )?;
    std::fs::write(
        dir.join("snap_after.sql"),
        SNAPSHOT.replace("SNAPFILE", "after.txt"),
    )?;
    std::fs::write(dir.join("up.sql"), &m.up)?;
    if let Some(d) = &m.down {
        std::fs::write(dir.join("down.sql"), d)?;
    }

    let spec = SandboxSpec {
        image: image.to_owned(),
        command: vec!["sh".into(), "-c".into(), script(earlier, m)],
        workdir: tmp.path().to_path_buf(),
        env: Default::default(),
        network: Network::Service(ServiceSpec {
            image: image.to_owned(),
            // initdb, then the server, both as the image's postgres account,
            // with data and socket on the writable /tmp. Trusting every host
            // is safe: the private network holds only these two containers.
            command: vec![
                "sh".into(),
                "-c".into(),
                "initdb -D /tmp/pgdata -U postgres --auth=trust >/dev/null && echo 'host all all all trust' >> /tmp/pgdata/pg_hba.conf && exec postgres -D /tmp/pgdata -c unix_socket_directories=/tmp -c listen_addresses='*' -c fsync=off".into(),
            ],
            env: Default::default(),
            alias: "db".into(),
            user: Some("postgres".into()),
        }),
        limits: Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
    };
    let out = sandbox.run(&spec).await?;
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap_or_default();
    let first_error = |n: &str| {
        let text = read(n);
        let line = text
            .lines()
            .find(|l| l.contains("ERROR"))
            .or_else(|| text.lines().find(|l| !l.trim().is_empty()))
            .unwrap_or("");
        line.chars().take(300).collect::<String>()
    };
    let stdout = out.stdout;
    Ok(if stdout.contains("EARLIER_FAILED") {
        MigrationVerdict::Skipped {
            reason: format!(
                "an earlier migration failed: {}",
                first_error("earlier.err")
            ),
        }
    } else if stdout.contains("UP_FAILED") {
        MigrationVerdict::UpFails {
            error: first_error("up.err"),
        }
    } else if stdout.contains("DOWN_FAILED") {
        MigrationVerdict::DownFails {
            error: first_error("down.err"),
        }
    } else if !stdout.contains("DONE") {
        let tail: String = out
            .stderr
            .lines()
            .rev()
            .take(8)
            .collect::<Vec<_>>()
            .join(" | ");
        MigrationVerdict::Skipped {
            reason: format!("the database did not start or the run broke: {tail}"),
        }
    } else if m.down.is_none() {
        MigrationVerdict::UpOnly
    } else {
        let (before, after) = (read("before.txt"), read("after.txt"));
        let schema = diff_lines(&before, &after, "schema ");
        let data = diff_lines(&before, &after, "data ");
        if !schema.is_empty() {
            MigrationVerdict::SchemaNotRestored {
                before: before
                    .lines()
                    .filter(|l| l.starts_with("schema "))
                    .collect::<Vec<_>>()
                    .join("\n"),
                after: after
                    .lines()
                    .filter(|l| l.starts_with("schema "))
                    .collect::<Vec<_>>()
                    .join("\n"),
            }
        } else if !data.is_empty() {
            let mut tables: Vec<String> = data
                .iter()
                .filter_map(|l| l.split_whitespace().nth(1).map(String::from))
                .collect();
            tables.sort();
            tables.dedup();
            MigrationVerdict::DataLost { tables }
        } else {
            MigrationVerdict::RoundTrips
        }
    })
}

/// Static findings on the change's migration files, and, when a database is
/// configured, a run of each new SQL migration after the ones before it.
pub async fn check_change(
    repo: &Path,
    base: &str,
    head: &str,
    policy: &attestmr_core::config::MigrationPolicy,
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
) -> Result<serde_json::Value, crate::QualityError> {
    let files = attestmr_analysis::diff::file_versions(repo, base, head)
        .map_err(|e| crate::QualityError::Config(e.to_string()))?;
    let findings = attestmr_analysis::migrations::check(&files);
    let mut proofs = Vec::new();
    if policy.database.as_deref() == Some("postgres") {
        let new: Vec<&str> = files
            .iter()
            .filter(|f| {
                f.base.is_none()
                    && f.head.is_some()
                    && f.path.ends_with(".sql")
                    && attestmr_analysis::migrations::is_migration(&f.path)
            })
            .map(|f| f.path.as_str())
            .collect();
        if !new.is_empty() {
            let tmp = tempfile::tempdir()?;
            crate::equivalence::export_rev(repo, head, tmp.path()).await?;
            for path in new {
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
                let all = migrations_in(tmp.path(), dir);
                let Some(pos) = all.iter().position(|m| m.name == name) else {
                    continue;
                };
                let verdict = prove(sandbox, config, &policy.image, &all[..pos], &all[pos]).await?;
                proofs.push(MigrationProof {
                    file: path.to_owned(),
                    verdict,
                });
            }
        }
    }
    Ok(serde_json::json!({ "findings": findings, "proofs": proofs }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_up_down_pairs_and_dbmate_files() {
        let d = tempfile::tempdir().unwrap();
        let m = d.path().join("db/migrations");
        std::fs::create_dir_all(&m).unwrap();
        std::fs::write(m.join("001_users.up.sql"), "create table users (id int);").unwrap();
        std::fs::write(m.join("001_users.down.sql"), "drop table users;").unwrap();
        std::fs::write(m.join("002_email.sql"), "-- migrate:up\nalter table users add column email text;\n-- migrate:down\nalter table users drop column email;\n").unwrap();
        let found = migrations_in(d.path(), "db/migrations");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].down.as_deref(), Some("drop table users;"));
        assert!(
            found[1].up.contains("add column email")
                && found[1].down.as_deref().unwrap().contains("drop column")
        );
    }
}
