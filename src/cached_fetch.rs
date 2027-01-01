//! PostgreSQL named snapshots. Supply a dedicated connection to the same database
//! so cache writes commit independently of the application's transaction.
use crate::{
    ident,
    postgres_fetch::{bindings, prepare},
    Error, FetchConnection, FetchError, Kwargs, QueryArg, Table,
};
use postgres::{types::ToSql, Client, Row};
use serde_json::Value;
use sha2::{Digest, Sha256};

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Query(#[from] Error),
    #[error(transparent)]
    Binding(#[from] FetchError),
    #[error(transparent)]
    Postgres(#[from] postgres::Error),
}

/// Install the catalog once when provisioning a Rust-only database.
/// A database migrated by Python's cachedFetch() option already contains it.
pub fn install(client: &mut Client) -> Result<(), CacheError> {
    let mut tx = client.transaction()?;
    tx.batch_execute(
        r#"
        SELECT pg_advisory_xact_lock(187231, 0);
        CREATE SCHEMA IF NOT EXISTS "_asql_";
        CREATE TABLE IF NOT EXISTS "_asql_"."_asql_cached_fetch" (
            id text PRIMARY KEY, owner text, name text, tablename text, sqlschema text,
            sqltable text, rowcount bigint, created timestamptz, "user" text,
            sort_sqltable text, sort_order_by text, search_seed text, projection text
        );
        ALTER TABLE "_asql_"."_asql_cached_fetch" ADD COLUMN IF NOT EXISTS projection text;
        "#,
    )?;
    tx.commit()?;
    Ok(())
}

struct Destination<'a> {
    key: &'a str,
    owner: &'a str,
    name: &'a str,
}

impl<'a> Destination<'a> {
    fn parse(key: &'a str) -> Result<Self, CacheError> {
        let (owner, name) = key.split_once(':').unwrap_or(("", ""));
        if owner.is_empty()
            || name.is_empty()
            || key.contains('\0')
            || owner.contains([',', '(', ')'])
            || owner.starts_with('!')
            || owner.trim() != owner
        {
            return Err(CacheError::Invalid(format!(
                "invalid destinationName {key:?}, expected owner:name"
            )));
        }
        Ok(Self { key, owner, name })
    }

    fn physical_name(&self, prefix: char) -> String {
        let safe = |s: &str| {
            s.chars()
                .map(|c| if c.is_alphanumeric() { c } else { '_' })
                .collect::<String>()
        };
        let mut head = format!("{prefix}{}_", safe(self.owner));
        let result = format!("{head}{}", safe(self.name));
        if result.len() <= 63 {
            return result;
        }
        head.truncate(head.floor_char_boundary(51));
        for byte in &Sha256::digest(self.name.as_bytes())[..6] {
            use std::fmt::Write;
            write!(head, "{byte:02x}").expect("write to String");
        }
        head
    }
}

fn snapshot_plan(
    metadata: Option<&str>,
) -> Result<Option<crate::select::computed::Plan>, CacheError> {
    let Some(metadata) = metadata else {
        return Ok(None);
    };
    let data: Value =
        serde_json::from_str(metadata).map_err(|e| CacheError::Invalid(e.to_string()))?;
    data["columns"]
        .as_array()
        .and_then(|list| list.iter().find_map(|col| col.get("computed")))
        .map(|p| serde_json::from_value(p.clone()).map_err(|e| CacheError::Invalid(e.to_string())))
        .transpose()
}

fn qualified(name: &str) -> Result<String, CacheError> {
    Ok(format!("\"_asql_\".{}", ident(name)?))
}

impl Table {
    /// Compile and materialize this SELECT with destinationName="owner:name".
    /// Returns its row count. Use a cache connection outside any caller transaction.
    pub fn fetch(
        &self,
        client: &mut Client,
        mut options: Kwargs<QueryArg>,
    ) -> Result<i64, CacheError> {
        let pos = options
            .iter()
            .position(|(k, _)| *k == "destinationName")
            .ok_or_else(|| CacheError::Invalid("missing destinationName".into()))?;
        let (_, QueryArg::Json(Value::String(key))) = options.remove(pos) else {
            return Err(CacheError::Invalid(
                "destinationName must be a string".into(),
            ));
        };
        let dest = Destination::parse(&key)?;
        let plan = self.compile_query(options, true)?;
        let mut columns = Vec::new();
        for field in &plan.columns {
            if field.encrypted.is_some() {
                return Err(CacheError::Invalid("Cannot cache encrypted fields".into()));
            }
            let mut item = serde_json::json!(field);
            item["origin"] = serde_json::json!(self.cache_origin(field));
            item["inferred"] =
                Value::from(field.typing == crate::select::inference::Typing::Inferred);
            item["kind"] = Value::from(if field.name == "_rowidx" {
                "technical"
            } else if field.source.is_some() {
                "column"
            } else {
                "expression"
            });
            columns.push(item);
        }
        let projection = serde_json::json!({"version":1,"columns":columns}).to_string();
        let query = plan.prepare_arguments(self.dialect, Some(&self.environment))?;
        let query = query.for_execution()?;
        let (select, values) = bindings(&query)?;
        let params: Vec<_> = values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
        let physical = dest.physical_name('p');
        let result = qualified(&physical)?;
        let mut tx = client.transaction()?;
        // Serialize with Python writers and with other names mapping to this identifier.
        tx.query_one("SELECT pg_advisory_xact_lock(hashtext($1))", &[&dest.key])?;
        tx.query_one(
            "SELECT pg_advisory_xact_lock(187232, hashtext($1))",
            &[&physical],
        )?;
        if let Some(row) = tx.query_opt(
            "SELECT id FROM _asql_._asql_cached_fetch WHERE sqltable=$1 AND id<>$2 LIMIT 1",
            &[&physical, &dest.key],
        )? {
            return Err(CacheError::Invalid(format!(
                "cache table belongs to {:?}",
                row.get::<_, String>(0)
            )));
        }
        // DELETE takes the catalog row lock before any table DDL, as in Python.
        let old = tx.query_opt(
            "DELETE FROM _asql_._asql_cached_fetch WHERE id=$1 RETURNING sort_sqltable",
            &[&dest.key],
        )?;
        if let Some(sort) = old.and_then(|r| r.get::<_, Option<String>>(0)) {
            if sort != dest.physical_name('s') {
                return Err(CacheError::Invalid("unexpected cache sort table".into()));
            }
            tx.batch_execute(&format!("DROP TABLE IF EXISTS {}", qualified(&sort)?))?;
        }
        tx.batch_execute(&format!("DROP TABLE IF EXISTS {result}"))?;
        // CTAS has no result columns on the wire, independently of the SELECT size.
        let create = prepare(
            &mut tx,
            &format!("CREATE UNLOGGED TABLE {result} AS {select}"),
            &values,
        )?;
        tx.execute(&create, &params)?;
        tx.batch_execute(&format!("CREATE UNIQUE INDEX ON {result} (_rowidx)"))?;
        let user = self
            .environment
            .snapshot()
            .get("user")
            .filter(|v| !v.is_null())
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Bool(true) => "True".into(),
                Value::Bool(false) => "False".into(),
                other => other.to_string(),
            });
        let catalog = format!(
            "INSERT INTO _asql_._asql_cached_fetch
            (id, owner, name, tablename, sqlschema, sqltable, rowcount, created, \"user\", projection)
            SELECT $1, $2, $3, $4, '_asql_', $5, count(*), CURRENT_TIMESTAMP, $6, $7 FROM {result}
            RETURNING rowcount::bigint"
        );
        let count = tx
            .query_one(
                &catalog,
                &[
                    &dest.key,
                    &dest.owner,
                    &dest.name,
                    &self.model.fullname,
                    &physical,
                    &user,
                    &projection,
                ],
            )?
            .get(0);
        tx.commit()?;
        Ok(count)
    }

    pub fn cached<'a>(&'a self, name: &'a str) -> Result<CachedSelection<'a>, CacheError> {
        Ok(CachedSelection {
            table: self,
            dest: Destination::parse(name)?,
        })
    }
}

pub struct CachedSelection<'a> {
    table: &'a Table,
    dest: Destination<'a>,
}

impl CachedSelection<'_> {
    /// Execute an ordinary read against the saved rows and the current search.
    pub fn query(
        &self,
        client: &mut Client,
        options: Kwargs<QueryArg>,
    ) -> Result<Vec<Row>, CacheError> {
        self.run(client, options, false)
    }

    /// Read a snapshot with application methods from the caller's live session.
    pub fn fetch_records(
        &self,
        client: &mut Client,
        session: &mut crate::PostgresSession,
        options: Kwargs<QueryArg>,
    ) -> Result<Vec<crate::hooks::Record>, CacheError> {
        let (raw, plan) = self.read_snapshot(client, options, false)?;
        let mut rows = Vec::new();
        for row in raw {
            let mut record = crate::hooks::Record::new();
            for (i, column) in row.columns().iter().enumerate() {
                record.insert(
                    column.name().into(),
                    crate::hooks::read_scalar(&row, i)
                        .map_err(|e| CacheError::Invalid(e.to_string()))?,
                );
            }
            rows.push(record);
        }
        session
            .apply_columns(&self.table.model.fullname, plan.as_ref(), &mut rows)
            .map_err(|e| CacheError::Invalid(e.to_string()))?;
        Ok(rows)
    }

    /// Count matching groups (or rows) before pagination.
    pub fn count(
        &self,
        client: &mut Client,
        mut options: Kwargs<QueryArg>,
    ) -> Result<i64, CacheError> {
        options.retain(|(k, _)| !matches!(*k, "limit" | "offset" | "order_by"));
        Ok(self.run(client, options, true)?[0].try_get(0)?)
    }

    fn run(
        &self,
        client: &mut Client,
        options: Kwargs<QueryArg>,
        count: bool,
    ) -> Result<Vec<Row>, CacheError> {
        let (rows, plan) = self.read_snapshot(client, options, count)?;
        if plan.is_some() {
            return Err(CacheError::Invalid(
                "computedColumn requires fetch_records with a session".into(),
            ));
        }
        Ok(rows)
    }

    fn read_snapshot(
        &self,
        client: &mut Client,
        options: Kwargs<QueryArg>,
        count: bool,
    ) -> Result<(Vec<Row>, Option<crate::select::computed::Plan>), CacheError> {
        let mut tx = client.transaction()?;
        let row=tx.query_one("SELECT sqltable,sort_sqltable,projection FROM _asql_._asql_cached_fetch WHERE id=$1 AND tablename=$2 FOR SHARE",&[&self.dest.key,&self.table.model.fullname])?;
        let physical: &str = row.try_get(0)?;
        let sort: Option<&str> = row.try_get(1)?;
        let metadata: Option<&str> = row.try_get(2)?;
        let invalid = || CacheError::Invalid("Recreate the cached selection".into());
        let mut data: Value =
            serde_json::from_str(metadata.ok_or_else(invalid)?).map_err(|_| invalid())?;
        if data["version"] != 1
            || physical != self.dest.physical_name('p')
            || sort.is_some_and(|s| s != self.dest.physical_name('s'))
        {
            return Err(invalid());
        }
        let fields = serde_json::from_value(data["columns"].take()).map_err(|_| invalid())?;
        let q = self
            .table
            .cache_source(physical, sort, fields)?
            .query(options);
        let (plan, computed) = q.compile_application(count)?;
        let result = (&mut tx).fetch_query(&plan)?;
        tx.commit()?;
        Ok((result, computed))
    }

    /// Read a zero-based window, in the persisted numbering order.
    pub fn fetch(&self, client: &mut Client, options: Kwargs<i64>) -> Result<Vec<Row>, CacheError> {
        let (mut start, mut count) = (None, None);
        for (key, value) in options {
            match key {
                "start" if start.is_none() && value >= 0 => start = Some(value),
                "count" if count.is_none() && value > 0 => count = Some(value),
                _ => {
                    return Err(CacheError::Invalid(format!(
                        "invalid window option {key:?}"
                    )))
                }
            }
        }
        let mut tx = client.transaction()?;
        let row = tx.query_opt("SELECT tablename, sqltable, sort_sqltable, projection FROM _asql_._asql_cached_fetch WHERE id=$1 FOR SHARE",
            &[&self.dest.key])?.ok_or_else(|| CacheError::Invalid(format!("unknown cache {:?}", self.dest.key)))?;
        if row.get::<_, &str>(0) != self.table.model.fullname {
            return Err(CacheError::Invalid(format!(
                "cache belongs to table {}",
                row.get::<_, &str>(0)
            )));
        }
        if snapshot_plan(row.get(3))?.is_some() {
            return Err(CacheError::Invalid(
                "computedColumn requires fetch_records with a session".into(),
            ));
        }
        let result = qualified(row.get(1))?;
        let (from, idx) = match row.get::<_, Option<&str>>(2) {
            Some(sort) => (
                format!("{result} r JOIN {} s USING (_rowidx)", qualified(sort)?),
                "s._sortidx",
            ),
            None => (format!("{result} r"), "r._rowidx"),
        };
        let sql = format!("SELECT r.* FROM {from} WHERE {idx} >= $1 ORDER BY {idx} LIMIT $2");
        let rows = tx.query(&sql, &[&start.unwrap_or(0), &count])?;
        tx.commit()?;
        Ok(rows)
    }
}
impl CachedSelection<'_> {
    /// Replace the order over result columns; None restores materialization order.
    /// Accepts column names with ASC/DESC and optional NULLS FIRST/LAST.
    pub fn sort(&self, client: &mut Client, order: Option<&str>) -> Result<i64, CacheError> {
        if order.is_some_and(|s| s.trim().is_empty()) {
            return Err(CacheError::Invalid("Use None to clear sorting".into()));
        }
        self.rebuild(client, Some(order), None)
    }
    /// Match every word case-insensitively across text columns; wildcards are literal.
    pub fn search(&self, client: &mut Client, seed: Option<&str>) -> Result<i64, CacheError> {
        if seed.is_some_and(|s| s.trim().is_empty()) {
            return Err(CacheError::Invalid("Use None to clear searching".into()));
        }
        self.rebuild(client, None, Some(seed))
    }
    fn rebuild(
        &self,
        client: &mut Client,
        order: Option<Option<&str>>,
        seed: Option<Option<&str>>,
    ) -> Result<i64, CacheError> {
        let mut tx = client.transaction()?;
        tx.query_one(
            "SELECT pg_advisory_xact_lock(hashtext($1))",
            &[&self.dest.key],
        )?;
        let row=tx.query_opt("SELECT tablename,sqltable,rowcount,sort_order_by,search_seed,projection FROM _asql_._asql_cached_fetch WHERE id=$1 FOR UPDATE",&[&self.dest.key])?.ok_or_else(||CacheError::Invalid("Unknown cache".into()))?;
        if row.get::<_, &str>(0) != self.table.model.fullname {
            return Err(CacheError::Invalid("Cache belongs to another table".into()));
        }
        let result_name: String = row.get(1);
        let mut total: i64 = row.get(2);
        let old_order: Option<String> = row.get(3);
        let old_seed: Option<String> = row.get(4);
        let order = order.unwrap_or(old_order.as_deref());
        let seed = seed.unwrap_or(old_seed.as_deref());
        let fields=tx.query("SELECT a.attname,t.typcategory='S' FROM pg_attribute a JOIN pg_class c ON c.oid=a.attrelid JOIN pg_namespace n ON n.oid=c.relnamespace JOIN pg_type t ON t.oid=a.atttypid WHERE n.nspname='_asql_' AND c.relname=$1 AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum",&[&result_name])?;
        let names = fields
            .iter()
            .map(|r| r.get::<_, String>(0))
            .collect::<Vec<_>>();
        let computed = snapshot_plan(row.get(5))?;
        let mut ordering = Vec::new();
        if let Some(order) = order {
            for part in order.split(',') {
                let words = part.split_whitespace().collect::<Vec<_>>();
                if words.is_empty() {
                    return Err(CacheError::Invalid("Invalid sort column".into()));
                }
                let field = words[0].trim_matches('"');
                if computed.as_ref().is_some_and(|p| {
                    p.steps
                        .iter()
                        .any(|step| step.outputs.iter().any(|name| name == field))
                }) {
                    return Err(CacheError::Invalid(
                        "Cannot sort by a computedColumn".into(),
                    ));
                }
                if !names.iter().any(|name| name == field) {
                    return Err(CacheError::Invalid("Unknown sort column".into()));
                }
                let mut item = ident(field)?;
                let mut pos = 1;
                if words.get(pos).is_some_and(|w| {
                    w.eq_ignore_ascii_case("ASC") || w.eq_ignore_ascii_case("DESC")
                }) {
                    item.push(' ');
                    item.push_str(&words[pos].to_uppercase());
                    pos += 1;
                }
                if pos < words.len() {
                    if words.len() != pos + 2
                        || !words[pos].eq_ignore_ascii_case("NULLS")
                        || !["FIRST", "LAST"].contains(&words[pos + 1].to_uppercase().as_str())
                    {
                        return Err(CacheError::Invalid("Invalid cached sort".into()));
                    }
                    item.push_str(&format!(" NULLS {}", words[pos + 1].to_uppercase()));
                }
                ordering.push(item);
            }
        }
        ordering.push("_rowidx".into());
        let mut conditions = Vec::new();
        let mut values = Vec::<String>::new();
        if let Some(seed) = seed {
            let text = fields
                .iter()
                .filter(|r| r.get::<_, bool>(1))
                .map(|r| Ok(format!("COALESCE({},'')", ident(r.get(0))?)))
                .collect::<Result<Vec<_>, crate::Error>>()?
                .join(" || ' ' || ");
            if text.is_empty() {
                return Err(CacheError::Invalid("No text column to search".into()));
            }
            for token in seed.split_whitespace() {
                values.push(format!(
                    "%{}%",
                    token
                        .replace('\\', "\\\\")
                        .replace('%', "\\%")
                        .replace('_', "\\_")
                ));
                conditions.push(format!("({text}) ILIKE ${} ESCAPE '\\'", values.len()));
            }
        }
        let sort_name = self.dest.physical_name('s');
        let sort = qualified(&sort_name)?;
        tx.batch_execute(&format!("DROP TABLE IF EXISTS {sort}"))?;
        let active = order.is_some() || seed.is_some();
        if active {
            let result = qualified(&result_name)?;
            let where_clause = if conditions.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", conditions.join(" AND "))
            };
            let sql=format!("CREATE UNLOGGED TABLE {sort} AS SELECT _rowidx,row_number() OVER (ORDER BY {}) - 1 AS _sortidx FROM {result}{where_clause}",ordering.join(", "));
            let params = values
                .iter()
                .map(|v| v as &(dyn ToSql + Sync))
                .collect::<Vec<_>>();
            tx.execute(&sql, &params)?;
            tx.batch_execute(&format!("CREATE UNIQUE INDEX ON {sort} (_sortidx)"))?;
            total = tx
                .query_one(&format!("SELECT count(*) FROM {sort}"), &[])?
                .get(0);
        }
        let sorted = active.then_some(sort_name);
        tx.execute("UPDATE _asql_._asql_cached_fetch SET sort_sqltable=$2,sort_order_by=$3,search_seed=$4 WHERE id=$1",&[&self.dest.key,&sorted,&order,&seed])?;
        tx.commit()?;
        Ok(total)
    }
}

/// Drop this application's owner-scoped snapshots on page close/reset.
pub fn cleanup(client: &mut Client, owner: &str) -> Result<usize, CacheError> {
    let validation = format!("{owner}:cleanup");
    Destination::parse(&validation)?;
    let mut tx = client.transaction()?;
    let rows=tx.query("DELETE FROM _asql_._asql_cached_fetch WHERE owner=$1 RETURNING name,sqltable,sort_sqltable",&[&owner])?;
    for row in &rows {
        let name: String = row.get(0);
        let key = format!("{owner}:{name}");
        let dest = Destination::parse(&key)?;
        let table: String = row.get(1);
        let sort: Option<String> = row.get(2);
        if table != dest.physical_name('p')
            || sort.as_ref().is_some_and(|s| *s != dest.physical_name('s'))
        {
            return Err(CacheError::Invalid("Unexpected cache table".into()));
        }
        if let Some(sort) = sort {
            tx.batch_execute(&format!("DROP TABLE IF EXISTS {}", qualified(&sort)?))?;
        }
        tx.batch_execute(&format!("DROP TABLE IF EXISTS {}", qualified(&table)?))?;
    }
    tx.commit()?;
    Ok(rows.len())
}
