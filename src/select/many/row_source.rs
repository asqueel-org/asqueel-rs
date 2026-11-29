//! Projection expressions and ORDER BY in a correlated row source.
use super::{field_reference, SelectContext};
use crate::{
    select::{clause_fields, discover},
    symbol, Error,
};
use indexmap::IndexSet;
use std::borrow::Cow;

impl<'model> SelectContext<'model> {
    pub(super) fn prepare_row_source<'a, 'b: 'a>(
        &mut self,
        expressions: impl Iterator<Item = &'a Expression<'b>> + Clone,
        order_by: Option<&'a str>,
        clauses: &mut String,
    ) -> Result<(), Error>
    where
        'model: 'a,
    {
        let order = order_by
            .or(self.root.order_by.as_deref())
            .filter(|s| !s.is_empty());
        let mut references = IndexSet::new();
        discover(&mut references, expressions.flat_map(Expression::fields));
        if let Some(order) = order {
            discover(&mut references, clause_fields(order));
        }
        for reference in references {
            let field = self.resolve_field(reference)?;
            self.resolved.insert(reference.into(), field);
        }
        if let Some(order) = order {
            let terms = order
                .split(',')
                .map(|term| self.order(term))
                .collect::<Result<Vec<_>, _>>()?;
            clauses.push_str(&format!("\nORDER BY {}", terms.join(", ")));
        }
        Ok(())
    }
}
enum Part<'a> {
    Text(&'a str),
    Field(Cow<'a, str>),
    Parameter(&'a str),
}

pub(super) struct Expression<'a>(Vec<Part<'a>>);

impl<'a> Expression<'a> {
    // Keep authored spacing, operators and literals. Model fields and named
    // parameters are resolved separately in the child scope.
    pub(super) fn field(name: &str) -> Self {
        Self(vec![Part::Field(Cow::Owned(format!("${name}")))])
    }

    pub(super) fn parse(text: &'a str) -> Result<Self, Error> {
        let invalid = || Error::Expression(text.into());
        let mut rest = text;
        let mut parts = Vec::new();
        let mut literal_start = 0;
        let mut depth = 0;
        while let Some(c) = rest.chars().next() {
            let offset = text.len() - rest.len();
            let length = match c {
                '\'' | '"' => {
                    // A doubled delimiter belongs to the quoted text.
                    let mut quotes = rest[1..].match_indices(c).peekable();
                    loop {
                        let (i, _) = quotes.next().ok_or_else(invalid)?;
                        if quotes.next_if(|(next, _)| *next == i + 1).is_none() {
                            break i + 2;
                        }
                    }
                }
                ':' if rest.starts_with("::") => 2,
                '$' | '@' | ':' => {
                    let end = rest[1..]
                        .find(|ch: char| {
                            !(ch.is_ascii_alphanumeric()
                                || ch == '_'
                                || (c == '@' && matches!(ch, '@' | '.')))
                        })
                        .map_or(rest.len(), |i| i + 1);
                    let token = &rest[..end];
                    if literal_start < offset {
                        parts.push(Part::Text(&text[literal_start..offset]));
                    }
                    parts.push(if c == ':' {
                        if !symbol(&token[1..]) {
                            return Err(invalid());
                        }
                        Part::Parameter(&token[1..])
                    } else {
                        field_reference(token)?;
                        Part::Field(Cow::Borrowed(token))
                    });
                    literal_start = offset + end;
                    end
                }
                '(' => {
                    depth += 1;
                    1
                }
                ')' if depth > 0 => {
                    depth -= 1;
                    1
                }
                ')' | ';' => return Err(invalid()),
                ',' if depth == 0 => return Err(invalid()),
                _ if rest.starts_with("--") || rest.starts_with("/*") => return Err(invalid()),
                _ => c.len_utf8(),
            };
            rest = &rest[length..];
        }
        if depth != 0 || text.trim().is_empty() {
            return Err(invalid());
        }
        if literal_start < text.len() {
            parts.push(Part::Text(&text[literal_start..]));
        }
        Ok(Self(parts))
    }

    pub(super) fn projection_name(&self) -> String {
        // Python names expressions after replacing @paths with their logical field aliases.
        let mut logical = String::new();
        for part in &self.0 {
            match part {
                Part::Field(field) if field.starts_with('@') => {
                    logical.push('$');
                    logical.push_str(&super::label(field));
                }
                Part::Field(field) => logical.push_str(field),
                Part::Parameter(name) => {
                    logical.push(':');
                    logical.push_str(name);
                }
                Part::Text(text) => logical.push_str(text),
            }
        }
        if let Some(name) = logical.strip_prefix('$').filter(|s| symbol(s)) {
            return name.into();
        }
        let name = super::label(&logical);
        if name.starts_with(|c: char| c.is_ascii_digit()) {
            format!("_{name}")
        } else {
            name
        }
    }

    fn fields(&self) -> impl Iterator<Item = &str> + Clone {
        self.0.iter().filter_map(|part| match part {
            Part::Field(field) => Some(field.as_ref()),
            _ => None,
        })
    }

    pub(super) fn render(&self, ctx: &mut SelectContext<'_>) -> Result<String, Error> {
        let mut sql = String::new();
        for part in &self.0 {
            match part {
                Part::Text(text) => sql.push_str(text),
                Part::Field(field) => sql.push_str(&ctx.field(field)?.0),
                Part::Parameter(name) => {
                    ctx.use_input(name)?;
                    sql.push(':');
                    sql.push_str(name);
                }
            }
        }
        Ok(sql)
    }
}
