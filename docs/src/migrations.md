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
database = "postgres"
# image = "postgres:16-alpine"
```

With this set, each new SQL migration (golang-migrate, dbmate or Flyway
with undo scripts) runs in the sandbox against a fresh Postgres in a second
container on a private network. The earlier migrations build the schema;
every table gets 25 rows of synthetic data that fits its column types; then
the new migration runs up and, if it has one, down. The schema and every
table's data are compared before and after.

| Result | Blocks |
|---|---|
| round trips: schema and data came back | no |
| fails on a database with rows, with Postgres's error | yes |
| down script fails | yes |
| up then down loses data in a table | yes |
| down script does not restore the schema | yes |

Only Postgres is supported for proofs so far; SQL for other databases would
fail on Postgres for the wrong reason, so leave `database` unset for them.
