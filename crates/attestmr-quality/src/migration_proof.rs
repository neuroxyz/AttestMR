//! Proof for SQL migrations: run the new migration on a real database
//! (Postgres, MySQL/MariaDB, SQL Server or SQLite) in the sandbox, with synthetic rows in every table, then its down script,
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

/// MySQL and MariaDB: the same seed and snapshot as stored procedures,
/// since MySQL has no anonymous blocks.
const MYSQL_SEED: &str = r#"
SET SESSION group_concat_max_len = 1000000;
DROP PROCEDURE IF EXISTS attestmr_seed;
DELIMITER //
CREATE PROCEDURE attestmr_seed()
BEGIN
  DECLARE done INT DEFAULT 0;
  DECLARE tn VARCHAR(255);
  DECLARE cur CURSOR FOR SELECT table_name FROM information_schema.tables
    WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE';
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1;
  OPEN cur;
  l: LOOP
    FETCH cur INTO tn;
    IF done THEN LEAVE l; END IF;
    SELECT GROUP_CONCAT(CONCAT('`', column_name, '`') ORDER BY ordinal_position),
           GROUP_CONCAT(CASE
             WHEN data_type IN ('int','bigint','smallint','mediumint','tinyint') THEN 'n'
             WHEN data_type IN ('decimal','float','double') THEN 'n * 1.5'
             WHEN data_type IN ('varchar','char','text','tinytext','mediumtext','longtext') THEN 'CONCAT(''v'', n)'
             WHEN data_type IN ('datetime','timestamp') THEN 'TIMESTAMP(''2024-01-01'') + INTERVAL n HOUR'
             WHEN data_type = 'date' THEN 'DATE(''2024-01-01'') + INTERVAL n DAY'
             WHEN data_type = 'json' THEN 'JSON_OBJECT(''n'', n)'
             ELSE 'NULL' END ORDER BY ordinal_position),
           SUM(data_type NOT IN ('int','bigint','smallint','mediumint','tinyint','decimal','float','double',
             'varchar','char','text','tinytext','mediumtext','longtext','datetime','timestamp','date','json'))
      INTO @cols, @vals, @unknown
      FROM information_schema.columns
      WHERE table_schema = DATABASE() AND table_name = tn
        AND column_default IS NULL AND extra NOT LIKE '%auto_increment%';
    IF @cols IS NOT NULL AND @unknown = 0 THEN
      SET @q = CONCAT('INSERT INTO `', tn, '` (', @cols, ') WITH RECURSIVE g(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM g WHERE n < 25) SELECT ', @vals, ' FROM g');
      PREPARE st FROM @q; EXECUTE st; DEALLOCATE PREPARE st;
    END IF;
  END LOOP;
  CLOSE cur;
END //
DELIMITER ;
SET FOREIGN_KEY_CHECKS = 0;
CALL attestmr_seed();
SET FOREIGN_KEY_CHECKS = 1;
DROP PROCEDURE attestmr_seed;
"#;

const MYSQL_SNAPSHOT: &str = r#"
SET SESSION group_concat_max_len = 100000000;
DROP PROCEDURE IF EXISTS attestmr_snap;
DELIMITER //
CREATE PROCEDURE attestmr_snap()
BEGIN
  DECLARE done INT DEFAULT 0;
  DECLARE tn VARCHAR(255);
  DECLARE cur CURSOR FOR SELECT table_name FROM information_schema.tables
    WHERE table_schema = DATABASE() AND table_type = 'BASE TABLE';
  DECLARE CONTINUE HANDLER FOR NOT FOUND SET done = 1;
  DROP TEMPORARY TABLE IF EXISTS attestmr_lines;
  CREATE TEMPORARY TABLE attestmr_lines (line TEXT);
  INSERT INTO attestmr_lines
    SELECT CONCAT('schema ', table_name, '.', column_name, ' ', column_type, ' ', is_nullable)
    FROM information_schema.columns WHERE table_schema = DATABASE();
  OPEN cur;
  l: LOOP
    FETCH cur INTO tn;
    IF done THEN LEAVE l; END IF;
    SELECT GROUP_CONCAT(CONCAT('COALESCE(CAST(`', column_name, '` AS CHAR), ''~'')') ORDER BY ordinal_position)
      INTO @cols FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = tn;
    SET @q = CONCAT('INSERT INTO attestmr_lines SELECT CONCAT(''data ', tn, ' '', COUNT(*), '' '', COALESCE(MD5(GROUP_CONCAT(r ORDER BY r SEPARATOR ''|'')), '''')) FROM (SELECT CONCAT_WS(''|'', ', @cols, ') AS r FROM `', tn, '`) x');
    PREPARE st FROM @q; EXECUTE st; DEALLOCATE PREPARE st;
  END LOOP;
  CLOSE cur;
  SELECT line FROM attestmr_lines ORDER BY line;
END //
DELIMITER ;
CALL attestmr_snap();
DROP PROCEDURE attestmr_snap;
"#;

/// Not a secret: the server lives only for one run, on a private network
/// shared with the runner alone.
const MSSQL_PASSWORD: &str = "Attestmr-Migration-1";

/// SQL Server: the same seed in T-SQL. Foreign keys are off while rows go
/// in, and a table whose rows do not fit (a too-short column) stays empty.
const MSSQL_SEED: &str = r#"
SET NOCOUNT ON;
EXEC sp_MSforeachtable 'ALTER TABLE ? NOCHECK CONSTRAINT ALL';
DECLARE @t sysname, @cols nvarchar(max), @vals nvarchar(max), @unknown int, @q nvarchar(max);
DECLARE tables CURSOR LOCAL FAST_FORWARD FOR
  SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = 'dbo' AND TABLE_TYPE = 'BASE TABLE';
OPEN tables;
FETCH NEXT FROM tables INTO @t;
WHILE @@FETCH_STATUS = 0
BEGIN
  SELECT @cols = STRING_AGG(CAST(QUOTENAME(c.name) AS nvarchar(max)), ',') WITHIN GROUP (ORDER BY c.column_id),
         @vals = STRING_AGG(CAST(CASE
           WHEN ty.name IN ('int','bigint','smallint','tinyint') THEN 'n'
           WHEN ty.name IN ('decimal','numeric','float','real','money','smallmoney') THEN 'n * 1.5'
           WHEN ty.name IN ('varchar','nvarchar','char','nchar','text','ntext') THEN 'CONCAT(''v'', n)'
           WHEN ty.name IN ('datetime','datetime2','smalldatetime','datetimeoffset') THEN 'DATEADD(hour, n, CAST(''2024-01-01'' AS datetime2))'
           WHEN ty.name = 'date' THEN 'DATEADD(day, n, CAST(''2024-01-01'' AS date))'
           WHEN ty.name = 'bit' THEN 'n % 2'
           WHEN ty.name = 'uniqueidentifier' THEN 'NEWID()'
           ELSE 'NULL' END AS nvarchar(max)), ',') WITHIN GROUP (ORDER BY c.column_id),
         @unknown = SUM(CASE WHEN ty.name IN ('int','bigint','smallint','tinyint','decimal','numeric','float','real',
           'money','smallmoney','varchar','nvarchar','char','nchar','text','ntext','datetime','datetime2',
           'smalldatetime','datetimeoffset','date','bit','uniqueidentifier') THEN 0 ELSE 1 END)
    FROM sys.columns c JOIN sys.types ty ON ty.user_type_id = c.user_type_id
    WHERE c.object_id = OBJECT_ID(QUOTENAME(@t)) AND c.default_object_id = 0
      AND c.is_identity = 0 AND c.is_computed = 0 AND ty.name NOT IN ('timestamp', 'rowversion');
  IF @cols IS NOT NULL AND @unknown = 0
  BEGIN
    SET @q = N'INSERT INTO ' + QUOTENAME(@t) + N' (' + @cols + N') SELECT ' + @vals
      + N' FROM (SELECT TOP 25 ROW_NUMBER() OVER (ORDER BY (SELECT NULL)) AS n FROM sys.all_objects) g';
    BEGIN TRY
      EXEC (@q);
    END TRY
    BEGIN CATCH
    END CATCH
  END
  FETCH NEXT FROM tables INTO @t;
END
CLOSE tables;
DEALLOCATE tables;
EXEC sp_MSforeachtable 'ALTER TABLE ? CHECK CONSTRAINT ALL';
"#;

/// Schema and per-table data fingerprints: each row as JSON, sorted, hashed.
const MSSQL_SNAPSHOT: &str = r#"
SET NOCOUNT ON;
DECLARE @lines TABLE (line nvarchar(4000));
INSERT @lines SELECT CONCAT('schema ', TABLE_NAME, '.', COLUMN_NAME, ' ', DATA_TYPE, ' ', IS_NULLABLE)
  FROM INFORMATION_SCHEMA.COLUMNS WHERE TABLE_SCHEMA = 'dbo';
DECLARE @t sysname, @q nvarchar(max);
DECLARE tables CURSOR LOCAL FAST_FORWARD FOR
  SELECT TABLE_NAME FROM INFORMATION_SCHEMA.TABLES WHERE TABLE_SCHEMA = 'dbo' AND TABLE_TYPE = 'BASE TABLE';
OPEN tables;
FETCH NEXT FROM tables INTO @t;
WHILE @@FETCH_STATUS = 0
BEGIN
  SET @q = N'SELECT CONCAT(''data '', @tn, '' '', COUNT(*), '' '', ISNULL(CONVERT(varchar(64), HASHBYTES(''SHA2_256'', '
    + N'STRING_AGG(CAST(j AS nvarchar(max)), ''|'') WITHIN GROUP (ORDER BY j)), 2), '''')) FROM '
    + N'(SELECT (SELECT x.* FOR JSON PATH, WITHOUT_ARRAY_WRAPPER, INCLUDE_NULL_VALUES) AS j FROM '
    + QUOTENAME(@t) + N' x) y';
  INSERT @lines EXEC sp_executesql @q, N'@tn sysname', @tn = @t;
  FETCH NEXT FROM tables INTO @t;
END
CLOSE tables;
DEALLOCATE tables;
SELECT line FROM @lines ORDER BY line;
"#;

/// SQLite needs no server: Python's sqlite3 module does all of it.
const SQLITE_TOOL: &str = r#"import sqlite3, sys, hashlib
db = sqlite3.connect("/work/.pg-mig/app.db", isolation_level=None)
def tables():
    return [r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")]
cmd = sys.argv[1]
if cmd == "run":
    try:
        db.executescript(open(sys.argv[2]).read())
    except sqlite3.Error as e:
        sys.exit(f"ERROR: {e}")
elif cmd == "seed":
    for t in tables():
        cols, vals, ok = [], [], True
        for _, name, typ, notnull, default, pk in db.execute(f'PRAGMA table_info("{t}")'):
            if default is not None or (pk and "INT" in typ.upper()):
                continue
            u = typ.upper()
            if "INT" in u: v = "n"
            elif any(k in u for k in ("REAL", "FLOA", "DOUB", "NUMERIC", "DECIMAL")): v = "n * 1.5"
            elif any(k in u for k in ("CHAR", "TEXT", "CLOB")) or u == "": v = "'v' || n"
            elif "DATE" in u or "TIME" in u: v = "datetime('2024-01-01', '+' || n || ' hours')"
            elif "BOOL" in u: v = "n % 2"
            elif "JSON" in u: v = "json_object('n', n)"
            else:
                ok = False
                break
            cols.append(f'"{name}"')
            vals.append(v)
        if ok and cols:
            db.execute(f'INSERT INTO "{t}" ({",".join(cols)}) WITH RECURSIVE g(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM g WHERE n < 25) SELECT {",".join(vals)} FROM g')
elif cmd == "snap":
    lines = []
    for t in tables():
        for _, name, typ, notnull, default, pk in db.execute(f'PRAGMA table_info("{t}")'):
            lines.append(f"schema {t}.{name} {typ.lower()} {'NO' if notnull else 'YES'}")
        rows = sorted("|".join("~" if c is None else str(c) for c in r) for r in db.execute(f'SELECT * FROM "{t}"'))
        digest = hashlib.md5("|".join(rows).encode()).hexdigest() if rows else ""
        lines.append(f"data {t} {len(rows)} {digest}")
    open(sys.argv[2], "w").write("\n".join(sorted(lines)) + "\n")
"#;

/// Databases a migration can be proven on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Postgres,
    Mysql,
    Sqlite,
    /// Its image runs only once the team accepts Microsoft's licence
    /// (`accept_license` in the policy).
    SqlServer,
}

impl Engine {
    pub fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" => Some(Self::Postgres),
            "mysql" | "mariadb" => Some(Self::Mysql),
            "sqlite" | "sqlite3" => Some(Self::Sqlite),
            "sqlserver" | "sql-server" | "mssql" => Some(Self::SqlServer),
            _ => None,
        }
    }

    pub fn default_image(self) -> &'static str {
        match self {
            Self::Postgres => "postgres:16-alpine",
            Self::Mysql => "mysql:8.4",
            Self::Sqlite => "python:3.12-slim",
            Self::SqlServer => "mcr.microsoft.com/mssql/server:2022-latest",
        }
    }

    /// The name reports use.
    pub fn label(self) -> &'static str {
        match self {
            Self::Postgres => "Postgres",
            Self::Mysql => "MySQL",
            Self::Sqlite => "SQLite",
            Self::SqlServer => "SQL Server",
        }
    }

    /// Whether running the image means accepting a vendor licence.
    pub fn needs_license(self) -> bool {
        self == Self::SqlServer
    }

    /// Waits for the server and defines the client command.
    fn prelude(self) -> &'static str {
        match self {
            Self::Postgres => "for i in $(seq 120); do pg_isready -q -h db -U postgres && break; sleep 0.5; done\nexport PGHOST=db PGUSER=postgres PGDATABASE=postgres\nPSQL='psql -X -q -t -A -v ON_ERROR_STOP=1'\n",
            // The init file runs before connections are accepted, so the
            // first query that succeeds means the account and database exist.
            Self::Mysql => "for i in $(seq 240); do mysql -h db -u root -N -B -e 'SELECT 1' app >/dev/null 2>&1 && break; sleep 0.5; done\nMYSQL='mysql -h db -u root -N -B --default-character-set=utf8mb4 app'\n",
            Self::Sqlite => "rm -f app.db\n",
            Self::SqlServer => "SQLCMD_BIN=$(ls /opt/mssql-tools18/bin/sqlcmd /opt/mssql-tools/bin/sqlcmd 2>/dev/null | head -n 1)\nfor i in $(seq 240); do $SQLCMD_BIN -S db -U sa -P \"$MSSQL_SA_PASSWORD\" -C -b -Q \"IF DB_ID('app') IS NULL CREATE DATABASE app\" >/dev/null 2>&1 && break; sleep 0.5; done\nSQLCMD=\"$SQLCMD_BIN -S db -U sa -P $MSSQL_SA_PASSWORD -C -b -d app -h -1 -W\"\n",
        }
    }

    fn run(self, file: &str) -> String {
        match self {
            Self::Postgres => format!("$PSQL -f {file}"),
            Self::Mysql => format!("$MYSQL < {file}"),
            Self::Sqlite => format!("python3 sqlite_tool.py run {file}"),
            Self::SqlServer => format!("$SQLCMD -i {file}"),
        }
    }

    fn seed(self) -> String {
        match self {
            Self::Postgres | Self::Mysql | Self::SqlServer => self.run("seed.sql"),
            Self::Sqlite => "python3 sqlite_tool.py seed".into(),
        }
    }

    fn snap(self, out: &str) -> String {
        match self {
            Self::Postgres => format!("$PSQL -f snap_{out}.sql > /dev/null"),
            Self::Mysql => format!("$MYSQL < snap.sql > {out}.txt"),
            Self::Sqlite => format!("python3 sqlite_tool.py snap {out}.txt"),
            Self::SqlServer => format!("$SQLCMD -i snap.sql -o {out}.txt"),
        }
    }

    fn files(self) -> Vec<(&'static str, String)> {
        match self {
            Self::Postgres => vec![
                ("seed.sql", SEED.to_owned()),
                (
                    "snap_before.sql",
                    SNAPSHOT.replace("SNAPFILE", "before.txt"),
                ),
                ("snap_after.sql", SNAPSHOT.replace("SNAPFILE", "after.txt")),
            ],
            Self::Mysql => vec![
                ("seed.sql", MYSQL_SEED.to_owned()),
                ("snap.sql", MYSQL_SNAPSHOT.to_owned()),
            ],
            Self::Sqlite => vec![("sqlite_tool.py", SQLITE_TOOL.to_owned())],
            Self::SqlServer => vec![
                ("seed.sql", MSSQL_SEED.to_owned()),
                ("snap.sql", MSSQL_SNAPSHOT.to_owned()),
            ],
        }
    }

    /// The database server, on a private network shared only with the runner.
    fn service(self, image: &str) -> Option<attestmr_sandbox::ServiceSpec> {
        let (command, user) = match self {
            // initdb, then the server, both as the image's postgres account,
            // with data and socket on the writable /tmp. Trusting every host
            // is safe: the private network holds only these two containers.
            Self::Postgres => (
                "initdb -D /tmp/pgdata -U postgres --auth=trust >/dev/null && echo 'host all all all trust' >> /tmp/pgdata/pg_hba.conf && exec postgres -D /tmp/pgdata -c unix_socket_directories=/tmp -c listen_addresses='*' -c fsync=off",
                "postgres",
            ),
            // The image's entrypoint writes outside /tmp, so mysqld runs
            // directly; a passwordless network account for the same reason.
            Self::Mysql => (
                "printf \"CREATE DATABASE IF NOT EXISTS app;\\nCREATE USER IF NOT EXISTS 'root'@'%%';\\nGRANT ALL ON *.* TO 'root'@'%%' WITH GRANT OPTION;\\n\" > /tmp/init.sql && mysqld --initialize-insecure --datadir=/tmp/mysql --user=mysql >/dev/null 2>&1 && exec mysqld --datadir=/tmp/mysql --user=mysql --socket=/tmp/mysqld.sock --pid-file=/tmp/mysqld.pid --bind-address=0.0.0.0 --mysqlx=OFF --skip-log-bin --secure-file-priv= --init-file=/tmp/init.sql",
                "mysql",
            ),
            Self::Sqlite => return None,
            // The image's own entrypoint and account, with the writable
            // filesystem it needs for /var/opt/mssql.
            Self::SqlServer => {
                return Some(attestmr_sandbox::ServiceSpec {
                    image: image.to_owned(),
                    command: vec![],
                    env: [
                        ("ACCEPT_EULA", "Y"),
                        ("MSSQL_PID", "Developer"),
                        ("MSSQL_SA_PASSWORD", MSSQL_PASSWORD),
                    ]
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
                    alias: "db".into(),
                    user: None,
                    kind: attestmr_sandbox::ServiceKind::Dependency,
                    ready: None,
                });
            }
        };
        Some(attestmr_sandbox::ServiceSpec {
            image: image.to_owned(),
            command: vec!["sh".into(), "-c".into(), command.into()],
            env: Default::default(),
            alias: "db".into(),
            user: Some(user.into()),
            kind: Default::default(),
            ready: None,
        })
    }
}

fn script(engine: Engine, earlier: &[Migration], m: &Migration) -> String {
    let mut s = String::from("set -e\nmkdir -p /work/.pg-mig\ncd /work/.pg-mig\n");
    s.push_str(engine.prelude());
    for i in 0..earlier.len() {
        s.push_str(&format!(
            "{} > /dev/null 2> earlier.err || {{ echo EARLIER_FAILED; exit 0; }}\n",
            engine.run(&format!("earlier_{i}.sql"))
        ));
    }
    s.push_str(&format!("{} > /dev/null\n", engine.seed()));
    s.push_str(&format!("{}\n", engine.snap("before")));
    s.push_str(&format!(
        "if ! {} > /dev/null 2> up.err; then echo UP_FAILED; exit 0; fi\n",
        engine.run("up.sql")
    ));
    if m.down.is_some() {
        s.push_str(&format!(
            "if ! {} > /dev/null 2> down.err; then echo DOWN_FAILED; exit 0; fi\n",
            engine.run("down.sql")
        ));
        s.push_str(&format!("{}\n", engine.snap("after")));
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

/// Runs `m` after `earlier` on a fresh database and judges the round trip.
pub async fn prove(
    sandbox: &dyn attestmr_sandbox::Sandbox,
    config: &attestmr_core::config::SandboxConfig,
    engine: Engine,
    image: &str,
    earlier: &[Migration],
    m: &Migration,
) -> Result<MigrationVerdict, crate::QualityError> {
    use attestmr_sandbox::{Limits, Network, SandboxSpec};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join(".pg-mig");
    std::fs::create_dir_all(&dir)?;
    for (i, e) in earlier.iter().enumerate() {
        std::fs::write(dir.join(format!("earlier_{i}.sql")), &e.up)?;
    }
    for (name, text) in engine.files() {
        std::fs::write(dir.join(name), text)?;
    }
    std::fs::write(dir.join("up.sql"), &m.up)?;
    if let Some(d) = &m.down {
        std::fs::write(dir.join("down.sql"), d)?;
    }

    let spec = SandboxSpec {
        image: image.to_owned(),
        command: vec!["sh".into(), "-c".into(), script(engine, earlier, m)],
        workdir: tmp.path().to_path_buf(),
        env: if engine == Engine::SqlServer {
            [("MSSQL_SA_PASSWORD".to_owned(), MSSQL_PASSWORD.to_owned())].into()
        } else {
            Default::default()
        },
        network: engine
            .service(image)
            .map(Network::Service)
            .unwrap_or(Network::Off),
        limits: Limits::from_config(config),
        output_limit: config.output_limit_bytes,
        mounts: vec![],
        docker: None,
    };
    let out = sandbox.run(&spec).await?;
    let read = |n: &str| std::fs::read_to_string(dir.join(n)).unwrap_or_default();
    let first_error = |n: &str| {
        let text = read(n);
        let line = text
            .lines()
            // sqlcmd reports `Msg 515, Level 16, ...`.
            .find(|l| l.contains("ERROR") || l.starts_with("Msg "))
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
    if let Some(engine) = policy.database.as_deref().and_then(Engine::parse) {
        if engine.needs_license() && !policy.accept_license {
            return Ok(serde_json::json!({
                "findings": findings,
                "proofs": [],
                "skipped": "the SQL Server image runs only after its licence is accepted: set accept_license = true under [policy.migrations]",
            }));
        }
        let image = policy
            .image
            .clone()
            .unwrap_or_else(|| engine.default_image().to_owned());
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
                let verdict =
                    prove(sandbox, config, engine, &image, &all[..pos], &all[pos]).await?;
                proofs.push(MigrationProof {
                    file: path.to_owned(),
                    verdict,
                });
            }
        }
    }
    Ok(serde_json::json!({
        "findings": findings,
        "proofs": proofs,
        "database": policy.database.as_deref().and_then(Engine::parse).map(Engine::label),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_runs_through_sqlcmd_and_needs_its_licence() {
        let e = Engine::parse("SQLServer").unwrap();
        assert_eq!(e, Engine::SqlServer);
        assert!(e.needs_license() && !Engine::Postgres.needs_license());
        let m = Migration {
            name: "V2__x.sql".into(),
            up: "ALTER TABLE users ADD nickname nvarchar(50);".into(),
            down: Some("ALTER TABLE users DROP COLUMN nickname;".into()),
        };
        let s = script(e, &[], &m);
        assert!(
            s.contains("sqlcmd") && s.contains("$SQLCMD -i up.sql") && s.contains("-o before.txt")
        );
        let svc = e.service(e.default_image()).unwrap();
        assert_eq!(svc.kind, attestmr_sandbox::ServiceKind::Dependency);
        assert_eq!(svc.env["ACCEPT_EULA"], "Y");
    }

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
