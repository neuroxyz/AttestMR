# Database migrations

Bad migrations cause many outages. AttestMR checks every migration a change
adds, in two ways.

## Static rules

Lines added to migration files are checked for:

| Kind | Example | Why it matters |
|---|---|---|
| `DATA_LOSS` | `DROP COLUMN`, `migrations.RemoveField`, `remove_column`, `->dropColumn()`, `op.drop_column`, `migrationBuilder.DropColumn` | the data is gone |
| `RENAME` | `RENAME COLUMN`, `rename_column`, `->renameColumn()` | the version still running during a deploy breaks |
| `TYPE_CHANGE` | `ALTER COLUMN ... TYPE`, `AlterField`, `change_column` | the table is rewritten; values may not convert |
| `NOT_NULL_WITHOUT_DEFAULT` | `ADD COLUMN region text NOT NULL` | fails on a table that has rows |
| `LOCKING_INDEX` | `CREATE INDEX` without `CONCURRENTLY` | blocks writes on a big table while it builds |
| `UNBOUNDED_WRITE` | `UPDATE orders SET status = 'x';` | changes every row |
| `IRREVERSIBLE` | `IrreversibleMigration`, `reverse_code=None`, an `.up.sql` with no `.down.sql` | a bad deploy cannot be rolled back |

Migration files are recognised by the usual folders and names: Flyway
(`V1__x.sql`), golang-migrate (`.up.sql`/`.down.sql`), dbmate, Prisma,
Django, Alembic, Rails, Laravel, EF Core, Knex and TypeORM. Down scripts may
drop what the up script created. These findings are shown, not blocking: a
dropped column may be exactly what the spec asked for. `attestmr check`
reports them too.

## Proof on a real database

```toml
[policy.migrations]
database = "postgres"        # or "mysql" (also MariaDB), "sqlserver" or "sqlite"
# image = "postgres:16-alpine"  # defaults: postgres:16-alpine, mysql:8.4, python:3.12-slim,
#                               # mcr.microsoft.com/mssql/server:2022-latest
# accept_license = true         # SQL Server only: see below
```

`attestmr init` sets `database` when the repository has migrations and
names its database in a compose file, an env example, framework settings
(Laravel, Django, Spring, Rails, Prisma, ASP.NET Core) or a driver
dependency.

With this set, each new SQL migration (golang-migrate, dbmate or Flyway
with undo scripts) runs in the sandbox against a fresh database server in a second
container on a private network (SQLite needs no server and runs in the
sandbox itself). The earlier migrations build the schema;
every table gets 25 rows of synthetic data that fits its column types; then
the new migration runs up and, if it has one, down. The schema and every
table's data are compared before and after.

| Result | Blocks |
|---|---|
| round trips: schema and data came back | no |
| fails on a database with rows, with the database's error | yes |
| down script fails | yes |
| up then down loses data in a table | yes |
| down script does not restore the schema | yes |

Set `database` to what production runs: SQL for one database fails on
another for the wrong reason. Databases behave differently, and the proof
shows what yours does. Adding a `NOT NULL` column without a default fails
on Postgres and SQLite once rows exist, but MySQL fills existing rows with
an empty value and succeeds.

### SQL Server

Microsoft's SQL Server image runs only after its licence is accepted, and
that decision belongs to the team, so AttestMR does not make it:

```toml
[policy.migrations]
database = "sqlserver"
accept_license = true   # accepts the SQL Server Developer Edition terms
```

Without `accept_license`, SQL Server migrations get the static rules and the
report says why they were not run. With it, the proof runs as for the other
databases, through `sqlcmd`, with foreign keys disabled while the rows go in.
Migrations that need `GO` between batches must contain it, as they would for
`sqlcmd` anywhere. `init` recognises SQL Server projects and writes
`accept_license = false` for the team to change.

Oracle is not supported yet.
