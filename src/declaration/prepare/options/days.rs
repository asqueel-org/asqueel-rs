//! Civil calendar. The migration engine owns its rows.
use super::*;
const FIELDS: &[(&str, &str)] = &[
    ("date", "D"),
    ("year", "I"),
    ("quarter", "I"),
    ("month", "I"),
    ("day", "I"),
    ("iso_year", "I"),
    ("week", "I"),
    ("weekday", "I"),
    ("day_of_year", "I"),
];

const VIRTUAL: [&str; 7] = [
    "semester",
    "year_month",
    "year_quarter",
    "year_week",
    "is_weekend",
    "is_month_end",
    "is_leap_year",
];

fn formulas(dialect: Dialect) -> [String; 7] {
    let leap = "($year % 4 = 0 AND ($year % 100 <> 0 OR $year % 400 = 0))";
    // A missing date on the left side of a join must keep its NULL.
    let flag = |condition: &str| match dialect {
        Dialect::Mssql => format!(
            "CAST(CASE WHEN $date IS NULL THEN NULL WHEN {condition} THEN 1 ELSE 0 END AS BIT)"
        ),
        _ => format!("({condition})"),
    };
    [
        "CASE WHEN $month <= 6 THEN 1 WHEN $month > 6 THEN 2 END".into(),
        "$year * 100 + $month".into(),
        "$year * 10 + $quarter".into(),
        "$iso_year * 100 + $week".into(),
        flag("$weekday >= 6"),
        flag(&format!("$day = CASE WHEN $month = 2 THEN CASE WHEN {leap} THEN 29 ELSE 28 END WHEN $month IN (4,6,9,11) THEN 30 ELSE 31 END")),
        flag(leap),
    ]
}

pub(super) fn expand(
    source: &mut Cow<'_, Bag>,
    dialect: Dialect,
    spec: Option<&BagNode>,
) -> Result<(), Error> {
    let mut pending = Vec::new();
    let mut names = std::collections::BTreeSet::new();
    for p in packages(source) {
        for t in members(p, "tables") {
            for group in ["columns", "virtual_columns"] {
                for col in members(t, group) {
                    let Some(v) = col.attrs.get("calendar").and_then(json_data) else {
                        continue;
                    };
                    if v.is_null() || v == false {
                        continue;
                    }
                    if attr(col, "dtype") != Some("D") {
                        return Err(Error::InvalidModel(format!(
                            "{}.{}: calendar requires dtype D",
                            t.label, col.label
                        )));
                    }
                    let inverse = if v == true {
                        format!("{}_{}_{}", p.label, t.label, col.label)
                    } else {
                        v.as_str().unwrap_or("").to_string()
                    };
                    if identifier(&inverse).is_err()
                        || FIELDS.iter().any(|(n, _)| *n == inverse)
                        || VIRTUAL.contains(&inverse.as_str())
                        || !names.insert(inverse.clone())
                    {
                        return Err(Error::InvalidModel(format!(
                            "invalid or duplicate calendar inverse {inverse}"
                        )));
                    }
                    pending.push((
                        format!(
                            "db.packages.{}.tables.{}.{}.{}",
                            p.label, t.label, group, col.label
                        ),
                        inverse,
                    ));
                }
            }
        }
    }
    if spec.is_none() && pending.is_empty() {
        return Ok(());
    }
    let year = |k: &str, d: i64| {
        spec.and_then(|n| n.attrs.get(k))
            .map(|v| json_data(v).and_then(|v| v.as_i64()).unwrap_or(0))
            .unwrap_or(d)
    };
    let (a, b) = (year("start_year", 1900), year("end_year", 2200));
    if !(1000..=9999).contains(&a) || !(a..=9999).contains(&b) {
        return Err(Error::InvalidModel("days: invalid year range".into()));
    }
    let src = source.to_mut();
    if spec.is_none() {
        // The migration renderer reads options from the prepared model.
        let opts = links::branch(src.get_node_mut("db").unwrap(), "options", "options");
        links::branch(opts, "days", "days");
    }
    if let Some(t) = src.get_node("db.packages._asql_.tables.days") {
        if attr(t, "pkey").is_some_and(|p| p != "date") {
            return Err(Error::InvalidModel("days: incompatible primary key".into()));
        }
        for (field, dtype) in FIELDS {
            if node(t, field)
                .and_then(|c| attr(c, "dtype"))
                .is_some_and(|s| s != *dtype)
            {
                return Err(Error::InvalidModel(format!(
                    "days: incompatible type for {field}"
                )));
            }
        }
    }
    let t = catalogs::catalog(src, "days", "date", FIELDS)?;
    let (schema, name) = match dialect {
        Dialect::Sqlite => ("main", "_asql_days"),
        _ => ("_asql_", "days"),
    };
    t.attrs.insert("sqlname".into(), name.into());
    t.attrs.insert("sqlschema".into(), schema.into());
    for (field, _) in &FIELDS[1..] {
        links::branch(links::branch(t, "columns", "columns"), field, "column")
            .attrs
            .insert("notnull".into(), true.into());
    }
    let mut virtuals = Vec::new();
    for (name, sql) in VIRTUAL.into_iter().zip(formulas(dialect)) {
        let dtype = if name.starts_with("is_") { "B" } else { "I" };
        if members(t, "virtual_columns")
            .iter()
            .any(|c| c.label == name && attr(c, "sql_formula") != Some(sql.as_str()))
        {
            return Err(Error::InvalidModel(format!(
                "days: conflicting formula {name}"
            )));
        }
        virtuals.push(generated(t, name, dtype, "", Some(json!(sql)))?);
    }
    append_generated(t, "virtual_columns", virtuals);
    let mut checks = std::collections::BTreeSet::new();
    for (path, inverse) in pending {
        let c = src
            .get_node_mut(&path)
            .ok_or_else(|| Error::InvalidModel(path.clone()))?;
        if children(c).iter().any(|r| {
            r.node_tag.as_deref() == Some("relation")
                && (attr(r, "related_column") != Some("_asql_.days.date")
                    || attr(r, "relation_name") != Some(&inverse)
                    || r.attrs.get("foreign_key") != Some(&false.into()))
        }) {
            return Err(Error::InvalidModel(format!(
                "{path}: calendar conflicts with a relation"
            )));
        }
        let check = if c.node_tag.as_deref() == Some("column") {
            if !c.attrs.contains_key("indexed") || c.attrs.get("indexed") == Some(&false.into()) {
                c.attrs.insert("indexed".into(), true.into());
            }
            let field = attr(c, "sqlname").unwrap_or(&c.label).replace('"', "\"\"");
            Some(format!(r#""{field}" BETWEEN '{a}-01-01' AND '{b}-12-31'"#))
        } else {
            None
        };
        relation(c, "_asql_.days.date", &inverse)?;
        let key = children(c)
            .iter()
            .find(|r| r.node_tag.as_deref() == Some("relation"))
            .unwrap()
            .label
            .clone();
        c.value
            .as_bag_mut()
            .unwrap()
            .get_node_mut(&key)
            .unwrap()
            .attrs
            .insert("foreign_key".into(), false.into());
        if let Some(check) = check {
            let path = path.rsplit_once(".columns.").unwrap().0;
            let name = format!("days_{}", &inverse[..inverse.len().min(58)]);
            let t = src.get_node_mut(path).unwrap();
            if !checks.insert(name.clone())
                || members(t, "constraints").iter().any(|k| {
                    k.label == name
                        && (attr(k, "constraint_type") != Some("CHECK")
                            || attr(k, "check_clause") != Some(check.as_str()))
                })
            {
                return Err(Error::InvalidModel(format!(
                    "calendar: duplicate constraint {name}"
                )));
            }
            let constraint = links::branch(
                links::branch(t, "constraints", "constraints"),
                &name,
                "constraint",
            );
            constraint.attrs.insert("name".into(), name.as_str().into());
            constraint
                .attrs
                .insert("constraint_type".into(), "CHECK".into());
            constraint.attrs.insert("check_clause".into(), check.into());
        }
    }
    Ok(())
}
