//! Factor deterministic relation flags shared by SELECT and a disjunctive
//! predicate. Preserve the final SELECT's order, pagination and column names.
use super::{direct_exists, many::Scalar, split_alias, BTreeMap, FieldReferences, SelectContext};
use crate::asql_grammar::{self, Kind, Node};
use crate::Dialect;
use regex::Regex;
use std::sync::LazyLock;

pub(super) struct Shared {
    pub source: String,
    pub projection: Vec<String>,
    pub filter: String,
}

// Split only top-level conjunctions. In particular A OR B AND C is one
// expression, not a filter C pushed below the flag calculation.
fn conjuncts<'a>(nodes: &'a [Node], text: &str, out: &mut Vec<&'a [Node]>) {
    if let [group] = nodes {
        if group.kind == Kind::Group {
            return conjuncts(&group.children, text, out);
        }
    }
    let word = |n: &Node, w: &str| n.kind == Kind::Word && n.text(text).eq_ignore_ascii_case(w);
    if !nodes.iter().any(|n| word(n, "OR")) && nodes.iter().any(|n| word(n, "AND")) {
        for part in nodes.split(|n| word(n, "AND")) {
            conjuncts(part, text, out);
        }
    } else {
        out.push(nodes);
    }
}

fn supported(nodes: &[Node], text: &str) -> bool {
    nodes.iter().all(|n| match n.kind {
        Kind::Group => supported(&n.children, text),
        Kind::Word => matches!(
            n.text(text).to_ascii_uppercase().as_str(),
            "AND" | "OR" | "NOT" | "IN" | "IS" | "NULL" | "TRUE" | "FALSE"
        ),
        Kind::Reference => matches!(n.children.as_slice(), [field] if field.kind==Kind::Field),
        Kind::Quoted => n.text(text).starts_with('\''),
        Kind::Field | Kind::Parameter | Kind::Comma => true,
        Kind::Native => n
            .text(text)
            .chars()
            .all(|c| c.is_ascii_digit() || "=<>!".contains(c)),
        _ => false,
    })
}

fn contains(nodes: &[Node], text: &str, word: &str) -> bool {
    nodes.iter().any(|n| {
        n.text(text).eq_ignore_ascii_case(word)
            || (n.kind == Kind::Group && contains(&n.children, text, word))
    })
}

pub(super) struct Request<'a> {
    pub columns: &'a [String],
    pub filter: &'a str,
    pub order: &'a str,
    pub paged: bool,
    pub calls: &'a BTreeMap<String, Scalar>,
    pub references: &'a FieldReferences,
}

impl SelectContext<'_> {
    pub(super) fn share_exists(&self, req: Request<'_>) -> Option<Shared> {
        static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^"\w+"\."\w+"$"#).unwrap());
        static SORT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"(?i)^(?:\d+|"\w+"\."\w+")(?:\s+(?:ASC|DESC))?(?:\s+NULLS\s+(?:FIRST|LAST))?$"#,
            )
            .unwrap()
        });
        if req.order.is_empty()
            || !req.order.split(',').all(|t| SORT.is_match(t.trim()))
            || req.filter.contains("--")
            || req.filter.contains("/*")
        {
            return None;
        }
        // The bound predicate uses field tokens for calls. Its AST includes
        // policy predicates and substitutions introduced after initial parsing.
        let tree = asql_grammar::parse(req.filter, "where").ok()?;
        if !supported(&tree.children, req.filter) || !contains(&tree.children, req.filter, "OR") {
            return None;
        }
        let dialect = self.table.dialect;
        let mssql = dialect == Dialect::Mssql;
        let base = format!(r#""{}0""#, self.alias_prefix);
        let mut fields = Vec::new();
        let mut grouped_inputs = vec![];
        let mut flags: Vec<(&str, String)> = Vec::new();
        let mut symbols = FieldReferences::new(vec![]).raw(true);
        // Only bare parent columns can cross this projection boundary.
        for (key, value) in &req.references.resolved {
            if req.calls.contains_key(key) {
                continue;
            }
            // The compiler also resolves the implicit pkey for composite
            // identities. It need not cross the boundary unless referenced.
            if key == "pkey" && !FIELD.is_match(value) {
                continue;
            }
            if !FIELD.is_match(value) || !value.starts_with(&base) {
                return None;
            }
            if !fields.contains(value) {
                fields.push(value.clone());
            }
            symbols.resolved.insert(key.clone(), value.clone());
        }
        // An explicitly quoted sort key may bypass field discovery. It
        // cannot cross the derived-table boundary unless actually selected.
        for term in req.order.split(',') {
            let key = term.split_whitespace().next()?;
            if key.starts_with('"') && !fields.iter().any(|f| f == key) {
                return None;
            }
        }
        let mut projection = Vec::new();
        let mut ranked = false;
        for (i, column) in req.columns.iter().enumerate() {
            let (expr, alias) = split_alias(column).ok()?;
            let alias = alias?;
            let (slot, positive) = direct_exists::positive(expr);
            let token = slot.strip_prefix('$')?;
            let value = req.references.resolved.get(token)?.trim();
            if !req.calls.contains_key(token) {
                if !positive {
                    return None;
                }
                projection.push(format!("{value} AS {alias}"));
                continue;
            }
            if !req.calls[token].is_exists() || !direct_exists::stable(value) {
                return None;
            }
            let flag = if let Some((_, flag)) = flags.iter().find(|(sql, _)| *sql == value) {
                flag.clone()
            } else {
                let mut name = format!("__asql_hit_{}", flags.len());
                while fields
                    .iter()
                    .any(|f| f.eq_ignore_ascii_case(&format!(r#"{base}."{name}""#)))
                {
                    name.push('_');
                }
                let reference = format!(r#"{base}."{name}""#);
                let mut used = false;
                for (id, call) in req.calls {
                    if call.is_exists()
                        && req
                            .references
                            .resolved
                            .get(id)
                            .is_some_and(|s| s.trim() == value)
                        && contains(&tree.children, req.filter, &format!("${id}"))
                    {
                        used = true;
                        symbols.resolved.insert(
                            id.clone(),
                            if mssql {
                                format!("({reference}=1)")
                            } else {
                                reference.clone()
                            },
                        );
                    }
                }
                if !used {
                    return None;
                }
                let scalar = if mssql {
                    format!("CASE WHEN {value} THEN 1 ELSE 0 END")
                } else {
                    value.to_owned()
                };
                fields.push(format!(r#"{scalar} AS "{name}""#));
                grouped_inputs.push((&req.calls[token], value, name));
                flags.push((value, reference.clone()));
                reference
            };
            ranked |= req.order.split(',').any(|t| {
                t.split_whitespace()
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    == Some(i + 1)
            });
            let out = if positive {
                flag
            } else if mssql {
                format!("(1 - {flag})")
            } else {
                format!("NOT {flag}")
            };
            projection.push(format!("{out} AS {alias}"));
        }
        if flags.is_empty() || (req.paged && !ranked) {
            return None;
        }
        let mut parts = vec![];
        conjuncts(&tree.children, req.filter, &mut parts);
        let (mut inner, mut outer) = (vec![], vec![]);
        for part in parts {
            let text = &req.filter[part.first()?.span.start..part.last()?.span.end];
            let sql = symbols.substitute(text, false).ok()?;
            if flags.iter().any(|(_, flag)| sql.contains(flag)) {
                outer.push(format!("({sql})"));
            } else {
                inner.push(format!("({sql})"));
            }
        }
        if outer.is_empty() {
            return None;
        }
        let mut clauses = if inner.is_empty() {
            String::new()
        } else {
            format!("\nWHERE {}", inner.join(" AND "))
        };
        if !ranked && !req.paged {
            if let Some((join, outputs)) = self.grouped_flags(&grouped_inputs, &base, &inner) {
                fields.truncate(fields.len() - outputs.len());
                fields.extend(outputs);
                clauses.insert_str(0, &join);
            }
        }
        clauses.push_str(match dialect {
            Dialect::Postgres => " OFFSET 0",
            Dialect::Sqlite => " LIMIT -1 OFFSET 0",
            Dialect::Mysql => " LIMIT 18446744073709551615",
            _ => "",
        });
        let source = self.render(&fields.join(", "), &clauses, false).ok()?;
        Some(Shared {
            source,
            filter: outer.join(" AND "),
            projection,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn push_only_independent_conjuncts() {
        for (text, count) in [
            (
                "($id>=:start and ($hit or $region IS NULL)) AND $id<=:end_id",
                3,
            ),
            ("$org_id IN :orgs AND ($hit OR $office_no=2)", 2),
            ("$id=4 OR $a AND NOT ($b OR $id=3)", 1),
            ("$name<>'AND OR' AND ($hit OR $name='Dan')", 2),
        ] {
            let tree = asql_grammar::parse(text, "where").unwrap();
            assert!(
                supported(&tree.children, text),
                "{text}: {:?}",
                tree.children
            );
            assert!(contains(&tree.children, text, "OR"));
            let mut chunks = vec![];
            conjuncts(&tree.children, text, &mut chunks);
            assert_eq!(chunks.len(), count);
        }
    }
    #[test]
    fn skip_ambiguous_or_volatile_predicates() {
        for text in [
            "$id BETWEEN 2 AND 4 AND ($hit OR $id=4)",
            "random()>0 OR $hit",
        ] {
            let tree = asql_grammar::parse(text, "where").unwrap();
            assert!(!supported(&tree.children, text));
        }
    }
}
