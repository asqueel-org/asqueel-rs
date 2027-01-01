# Regular expression macros

| Macro | Result |
| --- | --- |
| `#REGEXP_MATCH(text, pattern[, 'i'])` | Boolean. The search starts at any position. |
| `#REGEXP_REPLACE(text, pattern, replacement[, 'i'])` | The text with all the matches replaced. |
| `#REGEXP_EXTRACT(text, pattern[, 'i'])` | The first whole match, or NULL. |

Arguments can be fields, text formulas, relation paths, literals and bound
parameters. You can use the macros in projections, WHERE, GROUP BY, ORDER BY,
relation aggregates and formula columns.

On SQL Server, `#REGEXP_MATCH` is a predicate. Do not write `IS NULL` after it
and do not use it in GROUP BY.

## Contract

- The search is case-sensitive. The literal `'i'` ignores case. The compiler
  refuses all other flags, and also a flag in a parameter.
- Write `^` and `$` to anchor the pattern.
- A NULL text, pattern or replacement gives NULL.
- An empty match of `#REGEXP_EXTRACT` is an empty string, not NULL.
- `#REGEXP_EXTRACT` returns the whole match when the pattern has groups.
- The replacement is literal text. `$1`, `\1` and `&` have no special meaning.
- The engine reports an invalid pattern when it executes the query. An engine
  can omit this error when the text is NULL or the query reads no row.
- The first argument must be text. Cast other types before the macro.
- Give each projected macro an `AS` name. The default name depends on the dialect.

## Portable patterns

Use literals, `.`, `[...]`, `[^...]`, `*`, `+`, `?`, `{m,n}`, groups, `|`, `^`
and `$`.

- Do not use look-around, backreferences or embedded options such as `(?i)`.
- Prefer `[0-9]` to `\d`. In some engines `\d` also matches other Unicode digits.
- Do not use an empty pattern. MySQL refuses it.
- Do not use a replacement pattern that can match an empty string, except `^$`.
  The engines do not agree on the position of the empty matches.
- PostgreSQL selects the longest alternative. The other engines select the first
  one. For the text `ab`, the pattern `a|ab` extracts `ab` on PostgreSQL and `a`
  on the other engines.
- `.` and `$` can treat a newline differently. MySQL also matches `$` before a
  final newline.
- Case rules for characters that are not ASCII depend on the engine. On
  PostgreSQL they also depend on the collation.

## Literals and parameters

The compiler does not expand `$name`, `@path` or `:name` in a literal argument
of these macros. Three general rules of the query API still apply:

- A bound value that starts with `\$` or `\@` loses its first backslash. In
  WHERE, a bound value such as `$code` names a field. Write `[$]` or `[@]` at the
  start of a bound pattern.
- The compiler changes `\:` to `:`.
- Without the raw SQL mode, the compiler folds double spaces in projection
  literals. Bind the pattern to keep them.

MySQL reads a backslash in a string literal as an escape, unless the session has
`NO_BACKSLASH_ESCAPES`. Bind a value that contains a backslash.

## Engines

| Engine | Native functions | Requirements |
| --- | --- | --- |
| PostgreSQL | `~`, `~*`, `regexp_match`, `regexp_replace` | PostgreSQL 10 |
| MySQL | `REGEXP_LIKE`, `REGEXP_SUBSTR`, `REGEXP_REPLACE` | MySQL 8 |
| DuckDB | `regexp_matches`, `regexp_extract`, `regexp_replace` | The options argument |
| SQL Server | `REGEXP_LIKE`, `REGEXP_COUNT`, `REGEXP_SUBSTR`, `REGEXP_REPLACE` | SQL Server 2025 |
| SQLite | `asqueel_regexp_*` | The functions of this crate |

### SQLite

`SqliteSession::open` registers the functions. `SqliteSession::from_connection`
does not change the connection of the caller. Call `register_sqlite_regexp` before
you use the macros on that connection. If a function is absent, SQLite reports its
name in the error.

A runtime that executes the SQL without this crate must supply six functions.
Each one returns NULL if an argument is NULL:

- `asqueel_regexp_match(text, pattern)` returns 1 or 0.
- `asqueel_regexp_extract(text, pattern)` returns the first match or NULL.
- `asqueel_regexp_replace(text, pattern, replacement)` replaces all the matches
  with the literal replacement.
- The same three names with the suffix `_ci` ignore case.

The legacy function `regexp` is different. It is anchored at the start of the text.

### SQL Server

`REGEXP_LIKE` requires the database compatibility level 170. The other functions do
not. Therefore only `#REGEXP_MATCH` depends on this level. The compiler has no
server connection. Read the two values and check the query before you execute it:

```sql
SELECT CAST(SERVERPROPERTY('ProductMajorVersion') AS int), compatibility_level
FROM sys.databases WHERE name = DB_NAME()
```

```rust
query.require_sqlserver_regexp(major, compatibility)?;
```

The result is `Error::UnsupportedFeature` with the name of the function. This
check is not for Azure SQL, which reports a different product version.

A replacement with `\` or `&` is not supported. The compiler refuses a literal.
A bound value or an expression fails with a conversion error at execution. The
same error applies to a pattern or replacement of more than 4000 characters.

## Tests

The expected rows are constants in `tests/regexp.rs`.

```sh
cargo test --test regexp
ASQUEEL_TEST_DSN=... cargo test --test regexp postgres_cases -- --ignored
python tests/regexp_dialects.py duckdb
ASQUEEL_MYSQL_PORT=... ASQUEEL_MYSQL_PASSWORD=... python tests/regexp_dialects.py mysql
ASQUEEL_TEST_MSSQL=1 python tests/regexp_dialects.py mssql
```

The first command uses SQLite. The PostgreSQL database must be disposable. The
MySQL command creates and removes its own database. The SQL Server command
starts and removes a Docker container of the local image.
