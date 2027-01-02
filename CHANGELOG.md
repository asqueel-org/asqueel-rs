# Changelog

All notable changes to asqueel (Rust) are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.13.3] — 2027-01-02

- Link date fields to one shared `_asql_.days` calendar across packages.
  Opting in on a date creates the calendar automatically for 1900–2200.
  Explicit bounds take precedence. Rust migration fills gaps and checks physical dates.
- Query seven virtual fields for semesters, calendar months and quarters,
  ISO year-weeks, weekends, month ends and leap years. Existing calendars
  keep the same nine physical columns.
- Use asqueel-migration 0.5.4 with the migration feature.

## [0.13.2] — 2027-01-01

- Fix [symbolic parameter handling](https://github.com/asqueel-org/asqueel-rs/issues/28).
  A previous text binding could make a later column or relation comparison return the wrong rows.
  Ordinary scalar parameters still reuse compiled plans.

## [0.13.1] — 2027-01-01

- Reuse eligible compiled read plans on the same model with fresh scalar bindings.
  Counts and reads use separate keys. Every fetch still queries the database.
- Reuse PostgreSQL optimizer rewrites for identical SQL without constant slots.
- Support computed columns, recursive relations, grouped reads, cursors and deferred commit callbacks.
- Add a model catalog, package composition and a migration renderer.

### Changed

- Resolve common model metadata by node tag. Keep per-node overrides and
  provide expanded recipes and snapshots for readers of inline metadata.

### Added

- Infer expression types, including temporal arithmetic, and translate
  #FORMAT labels from date and numeric masks.
- Validate window expressions and add rollup, cube and grouping_sets.
- Support Python-style string slices and the #REGEXP_MATCH,
  #REGEXP_REPLACE and #REGEXP_EXTRACT macros.
- Add `recursive_relation` to read a hierarchy or a bill of materials as a
  collection. Asqueel generates the recursive CTE for each dialect (#25).
- Add `SqlQuery::describe` to explain a query in English from its Asqueel
  clauses. `QueryDescription` reports each part without an explanation (#26).

## [0.12.1] — 2026-12-28

- Share equivalent PostgreSQL sources across filtered aggregates and nested
  pivots. Preserve join roles, owner keys and local filter scopes.
- Reuse deterministic grouped lookups as relation keys and preserve the
  full history when comparing amounts with an average.
- Keep shared collection planning enabled in the native API and preserve
  joined field widths in ranked MySQL projections.

## [0.12.0] — 2026-12-23

### Cached selections

- Read saved PostgreSQL projections with the ordinary query compiler,
  including grouping, projected relations and counts before pagination.

### Model validation

- Reject explicit PostgreSQL `citext` primary keys and relation keys, including virtual relations.

### Added

- Shared native read compiler, raw ABI, Parol expression parser and PostgreSQL optimizer.
- SQLite and PostgreSQL parity drivers for Python, Rust and JavaScript.

### Changed

- Updated `genro-bag` to 0.2. Applications passing a `Bag` to
  `Table::from_source` must also use `genro-bag` 0.2. Rust treats the
  0.1 and 0.2 types as distinct.

### Fixed

- Restored the standalone AST inspector and its UTF-8 byte offsets for
  ordered aggregates. The inspector and compiler share the SQL lexer.
- Preserved dollar signs in quoted output names and aligned missing
  relation diagnostics after a row selector across compilation modes.

## [0.10.0] — 2026-12-03

First release on crates.io. The version number follows the minor version of
Python asqueel. The crate is a translation of Python asqueel. The
[parity audit](https://github.com/asqueel-org/asqueel-rs/blob/develop/docs/parity-audit.md) lists what it covers and the known gaps.

### Added

- Model declaration with `ModelBuilder` and the `asqueel!` macro. The model is
  a Genro `SqlSourceBag` that Python, JavaScript and Rust exchange through TYTX.
- `Table::query` and `Table::plan_query` with named arguments (`kw!`): logical
  columns (`$name`), relation paths (`@state.name`), formulas, WHERE, ORDER BY,
  GROUP BY and LIMIT. The compiler returns SQL and named parameters separately.
- SQLite and PostgreSQL dialects, with `fetch` on `rusqlite` and `postgres`.
- Row policies (partition, draft, logical deletion) and `QueryEnvironment` for
  values shared between queries.
- `Session`, `SqliteSession` and `PostgresSession` with transactions, and write
  hooks for insert, update and delete.
- `SqlQuery`: a query on the rows of a query, and the set operations `union`,
  `union_all`, `intersect` and `except`, with the operators `+`, `|`, `&`, `-`.
- Cached fetch: a named PostgreSQL snapshot that Python and Rust can both open.
- Deferred calls: a per-connection queue that runs at commit, as in Python.
- Cached selections on PostgreSQL have `sort` and `search`. `sort` orders the
  stored rows by result columns. `search` keeps the rows whose text columns
  contain every word. `cached_fetch::cleanup` removes the stored rows of an owner.
