# Changelog

All notable changes to asqueel (Rust) are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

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
