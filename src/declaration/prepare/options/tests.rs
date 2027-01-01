use super::*;

fn check(bag: &Bag, path: &str, key: &str, v: Json) {
    let n = bag
        .get_node(path)
        .unwrap_or_else(|| panic!("missing {path}"));
    assert_eq!(
        n.attrs.get(key).and_then(json_data),
        Some(v),
        "{path}.{key}"
    );
}

#[test]
fn generated_catalog_constraints_survive_a_second_preparation() {
    let raw = asqueel!(db {implementation:"postgres"} [
        options[cachedFetch {}],
        packages[package {name:"app"} [
            table {name:"invoice",pkey:"id"} [
                column {name:"id",dtype:"serial"}, column {name:"code",dtype:"T"},
                options[attachments {},numbering {field:"code",format:"$K-$NNN"}]
            ]
        ]]
    ])
    .unwrap();
    let first = prepare(&raw, Dialect::Postgres).unwrap();
    let second = prepare(&first, Dialect::Postgres).unwrap();
    assert!(raw.get_node("db.packages._asql_").is_none());
    for model in [first.as_ref(), second.as_ref()] {
        crate::declaration::validate_prepared(model).unwrap();
        check(
            model,
            "db.packages.app.tables.invoice_atc.indexes.invoice_atc_maintable_id_file_id_key",
            "unique",
            json!(true),
        );
        check(model,"db.packages._asql_.tables.counter_block.indexes.counter_block_counter_codekey_period_block_start_key","unique",json!(true));
        check(
            model,
            "db.packages.app.tables.invoice_atc.columns.file_id.relation_0",
            "onDelete_sql",
            json!("restrict"),
        );
        check(
            model,
            "db.packages._asql_.tables.attachment_file.columns.ref_count",
            "sql_default",
            json!("0"),
        );
        check(
            model,
            "db.packages._asql_.tables._asql_cached_fetch.columns.owner",
            "indexed",
            json!(true),
        );
    }
}

#[test]
fn search_indexes_preserve_storage_and_physical_names() {
    for (spec, storage) in [
        (json!({"method":"hnsw","with_m":12}), json!({"m":"12"})),
        (
            json!({"method":"ivfflat","with_lists":42}),
            json!({"lists":"42"}),
        ),
    ] {
        let raw = asqueel!(db {implementation:"postgres"} [
            options[embeddingProfile {name:"text",model:"demo",dimensions:3}],
            packages[package {name:"app"} [
                table {name:"doc",pkey:"id"} [
                    column {name:"id",dtype:"L"},column {name:"body",dtype:"A",sqlname:"details"},
                    options[fullText {field:"body"},embedding {field:"body",indexed:spec.clone()}]
                ]
            ]]
        ])
        .unwrap();
        let first = prepare(&raw, Dialect::Postgres).unwrap();
        let second = prepare(&first, Dialect::Postgres).unwrap();
        for model in [first.as_ref(), second.as_ref()] {
            check(model, "db.extensions.vector", "name", json!("vector"));
            check(
                model,
                "db.packages.app.tables.doc.columns.body_tsv",
                "indexed",
                json!({"method":"gin"}),
            );
            check(
                model,
                "db.packages.app.tables.doc.columns.body_hash",
                "sql_generatedExpression",
                json!("md5(\"details\"::text)"),
            );
            let idx = "db.packages.app.tables.doc.indexes.doc_body_emb_key";
            check(model, idx, "with_options", storage.clone());
            check(model, idx, "method", spec["method"].clone());
            check(
                model,
                idx,
                "opclasses",
                json!({"body_emb":"vector_cosine_ops"}),
            );
        }
    }
}

#[test]
fn rejects_conflicting_vector_index_and_preserves_input() {
    let raw = asqueel!(db {implementation:"postgres"} [
        options[embeddingProfile {name:"text",model:"demo",dimensions:3}],
        packages[package {name:"app"} [
            table {name:"doc",pkey:"id"} [
                column {name:"id",dtype:"L"},column {name:"body",dtype:"T"},
                index {columns:"body_emb",method:"ivfflat"},
                options[embedding {field:"body",indexed:true}]
            ]
        ]]
    ])
    .unwrap();
    let err = prepare(&raw, Dialect::Postgres).err().unwrap().to_string();
    assert!(err.contains("conflicting option attribute method"), "{err}");
    check(
        &raw,
        "db.packages.app.tables.doc.indexes.doc_body_emb_key",
        "method",
        json!("ivfflat"),
    );
    assert!(raw.get_node("db.extensions.vector").is_none());
}

#[test]
fn weak_composite_gets_one_covering_index() {
    let raw=asqueel!(db [packages[package {name:"app"} [
        table {name:"parent",pkey:"pair"} [
            column {name:"id",dtype:"L"},column {name:"kind",dtype:"L"},
            compositeColumn {name:"pair",columns:"id,kind"}
        ],
        table {name:"child"} [
            column {name:"id",dtype:"L"},column {name:"kind",dtype:"L"},
            compositeColumn {name:"pair",columns:"id,kind"} [relation {related_column:"parent.pair",foreign_key:false}]
        ]
    ]]]).unwrap();
    let first = prepare(&raw, Dialect::Sqlite).unwrap();
    let second = prepare(&first, Dialect::Sqlite).unwrap();
    let child = second.get_node("db.packages.app.tables.child").unwrap();
    assert_eq!(members(child, "indexes").len(), 1);
    check(
        &second,
        "db.packages.app.tables.child.indexes.child_id_kind_key",
        "columns",
        json!("id,kind"),
    );
}
