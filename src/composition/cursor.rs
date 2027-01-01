//! Cursor lifetime cannot exceed the transaction borrowing the session.
use super::SqlQuery;
use crate::{
    hooks::{Record, SelectionDriver, WriteError},
    Dialect, Session,
};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub struct QueryCursor<'a, D: SelectionDriver> {
    session: &'a mut Session<D>,
    rows: std::vec::IntoIter<Record>,
    name: Option<String>,
    application: Option<(String, Option<crate::select::computed::Plan>)>,
    closed: bool,
    arraysize: usize,
}

impl SqlQuery<'_> {
    pub fn cursor<'a, D: SelectionDriver>(
        &self,
        session: &'a mut Session<D>,
    ) -> Result<QueryCursor<'a, D>, WriteError> {
        let (compiled, plan) = self.compile_application(false)?;
        if self.table.dialect != D::DIALECT {
            return Err(WriteError::Model(
                "Query and session dialects differ".into(),
            ));
        }
        let rows = session
            .write(|s| {
                s.execution()?
                    .selection_records(compiled.for_execution()?.as_ref())
            })?
            .into_iter();
        Ok(QueryCursor {
            session,
            rows,
            application: Some((self.table.model.fullname.clone(), plan)),
            name: None,
            closed: false,
            arraysize: 1,
        })
    }

    pub fn servercursor<'a, D: SelectionDriver>(
        &self,
        session: &'a mut Session<D>,
    ) -> Result<QueryCursor<'a, D>, WriteError> {
        if self.table.dialect != D::DIALECT {
            return Err(WriteError::Model(
                "Query and session dialects differ".into(),
            ));
        }
        if D::DIALECT != Dialect::Postgres {
            return self.cursor(session);
        }
        let name = format!("asq_cursor_{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let (compiled, plan) = self.compile_application(false)?;
        let mut query = compiled.for_execution()?.into_owned();
        query.sql = format!("DECLARE {name} NO SCROLL CURSOR FOR {}", query.sql);
        session.write(|s| s.execution()?.execute_write(&query))?;
        Ok(QueryCursor {
            session,
            rows: Vec::new().into_iter(),
            name: Some(name),
            application: Some((self.table.model.fullname.clone(), plan)),
            closed: false,
            arraysize: 1,
        })
    }

    /// The iterator includes the final empty batch, matching the Python generator.
    pub fn serverfetch<'a, D: SelectionDriver>(
        &self,
        session: &'a mut Session<D>,
        arraysize: usize,
    ) -> Result<QueryCursor<'a, D>, WriteError> {
        if arraysize == 0 {
            return Err(WriteError::Model("arraysize must be positive".into()));
        }
        let mut cursor = self.servercursor(session)?;
        cursor.arraysize = arraysize;
        Ok(cursor)
    }

    pub fn iterfetch<'a, D: SelectionDriver>(
        &self,
        session: &'a mut Session<D>,
        arraysize: usize,
    ) -> Result<QueryCursor<'a, D>, WriteError> {
        self.serverfetch(session, arraysize)
    }
}
impl<D: SelectionDriver> QueryCursor<'_, D> {
    pub fn fetchmany(&mut self, n: usize) -> Result<Vec<Record>, WriteError> {
        if self.closed || n == 0 || n > i64::MAX as usize {
            return Err(WriteError::Model(
                "Closed cursor or invalid batch size".into(),
            ));
        }
        let mut rows = if let Some(name) = &self.name {
            let stmt = crate::hooks::cursor_command::<D>(format!("FETCH FORWARD {n} FROM {name}"));
            self.session
                .write(|s| s.execution()?.selection_records(&stmt))
        } else {
            Ok(self.rows.by_ref().take(n).collect())
        }?;
        if let Some((table, plan)) = &self.application {
            self.session
                .apply_columns(table, plan.as_ref(), &mut rows)?;
        }
        Ok(rows)
    }
    pub fn fetchone(&mut self) -> Result<Option<Record>, WriteError> {
        Ok(self.fetchmany(1)?.pop())
    }
    pub fn fetchall(&mut self) -> Result<Vec<Record>, WriteError> {
        let mut result = Vec::new();
        loop {
            let part = self.fetchmany(1000)?;
            if part.is_empty() {
                return Ok(result);
            }
            result.extend(part);
        }
    }
    pub fn close(&mut self) -> Result<(), WriteError> {
        self.closed = true;
        if let Some(name) = self.name.take() {
            let stmt = crate::hooks::cursor_command::<D>(format!("CLOSE {name}"));
            self.session
                .write(|s| s.execution()?.execute_write(&stmt))?;
        }
        Ok(())
    }
}
impl<D: SelectionDriver> Iterator for QueryCursor<'_, D> {
    type Item = Result<Vec<Record>, WriteError>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.closed {
            return None;
        }
        let batch = self.fetchmany(self.arraysize);
        if batch.as_ref().map_or(true, Vec::is_empty) {
            if let Err(e) = self.close() {
                return Some(batch.and(Err(e)));
            }
        }
        Some(batch)
    }
}
impl<D: SelectionDriver> Drop for QueryCursor<'_, D> {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
