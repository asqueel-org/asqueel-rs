//! Dialect wrappers over a fully compiled child SELECT (Python child_expression).
use crate::{ident, Dialect, Error};
#[derive(Clone, Copy)]
pub(crate) enum RowMode {
    Join,
    Json,
    Xml,
}

/// A correlated LIMIT can lose its physical order before DuckDB aggregates
/// the rows. Order the aggregate by output fields where possible. Only sort
/// keys outside the projection require an internal rank.
#[derive(Default)]
pub(crate) struct CollectionOrder {
    columns: Vec<String>,
    rank: Option<String>,
}

impl CollectionOrder {
    pub(crate) fn prepare(&mut self, sql: &str, projection: &[String]) -> Result<String, Error> {
        use crate::select::{split_alias, terms};
        use regex::Regex;
        use std::sync::LazyLock;
        static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)(?:\s+(?:ASC|DESC))?(?:\s+NULLS\s+(?:FIRST|LAST))?$").unwrap()
        });
        let fields = projection
            .iter()
            .map(|p| split_alias(p))
            .collect::<Result<Vec<_>, _>>()?;
        let mut window = Vec::new();
        let mut projected = Vec::new();
        for term in terms(sql)? {
            let (expr, suffix) = term.split_at(SUFFIX.find(term).unwrap().start());
            let field = crate::select::dialects::projected_key(expr, &fields)?;
            if let Some((value, alias)) = field {
                window.push(format!("{value}{suffix}"));
                if let Some(name) = alias {
                    projected.push(format!("{name}{suffix}"));
                }
            } else {
                window.push(term.to_string());
            }
        }
        if projected.len() == window.len() {
            self.columns = projected;
            return Ok(String::new());
        }
        let mut name = String::from("__asqueel_order");
        while projection
            .iter()
            .any(|p| p.to_ascii_lowercase().contains(&name))
        {
            name.push('_');
        }
        let extra = format!(
            ", dense_rank() OVER (ORDER BY {}) AS {name}",
            window.join(", ")
        );
        self.columns = vec![name.clone()];
        self.rank = Some(name);
        Ok(extra)
    }

    fn clause(&self, row: &str) -> String {
        if self.columns.is_empty() {
            return String::new();
        }
        let keys = self
            .columns
            .iter()
            .map(|key| format!("{row}.{key}"))
            .collect::<Vec<_>>();
        format!(" ORDER BY {}", keys.join(", "))
    }

    fn list(&self, row: &str) -> String {
        let value = match &self.rank {
            Some(key) => format!("struct_pack(*COLUMNS(* EXCLUDE ({key})))"),
            None => row.to_owned(),
        };
        format!("list({value}{})", self.clause(row))
    }
}

impl RowMode {
    pub fn render(
        self,
        dialect: Dialect,
        prefix: &str,
        sql: &str,
        projection: &[String],
        ordering: &CollectionOrder,
    ) -> Result<String, Error> {
        let row = ident(&format!("{prefix}0_rows"))?;
        let order = ordering.clause(&row);
        match (self,dialect) {
            (Self::Join,Dialect::Mysql | Dialect::Mssql)=>{
                let part = format!("CONCAT(CASE WHEN {row}.asq_pos = 1 THEN '' ELSE COALESCE({row}.asq_separator, '') END, {row}.value)");
                let aggregate = if dialect == Dialect::Mysql {
                    format!("GROUP_CONCAT({part} ORDER BY {row}.asq_pos SEPARATOR '')")
                } else {
                    format!("STRING_AGG(CAST({part} AS NVARCHAR(MAX)), N'') WITHIN GROUP (ORDER BY {row}.asq_pos)")
                };
                Ok(format!("(SELECT COALESCE({aggregate}, '') FROM ({sql}) AS {row})"))
            }
            (Self::Json,Dialect::Mysql)=>Err(Error::UnsupportedFeature("mysql: JSON_ARRAYAGG does not keep the row order of the subquery".into())),
            (Self::Xml,Dialect::Mysql)=>Err(Error::UnsupportedFeature("mysql: to_xml (Bag XML) is not available".into())),
            (Self::Json,Dialect::Mssql)=>Err(Error::UnsupportedFeature("SQL Server does not support to_json subqueries".into())),
            (Self::Xml,Dialect::Mssql)=>Err(Error::UnsupportedFeature("SQL Server does not support to_xml (Bag XML)".into())),
            (Self::Xml,Dialect::DuckDb)=>Err(Error::UnsupportedFeature("DuckDB does not support to_xml (Bag XML)".into())),
            (Self::Json,Dialect::DuckDb)=>Ok(format!("(SELECT coalesce(to_json({}), '[]') FROM ({sql}) AS {row})",ordering.list(&row))),
            (Self::Join,Dialect::DuckDb)=>Ok(format!("(SELECT coalesce(substr(string_agg(concat({row}.asq_separator, {row}.value), ''{order}), 1 + length(coalesce(first({row}.asq_separator{order}), ''))), '') FROM ({sql}) AS {row} WHERE {row}.value IS NOT NULL)")),
            (Self::Xml,Dialect::Sqlite)=>Err(Error::UnsupportedFeature("SQLite does not support to_xml (Bag XML)".into())),
            (Self::Xml,Dialect::Postgres)=>bag_xml(sql,&format!("{prefix}0_rows"),projection),
            (Self::Join,_)=>{
                let function=match dialect {Dialect::Postgres=>"string_agg",_=>"group_concat"};
                Ok(format!("(SELECT COALESCE({function}({row}.value, {row}.asq_separator), '') FROM ({sql}) AS {row})"))
            }
            (Self::Json,Dialect::Postgres)=>Ok(format!("COALESCE((SELECT jsonb_agg(row_to_json({row})) FROM ({sql}) AS {row}), '[]'::jsonb)")),
            (Self::Json,Dialect::Sqlite)=>{
                let mut pairs=Vec::new();
                for column in projection{
                    let (_,alias)=crate::select::split_alias(column)?;
                    let alias=alias.unwrap_or(column);
                    let name=alias.strip_prefix('"').and_then(|s|s.strip_suffix('"')).unwrap_or(alias).replace("\"\"","\"");
                    pairs.push(format!("'{}', {row}.{}",name.replace('\'',"''"),ident(&name)?));
                }
                Ok(format!("(SELECT json_group_array(json_object({})) FROM ({sql}) AS {row})",pairs.join(", ")))
            }
        }
    }
}

pub(crate) fn legacy_rows(
    dialect: Dialect,
    mode: &str,
    alias: &str,
    plan: &crate::SelectPlan,
    ordering: &CollectionOrder,
) -> Result<String, Error> {
    if dialect == Dialect::DuckDb && mode == "json" {
        let row = ident(alias)?;
        return Ok(format!(
            "(SELECT to_json({}) FROM ({}) AS {row})",
            ordering.list(&row),
            plan.sql
        ));
    }
    match dialect {
        Dialect::Mssql => {
            return Err(Error::UnsupportedFeature(format!(
                "SQL Server does not support legacy subQueryColumn mode='{mode}'"
            )))
        }
        Dialect::Mysql => {
            return Err(Error::UnsupportedFeature(format!(
                "mysql: subQueryColumn mode='{mode}' is not available"
            )))
        }
        Dialect::DuckDb => {
            return Err(Error::UnsupportedFeature(format!(
                "DuckDB does not support subQueryColumn mode='{mode}'"
            )))
        }
        _ => {}
    }
    if dialect == Dialect::Sqlite {
        return Err(Error::UnsupportedFeature(format!(
            "SQLite does not support legacy subQueryColumn mode='{mode}'"
        )));
    }
    let row = ident(alias)?;
    let aggregate = if mode == "json" {
        format!("jsonb_agg(row_to_json({row}))")
    } else {
        let fields = plan
            .columns
            .iter()
            .map(|column| {
                let name = ident(&column.name)?;
                Ok(format!("{row}.{name} AS {name}"))
            })
            .collect::<Result<Vec<_>, Error>>()?
            .join(", ");
        format!("CAST(xmlagg(xmlelement(name {row}, xmlforest({fields}))) AS text)")
    };
    Ok(format!("(SELECT {aggregate} FROM ({}) AS {row})", plan.sql))
}

// Python adapters/_bag_xml.py. Keep conversion in PostgreSQL so XML escaping
// and the type marker refer to the actual SQL result, including NULL.
fn field_xml(name: &str, row: &str) -> Result<String, Error> {
    const MAPPING:&str=concat!(
        "WHEN 'smallint' THEN 'L' WHEN 'integer' THEN 'L' WHEN 'bigint' THEN 'L' WHEN 'numeric' THEN 'N' ",
        "WHEN 'real' THEN 'R' WHEN 'double precision' THEN 'R' WHEN 'boolean' THEN 'B' WHEN 'date' THEN 'D' ",
        "WHEN 'time without time zone' THEN 'H' WHEN 'time with time zone' THEN 'H' ",
        "WHEN 'timestamp without time zone' THEN 'DH' WHEN 'timestamp with time zone' THEN 'DHZ' ",
        "WHEN 'json' THEN 'JS' WHEN 'jsonb' THEN 'JS'");
    let value = format!("{row}.{}", ident(name)?);
    let mut tag = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' {
            tag.push(ch)
        } else if !tag.ends_with('_') {
            tag.push('_')
        }
    }
    if tag.starts_with(|c: char| c.is_ascii_digit()) {
        tag.insert(0, '_');
    }
    let kind = format!("pg_typeof({value})::text");
    let marker = format!("CASE WHEN {value} IS NULL THEN 'NN' ELSE CASE {kind} {MAPPING} END END");
    let mut attrs = Vec::new();
    if tag != name {
        attrs.push(format!("'{}' AS \"_tag\"", name.replace('\'', "''")));
    }
    attrs.push(format!("{marker} AS \"_T\""));
    let content=format!("CASE WHEN {kind}='boolean' THEN CASE {value}::text WHEN 'true' THEN 'True' WHEN 'false' THEN 'False' END ELSE to_json({value}) #>> '{{}}' END");
    Ok(format!(
        "xmlelement(NAME {}, xmlattributes({}), {content})",
        ident(&tag)?,
        attrs.join(", ")
    ))
}

fn bag_xml(sql: &str, alias: &str, projection: &[String]) -> Result<String, Error> {
    let row = ident(alias)?;
    let mut fields = Vec::new();
    for column in projection {
        let (_, alias) = crate::select::split_alias(column)?;
        let name = alias.unwrap_or(column);
        let name = name
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .map(|s| s.replace("\"\"", "\""))
            .unwrap_or_else(|| name.to_lowercase());
        fields.push(field_xml(&name, &row)?);
    }
    let numbered = ident(&format!("{alias}_xml"))?;
    let rows = format!(
        "SELECT row_number() OVER () - 1 AS n, xmlconcat({}) AS fields FROM ({sql}) AS {row}",
        fields.join(", ")
    );
    let node=format!("xmlparse(CONTENT '<r_' || {numbered}.n::text || '>' || {numbered}.fields::text || '</r_' || {numbered}.n::text || '>')");
    Ok(format!("(SELECT xmlelement(NAME \"GenRoBag\", xmlagg({node} ORDER BY {numbered}.n))::text FROM ({rows}) AS {numbered})"))
}
