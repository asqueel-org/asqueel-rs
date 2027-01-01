use asqueel::asqueel;

#[test]
fn implicit_and_explicit_collections_share_one_ordered_source() {
    let source = asqueel!(db [
        packages [package { name: "app" } [
            table { name: "one" } [
                columns [],
                column { name: "first" },
                columns [column { name: "second", unique: "false" }],
            ],
            tables [table { name: "two" }],
        ]],
    ])
    .unwrap();
    let tables = source
        .get_node("db.packages.app.tables")
        .unwrap()
        .value
        .as_bag()
        .unwrap();
    assert_eq!(
        tables
            .nodes()
            .iter()
            .map(|n| n.label.as_str())
            .collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert_eq!(
        tables.get_item_static("one.columns.second?unique"),
        Some(false.into())
    );
    assert!(tables.get_node("two").unwrap().value.is_null());
}

#[test]
fn rejects_invalid_parent_attribute_and_value() {
    assert!(asqueel!(db[column { name: "id" }]).is_err());
    assert!(asqueel!(db { unknown: true }).is_err());
    assert!(asqueel!(db[packages[package {}]]).is_err());
    assert!(asqueel!(db[packages[package { name: 42 }]]).is_err());
    assert!(asqueel!(db {
        name: "a",
        name: "b"
    })
    .is_err());
}

#[test]
fn invoice_references_use_the_completed_source() {
    use asqueel::declaration::validate_references;

    let source = asqueel!(db [packages [package { name: "app" } [
        table { name: "invoice" } [
            column { name: "customer_id" } [relation { related_column: "customer.id" }],
            indexes [],
            index { columns: ["customer_id", "number"] },
            indexes [index { name: "by_number", columns: "number", unique: true }],
            column { name: "number" },
        ],
        table { name: "customer", pkey: "id" } [
            column { name: "id" } [relation { related_column: "app.customer", foreign_key: false }],
        ],
    ]]])
    .unwrap();
    validate_references(&source).unwrap();
    let indexes = source
        .get_node("db.packages.app.tables.invoice.indexes")
        .unwrap()
        .value
        .as_bag()
        .unwrap();
    assert_eq!(
        indexes.keys().collect::<Vec<_>>(),
        ["invoice_customer_id_number_key", "by_number"]
    );
    assert_eq!(
        indexes.get_item_static("invoice_customer_id_number_key?columns"),
        Some("customer_id,number".into())
    );
}

#[test]
fn reference_errors_are_reported_at_their_owning_nodes() {
    let source = asqueel!(db [packages [package { name: "app" } [
        table { name: "invoice" } [
            column { name: "customer_id" } [relation { related_column: "app.absent.id" }],
            index { columns: "missing" },
        ],
    ]]])
    .unwrap();
    let errors = asqueel::declaration::validate_references(&source).unwrap_err();
    assert!(errors.contains("invoice.columns.customer_id.relation_0: relation target table 'app.absent.id' does not exist"));
    assert!(errors.contains("invoice.indexes.invoice_missing_key: index column 'missing'"));
    assert!(asqueel!(
        db[relation {
            related_column: "app.customer.id"
        }]
    )
    .is_err());
    assert!(asqueel!(db[index { columns: "id" }]).is_err());
}

#[test]
fn ordered_index_maps_and_structural_keys() {
    let source = asqueel!(db[packages[package {name:"app"}[
        table {name:"item",pkey:"pair"}[
            column {name:"id",dtype:"L"},
            column {name:"code",dtype:"T"},
            compositeColumn {name:"pair",columns:"code,id"},
            index {columns:serde_json::json!({"id":"DESC","code":null})},
            index {columns:"code,id"}
        ]
    ]]])
    .unwrap();
    asqueel::declaration::validate_references(&source).unwrap();
    assert!(source
        .get_node("db.packages.app.tables.item.indexes.item_id_code_key")
        .is_some());
    let table = asqueel::Table::from_source(&source, "app.item")
        .unwrap()
        .into_raw_sql();
    table.query(asqueel::kw! {columns:"$pair"}).unwrap();
    let invalid = asqueel!(db[packages[package {name:"app"}[
        table {name:"item",pkey:"pair"}[
            column {name:"id",dtype:"L"},
            compositeColumn {name:"pair",columns:"id,ghost,id"},
            constraint {name:"uk",constraint_type:"UNIQUE",columns:"id,id"},
            index {columns:serde_json::json!({"id":"ASC"})},
            index {name:"duplicate",columns:"id"}
        ]
    ]]])
    .unwrap();
    let errors = asqueel::declaration::validate_references(&invalid).unwrap_err();
    for message in [
        "pkey repeats member(s): id",
        "composite member 'ghost'",
        "UNIQUE constraint repeats member(s): id",
        "index order for 'id'",
        "duplicate index structural key",
    ] {
        assert!(errors.contains(message), "{errors}");
    }
    assert!(
        matches!(asqueel::Table::from_source(&invalid,"app.item"),Err(asqueel::Error::InvalidModel(reason)) if reason == errors)
    );
}

#[test]
fn explicit_citext_keys_have_a_domain_error() {
    let source = asqueel!(
        db {
            implementation: "postgres"
        }[packages[package { name: "app" }[table {
            name: "item",
            pkey: "code"
        }[column {
            name: "code",
            dtype: "CiTeXt"
        }]]]]
    )
    .unwrap();
    let err = asqueel::declaration::validate_references(&source).unwrap_err();
    assert!(err.contains("app.item.code: citext is forbidden"), "{err}");
}

#[test]
fn invalid_models_fail_before_queries() {
    use asqueel::{declaration::validate_references, Table};
    macro_rules! rejects {
        ($column:ident $fields:tt $children:tt,$error:literal) => {{
            let source=asqueel!(db [packages [package {name:"app"} [
                table {name:"item",pkey:"id"} [column {name:"id",dtype:"L"}],
                table {name:"child",pkey:"id"} [
                    column {name:"id",dtype:"L"},column {name:"owner",dtype:"L"},
                    $column $fields $children
                ]
            ]]]).unwrap();
            let reason=validate_references(&source).unwrap_err();
            assert!(reason.contains($error),"{reason}");
            for table in ["app.item","app.child"] {
                let reason=Table::from_source(&source,table).err().unwrap().to_string();
                assert!(reason.contains($error),"{reason}");
            }
        }};
    }
    rejects!(
        column { name: "a" }[relation {
            related_column: "item.id",
            foreign_key: false,
            onDelete_sql: "cascade"
        }],
        "foreign_key=False"
    );
    rejects!(
        column { name: "a" }[relation {
            related_column: "item.id",
            onDelete: "remove"
        }],
        "invalid onDelete"
    );
    rejects!(
        column { name: "a" }[relation {
            related_column: "item.id",
            onUpdate_sql: "ignore"
        }],
        "invalid onUpdate_sql"
    );
    rejects!(
        column { name: "a" }[relation {
            related_column: "item.id",
            initially_deferred: true
        }],
        "initially_deferred requires"
    );
    rejects!(
        column { name: "a" }[relation {
            related_column: "item.absent"
        }],
        "relation target column"
    );
    rejects!(
        compositeColumn {
            name: "pair",
            columns: "id,owner"
        }[relation {
            related_column: "item.id"
        }],
        "column counts differ"
    );
    rejects!(column {name:"a",dtype:"N",encrypted:"R"} [],"encrypted columns require");
    rejects!(column {name:"a",dtype:"T",encrypted:"Q",sql_default:"'x'"} [],"database-generated");
}

#[test]
fn accepts_legacy_actions_and_implicit_deferral() {
    let source=asqueel!(db [packages [package {name:"app"} [
        table {name:"item",pkey:"id"} [
            column {name:"id",dtype:"L"},
            column {name:"parent"} [relation {related_column:"item.id",onDelete_sql:"SN",onUpdate:"raise:protected",initially_deferred:true}],
            column {name:"other"} [relation {related_column:"item.id",deferrable:true,initially_deferred:true,onUpdate_sql:"set default"}]
        ]
    ]]]).unwrap();
    asqueel::declaration::validate_references(&source).unwrap();
    asqueel::Table::from_source(&source, "app.item").unwrap();
}
