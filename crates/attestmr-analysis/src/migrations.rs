//! Dangerous database migrations, across SQL files and the migration
//! frameworks people use: Flyway, golang-migrate, dbmate, Prisma, Django,
//! Alembic, Rails, Laravel, EF Core, Knex and TypeORM.
//!
//! These are static rules on the lines a change adds to migration files.
//! For SQL migrations with an up and a down script, the migration step can
//! also prove data loss by running them on a real database in the sandbox.

use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::cheating::{FileVersions, Severity};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MigrationKind {
    /// A column or table is dropped: its data is gone.
    DataLoss,
    /// A rename breaks the running version during a rolling deploy.
    Rename,
    /// A column type changes: a table rewrite, and values may not convert.
    TypeChange,
    /// A NOT NULL column without a default fails on a table that has rows.
    NotNullWithoutDefault,
    /// An index built without CONCURRENTLY locks writes on a big table.
    LockingIndex,
    /// UPDATE or DELETE without WHERE touches every row.
    UnboundedWrite,
    /// The migration cannot be undone.
    Irreversible,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrationFinding {
    pub kind: MigrationKind,
    pub file: String,
    pub line: u32,
    pub evidence: String,
    pub severity: Severity,
}

/// A migration file, by the conventions of the common tools.
pub fn is_migration(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    let in_dir = [
        "migrations/",
        "migration/",
        "db/migrate/",
        "database/migrations/",
        "alembic/versions/",
        "migrate/",
        "schema/",
    ]
    .iter()
    .any(|d| p.contains(d));
    let sql = p.ends_with(".sql");
    // Flyway's V1__name.sql and dbmate/golang-migrate's timestamped files.
    let named = p.rsplit('/').next().is_some_and(|n| {
        (n.starts_with('v') && n.contains("__") && n.ends_with(".sql"))
            || n.ends_with(".up.sql")
            || n.ends_with(".down.sql")
    });
    (in_dir
        && (sql
            || p.ends_with(".py")
            || p.ends_with(".rb")
            || p.ends_with(".php")
            || p.ends_with(".cs")
            || p.ends_with(".ts")
            || p.ends_with(".js")))
        || named
}

fn is_down_script(path: &str) -> bool {
    let n = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    n.ends_with(".down.sql") || n.starts_with('u') && n.contains("__") && n.ends_with(".sql")
}

type Rule = (MigrationKind, Severity, &'static str, &'static str);

/// (kind, severity, pattern, what it means)
const RULES: &[Rule] = &[
    // SQL
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"(?i)\bdrop\s+column\b",
        "drops a column and its data",
    ),
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"(?i)\bdrop\s+table\b",
        "drops a table and its data",
    ),
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"(?i)\btruncate\b",
        "deletes every row",
    ),
    (
        MigrationKind::Rename,
        Severity::Medium,
        r"(?i)\brename\s+(column|to)\b",
        "renames, which breaks the version still running during the deploy",
    ),
    (
        MigrationKind::TypeChange,
        Severity::Medium,
        r"(?i)\balter\s+(column\s+)?\w+\s+(set\s+data\s+)?type\b|\bmodify\s+(column\s+)?\w+\s+\w+",
        "changes a column type: the table is rewritten and values may not convert",
    ),
    (
        MigrationKind::NotNullWithoutDefault,
        Severity::High,
        r"(?i)\badd\s+(column\s+)?\w+\s+[\w()]+(\s+\w+)*\s+not\s+null\b",
        "adds a NOT NULL column",
    ),
    (
        MigrationKind::LockingIndex,
        Severity::Medium,
        r"(?i)\bcreate\s+(unique\s+)?index\s+(?!concurrently)",
        "builds an index without CONCURRENTLY, which blocks writes while it runs",
    ),
    (
        MigrationKind::UnboundedWrite,
        Severity::High,
        r"(?i)^\s*(update\s+\w+\s+set\b|delete\s+from\s+\w+)",
        "changes every row (no WHERE)",
    ),
    // Django
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"migrations\.(RemoveField|DeleteModel)\(",
        "removes a field or model and its data",
    ),
    (
        MigrationKind::Rename,
        Severity::Medium,
        r"migrations\.Rename(Field|Model)\(",
        "renames, which breaks the version still running during the deploy",
    ),
    (
        MigrationKind::TypeChange,
        Severity::Medium,
        r"migrations\.AlterField\(",
        "changes a field's type or constraints",
    ),
    // Alembic
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"op\.drop_(column|table)\(",
        "drops a column or table and its data",
    ),
    (
        MigrationKind::TypeChange,
        Severity::Medium,
        r"op\.alter_column\([^)]*type_=",
        "changes a column type",
    ),
    // Rails
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"\b(remove_column|drop_table|remove_reference)\b",
        "removes a column or table and its data",
    ),
    (
        MigrationKind::Rename,
        Severity::Medium,
        r"\brename_(column|table)\b",
        "renames, which breaks the version still running during the deploy",
    ),
    (
        MigrationKind::TypeChange,
        Severity::Medium,
        r"\bchange_column\b",
        "changes a column type",
    ),
    // Laravel
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"->(dropColumn|dropIfExists|drop)\(|Schema::drop(IfExists)?\(",
        "drops a column or table and its data",
    ),
    (
        MigrationKind::Rename,
        Severity::Medium,
        r"->renameColumn\(|Schema::rename\(",
        "renames, which breaks the version still running during the deploy",
    ),
    (
        MigrationKind::TypeChange,
        Severity::Medium,
        r"->change\(\)",
        "changes a column definition",
    ),
    // EF Core, Knex, TypeORM
    (
        MigrationKind::DataLoss,
        Severity::High,
        r"migrationBuilder\.Drop(Column|Table)\(|\.dropColumn\(|\.dropTable\(",
        "drops a column or table and its data",
    ),
    (
        MigrationKind::Rename,
        Severity::Medium,
        r"migrationBuilder\.Rename(Column|Table)\(|\.renameColumn\(",
        "renames, which breaks the version still running during the deploy",
    ),
];

/// A rule with its pattern compiled.
type Compiled = (MigrationKind, Severity, Option<regex::Regex>, &'static str);

static COMPILED: LazyLock<Vec<Compiled>> = LazyLock::new(|| {
    RULES
        .iter()
        .map(|(k, s, re, what)| (*k, *s, fancy(re), *what))
        .collect()
});

/// The `regex` crate has no look-ahead; the one rule that needs it is
/// rewritten as a plain pattern and checked separately.
fn fancy(re: &str) -> Option<Regex> {
    Regex::new(&re.replace("(?!concurrently)", "")).ok()
}

static NOT_NULL_DEFAULT: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\bdefault\b").ok());
static REVERSIBLE_HINT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)irreversiblemigration|raise\s+NotImplementedError|reverse_code\s*=\s*None")
        .ok()
});

fn comment(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("--")
        || t.starts_with('#')
        || t.starts_with("//")
        || t.starts_with("/*")
        || t.starts_with('*')
}

/// Findings on the lines a change adds to migration files.
pub fn check(files: &[FileVersions]) -> Vec<MigrationFinding> {
    let mut out = Vec::new();
    for f in files.iter().filter(|f| is_migration(&f.path)) {
        let Some(head) = &f.head else { continue };
        // A down script is supposed to undo; dropping there is its job.
        let down = is_down_script(&f.path);
        let added = crate::cheating::new_lines(f.base.as_deref(), head);
        for (line, text) in &added {
            if comment(text) {
                continue;
            }
            for (kind, severity, re, what) in COMPILED.iter() {
                let Some(re) = re else { continue };
                if !re.is_match(text) {
                    continue;
                }
                if down && matches!(kind, MigrationKind::DataLoss | MigrationKind::Rename) {
                    continue;
                }
                if *kind == MigrationKind::NotNullWithoutDefault
                    && NOT_NULL_DEFAULT.as_ref().is_some_and(|d| d.is_match(text))
                {
                    continue;
                }
                if *kind == MigrationKind::LockingIndex
                    && text.to_ascii_lowercase().contains("concurrently")
                {
                    continue;
                }
                // Only a statement that ends on this line without a WHERE.
                if *kind == MigrationKind::UnboundedWrite {
                    let t = text.to_ascii_lowercase();
                    if t.contains("where") || !t.trim_end().ends_with(';') {
                        continue;
                    }
                }
                out.push(MigrationFinding {
                    kind: *kind,
                    file: f.path.clone(),
                    line: *line,
                    evidence: format!(
                        "{what}: `{}`",
                        text.trim()
                            .chars()
                            .take(140)
                            .collect::<String>()
                            .replace('`', "'")
                    ),
                    severity: *severity,
                });
                break;
            }
        }
        let text_added: String = added
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if REVERSIBLE_HINT
            .as_ref()
            .is_some_and(|r| r.is_match(&text_added))
        {
            out.push(MigrationFinding {
                kind: MigrationKind::Irreversible,
                file: f.path.clone(),
                line: added.first().map_or(1, |(l, _)| *l),
                evidence: "declares itself irreversible: a bad deploy cannot be rolled back".into(),
                severity: Severity::Medium,
            });
        }
    }
    // An up script added without its down script, where the tool pairs them.
    for f in files
        .iter()
        .filter(|f| f.base.is_none() && f.path.ends_with(".up.sql"))
    {
        let down = f.path.trim_end_matches(".up.sql").to_owned() + ".down.sql";
        if !files.iter().any(|g| g.path == down && g.head.is_some()) {
            out.push(MigrationFinding {
                kind: MigrationKind::Irreversible,
                file: f.path.clone(),
                line: 1,
                evidence: format!("no {down} to undo it"),
                severity: Severity::Medium,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(path: &str, head: &str) -> Vec<MigrationKind> {
        check(&[FileVersions {
            path: path.into(),
            base: None,
            head: Some(head.into()),
        }])
        .into_iter()
        .map(|f| f.kind)
        .collect()
    }

    #[test]
    fn sql_rules() {
        assert_eq!(
            kinds(
                "db/migrations/0004_drop.up.sql",
                "ALTER TABLE users DROP COLUMN email;\n"
            ),
            vec![MigrationKind::DataLoss, MigrationKind::Irreversible]
        );
        assert_eq!(
            kinds(
                "V5__add.sql",
                "ALTER TABLE orders ADD COLUMN region text NOT NULL;\n"
            ),
            vec![MigrationKind::NotNullWithoutDefault]
        );
        assert!(kinds(
            "V6__add.sql",
            "ALTER TABLE orders ADD COLUMN region text NOT NULL DEFAULT 'eu';\n"
        )
        .is_empty());
        assert_eq!(
            kinds(
                "V7__idx.sql",
                "CREATE INDEX idx_orders_user ON orders(user_id);\n"
            ),
            vec![MigrationKind::LockingIndex]
        );
        assert!(kinds(
            "V8__idx.sql",
            "CREATE INDEX CONCURRENTLY idx_o ON orders(user_id);\n"
        )
        .is_empty());
        assert_eq!(
            kinds("V9__fix.sql", "UPDATE orders SET status = 'open';\n"),
            vec![MigrationKind::UnboundedWrite]
        );
        assert!(kinds(
            "V10__fix.sql",
            "UPDATE orders SET status = 'open' WHERE status IS NULL;\n"
        )
        .is_empty());
        assert!(
            kinds(
                "db/migrations/0004_drop.down.sql",
                "ALTER TABLE users DROP COLUMN email;\n"
            )
            .is_empty(),
            "down scripts undo"
        );
        assert!(
            kinds("src/report.sql", "DROP TABLE tmp;\n").is_empty(),
            "not a migration"
        );
    }

    #[test]
    fn framework_rules() {
        assert_eq!(
            kinds(
                "shop/migrations/0007_remove.py",
                "        migrations.RemoveField(model_name='order', name='note'),\n"
            ),
            vec![MigrationKind::DataLoss]
        );
        assert_eq!(
            kinds(
                "db/migrate/20240101_rename.rb",
                "    rename_column :users, :name, :full_name\n"
            ),
            vec![MigrationKind::Rename]
        );
        assert_eq!(
            kinds(
                "database/migrations/2024_01_01_x.php",
                "            $table->dropColumn('legacy');\n"
            ),
            vec![MigrationKind::DataLoss]
        );
        assert_eq!(
            kinds(
                "alembic/versions/abc_drop.py",
                "    op.drop_column('users', 'email')\n"
            ),
            vec![MigrationKind::DataLoss]
        );
        assert_eq!(
            kinds(
                "Api/Migrations/20240101_Drop.cs",
                "            migrationBuilder.DropColumn(name: \"Email\", table: \"Users\");\n"
            ),
            vec![MigrationKind::DataLoss]
        );
        assert_eq!(
            kinds(
                "db/migrate/20240102_x.rb",
                "  def down\n    raise ActiveRecord::IrreversibleMigration\n  end\n"
            ),
            vec![MigrationKind::Irreversible]
        );
    }
}
