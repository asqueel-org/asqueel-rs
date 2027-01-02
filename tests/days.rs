use asqueel::{declaration::ModelBuilder, kw, Table};

#[test]
fn shared_civil_calendar() -> Result<(), String> {
    for d in ["sqlite", "postgres", "mysql", "duckdb", "mssql"] {
        let mut m = ModelBuilder::new();
        let mut db = m.db("shop", kw! {implementation:d})?;
        db.option("days", kw! {start_year:2020,end_year:2021})?;
        let mut pkg = db.package("sales", kw! {sqlprefix:false})?;
        let mut t = pkg.table("invoice", kw! {pkey:"id"})?;
        t.column("id::I", kw! {})?;
        t.column("issued::D", kw! {calendar:"issued_invoices"})?;
        t.column("due::D", kw! {calendar:true})?;
        t.formula_column(
            "calculated::D",
            "$issued",
            kw! {calendar:"computed_invoices"},
        )?;
        let source = m.finish()?;
        for (key, columns) in [
            (
                "sales.invoice",
                "$id,@issued.week,@due.weekday,@calculated.year,@issued.year_week,@due.is_weekend",
            ),
            (
                "_asql_.days",
                "$date,$semester,$year_month,$year_quarter,$year_week,$is_weekend,$is_month_end,$is_leap_year,@issued_invoices.count() AS n,@sales_invoice_due.count() AS m",
            ),
        ] {
            let table = Table::from_source(&source, key).map_err(|e| format!("{d} {key} {e:?}"))?;
            let plan = table
                .select(columns, None, None)
                .map_err(|e| format!("{d} {key} {e:?}"))?;
            assert!(plan.sql.contains("days"), "{}", plan.sql);
        }
        #[cfg(feature = "migration")]
        {
            let catalog = asqueel::declaration::SqlModelCatalog::new(&source)?;
            let s = catalog.migration_structure(true)?;
            assert_eq!(s["root"]["days"]["start_year"], 2020);
            let columns = if d == "sqlite" {
                &s["root"]["schemas"]["main"]["tables"]["_asql_days"]["columns"]
            } else {
                &s["root"]["schemas"]["_asql_"]["tables"]["days"]["columns"]
            };
            assert_eq!(columns.as_object().unwrap().len(), 9);
            assert!(columns.get("year_week").is_none());
        }
    }
    Ok(())
}

#[test]
fn invalid_calendar_is_rejected() -> Result<(), String> {
    for (enabled, dtype, start) in [
        (false, "DH", 1900),
        (true, "DH", 1900),
        (true, "DHZ", 1900),
        (true, "D", 2201),
    ] {
        let mut m = ModelBuilder::new();
        let mut db = m.db("shop", kw! {implementation:"sqlite"})?;
        if enabled {
            db.option("days", kw! {start_year:start})?;
        }
        let mut pkg = db.package("sales", kw! {})?;
        let mut t = pkg.table("invoice", kw! {pkey:"id"})?;
        t.column("id::I", kw! {})?;
        t.column("issued", kw! {dtype:dtype,calendar:true})?;
        assert!(m.finish_catalog().is_err());
    }
    Ok(())
}

#[test]
fn existing_calendar_field_must_be_compatible() -> Result<(), String> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("shop", kw! {implementation:"sqlite"})?;
    db.option("days", kw! {})?;
    let mut p = db.package("_asql_", kw! {sqlschema:"_asql_",sqlprefix:false})?;
    p.table("days", kw! {pkey:"date"})?
        .column("date::I", kw! {})?;
    assert!(m
        .finish_catalog()
        .err()
        .unwrap()
        .contains("incompatible type"));
    Ok(())
}

#[test]
fn implicit_calendar_across_packages() -> Result<(), String> {
    for d in ["sqlite", "postgres", "mysql", "duckdb", "mssql"] {
        let mut reference = None;
        for explicit in [false, true] {
            let mut m = ModelBuilder::new();
            let mut db = m.db("shop", kw! {implementation:d})?;
            if explicit {
                db.option("days", kw! {})?;
            }
            for pkg in ["sales", "returns"] {
                let mut p = db.package(pkg, kw! {})?;
                let mut t = p.table("item", kw! {pkey:"id"})?;
                t.column("id::I", kw! {})?;
                t.column("issued::D", kw! {calendar:true})?;
            }
            let source = m.finish()?;
            let table = Table::from_source(&source, "_asql_.days").map_err(|e| format!("{e:?}"))?;
            let sql = table
                .select(
                    "$date,@sales_item_issued.count() AS n,@returns_item_issued.count() AS r",
                    None,
                    None,
                )
                .map_err(|e| format!("{e:?}"))?
                .sql;
            #[cfg(feature = "migration")]
            let sql = (
                sql,
                asqueel::declaration::SqlModelCatalog::new(&source)?.migration_structure(true)?,
            );
            if let Some(prev) = reference.replace(sql.clone()) {
                assert_eq!(prev, sql);
            }
            #[cfg(feature = "migration")]
            assert_eq!(
                sql.1["root"]["days"],
                serde_json::json!({"start_year":1900,"end_year":2200})
            );
        }
    }
    Ok(())
}

#[test]
fn activation_depends_on_opted_in_dates_or_explicit_option() -> Result<(), String> {
    for mode in ["off", "explicit", "virtual", "named"] {
        let mut m = ModelBuilder::new();
        let mut db = m.db("shop", kw! {implementation:"sqlite"})?;
        if mode == "explicit" {
            db.option("days", kw! {})?;
        }
        let mut p = db.package("sales", kw! {})?;
        let mut t = p.table("item", kw! {pkey:"id"})?;
        t.column("id::I", kw! {})?;
        t.column("issued::D", kw! {calendar:false})?;
        t.column("due::D", kw! {})?;
        if mode == "virtual" {
            t.formula_column("calc::D", "$issued", kw! {calendar:"by_calc"})?;
        }
        if mode == "named" {
            t.column("sent::D", kw! {calendar:"by_sent"})?;
        }
        let source = m.finish()?;
        assert_eq!(
            Table::from_source(&source, "_asql_.days").is_ok(),
            mode != "off"
        );
    }
    Ok(())
}
