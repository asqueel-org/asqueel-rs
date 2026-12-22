//! fulltext_query.TextSearch. Each SELECT owns a fresh set of channels.
use super::SelectContext;
use crate::{
    asql_grammar::{fragment, parts, Kind, Node},
    Error,
};
use std::collections::BTreeMap;
const OPTIONS:&str="'StartSel=<mark>, StopSel=</mark>, MaxWords=20, MinWords=5, MaxFragments=99, FragmentDelimiter=<hr/>'";
#[derive(Default, Clone)]
pub(super) struct Search {
    vectors: BTreeMap<String, (String, String)>,
    channels: BTreeMap<String, (String, String, String)>,
}
fn operation<'s, 'n>(n: &'n Node, s: &'s str) -> (&'s str, &'s str, &'n [Node]) {
    match n.children.as_slice() {
        [channel, rest @ ..] if channel.kind == Kind::Channel => {
            channel.interpreted();
            (
                &s[n.span.start..channel.span.start],
                &s[channel.span.start + 1..channel.span.end],
                rest,
            )
        }
        args => (n.text(s).split('(').next().unwrap().trim(), "", args),
    }
}

fn input<'s>(s: &'s str, nodes: &[Node]) -> Result<&'s str, Error> {
    let [arg] = nodes else {
        return Err(Error::Expression(fragment(s, nodes).into()));
    };
    if arg.kind != Kind::Input || arg.children.len() != 1 {
        return Err(Error::Expression(arg.text(s).into()));
    }
    let value = &arg.children[0];
    match value.kind {
        Kind::Reference => {
            value.reference(s)?;
        }
        Kind::Parameter => value.interpreted(),
        _ => return Err(Error::Expression(value.text(s).into())),
    }
    arg.interpreted();
    Ok(value.text(s))
}
impl SelectContext<'_> {
    fn search_column(&self, path: &str) -> Result<(Option<String>, Option<usize>), Error> {
        let path = path.trim_start_matches('$');
        let meta = self.column_metadata(self.root, path)?;
        let size = meta
            .source
            .as_deref()
            .and_then(|s| s.rsplit_once('.'))
            .and_then(|(owner, name)| {
                self.table
                    .relation_target(owner)
                    .ok()?
                    .vector_sizes
                    .get(name)
                    .copied()
            });
        Ok((meta.dtype, size))
    }
    pub(super) fn bind_search(&mut self, s: &str, nodes: &[Node]) -> Result<(), Error> {
        for n in nodes {
            match n.kind {
                Kind::Group | Kind::List => {
                    self.bind_search(s, &n.children)?;
                    continue;
                }
                Kind::Search => (),
                _ => continue,
            }
            let (op, channel, children) = operation(n, s);
            let mut args = parts(children);
            let [target] = args.next().unwrap_or_default() else {
                return Err(Error::Expression(n.text(s).into()));
            };
            let field = target.reference(s)?.text(s);
            let input = input(s, args.next().unwrap_or_default())?;
            let (dtype, size) = self.search_column(field)?;
            if op == "#TSQUERY" {
                if dtype.as_deref() != Some("TSV") {
                    continue;
                }
                if self.search.channels.contains_key(channel) {
                    return Err(Error::Query(
                        "Use distinct #TSQUERY channels for multiple searches".into(),
                    ));
                }
                let lang = args.next().map(|nodes| self::input(s, nodes)).transpose()?;
                for arg in std::iter::once(input).chain(lang) {
                    if let Some(key) = arg.strip_prefix(':') {
                        self.bindings.scope_mut().embed_values.shift_remove(key);
                    }
                }
                let config = lang.map_or_else(
                    || "'simple'::regconfig".to_owned(),
                    |v| format!("CAST({v}::text AS regconfig)"),
                );
                let query = format!("websearch_to_tsquery({config}, {input})");
                self.search
                    .channels
                    .insert(channel.into(), (field.into(), query, config));
            } else {
                if dtype.as_deref() != Some("VEC") {
                    return Err(Error::Query("#VECQUERY requires a VEC column".into()));
                }
                if self.search.vectors.contains_key(channel) {
                    return Err(Error::Query(
                        "Use distinct #VECQUERY channels for multiple searches".into(),
                    ));
                }
                if let Some(key) = input.strip_prefix(':') {
                    let mut scope = self.bindings.scope_mut();
                    scope.embed_values.shift_remove(key);
                    if let Some(values) = scope.available.get(key).and_then(|v| v.as_array()) {
                        let encoded = encode(
                            &serde_json::Value::Array(values.clone()),
                            size.unwrap_or(values.len()),
                        )?;
                        scope.available.insert(key.into(), encoded.into());
                    }
                } else if self.search_column(input)?.0.as_deref() != Some("VEC") {
                    return Err(Error::Query(
                        "#VECQUERY target must be a VEC column or a parameter".into(),
                    ));
                }
                self.search
                    .vectors
                    .insert(channel.into(), (field.into(), input.into()));
            }
        }
        Ok(())
    }
}
impl Search {
    pub(in crate::select) fn render(
        &self,
        s: &str,
        n: &Node,
        formula: bool,
    ) -> Result<String, Error> {
        let (op, key, children) = operation(n, s);
        let args = parts(children).map(|p| fragment(s, p)).collect::<Vec<_>>();
        let unchanged = || n.text(s).to_owned();
        if op == "#VECRANK" || op == "#VECQUERY" {
            if let Some((vector, target)) = self.vectors.get(key) {
                return Ok(if op == "#VECRANK" {
                    format!("(1 - ({vector} <=> CAST({target} AS vector)))")
                } else {
                    format!("({vector} IS NOT NULL)")
                });
            }
            if op == "#VECRANK"
                && (formula || !self.channels.is_empty() || !self.vectors.is_empty())
            {
                return Err(Error::Query(format!(
                    "{} requires a matching #VECQUERY",
                    n.text(s)
                )));
            }
            return Ok(unchanged());
        }
        let Some((vector, query, config)) = self.channels.get(key) else {
            return Ok(unchanged());
        };
        Ok(match op {
            "#TSQUERY" => format!("({vector} @@ {query})"),
            "#TSHEADLINE" => {
                let field = children[0].reference(s)?.text(s);
                let opts = args.get(1).copied().unwrap_or(OPTIONS);
                format!("ts_headline({config}, {field}, {query}, {opts})")
            }
            "#TSRANK" => {
                let rank = match children {
                    [] => &[][..],
                    [r] if r.kind == Kind::RankArgs => {
                        r.interpreted();
                        r.children.as_slice()
                    }
                    _ => return Err(Error::Expression(n.text(s).into())),
                };
                let (prefix, norm) = match rank {
                    [w, rest @ ..] if w.kind == Kind::Weights => {
                        let [list] = w.children.as_slice() else {
                            return Err(Error::Expression(w.text(s).into()));
                        };
                        w.interpreted();
                        let norm = match rest {
                            [] => "8",
                            [_, num] => num.text(s),
                            _ => return Err(Error::Expression(n.text(s).into())),
                        };
                        (format!("ARRAY[{}]::real[], ", &s[list.body.clone()]), norm)
                    }
                    [num] => (String::new(), num.text(s)),
                    [] => (String::new(), "8"),
                    _ => return Err(Error::Expression(n.text(s).into())),
                };
                format!("ts_rank({prefix}{vector}, {query}, {norm})")
            }
            _ => unchanged(),
        })
    }
}

/// Validate at pgvector precision, serialize the original numbers as one binding.
pub(crate) fn encode(vector: &serde_json::Value, size: usize) -> Result<String, Error> {
    let invalid = || {
        Error::Query(format!(
            "Expected a nonzero vector of {size} finite float32 numbers"
        ))
    };
    let values = vector
        .as_array()
        .filter(|v| v.len() == size)
        .ok_or_else(invalid)?;
    let mut nonzero = false;
    let mut numbers = Vec::with_capacity(size);
    for value in values {
        let f = value.as_f64().ok_or_else(invalid)? as f32;
        if !f.is_finite() {
            return Err(invalid());
        }
        nonzero |= f != 0.;
        // Python json.dumps uses repr for floats, with a different lower
        // scientific-notation threshold than serde_json.
        let mut text = if value.is_f64() {
            let number = value.as_f64().unwrap();
            if number != 0.0 && !(1e-4..1e16).contains(&number.abs()) {
                format!("{number:e}")
            } else {
                value.to_string()
            }
        } else {
            value.to_string()
        };
        if let Some((mantissa, e)) = text.split_once('e') {
            text = format!("{mantissa}e{:+03}", e.parse::<i32>().unwrap());
        }
        numbers.push(text);
    }
    if !nonzero {
        return Err(invalid());
    }
    Ok(format!("[{}]", numbers.join(",")))
}
