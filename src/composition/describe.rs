//! Describe a query from its Asqueel clauses, before SQL lowering.
//!
//! `Analyzer` reads the clauses and the model into the types of `meaning`.
//! `english` is the only module that contains sentences.
mod english;
mod expression;
mod meaning;

use super::{ReadTable, Source, SqlQuery};
use crate::asql_grammar::{parse, Kind};
use crate::query::QueryArg;
use crate::select::ResultColumn;
use crate::{Error, Formula, Table, TableModel};
use expression::{kept, unquoted, Place};
use meaning::*;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

const LANGUAGE: &str = "en";

/// The description of a query, from [`SqlQuery::describe`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryDescription {
    /// The description, with one fact in each line.
    pub text: String,
    /// False when a part of the query has no explanation.
    pub complete: bool,
    /// One message for each part without an explanation.
    pub diagnostics: Vec<String>,
}

impl SqlQuery<'_> {
    /// Describe the query. The only supported language is `"en"`.
    ///
    /// The method compiles the query to validate it. It opens no connection and
    /// does not change the query. The text contains parameter names, never their
    /// values. Literals of the authored SQL stay visible.
    pub fn describe(&self, language: &str) -> Result<QueryDescription, Error> {
        if language != LANGUAGE {
            return Err(Error::UnsupportedFeature(format!(
                "Query descriptions are available in \"{LANGUAGE}\" only, not in {language:?}"
            )));
        }
        self.plan()?;
        let mut analyzer = Analyzer::default();
        let reading = analyzer.reading(self, false)?;
        Ok(english::describe(
            &reading,
            &analyzer.definitions,
            &analyzer.issues,
        ))
    }
}

/// The names that one expression can use.
#[derive(Clone)]
struct Scope<'a> {
    table: &'a Table,
    model: &'a TableModel,
    /// The columns of the inner query, for a query on a query.
    rows: Option<Rc<Vec<ResultColumn>>>,
    /// The labels of the projection.
    labels: Vec<String>,
    parameters: Rc<BTreeMap<String, Binding>>,
    /// The variables of a formula or of a virtual relation.
    variables: Vec<String>,
}

impl<'a> Scope<'a> {
    /// The scope of one record of `model`.
    fn within(&self, model: &'a TableModel) -> Self {
        Self {
            model,
            rows: None,
            labels: Vec::new(),
            ..self.clone()
        }
    }

    fn with_variables<'v>(mut self, names: impl Iterator<Item = &'v String>) -> Self {
        for name in names {
            self.variables.push(name.clone());
            if let Some(short) = name.strip_prefix("var_") {
                self.variables.push(short.to_owned());
            }
        }
        self
    }

    fn binding(&self, name: &str) -> Binding {
        if self.variables.iter().any(|variable| variable == name) {
            return Binding::Model;
        }
        match self.parameters.get(name) {
            Some(binding) => *binding,
            None if name.starts_with("env_") => Binding::Environment,
            None => Binding::Missing,
        }
    }

    /// True for a column of the inner rows or a label of the projection.
    fn outputs(&self, name: &str, exact: bool) -> bool {
        let same = |other: &str| other == name || !exact && other.eq_ignore_ascii_case(name);
        self.labels.iter().any(|label| same(label))
            || self
                .rows
                .iter()
                .flat_map(|rows| rows.iter())
                .any(|column| same(&column.name))
    }
}

/// The options of one SELECT.
#[derive(Default)]
struct Clauses<'a> {
    columns: Option<String>,
    predicate: Option<&'a str>,
    filters: Option<&'a Map<String, Value>>,
    group_by: Option<&'a str>,
    grouping: Option<(Form, &'a Value)>,
    having: Option<&'a str>,
    order: Option<&'a str>,
    limit: Option<u64>,
    offset: Option<u64>,
    distinct: bool,
    bag_fields: bool,
    add_pkey: bool,
    lock: Option<Lock>,
    include_draft: bool,
    include_deleted: bool,
    mark_deleted: bool,
    ignore_partition: bool,
    parameters: BTreeMap<String, &'a Value>,
}

impl<'a> Clauses<'a> {
    /// `plan` has already rejected invalid values and duplicate names.
    fn new(query: &'a SqlQuery<'_>) -> Self {
        let mut clauses = Self::default();
        for (name, value) in &query.options {
            match value {
                QueryArg::Bindings(bindings) => clauses
                    .parameters
                    .extend(bindings.iter().map(|(k, v)| ((*k).to_owned(), v))),
                QueryArg::Json(value) => clauses.option(name, value),
            }
        }
        for (name, value) in &query.bindings {
            clauses.parameters.insert(name.clone(), value);
        }
        clauses
    }

    fn option(&mut self, name: &str, value: &'a Value) {
        let text = value.as_str();
        let enabled = value.as_bool().unwrap_or_default();
        match name {
            "columns" => {
                self.columns = match value {
                    Value::Array(items) => {
                        let items: Vec<_> = items.iter().filter_map(Value::as_str).collect();
                        Some(items.join(","))
                    }
                    _ => text.map(str::to_owned),
                }
            }
            "where" => (self.predicate, self.filters) = (text, value.as_object()),
            "group_by" => self.group_by = text,
            "rollup" => self.grouping = Some((Form::Rollup, value)),
            "cube" => self.grouping = Some((Form::Cube, value)),
            "grouping_sets" => self.grouping = Some((Form::Sets, value)),
            "having" => self.having = text,
            "order_by" => self.order = text,
            "limit" => self.limit = value.as_u64().filter(|count| *count > 0),
            "offset" => self.offset = value.as_u64().filter(|count| *count > 0),
            "distinct" => self.distinct = enabled,
            "bagFields" => self.bag_fields = enabled,
            "addPkeyColumn" => self.add_pkey = enabled,
            "for_update" => {
                self.lock = match text {
                    Some("NOWAIT") => Some(Lock::Fail),
                    Some(_) => Some(Lock::Skip),
                    None => enabled.then_some(Lock::Wait),
                }
            }
            "exclude_draft" | "excludeDraft" => self.include_draft = !enabled,
            "exclude_logical_deleted" | "excludeLogicalDeleted" => {
                self.mark_deleted = text.is_some();
                self.include_deleted = value.as_bool() == Some(false);
            }
            "ignore_partition" | "ignorePartition" => self.ignore_partition = enabled,
            "sqlparams" => {
                let values = value.as_object().into_iter().flatten();
                self.parameters
                    .extend(values.map(|(name, value)| (name.clone(), value)));
            }
            _ => {
                self.parameters.insert(name.to_owned(), value);
            }
        }
    }

    fn grouped(&self) -> bool {
        self.grouping.as_ref().is_some_and(|(_, v)| !v.is_null())
            || self.group_by.is_some_and(|text| !text.trim().is_empty())
    }
}

/// The label of the model for the description language. A plain label has no
/// language. `None` selects the technical name.
fn localized(label: &str) -> Option<&str> {
    let text = match label.strip_prefix("!!") {
        None => label,
        Some(marked) => match marked.strip_prefix('[').and_then(|s| s.split_once(']')) {
            None => marked,
            Some((language, text)) if language.eq_ignore_ascii_case(LANGUAGE) => text,
            Some(_) => return None,
        },
    };
    Some(text.trim()).filter(|text| !text.is_empty())
}

/// The page size of a virtual relation. NULL, false and zero mean no limit.
fn amount(value: &Option<Value>) -> Option<String> {
    let value = value.as_ref().filter(|v| crate::policies::truthy(v))?;
    Some(value.as_str().map_or(value.to_string(), str::to_owned))
}

fn relation_names(path: &str) -> Vec<&str> {
    path.split('.')
        .map(|name| name.trim().trim_start_matches('@'))
        .collect()
}

#[derive(Default)]
struct Analyzer<'a> {
    issues: Vec<Issue>,
    definitions: Vec<Definition>,
    /// The CTE bodies already described.
    shared: Vec<*const SqlQuery<'a>>,
    /// The virtual relations in expansion, to stop at a cycle.
    open: Vec<(String, String)>,
    /// Set when a clause contains an aggregate, a set of rows or a linked record.
    aggregated: bool,
    expands: bool,
    linked: bool,
}

impl<'a> Analyzer<'a> {
    fn report(&mut self, issue: Issue) {
        if !self.issues.contains(&issue) {
            self.issues.push(issue);
        }
    }

    /// `part` is true for the inner query of a composition. Its order has no
    /// effect without a page.
    fn reading(&mut self, query: &'a SqlQuery<'a>, part: bool) -> Result<Reading, Error> {
        Ok(match &query.source {
            Source::Cached(rows) => {
                self.report(Issue::Stored);
                Reading::Stored(rows.fields.iter().map(|c| c.name.clone()).collect())
            }
            Source::Set(operator, left, right) => Reading::Set {
                operator,
                left: Box::new(self.reading(left, true)?),
                right: Box::new(self.reading(right, true)?),
            },
            Source::Cte(name, _, body) => {
                let id = Arc::as_ptr(body);
                let rows = if self.shared.contains(&id) {
                    None
                } else {
                    let rows = self.reading(body, true)?;
                    self.shared.push(id);
                    Some(Box::new(rows))
                };
                Reading::Shared {
                    name: name.clone(),
                    rows,
                }
            }
            Source::Table => Reading::Select(Box::new(self.select(query, part, None))),
            Source::Derived(inner) => {
                let rows = self.reading(inner, true)?;
                let columns = inner.plan()?.columns;
                Reading::Select(Box::new(self.select(query, part, Some((rows, columns)))))
            }
        })
    }

    fn select(
        &mut self,
        query: &'a SqlQuery<'a>,
        part: bool,
        inner: Option<(Reading, Vec<ResultColumn>)>,
    ) -> Select {
        let table: &'a Table = match &query.table {
            ReadTable::Borrowed(table) => table,
            ReadTable::Owned(table) => table,
        };
        let clauses = Clauses::new(query);
        let (origin, rows) = match inner {
            Some((reading, columns)) => (Origin::Query(Box::new(reading)), Some(Rc::new(columns))),
            None => (Origin::Table(self.table_label(table, &table.model)), None),
        };
        let mut scope = Scope {
            table,
            model: &table.model,
            rows,
            labels: Vec::new(),
            parameters: Rc::default(),
            variables: Vec::new(),
        };
        let supplied = clauses.parameters.keys();
        scope.parameters = Rc::new(supplied.map(|k| (k.clone(), Binding::Supplied)).collect());

        (self.aggregated, self.expands, self.linked) = (false, false, false);
        let columns = self.columns(&scope, &clauses);
        scope.labels = columns.iter().filter_map(|c| c.label.clone()).collect();
        let (expands, linked) = (self.expands, self.linked);
        let having = clauses
            .having
            .filter(|text| !text.trim().is_empty())
            .map(|text| self.text(&scope, text, "having"));
        let grouped = clauses.grouped();
        let every_row = clauses.group_by.is_some_and(|text| text.trim() == "*");
        let single = every_row || !grouped && (self.aggregated || having.is_some());
        let grouping = (grouped && !every_row).then(|| self.grouping(&scope, &clauses));

        let paged = clauses.limit.is_some() || clauses.offset.is_some();
        let default_order = scope.rows.is_none() && !grouped && !clauses.distinct;
        let order = clauses
            .order
            .or(scope.model.order_by.as_deref().filter(|_| default_order))
            .filter(|text| !text.trim().is_empty() && (paged || !part));
        let order = order.map_or_else(Vec::new, |text| self.sort_text(&scope, text));
        // The labels are not visible in WHERE.
        scope.labels.clear();
        Select {
            origin,
            columns,
            expands,
            single,
            linked,
            filters: self.filters(scope, &clauses),
            grouping,
            having,
            distinct: clauses.distinct,
            order,
            limit: clauses.limit,
            offset: clauses.offset,
            lock: clauses.lock,
        }
    }

    fn columns(&mut self, scope: &Scope<'a>, clauses: &Clauses<'a>) -> Vec<Column> {
        let sql = clauses.columns.as_deref().unwrap_or("*").trim_end();
        // A query accepts one comma after the last projection.
        let sql = sql.strip_suffix(',').unwrap_or(sql);
        let mut columns = Vec::new();
        match parse(sql, "columns") {
            Ok(root) => {
                let projections = root.children.iter();
                for node in projections.filter(|node| node.kind == Kind::Projection) {
                    let nodes = kept(sql, &node.children);
                    if matches!(nodes.as_slice(), [star] if star.kind == Kind::Wildcard) {
                        columns.extend(self.star(scope, clauses));
                        continue;
                    }
                    let at = Place { scope, sql };
                    if let [bundle] = nodes.as_slice() {
                        if bundle.kind == Kind::Bundle {
                            match self.bundle(at, bundle) {
                                Some(measures) => columns.extend(measures),
                                None => columns.push(Column {
                                    label: None,
                                    value: self.opaque(bundle.text(sql)),
                                }),
                            }
                            continue;
                        }
                    }
                    let alias = nodes.iter().position(|node| node.kind == Kind::Alias);
                    let label = alias.and_then(|index| nodes.get(index + 1));
                    columns.push(Column {
                        label: label.map(|node| unquoted(node.text(sql))),
                        value: self.expression(at, &nodes[..alias.unwrap_or(nodes.len())]),
                    });
                }
            }
            Err(_) => columns.push(Column {
                label: None,
                value: self.opaque(sql),
            }),
        }
        let aggregated = clauses.grouped() || clauses.distinct;
        let mut technical = |analyzer: &mut Self, label: &str, field: &str| {
            let value = analyzer.policy_field(scope, field);
            columns.push(Column {
                label: Some(label.into()),
                value,
            });
        };
        if let Some(key) = scope
            .model
            .pkey
            .as_deref()
            .filter(|_| clauses.add_pkey && !aggregated)
        {
            technical(self, "pkey", key);
        }
        let deleted = scope.model.policies.deleted.as_deref();
        if let Some(field) = deleted.filter(|field| {
            !field.is_empty() && clauses.mark_deleted && !aggregated && scope.rows.is_none()
        }) {
            technical(self, "_isdeleted", field);
        }
        columns
    }

    /// The columns of `*`.
    fn star(&mut self, scope: &Scope<'a>, clauses: &Clauses<'a>) -> Vec<Column> {
        let values: Vec<_> = match &scope.rows {
            Some(rows) => rows.iter().map(|c| Expr::Output(c.name.clone())).collect(),
            None => {
                let model = scope.model;
                let names = if clauses.bag_fields || clauses.lock.is_some() {
                    &model.all_columns
                } else {
                    &model.star_columns
                };
                names
                    .iter()
                    .filter_map(|name| self.column(scope, Vec::new(), name))
                    .collect()
            }
        };
        let column = |value| Column { label: None, value };
        values.into_iter().map(column).collect()
    }

    fn grouping(&mut self, scope: &Scope<'a>, clauses: &Clauses<'a>) -> Grouping {
        let Some((form, value)) = clauses.grouping.filter(|(_, value)| !value.is_null()) else {
            let sql = clauses.group_by.unwrap_or_default();
            // An explicit SQL grouping operator can describe the same sets as the builder.
            if let Ok(root) = parse(sql, "group_by") {
                if let [word, group] = kept(sql, &root.children).as_slice() {
                    if word.kind == Kind::Word && group.kind == Kind::Group {
                        let form = match word.text(sql).to_ascii_uppercase().as_str() {
                            "ROLLUP" => Some(Form::Rollup),
                            "CUBE" => Some(Form::Cube),
                            _ => None,
                        };
                        if let Some(form) = form {
                            if let Some(inner) = group
                                .text(sql)
                                .strip_prefix('(')
                                .and_then(|s| s.strip_suffix(')'))
                            {
                                return Grouping {
                                    form,
                                    items: self.dimensions(scope, inner),
                                };
                            }
                        }
                    }
                }
            }
            return Grouping {
                form: Form::Plain,
                items: self.dimensions(scope, sql),
            };
        };
        let texts: Vec<_> = match value {
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
            _ => value.as_str().into_iter().collect(),
        };
        let items = match form {
            // Each text is one set. The empty text is the grand total.
            Form::Sets => texts
                .into_iter()
                .map(|sql| self.dimensions(scope, sql).into_iter().flatten().collect())
                .collect(),
            _ => texts
                .into_iter()
                .flat_map(|sql| self.dimensions(scope, sql))
                .collect(),
        };
        Grouping { form, items }
    }

    /// The terms of a GROUP BY text. A list in parentheses is one item.
    fn dimensions(&mut self, scope: &Scope<'a>, sql: &str) -> Vec<Vec<Expr>> {
        let Ok(root) = parse(sql, "group_by") else {
            return vec![vec![self.opaque(sql)]];
        };
        let nodes = kept(sql, &root.children);
        let at = Place { scope, sql };
        nodes
            .split(|node| node.kind == Kind::Comma)
            .filter(|part| !part.is_empty())
            .map(|part| match self.term(at, part) {
                Expr::Tuple(items) => items,
                value => vec![value],
            })
            .collect()
    }

    fn filters(&mut self, mut scope: Scope<'a>, clauses: &Clauses<'a>) -> Vec<Filter> {
        // In WHERE, a value such as `$field` or `@relation.field` is an expression.
        let parameters = clauses.parameters.iter().map(|(name, value)| {
            let expression = value
                .as_str()
                .is_some_and(|text| self.model_expression(&scope, text));
            let binding = if expression {
                Binding::Expression
            } else {
                Binding::Supplied
            };
            (name.clone(), binding)
        });
        scope.parameters = Rc::new(parameters.collect());
        let scope = &scope;
        let mut filters = Vec::new();
        if let Some(sql) = clauses.predicate.filter(|text| !text.trim().is_empty()) {
            filters.push(Filter::Condition(self.text(scope, sql, "where")));
        }
        for (name, value) in clauses.filters.into_iter().flatten() {
            let subject = Box::new(self.policy_field(scope, name));
            filters.push(Filter::Condition(match value {
                Value::Null => Expr::Check {
                    subject,
                    test: Test::Null,
                    negated: false,
                },
                Value::Array(_) => Expr::Check {
                    subject,
                    test: Test::In(vec![Expr::Supplied]),
                    negated: false,
                },
                _ => Expr::Compare(Comparison::Equal, subject, Box::new(Expr::Supplied)),
            }));
        }
        if scope.rows.is_none() {
            self.policies(scope, clauses, &mut filters);
        }
        filters
    }

    fn model_expression(&self, scope: &Scope<'a>, text: &str) -> bool {
        let model = scope.model;
        if let Some(name) = text.strip_prefix('$') {
            return scope.outputs(name, true)
                || scope.rows.is_none()
                    && (model.columns.contains_key(name) || model.formulas.contains_key(name));
        }
        let relation = text.strip_prefix('@').and_then(|path| path.split_once('.'));
        relation.is_some_and(|(name, _)| {
            scope.outputs(name, true) || scope.table.relations.contains(&model.fullname, name)
        })
    }

    /// The filters that the model adds to a query on a table.
    fn policies(&mut self, scope: &Scope<'a>, clauses: &Clauses<'a>, filters: &mut Vec<Filter>) {
        let policies = &scope.model.policies;
        if let Some((field, path)) = &policies.partition {
            if !clauses.ignore_partition {
                filters.push(Filter::Partition {
                    field: self.policy_field(scope, field),
                    path: path.clone(),
                });
            }
        }
        if policies.catalog.is_some() {
            self.report(Issue::Catalog(self.table_label(scope.table, scope.model)));
        }
        if let Some(field) = policies.deleted.as_ref().filter(|s| !s.is_empty()) {
            let aggregated = clauses.grouped() || clauses.distinct;
            if !clauses.include_deleted && (!clauses.mark_deleted || aggregated) {
                filters.push(Filter::NotDeleted(self.policy_field(scope, field)));
            }
        }
        if let Some(field) = policies.draft.as_ref().filter(|s| !s.is_empty()) {
            if !clauses.include_draft {
                filters.push(Filter::NotDraft(self.policy_field(scope, field)));
            }
        }
    }

    /// A field that an option or the model names without the `$` mark.
    fn policy_field(&mut self, scope: &Scope<'a>, name: &str) -> Expr {
        if name.starts_with(['$', '@']) {
            self.text(scope, name, "where")
        } else {
            self.text(scope, &format!("${name}"), "where")
        }
    }

    fn table_label(&self, table: &Table, model: &TableModel) -> String {
        let label = model.caption.as_deref().and_then(localized);
        let name = model.fullname.rsplit('.').next().unwrap_or_default();
        let Some(label) = label else {
            return name.into();
        };
        let repeated = std::iter::once(&table.model)
            .chain(table.related.values().filter_map(|m| m.as_ref().ok()))
            .filter(|other| other.caption.as_deref().and_then(localized) == Some(label))
            .count()
            > 1;
        if repeated {
            format!("{label} ({})", model.fullname)
        } else {
            label.into()
        }
    }

    fn label(&self, model: &TableModel, name: &str) -> String {
        let text = |name: &str| {
            let labels = model.labels.get(name)?;
            ["name_long", "name_short"]
                .iter()
                .find_map(|key| localized(labels.get(*key)?))
        };
        let Some(label) = text(name) else {
            return name.into();
        };
        let repeated = model
            .labels
            .keys()
            .any(|other| other != name && text(other) == Some(label));
        if repeated {
            format!("{label} ({name})")
        } else {
            label.into()
        }
    }

    /// `$name` in the current scope.
    fn field(&mut self, scope: &Scope<'a>, name: &str) -> Option<Expr> {
        if scope.rows.is_none() {
            if let Some(value) = self.column(scope, Vec::new(), name) {
                return Some(value);
            }
        }
        scope
            .outputs(name, true)
            .then(|| Expr::Output(name.to_owned()))
    }

    /// A column of the model of `scope`, at the end of the relation `steps`.
    fn column(&mut self, scope: &Scope<'a>, steps: Vec<Step>, name: &str) -> Option<Expr> {
        let model = scope.model;
        let known =
            |name: &str| model.columns.contains_key(name) || model.formulas.contains_key(name);
        let name = match &model.pkey {
            Some(key) if name == "pkey" && !known(name) => key.as_str(),
            _ => name,
        };
        if !known(name) {
            return None;
        }
        self.linked |= !steps.is_empty();
        self.define(scope, name);
        Some(Expr::Field {
            steps,
            name: self.label(model, name),
        })
    }

    /// Record the definition of a virtual column at its first use.
    fn define(&mut self, scope: &Scope<'a>, name: &str) {
        let model = scope.model;
        let Some(formula) = model.formulas.get(name) else {
            return;
        };
        let key = (model.fullname.clone(), name.to_owned());
        if let Some(previous) = self.definitions.iter().find(|known| known.key == key) {
            self.linked |= previous.linked;
            self.expands |= previous.expands;
            self.aggregated |= previous.aggregated;
            return;
        }
        let index = self.definitions.len();
        // Reuse the effects on each projection even if the definition is printed only once.
        let prior = (self.aggregated, self.expands, self.linked);
        (self.aggregated, self.expands, self.linked) = (false, false, false);
        self.definitions.push(Definition {
            linked: false,
            expands: false,
            aggregated: false,
            key,
            owner: self.table_label(scope.table, model),
            name: self.label(model, name),
            value: None,
        });
        let row = scope.within(model);
        let value = match formula {
            Formula::Alias(path) => Some(self.policy_field(&row, path)),
            Formula::Composite(names) => names
                .iter()
                .map(|name| self.column(&row, Vec::new(), name))
                .collect::<Option<_>>()
                .map(Expr::Tuple),
            Formula::Sql(Some(sql), attributes) if sql == "#default" => attributes
                .get("select")
                .and_then(|spec| self.scalar_read(&row, spec)),
            Formula::Sql(Some(sql), attributes) if sql != "#default" => {
                let row = row.with_variables(attributes.keys());
                Some(self.text(&row, sql, "formula"))
            }
            _ => None,
        };
        if value.is_none() {
            self.report(Issue::Definition(name.to_owned()));
        }
        let definition = &mut self.definitions[index];
        definition.value = value;
        (definition.aggregated, definition.expands, definition.linked) =
            (self.aggregated, self.expands, self.linked);
        self.aggregated |= prior.0;
        self.expands |= prior.1;
        self.linked |= prior.2;
    }

    // A scalar read must not affect the grain of its containing query.
    fn scalar_read(&mut self, row: &Scope<'a>, spec: &Value) -> Option<Expr> {
        let spec = spec.as_object()?;
        if spec
            .keys()
            .any(|k| !matches!(k.as_str(), "table" | "columns" | "where"))
        {
            return None;
        }
        let model = row
            .table
            .relation_target(spec.get("table")?.as_str()?)
            .ok()?;
        let policies = &model.policies;
        if policies.partition.is_some()
            || policies.catalog.is_some()
            || policies.draft.is_some()
            || policies.deleted.is_some()
        {
            return None;
        }
        let sql = spec.get("columns")?.as_str()?;
        let filter = spec.get("where")?.as_str()?;
        let scope = row.within(model);
        let saved = (self.aggregated, self.expands, self.linked);
        let projection = self.text(&scope, sql, "formula");
        let condition = self.text(&scope, filter, "where");
        (self.aggregated, self.expands, self.linked) = saved;
        Some(Expr::ScalarRead {
            table: self.table_label(row.table, model),
            projection: Box::new(projection),
            condition: Box::new(condition),
        })
    }

    /// Follow relation names from the current record.
    fn walk(&mut self, scope: &Scope<'a>, names: &[&str]) -> Option<(Vec<Step>, &'a TableModel)> {
        let mut model = scope.model;
        let mut steps = Vec::new();
        for (index, name) in names.iter().enumerate() {
            let projected = if index == 0 {
                self.projected(scope, name)
            } else {
                None
            };
            let (step, target) = match projected {
                Some(found) => found,
                None => self.step(scope, model, name)?,
            };
            steps.push(step);
            model = target;
        }
        Some((steps, model))
    }

    /// The relation of a column that the inner query exposes.
    fn projected(&self, scope: &Scope<'a>, name: &str) -> Option<(Step, &'a TableModel)> {
        let table = scope.table;
        let column = scope.rows.as_ref()?.iter().find(|c| c.name == name)?;
        let (owner, field) = column.source.as_deref()?.rsplit_once('.')?;
        let edge = table.relations.forward_edge(owner, field)?;
        let target = table.relation_target(&edge.target.table).ok()?;
        let step = Step {
            name: name.to_owned(),
            target: self.table_label(table, target),
            link: Link::Forward(name.to_owned()),
            insensitive: edge.insensitive,
        };
        Some((step, target))
    }

    fn step(
        &mut self,
        scope: &Scope<'a>,
        model: &'a TableModel,
        name: &str,
    ) -> Option<(Step, &'a TableModel)> {
        let table = scope.table;
        if let Some(relation) = model.virtual_relations.get(name) {
            let key = (model.fullname.clone(), name.to_owned());
            if relation.query.is_some() || relation.ask || self.open.contains(&key) {
                return None;
            }
            self.open.push(key);
            let found = self.virtual_step(&scope.within(model), relation);
            self.open.pop();
            return found;
        }
        let edge = table.relations.lookup(&model.fullname, name).ok()?;
        let target = table.relation_target(&edge.target.table).ok()?;
        let link = if edge.condition.is_some() {
            self.report(Issue::JoinCondition(name.to_owned()));
            Link::Declared
        } else {
            let (owner, column) = if edge.forward {
                (model, &edge.origin.column)
            } else {
                (target, &edge.target.column)
            };
            self.define(&scope.within(owner), column);
            let label = self.label(owner, column);
            if edge.forward {
                Link::Forward(label)
            } else {
                Link::Inverse(label)
            }
        };
        let step = Step {
            name: name.to_owned(),
            target: self.table_label(table, target),
            link,
            insensitive: edge.insensitive,
        };
        Some((step, target))
    }

    fn virtual_step(
        &mut self,
        scope: &Scope<'a>,
        relation: &'a crate::relations::VirtualRelation,
    ) -> Option<(Step, &'a TableModel)> {
        let (path, model) = match (&relation.table, &relation.relation) {
            (Some(name), _) => (Vec::new(), scope.table.relation_target(name).ok()?),
            (None, Some(path)) => self.walk(scope, &relation_names(path))?,
            (None, None) => return None,
        };
        let names = relation.variables.iter().map(|(name, _)| name);
        let row = scope.within(model).with_variables(names);
        let target = self.table_label(scope.table, model);
        let condition = relation.condition.as_deref();
        let order = relation.order.as_deref();
        let rows = Box::new(Rows {
            target: target.clone(),
            path,
            conditions: condition
                .map(|sql| self.text(&row, sql, "where"))
                .into_iter()
                .collect(),
            order: order.map_or_else(Vec::new, |sql| self.sort_text(&row, sql)),
            limit: amount(&relation.limit),
            offset: amount(&relation.offset),
        });
        let link = if relation.recursive {
            let through = match &relation.through {
                Some(path) => self.walk(&row, &relation_names(path))?.0,
                None => Vec::new(),
            };
            Link::Recursive(rows, through)
        } else {
            Link::Selection(rows)
        };
        let step = Step {
            name: relation.name.clone(),
            target,
            link,
            insensitive: false,
        };
        Some((step, model))
    }
}
