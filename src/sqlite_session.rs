//! SQLite connection ownership and DB-API transaction control.
use crate::{
    session::{Session, SessionDriver, SessionError},
    CompiledQuery, FetchConnection, FetchError, FetchRow,
};
use rusqlite::{Connection, Statement};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub struct SqliteDriver {
    connection: Option<Connection>,
    path: Option<PathBuf>,
    discarded_memory: Option<Connection>,
}
pub type SqliteSession = Session<SqliteDriver>;

impl SqliteSession {
    /// Open the SQLite connection lazily, at the first statement.
    pub fn open(path: impl AsRef<Path>) -> Self {
        Self::new(
            SqliteDriver {
                path: Some(path.as_ref().to_owned()),
                connection: None,
                discarded_memory: None,
            },
            false,
        )
    }
    /// Adopt the caller's connection, preserving any pending transaction.
    pub fn from_connection(connection: Connection) -> Self {
        let pending = !connection.is_autocommit();
        Self::new(
            SqliteDriver {
                path: None,
                connection: Some(connection),
                discarded_memory: None,
            },
            pending,
        )
    }
    /// Execute a compiled query and map its rows inside this unit of work.
    pub fn query_map<T>(
        &mut self,
        query: &CompiledQuery,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, FetchError> {
        let query = query.for_execution();
        self.read(|db| {
            let mut statement = prepare(db.connection(), &query)?;
            let result = statement
                .raw_query()
                .mapped(map)
                .collect::<rusqlite::Result<_>>()?;
            Ok(result)
        })
    }
}

impl SqliteDriver {
    pub(crate) fn connection(&self) -> &Connection {
        self.connection
            .as_ref()
            .expect("session opened SQLite connection")
    }
    fn connect(path: &Path) -> rusqlite::Result<Connection> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(20))?;
        db.pragma_update(None, "foreign_keys", true)?;
        Ok(db)
    }
}

impl SessionDriver for SqliteDriver {
    fn begin(&mut self, _pending: bool) -> Result<(), SessionError> {
        if self.connection.is_none() {
            let path = self.path.as_ref().ok_or(SessionError::Discarded)?;
            self.connection = if let Some(db) = self.discarded_memory.as_ref() {
                // Python lends back its shared :memory: handle after rollback.
                if !db.is_autocommit() {
                    db.execute_batch("ROLLBACK")?;
                }
                self.discarded_memory.take()
            } else {
                Some(Self::connect(path)?)
            };
        }
        Ok(())
    }
    fn finish(&mut self, commit: bool) -> Result<(), SessionError> {
        if !self.connection().is_autocommit() {
            self.connection()
                .execute_batch(if commit { "COMMIT" } else { "ROLLBACK" })?;
        }
        Ok(())
    }
    fn discard(&mut self) {
        let discarded = self.connection.take();
        if self.path.as_deref() == Some(Path::new(":memory:")) {
            self.discarded_memory = discarded;
        }
    }
}
impl FetchConnection for &mut SqliteSession {
    type Row = FetchRow;

    fn fetch_query(self, query: &CompiledQuery) -> Result<Vec<FetchRow>, FetchError> {
        self.read(|db| crate::sqlite::fetch_statement(&mut prepare(db.connection(), query)?))
    }
}

// sqlite3's legacy transaction control classifies the first token, skipping SQL
// whitespace and comments. In particular WITH, SELECT and DDL do not imply BEGIN.
fn begins_dml(mut sql: &str) -> bool {
    loop {
        sql = sql.trim_start_matches([' ', '\t', '\n', '\r', '\x0c']);
        if let Some(comment) = sql.strip_prefix("--") {
            sql = comment.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = sql.strip_prefix("/*") {
            sql = comment.split_once("*/").map_or("", |(_, rest)| rest);
        } else {
            let token = sql
                .split(|c: char| !c.is_ascii_alphabetic())
                .next()
                .unwrap_or("");
            return ["INSERT", "UPDATE", "DELETE", "REPLACE"]
                .iter()
                .any(|verb| token.eq_ignore_ascii_case(verb));
        }
    }
}

pub(crate) fn prepare<'db>(
    db: &'db Connection,
    query: &CompiledQuery,
) -> rusqlite::Result<Statement<'db>> {
    let statement = query.prepare_bound(db)?;
    if db.is_autocommit() && begins_dml(&query.sql) {
        db.execute_batch("BEGIN DEFERRED")?;
    }
    Ok(statement)
}
