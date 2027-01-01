//! `SqlQuery::describe`: the English text, its limits and its diagnostics.
use asqueel::prelude::*;
use asqueel::{Error, QueryDescription, SqlQuery};
use serde_json::json;

#[path = "support/recursive_matrix.rs"]
mod recursive_matrix;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SECRET: &str = "secret-9173";

/// `customer` has labels in another language. `invoice` has English labels.
fn table(dialect: &str, name: &str) -> Test<Table> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("shop", kw! { implementation: dialect })?;
    let mut package = db.package("app", kw! { sqlschema: "main", sqlprefix: false })?;
    let mut customer = package.table("customer", kw! { pkey: "id", name_long: "!![it]Cliente" })?;
    customer.column("id", kw! { dtype: "I" })?;
    customer.column("name", kw! { dtype: "T", name_long: "!!Customer name" })?;
    customer.column("city", kw! { dtype: "T", name_long: "!![it]Luogo" })?;
    let mut invoice = package.table("invoice", kw! { pkey: "id", name_long: "!![en]invoice" })?;
    invoice.column("id", kw! { dtype: "I" })?;
    invoice
        .column("who", kw! { dtype: "I" })?
        .relation("app.customer.id", kw! { relation_name: "invoices" })?;
    invoice.column("total", kw! { dtype: "I", name_long: "!![en]amount" })?;
    invoice.column("day", kw! { dtype: "D" })?;
    invoice.column("status", kw! { dtype: "T" })?;
    invoice.formula_column("client_name", "@who.name", kw! {dtype:"T"})?;
    invoice.formula_column("large", "$total>100", kw! { dtype: "B" })?;
    Ok(QueryEnvironment::default().table(&model.finish()?, &format!("app.{name}"))?)
}

fn customer() -> Test<Table> {
    table("postgres", "customer")
}

fn invoice() -> Test<Table> {
    table("postgres", "invoice")
}

/// The description of a query that has an explanation for each part.
fn complete(query: &SqlQuery<'_>) -> Test<String> {
    let QueryDescription {
        text,
        complete,
        diagnostics,
    } = query.describe("en")?;
    assert!(diagnostics.is_empty(), "{diagnostics:?}\n{text}");
    assert!(complete, "{text}");
    Ok(text)
}

fn contains(text: &str, parts: &[&str]) {
    for part in parts {
        assert!(text.contains(part), "missing: {part}\n{text}");
    }
}

fn condition(table: &Table, sql: &str) -> Test<String> {
    complete(&table.sql_query(kw! { columns: "$id", where: sql }))
}

#[test]
fn one_record_and_an_aggregate_are_different() -> Test {
    let customer = customer()?;
    contains(
        &condition(&customer, "@invoices.exists($total>100)")?,
        &[
            "- there is at least one invoice record that refers to this record by who \
           for which (amount is greater than 100)",
        ],
    );
    contains(
        &condition(&customer, "@invoices.sum($total)>100")?,
        &[
            "- the sum of amount over all the invoice records that refer to this record by who \
           is greater than 100",
        ],
    );
    contains(
        &condition(&customer, "@invoices.count()>100")?,
        &["- the number of invoice records that refer to this record by who is greater than 100"],
    );
    Ok(())
}

#[test]
fn boolean_scope_and_negation() -> Test {
    let customer = customer()?;
    contains(
        &condition(
            &customer,
            "($city='Rome' OR $name='Ada') AND NOT @invoices.exists($total IS NULL)",
        )?,
        &["It keeps only the rows for which this condition is true:\n\
             - (city is equal to 'Rome' or Customer name is equal to 'Ada')\n\
             - and there is no invoice record that refers to this record by who \
             for which (amount is NULL)\n"],
    );
    contains(
        &condition(&customer, "$city='Rome' OR $city='Oslo' AND $name='Ada'")?,
        &["- city is equal to 'Rome' or \
           (city is equal to 'Oslo' and Customer name is equal to 'Ada')\n"],
    );
    contains(
        &condition(&customer, "NOT ($city='Rome' AND $name='Ada')")?,
        &["- it is not true that \
           (city is equal to 'Rome' and Customer name is equal to 'Ada')\n"],
    );
    Ok(())
}

#[test]
fn comparisons() -> Test {
    let customer = customer()?;
    for (sql, expected) in [
        ("$id<>1", "- id is not equal to 1\n"),
        ("$id<=1", "- id is less than or equal to 1\n"),
        (
            "$id NOT BETWEEN 1 AND 9",
            "- id is not between 1 and 9 (both included)\n",
        ),
        ("$id IN (1,2)", "- id is one of: (1, 2)\n"),
        ("$city IS NOT NULL", "- city is not NULL\n"),
        (
            "$name NOT LIKE 'A%'",
            "- Customer name does not match the pattern 'A%'\n",
        ),
        (
            "$id*(2+1)>9",
            "- (id multiplied by (2 plus 1)) is greater than 9\n",
        ),
    ] {
        contains(&condition(&customer, sql)?, &[expected]);
    }
    Ok(())
}

#[test]
fn parameter_values_stay_private() -> Test {
    let customer = customer()?;
    let query = customer.sql_query(kw! {
        columns: "$id",
        where: "$city=:place AND $name=:absent AND $name<>'Ada' AND $id IN :ids",
        place: SECRET,
        ids: json!([9173]),
    });
    let text = complete(&query)?;
    contains(
        &text,
        &[
            "- city is equal to parameter \"place\"\n",
            "- and Customer name is equal to parameter \"absent\" (no value supplied)\n",
            "- and Customer name is not equal to 'Ada'\n",
            "- and id is one of the values of parameter \"ids\"\n",
        ],
    );
    assert!(!text.contains("9173"), "{text}");

    let filters = json!({ "city": SECRET, "name": [SECRET] });
    let text = complete(&customer.sql_query(kw! { columns: "$id", where: filters }))?;
    contains(
        &text,
        &[
            "- city is equal to a supplied value\n",
            "- Customer name is one of the supplied values\n",
        ],
    );
    assert!(!text.contains(SECRET), "{text}");
    Ok(())
}

#[test]
fn grouped_rows_on_each_dialect() -> Test {
    for dialect in recursive_matrix::DIALECTS {
        let invoice = table(dialect, "invoice")?;
        let query = invoice.sql_query(kw! {
            columns: "$who,SUM($total) AS spent",
            where: "$status='open'",
            group_by: "$who",
            having: "SUM($total)>=:floor",
            order_by: "SUM($total) DESC,$who",
            limit: 10,
            offset: 5,
            floor: 3,
        });
        assert_eq!(
            complete(&query)?,
            "The query reads invoice records.\n\
             It keeps only the rows for which this condition is true:\n\
             - status is equal to 'open'\n\
             The result has one row for each different combination of: who.\n\
             It keeps only the groups for which this condition is true:\n\
             - the sum of amount is greater than or equal to parameter \"floor\"\n\
             Each result row contains:\n\
             - who\n\
             - the sum of amount, named \"spent\"\n\
             The rows are sorted by the sum of amount in descending order, \
             then by who in ascending order.\n\
             The first 5 rows are skipped.\n\
             At most 10 rows are returned.",
            "{dialect}"
        );
    }
    Ok(())
}

#[test]
fn grain_of_other_reads() -> Test {
    let invoice = invoice()?;
    let read = |columns: &str| invoice.sql_query(kw! { columns: columns });
    contains(
        &complete(&read("$id"))?,
        &["Each result row describes one invoice record."],
    );
    contains(
        &complete(&read("COUNT(*) AS n"))?,
        &[
            "The result has one row in total",
            "- the number of rows, named \"n\"",
        ],
    );
    contains(
        &complete(&invoice.sql_query(kw! { columns: "$status", distinct: true }))?,
        &["Duplicate result rows are removed."],
    );
    let columns = "$who,$status,SUM($total) AS spent";
    contains(
        &complete(&read(columns).rollup("$who,$status")?)?,
        &["combination of: who, status. It also has subtotal rows"],
    );
    contains(
        &complete(&read(columns).cube("$who,$status")?)?,
        &["each subset of these dimensions"],
    );
    contains(
        &complete(&read(columns).grouping_sets(&["$who,$status", ""])?)?,
        &["groupings:\n- (who, status)\n- the grand total\n"],
    );
    Ok(())
}

#[test]
fn linked_records_and_windows() -> Test {
    let invoice = invoice()?;
    contains(
        &complete(&invoice.sql_query(kw! { columns: "$id,@who.name AS buyer,$large" }))?,
        &[
            "- the Customer name of the customer record linked by who, named \"buyer\"\n",
            "A linked record that does not exist gives NULL values",
            "Definitions of the computed columns:\n\
             - large of the invoice record: whether amount is greater than 100",
        ],
    );
    let position = "ROW_NUMBER() OVER (PARTITION BY $who ORDER BY $total DESC) AS pos";
    contains(
        &complete(&invoice.sql_query(kw! { columns: position }))?,
        &[
            "- the row number, calculated for each row over the rows with the same who, \
           sorted by amount in descending order, named \"pos\"",
        ],
    );
    contains(
        &complete(&customer()?.sql_query(kw! { columns: "@invoices.@max($day).total AS last" }))?,
        &[
            "- amount from the first invoice record that refers to this record by who \
           sorted by day in descending order, with the primary key as the last criterion",
        ],
    );
    Ok(())
}

#[test]
fn an_inline_limit_comes_before_the_order_of_aggregate() -> Test {
    let text = complete(&customer()?.sql_query(kw! {
        columns: "@invoices.@($status=:state, order_by=$total DESC, limit=3)\
                  .aggregate(sum($status, ', ') AS states, order_by=$day)",
        state: SECRET,
    }))?;
    contains(
        &text,
        &[
            "- the joined text of status, separated by ', ' over all the invoice records \
           that refer to this record by who for which (status is equal to parameter \"state\") \
           sorted by amount in descending order up to a maximum of 3, \
           read in this order: day in ascending order, named \"states\"",
        ],
    );
    assert!(!text.contains(SECRET), "{text}");
    Ok(())
}

#[test]
fn composed_queries() -> Test {
    let invoice = invoice()?;
    let spent = invoice.sql_query(kw! {
        columns: "$who,SUM($total) AS spent", group_by: "$who"
    });
    let outer = spent.query(kw! { columns: "$who", where: "$spent>:floor", floor: 9173 });
    let text = complete(&outer)?;
    contains(
        &text,
        &[
            "The query reads the rows of an inner query:\n  The query reads invoice records.\n",
            "  - the sum of amount, named \"spent\"\n",
            "- the column \"spent\" is greater than parameter \"floor\"\n",
        ],
    );
    assert!(!text.contains("9173"), "{text}");

    let shared = spent.cte("spending", None)?;
    contains(
        &complete(&shared.clone().union_all(shared)?)?,
        &[
            "with duplicate rows.",
            "The query reads the named query \"spending\":",
            "The query reads again the named query \"spending\" described above.",
        ],
    );

    let part = |status: &str| {
        let sql = format!("$status='{status}'");
        invoice.sql_query(kw! { columns: "$id", where: sql })
    };
    for (query, expected) in [
        (part("a").union(part("b"))?, "without duplicate rows."),
        (part("a").intersect(part("b"))?, "that both queries return"),
        (
            part("a").except(part("b"))?,
            "rows of the first query that the second query does not return",
        ),
    ] {
        contains(
            &complete(&query)?,
            &[expected, "First query:\n  ", "Second query:\n  "],
        );
    }
    Ok(())
}

#[test]
fn recursive_collections_and_model_filters() -> Test {
    let employee = recursive_matrix::table("postgres", "app.employee")?;
    contains(
        &complete(&employee.sql_query(kw! { columns: "@descendants.count() AS team" }))?,
        &[
            "- the number of employee records collected at all the levels \
             (relation \"descendants\"): start from the employee records that refer to this \
             record by manager_id, then repeat the same step from each collected record \
             and count each collected record once (including the starting record only if a cycle leads back to it), named \"team\"",
        ],
    );
    let product = recursive_matrix::table("postgres", "app.product")?;
    contains(
        &complete(&product.sql_query(kw! { columns: "$code" }))?,
        &[
            "The model excludes logically deleted records: removed must be NULL.",
            "The model partitions the records by tenant.",
        ],
    );
    let text = complete(&product.sql_query(kw! {
        columns: "$code", excludeLogicalDeleted: false, ignore_partition: true
    }))?;
    assert!(!text.contains("The model"), "{text}");
    Ok(())
}

#[test]
fn labels_of_another_language_use_the_technical_name() -> Test {
    let query = "$name,$city";
    let text = complete(&customer()?.sql_query(kw! { columns: query }))?;
    contains(
        &text,
        &[
            "The query reads customer records.",
            "- Customer name\n- city",
        ],
    );
    assert!(!text.contains("Cliente") && !text.contains("Luogo"));
    Ok(())
}

#[test]
fn sql_without_explanation_is_visible() -> Test {
    let invoice = invoice()?;
    let description = invoice
        .sql_query(kw! {
            columns: "$id", where: "$total>1 AND $status SIMILAR TO 'a%'"
        })
        .describe("en")?;
    assert!(!description.complete);
    assert_eq!(
        description.diagnostics,
        ["No explanation for the SQL fragment: $status SIMILAR TO 'a%'"]
    );
    contains(
        &description.text,
        &["- amount is greater than 1\n\
           - and [SQL without explanation: $status SIMILAR TO 'a%'] is true\n"],
    );

    let description = invoice
        .sql_query(kw! { columns: "SHOP_RANK($total) AS place" })
        .describe("en")?;
    assert!(!description.complete);
    assert_eq!(
        description.diagnostics,
        ["No explanation for the function SHOP_RANK"]
    );
    contains(
        &description.text,
        &["- the result of SHOP_RANK on (amount), named \"place\""],
    );
    Ok(())
}

#[test]
fn invalid_requests_are_errors() -> Test {
    let invoice = invoice()?;
    let query = invoice.sql_query(kw! { columns: "$id" });
    for language in ["it", "EN", ""] {
        assert!(matches!(
            query.describe(language),
            Err(Error::UnsupportedFeature(_))
        ));
    }
    let invalid = invoice.sql_query(kw! { columns: "$id", where: "$absent=1" });
    assert!(invalid.describe("en").is_err());
    Ok(())
}

#[test]
fn the_compiled_query_does_not_change() -> Test {
    let customer = customer()?;
    let query = customer.sql_query(kw! {
        columns: "$name", where: "@invoices.exists($total>:floor)", floor: 3
    });
    let before = query.compiled()?;
    let first = query.describe("en")?;
    let after = query.compiled()?;
    assert_eq!((before.sql, before.params), (after.sql, after.params));
    assert_eq!(first, query.describe("en")?);
    Ok(())
}

#[test]
fn language_macros_are_described_before_lowering() -> Test {
    let source = invoice()?.into_raw_sql();
    let text=complete(&source.sql_query(kw!{columns:"#FORMAT($total,'00000') AS code,#TEMPLATE('status: ${s}', $status AS s) AS label,#REGEXP_REPLACE($status,'[0-9]','') AS letters,#REGEXP_EXTRACT($status,'[a-z]+','i') AS word",where:"#REGEXP_MATCH($status,'[0-9]')"}))?;
    contains(
        &text,
        &[
            "formatted with the mask",
            "template",
            "every match",
            "first match",
            "ignoring case",
            "matches the regular expression",
        ],
    );
    let grouped = complete(
        &source.sql_query(kw! {columns:"$status,COUNT(*) AS n",group_by:"ROLLUP($status)"}),
    )?;
    contains(&grouped, &["subtotal", "grand total"]);
    Ok(())
}

#[test]
fn repeated_branches_keep_multiplicity_and_different_filters() -> Test {
    let t = invoice()?;
    let read = |floor: i32| t.sql_query(kw! {columns:"$id",where:"$total>:floor",floor:floor});
    let three = read(1).union_all(read(2))?.union_all(read(3))?;
    let text = complete(&three)?;
    contains(
        &text,
        &[
            "3 queries",
            "keeping duplicates",
            "Parameter values may differ",
        ],
    );
    let different = t.sql_query(kw! {columns:"$id",where:"$total IS NULL"});
    let text = complete(&three.union_all(different)?)?;
    assert!(!text.contains("4 queries"));
    assert!(text.contains("NULL"));
    Ok(())
}

#[test]
fn inner_aggregate_does_not_group_its_owner() -> Test {
    let mut m = ModelBuilder::new();
    let mut db = m.db("shop", kw! {implementation:"postgres"})?;
    let mut pkg = db.package("app", kw! {sqlprefix:false})?;
    let mut t = pkg.table("person", kw! {pkey:"id"})?;
    t.column("id", kw! {dtype:"I"})?;
    t.formula_column("population",serde_json::Value::Null,kw!{dtype:"L",select:json!({"table":"app.person","columns":"COUNT(*)","where":"$id IS NOT NULL"})})?;
    let people = Table::from_source(&m.finish()?, "app.person")?.into_raw_sql();
    let text = complete(&people.sql_query(kw! {columns:"$id,$population"}))?;
    contains(
        &text,
        &[
            "Each result row describes one person record",
            "population",
            "from person where",
            "NULL",
        ],
    );
    Ok(())
}

#[test]
fn repeated_formula_paths_keep_link_information() -> Test {
    let t = invoice()?;
    let read = || t.sql_query(kw! {columns:"$client_name"});
    let text = complete(&read().union_all(read())?.union_all(read())?)?;
    contains(&text, &["3 queries", "A linked record", "Customer name"]);
    Ok(())
}
