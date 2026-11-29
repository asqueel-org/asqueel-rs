//! A lazy psycopg-style PostgreSQL transaction. The Rust driver otherwise
//! autocommits each statement, so the session explicitly begins on first use.
use crate::{
    session::SessionDriver, CompiledQuery, FetchConnection, FetchError, Session, SessionError,
};
use postgres::{Client, Config, NoTls, Row};

pub struct PostgresDriver {
    config: Config,
    client: Option<Client>,
}
/// One PostgreSQL connection and its unit of work, including deferred callbacks.
pub type PostgresSession = Session<PostgresDriver>;

impl PostgresSession {
    /// Parse the connection settings. The first statement opens the connection using NoTls.
    pub fn connect(dsn: &str) -> Result<Self, postgres::Error> {
        Ok(Self::new(
            PostgresDriver {
                config: dsn.parse()?,
                client: None,
            },
            false,
        ))
    }
}
impl PostgresDriver {
    pub(crate) fn client(&mut self) -> &mut Client {
        self.client
            .as_mut()
            .expect("session opened PostgreSQL connection")
    }
}
impl SessionDriver for PostgresDriver {
    fn begin(&mut self, pending: bool) -> Result<(), SessionError> {
        if self.client.is_none() {
            self.client = Some(self.config.connect(NoTls)?);
        }
        if !pending {
            if let Err(error) = self.client().batch_execute("BEGIN") {
                self.discard();
                return Err(error.into());
            }
        }
        Ok(())
    }
    fn finish(&mut self, commit: bool) -> Result<(), SessionError> {
        self.client()
            .batch_execute(if commit { "COMMIT" } else { "ROLLBACK" })?;
        Ok(())
    }
    fn discard(&mut self) {
        self.client.take();
    }
}
impl FetchConnection for &mut PostgresSession {
    type Row = Row;
    fn fetch_query(self, query: &CompiledQuery) -> Result<Vec<Row>, FetchError> {
        self.read(|driver| driver.client().fetch_query(query))
    }
}
