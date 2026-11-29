//! Ordered string aggregation compiles a row source before applying the dialect aggregate.
use super::{row_source::Expression, terms};
use crate::{select::SelectContext, symbol, Dialect, Error};

pub(super) struct Join<'a> {
    pub source: &'a str,
    value: Expression<'a>,
    separator: Expression<'a>,
    placeholder: Expression<'a>,
    order_by: Option<String>,
}

impl<'a> Join<'a> {
    pub fn parse(args: &'a str, order_by: Option<&str>) -> Result<Self, Error> {
        if args.trim().is_empty() {
            return Err(Error::Relation("join requires an expression".into()));
        }
        let args = terms(args);
        let (source, separator, placeholder) = match args.as_slice() {
            [value, sep] => (*value, *sep, "''"),
            [value, sep, missing] => (*value, *sep, *missing),
            _ => {
                return Err(Error::Relation(
                    "join requires an expression, separator and optional placeholder".into(),
                ))
            }
        };
        let value = if symbol(source) && !source.eq_ignore_ascii_case("NULL") {
            Expression::field(source)
        } else {
            Expression::parse(source)?
        };
        Ok(Self {
            source,
            value,
            separator: Expression::parse(separator)?,
            placeholder: Expression::parse(placeholder)?,
            order_by: order_by.map(str::to_owned),
        })
    }

    pub fn compile(
        &self,
        child: &mut SelectContext<'_>,
        mut clauses: String,
    ) -> Result<String, Error> {
        child.prepare_row_source(
            [&self.value, &self.placeholder, &self.separator].into_iter(),
            self.order_by.as_deref(),
            &mut clauses,
        )?;
        let value = self.value.render(child)?;
        let placeholder = self.placeholder.render(child)?;
        let separator = self.separator.render(child)?;
        let projection = format!("COALESCE(NULLIF(CAST({value} AS text), ''), {placeholder}) AS value,\n{separator} AS separator");
        let sql = child.render(&projection, &clauses)?;
        let row = format!("\"{}0_rows\"", child.alias_prefix);
        let function = match child.table.dialect {
            Dialect::Postgres => "string_agg",
            Dialect::Sqlite => "group_concat",
        };
        Ok(format!(
            "(SELECT COALESCE({function}({row}.value, {row}.separator), '') FROM ({sql}) AS {row})"
        ))
    }
}
