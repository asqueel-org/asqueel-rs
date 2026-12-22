use crate::CompiledQuery;
use indexmap::IndexSet;

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("Bag conversion: {0}")]
    Bag(String),
    #[error(transparent)]
    Session(#[from] crate::SessionError),
    #[error("duplicate result column {0:?}; use unique column names")]
    DuplicateColumn(String),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Postgres(#[from] postgres::Error),
    #[error("query parameter: {0}")]
    Binding(String),
}

/// A connection or transaction that can execute a compiled SELECT.
pub trait FetchConnection {
    type Row;
    fn fetch_query(self, query: &CompiledQuery) -> Result<Vec<Self::Row>, FetchError>;
}

impl CompiledQuery {
    /// Execute the current plan and return owned rows in database order.
    pub fn fetch<C: FetchConnection>(&self, connection: C) -> Result<Vec<C::Row>, FetchError> {
        connection.fetch_query(
            self.for_execution()
                .map_err(|e| FetchError::Binding(e.to_string()))?
                .as_ref(),
        )
    }
}

pub(crate) fn result_columns<'a>(
    names: impl IntoIterator<Item = &'a str>,
) -> Result<IndexSet<String>, FetchError> {
    let mut columns = IndexSet::new();
    for name in names {
        if !columns.insert(name.to_owned()) {
            return Err(FetchError::DuplicateColumn(name.to_owned()));
        }
    }
    Ok(columns)
}
