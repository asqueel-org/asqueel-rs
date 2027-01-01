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
    /// Close explicitly, leaving ownership with the caller if there is an
    /// unfinished transaction or a deferred callback. Dropping still rolls back.
    pub fn close(slot: &mut Option<Self>) -> Result<(), SessionError> {
        if let Some(session) = slot {
            session.ensure_idle(|driver| !driver.connection().is_autocommit())?;
            slot.take();
        }
        Ok(())
    }

    /// Execute a compiled query and map its rows inside this unit of work.
    pub fn query_map<T>(
        &mut self,
        query: &CompiledQuery,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>, FetchError> {
        let query = query
            .for_execution()
            .map_err(|e| FetchError::Binding(e.to_string()))?;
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
        use rusqlite::functions::FunctionFlags;
        // Python's sqlite adapter uses re.match, anchored at the start of
        // the input. Leave caller-provided connections and functions alone.
        db.create_scalar_function(
            "regexp",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| {
                type PatternError = Box<dyn std::error::Error + Send + Sync>;
                let pattern = ctx.get_or_create_aux(0, |value| -> Result<_, PatternError> {
                    Ok(regex::Regex::new(value.as_str()?)?)
                })?;
                let item = ctx.get::<String>(1)?;
                Ok(pattern.find(&item).is_some_and(|m| m.start() == 0))
            },
        )?;
        crate::register_sqlite_regexp(&db)?;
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
