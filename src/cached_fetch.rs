//! PostgreSQL named snapshots. Supply a dedicated connection to the same database
//! so cache writes commit independently of the application's transaction.
use crate::{
    ident,
    postgres_fetch::{bindings, prepare},
    Error, FetchError, Kwargs, QueryArg, Table,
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
            sort_sqltable text, sort_order_by text, search_seed text
        );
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
        let query = self
            .compile_query(options, true)?
            .prepare_arguments(self.dialect, Some(&self.environment));
        let query = query.for_execution();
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
            (id, owner, name, tablename, sqlschema, sqltable, rowcount, created, \"user\")
            SELECT $1, $2, $3, $4, '_asql_', $5, count(*), CURRENT_TIMESTAMP, $6 FROM {result}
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
        let row = tx.query_opt("SELECT tablename, sqltable, sort_sqltable FROM _asql_._asql_cached_fetch WHERE id=$1 FOR SHARE",
            &[&self.dest.key])?.ok_or_else(|| CacheError::Invalid(format!("unknown cache {:?}", self.dest.key)))?;
        if row.get::<_, &str>(0) != self.table.model.fullname {
            return Err(CacheError::Invalid(format!(
                "cache belongs to table {}",
                row.get::<_, &str>(0)
            )));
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
