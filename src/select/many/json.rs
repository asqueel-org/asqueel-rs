//! Build a JSON collection from the names and values of an ordered child SELECT.
use super::{row_source::Expression, terms, top_level, SelectContext};
use crate::{ident, symbol, Dialect, Error};
use indexmap::IndexMap;

pub(super) struct JsonRows<'a> {
    pub selection: &'a str,
    pub order_by: Option<String>,
}

struct Column<'a> {
    expression: Expression<'a>,
    name: String,
    authored_alias: Option<&'a str>,
}

impl<'a> Column<'a> {
    fn named(expression: Expression<'a>, name: String) -> Self {
        Self {
            expression,
            authored_alias: None,
            name,
        }
    }

    fn parse(term: &'a str) -> Result<Self, Error> {
        // A CAST or a string literal can contain AS within the expression.
        for (i, ch) in top_level(term, 0) {
            if !ch.is_ascii_whitespace() {
                continue;
            }
            let tail = term[i..].trim_start();
            if !tail
                .get(..2)
                .is_some_and(|kw| kw.eq_ignore_ascii_case("as"))
                || !tail[2..].starts_with(char::is_whitespace)
            {
                continue;
            }
            let alias = tail[2..].trim();
            let name = if symbol(alias) {
                alias.to_owned()
            } else if let Some(quoted) = alias.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                if quoted.is_empty() || quoted.replace("\"\"", "").contains('"') {
                    return Err(Error::Expression(alias.into()));
                }
                quoted.replace("\"\"", "\"")
            } else {
                return Err(Error::Expression(alias.into()));
            };
            return Ok(Self {
                expression: Expression::parse(term[..i].trim_end())?,
                name,
                authored_alias: Some(alias),
            });
        }
        let expr = Expression::parse(term)?;
        let name = expr.projection_name();
        Ok(Self::named(expr, name))
    }
}

impl JsonRows<'_> {
    pub fn compile(
        &self,
        child: &mut SelectContext<'_>,
        mut clauses: String,
    ) -> Result<String, Error> {
        let mut fields = Vec::new();
        let selection = if self.selection.is_empty() {
            "*"
        } else {
            self.selection
        };
        for term in terms(selection) {
            if term == "*" {
                for name in &child.root.star_columns {
                    fields.push(Column::named(Expression::field(name), name.clone()));
                }
            } else if term.starts_with('*') {
                return Err(Error::UnsupportedFeature(format!("column wildcard '{term}' is not available in this release; use * or explicit columns")));
            } else if !term.is_empty() {
                fields.push(Column::parse(term)?);
            }
        }
        if fields.is_empty() {
            return Err(Error::Relation("SELECT needs result columns".into()));
        }
        child.prepare_row_source(
            fields.iter().map(|col| &col.expression),
            self.order_by.as_deref(),
            &mut clauses,
        )?;
        let mut columns = IndexMap::new();
        for col in fields {
            let value = col.expression.render(child)?;
            // projection_columns keys explicit aliases by their authored spelling.
            let key = col.authored_alias.unwrap_or(&col.name).to_owned();
            let alias = match col.authored_alias {
                Some(authored) => authored.to_owned(),
                None => ident(&col.name)?,
            };
            columns.insert(key, (col.name, format!("{value} AS {alias}")));
        }
        let projection = columns
            .values()
            .map(|(_, sql)| sql.as_str())
            .collect::<Vec<_>>()
            .join(",\n");
        let sql = child.render(&projection, &clauses)?;
        let row = format!("\"{}0_rows\"", child.alias_prefix);
        match child.table.dialect {
            Dialect::Postgres => Ok(format!("COALESCE((SELECT jsonb_agg(row_to_json({row})) FROM ({sql}) AS {row}), '[]'::jsonb)")),
            Dialect::Sqlite => {
                let mut pairs = Vec::new();
                for (name, _) in columns.values() {
                    pairs.push(format!("'{}', {row}.{}", name.replace('\'', "''"), ident(name)?));
                }
                Ok(format!("(SELECT json_group_array(json_object({})) FROM ({sql}) AS {row})", pairs.join(", ")))
            }
        }
    }
}
