//! Search helpers build ordinary lazy reads, retaining per-branch policies.
use super::{
    ident, set_fields, Error, Kwargs, QueryArg, ResultColumn, Rows, SqlQuery, Table, Value,
};
type Options = Kwargs<QueryArg>;

fn take_explicit(opts: &mut Options, key: &str) -> Option<Value> {
    let i = opts.iter().position(|(k, _)| *k == key)?;
    match opts.remove(i).1 {
        QueryArg::Json(v) => Some(v),
        QueryArg::Bindings(v) => Some(Value::Object(
            v.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        )),
    }
}
fn take(opts: &mut Options, key: &str) -> Option<Value> {
    take_explicit(opts, key).filter(|v| !v.is_null())
}
fn check_options(opts: &Options) -> Result<(), Error> {
    let mut keys = std::collections::BTreeSet::new();
    for (key, arg) in opts {
        if !keys.insert(*key) {
            return Err(Error::Query(format!("duplicate option {key}")));
        }
        if let ("sqlparams", QueryArg::Bindings(bindings)) = (*key, arg) {
            let mut names = std::collections::BTreeSet::new();
            for (name, _) in bindings {
                if !names.insert(*name) {
                    return Err(Error::Query(format!("duplicate parameter {name}")));
                }
            }
        }
    }
    Ok(())
}
fn flag(opts: &mut Options, key: &str) -> Result<bool, Error> {
    match take_explicit(opts, key) {
        None => Ok(true),
        Some(Value::Bool(v)) => Ok(v),
        _ => Err(Error::Query(format!("{key} must be a boolean"))),
    }
}
fn string(opts: &mut Options, key: &str) -> Result<Option<String>, Error> {
    match take(opts, key) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(Value::Array(a)) if key == "columns" => Ok(Some(
            a.iter()
                .map(|v| {
                    v.as_str()
                        .ok_or_else(|| Error::Query("Expected column name".into()))
                })
                .collect::<Result<Vec<_>, _>>()?
                .join(", "),
        )),
        _ => Err(Error::Query(format!("Expected string for {key}"))),
    }
}
fn bind<const N: usize>(opts: &mut Options, values: [(&str, Value); N]) -> Result<(), Error> {
    let mut params = take(opts, "sqlparams").unwrap_or_else(|| serde_json::json!({}));
    let map = params
        .as_object_mut()
        .ok_or_else(|| Error::Query("Expected sqlparams mapping".into()))?;
    let mut duplicates = values
        .iter()
        .filter(|(k, _)| map.contains_key(*k) || opts.iter().any(|(name, _)| name == k))
        .map(|(k, _)| format!("'{k}'"))
        .collect::<Vec<_>>();
    if !duplicates.is_empty() {
        duplicates.sort();
        return Err(Error::Query(format!(
            "Duplicate parameter declarations: [{}]",
            duplicates.join(", ")
        )));
    }
    map.extend(values.into_iter().map(|(k, v)| (k.to_owned(), v)));
    opts.push(("sqlparams", params.into()));
    Ok(())
}
fn limit(value: Value) -> Result<u64, Error> {
    value
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| Error::Query("Expected a positive limit".into()))
}
fn current(field: &str) -> String {
    format!("${field} IS NOT NULL AND ${field} <> '' AND NOT ${field}_emb_stale")
}
fn distance(field: &str) -> String {
    format!("(${field}_emb <=> CAST(:embedding_query AS vector))")
}
fn condition(opts: &mut Options, predicate: &mut String) -> Result<(), Error> {
    if let Some(s) = string(opts, "condition")?.filter(|s| !s.is_empty()) {
        predicate.push_str(&format!(" AND ({s})"))
    }
    Ok(())
}
impl Table {
    fn embedding_param(&self, field: &str, vector: &Value) -> Result<String, Error> {
        let size = self
            .model
            .vector_sizes
            .get(&format!("{field}_emb"))
            .filter(|_| {
                self.model
                    .formulas
                    .contains_key(&format!("{field}_emb_stale"))
            })
            .ok_or_else(|| Error::Query(format!("Undeclared embedding field: '{field}'")))?;
        crate::select::search::encode(vector, *size)
    }
    /// Local full-text search or shared catalog lookup.
    pub fn ts_query(
        &self,
        text: impl Into<Value>,
        mut opts: Options,
    ) -> Result<SqlQuery<'_>, Error> {
        check_options(&opts)?;
        let field = string(&mut opts, "field")?;
        let catalog = self.model.catalog_language.as_ref();
        let (vector, field, default, lang) = if let Some(language) = catalog {
            if field.is_some() {
                return Err(Error::Query("field is only used for local search".into()));
            }
            (
                "document_tsv".to_owned(),
                "document_text".to_owned(),
                "$name".to_owned(),
                language,
            )
        } else {
            let fields = &self.model.search_languages;
            let (field, lang) = field
                .as_ref()
                .and_then(|f| fields.get_key_value(f))
                .or_else(|| {
                    if field.is_none() && fields.len() == 1 {
                        fields.first_key_value()
                    } else {
                        None
                    }
                })
                .ok_or_else(|| Error::Query("Select a declared local fullText field".into()))?;
            (
                format!("{field}_tsv"),
                field.clone(),
                format!("${field}"),
                lang,
            )
        };
        let mut columns = string(&mut opts, "columns")?
            .filter(|s| !s.is_empty())
            .unwrap_or(default);
        let language = string(&mut opts, "language")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| lang.clone());
        let mut predicate = format!("#TSQUERY(${vector}, :fts_term, :fts_language)");
        if catalog.is_some() {
            predicate.push_str(" AND $document_language = :fts_language")
        }
        condition(&mut opts, &mut predicate)?;
        if flag(&mut opts, "rank")? {
            columns.push_str(", #TSRANK AS rank");
            if !opts.iter().any(|(k, _)| *k == "order_by") {
                let tie = self
                    .model
                    .pkey
                    .as_ref()
                    .map(|pk| format!(", ${pk}"))
                    .unwrap_or_default();
                opts.push(("order_by", format!("#TSRANK DESC{tie}").into()));
            }
        }
        if flag(&mut opts, "snippet")? {
            if catalog.is_some() {
                columns.push_str(", $document_snippet")
            } else {
                columns.push_str(&format!(", #TSHEADLINE(${field}) AS snippet"))
            }
        }
        bind(
            &mut opts,
            [("fts_term", text.into()), ("fts_language", language.into())],
        )?;
        opts.extend(crate::kw! {columns:columns,where:predicate});
        Ok(self.sql_query(opts))
    }
    /// Nearest current embeddings by cosine distance.
    pub fn vector_query(
        &self,
        field: &str,
        vector: Value,
        mut opts: Options,
    ) -> Result<SqlQuery<'_>, Error> {
        check_options(&opts)?;
        bind(
            &mut opts,
            [(
                "embedding_query",
                self.embedding_param(field, &vector)?.into(),
            )],
        )?;
        let mut predicate = current(field);
        condition(&mut opts, &mut predicate)?;
        let columns = string(&mut opts, "columns")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("${field}"));
        let distance = distance(field);
        let n = limit(take_explicit(&mut opts, "limit").unwrap_or(10.into()))?;
        let pk = self.model.pkey.as_deref().unwrap_or("None");
        opts.extend(crate::kw!{columns:format!("{columns}, {distance} AS distance"),where:predicate,order_by:format!("{distance}, ${pk}"),limit:n});
        Ok(self.sql_query(opts))
    }
    /// Fuse independent candidate lists or rerank the text hits. No vector means text only.
    pub fn hybrid_query(
        &self,
        text: impl Into<Value>,
        field: &str,
        vector: Option<Value>,
        mut opts: Options,
    ) -> Result<SqlQuery<'_>, Error> {
        check_options(&opts)?;
        let mode = match take_explicit(&mut opts, "mode") {
            None => "fusion".to_owned(),
            Some(Value::String(mode)) if matches!(mode.as_str(), "fusion" | "rerank") => mode,
            _ => return Err(Error::Query("Expected fusion or rerank mode".into())),
        };
        if !self.model.search_languages.contains_key(field) {
            return Err(Error::Query(
                "hybridQuery requires a local fullText field".into(),
            ));
        }
        let n = limit(take_explicit(&mut opts, "limit").unwrap_or(10.into()))?;
        let candidates = take(&mut opts, "candidates").map(limit).transpose()?;
        if candidates.is_some_and(|c| mode != "fusion" || c < n) {
            return Err(Error::Query(
                "candidates is for fusion and must be at least limit".into(),
            ));
        }
        let columns = string(&mut opts, "columns")?
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("${field}"));
        let language = take(&mut opts, "language");
        let mut lexical = opts.clone();
        lexical.extend(crate::kw! {field:field,snippet:false});
        if let Some(language) = language {
            lexical.push(("language", language.into()))
        }
        let Some(vector) = vector else {
            lexical.extend(crate::kw! {columns:columns,limit:n});
            return self.ts_query(text, lexical);
        };
        let pk = self.model.pkey.as_deref().unwrap_or("None");
        if mode == "rerank" {
            bind(
                &mut lexical,
                [(
                    "embedding_query",
                    self.embedding_param(field, &vector)?.into(),
                )],
            )?;
            let d = format!("CASE WHEN {} THEN {} END", current(field), distance(field));
            lexical.extend(crate::kw!{columns:format!("{columns}, {d} AS distance"),order_by:format!("{d} ASC NULLS LAST, #TSRANK DESC, ${pk}"),limit:n});
            return self.ts_query(text, lexical);
        }
        let offset = take_explicit(&mut opts, "offset")
            .unwrap_or(0.into())
            .as_u64()
            .ok_or_else(|| Error::Query("Expected a nonnegative offset".into()))?;
        take(&mut lexical, "offset");
        let end = offset
            .checked_add(n)
            .ok_or_else(|| Error::Query("Pagination overflow".into()))?;
        if candidates.is_some_and(|c| c < end) {
            return Err(Error::Query("candidates must cover offset + limit".into()));
        }
        let size = candidates.unwrap_or(end.max(50));
        let projection = format!("{columns}, ${pk} AS pkey");
        lexical.extend(crate::kw! {columns:projection.clone(),limit:size});
        opts.extend(crate::kw! {columns:projection,limit:size});
        let left = self.ts_query(text, lexical)?;
        let right = self.vector_query(field, vector, opts)?;
        Ok(left.combine(right,"RRF")?.query(crate::kw!{order_by:"$score DESC, $text_position ASC NULLS LAST, $pkey",limit:n,offset:offset}))
    }
}

pub(super) fn fuse(text: Rows, vector: Rows) -> Result<Rows, Error> {
    if text.fields.last().map(|f| f.name.as_str()) != Some("rank")
        || vector.fields.last().map(|f| f.name.as_str()) != Some("distance")
        || !text.fields.iter().any(|f| f.name == "pkey")
        || !vector.fields.iter().any(|f| f.name == "pkey")
    {
        return Err(Error::Composition(
            "Invalid hybrid search projections".into(),
        ));
    }
    let mut fields = set_fields(
        &text.fields[..text.fields.len() - 1],
        &vector.fields[..vector.fields.len() - 1],
    )?;
    let metrics = [
        ("rank", "R"),
        ("distance", "R"),
        ("text_position", "L"),
        ("vector_position", "L"),
        ("score", "R"),
    ];
    if fields
        .iter()
        .any(|f| metrics.iter().any(|(name, _)| *name == f.name))
    {
        return Err(Error::Query("Reserved hybrid search result name".into()));
    }
    if !text.bags.is_empty() || !vector.bags.is_empty() {
        return Err(Error::UnsupportedFeature(
            "Apply Bag conversions after hybrid search".into(),
        ));
    }
    fn ranked(rows: &Rows, metric: &str, position: &str) -> String {
        format!(
            "SELECT hits.*, row_number() OVER (ORDER BY {metric}, pkey) AS {position}
                   FROM (SELECT DISTINCT ON (pkey) * FROM ({}) candidates
                         ORDER BY pkey, {metric}) hits",
            rows.sql
        )
    }
    let lexical = ranked(&text, "rank DESC", "text_position");
    let semantic = ranked(&vector, "distance ASC", "vector_position");
    let projection = fields
        .iter()
        .map(|f| ident(&f.name).map(|name| format!("COALESCE(t.{name}, v.{name}) AS {name}")))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let sql = format!(
        "SELECT {projection}, t.rank, v.distance, t.text_position, v.vector_position,
                     COALESCE(1.0::float8 / (60 + t.text_position), 0) +
                     COALESCE(1.0::float8 / (60 + v.vector_position), 0) AS score
              FROM ({lexical}) t FULL JOIN ({semantic}) v ON t.pkey = v.pkey"
    );
    let origins = text
        .origins
        .into_iter()
        .chain(vector.origins)
        .map(|mut branch| {
            branch.pop();
            branch.extend([None, None, None, None, None]);
            branch
        })
        .collect();
    fields.extend(metrics.map(|(name, dtype)| ResultColumn {
        name: name.into(),
        dtype: Some(dtype.into()),
        ..Default::default()
    }));
    Ok(Rows {
        dependencies: crate::SelectDependencies::composed(
            "RRF",
            vec![text.dependencies, vector.dependencies],
        ),
        sql,
        fields,
        bags: Vec::new(),
        origins,
    })
}

impl SqlQuery<'_> {
    /// Keyword parameters supplied to a search belong to its candidate
    /// reads. In fusion both branches need the input before scopes are
    /// renamed. The outer page must not capture the binding.
    pub(crate) fn bind_search_inputs(&mut self, values: &[(String, Value)]) {
        match &mut self.source {
            super::Source::Cached(_) => {}
            super::Source::Table => self.bindings.extend_from_slice(values),
            super::Source::Derived(parent) => parent.bind_search_inputs(values),
            super::Source::Set(_, left, right) => {
                left.bind_search_inputs(values);
                right.bind_search_inputs(values);
            }
            super::Source::Cte(_, _, parent) => {
                std::sync::Arc::make_mut(parent).bind_search_inputs(values)
            }
        }
    }
}
