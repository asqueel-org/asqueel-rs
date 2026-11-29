use asqueel::{
    asqueel,
    hooks::{InsertHooks, Record},
};
use serde_json::json;

#[test]
fn field_hooks_use_the_declared_receiver_and_stop_on_error() {
    let source = asqueel!(db [packages [package { name: "app" } [
        table { name: "customer" } [
            column { name: "name", onInserting: "trim", trigger_table: "app.helper" },
            column { name: "code", onInserting: "check" },
        ],
        table { name: "helper" },
    ]]])
    .unwrap();
    let mut hooks = InsertHooks::new(&source);
    hooks
        .register("app.helper", "trigger_trim", |record, ctx| {
            assert_eq!(
                (ctx.table, ctx.source_table, ctx.field),
                ("app.helper", "app.customer", Some("name"))
            );
            record.insert("name".into(), json!("Ada"));
            Ok(())
        })
        .unwrap();
    hooks
        .register("app.customer", "trigger_check", |record, ctx| {
            assert_eq!(ctx.field, Some("code"));
            assert_eq!(record["name"], "Ada");
            Err("invalid code".into())
        })
        .unwrap();
    hooks
        .register("app.customer", "trigger_onInserting", |_, _| {
            panic!("ran after rejection")
        })
        .unwrap();
    assert_eq!(
        hooks
            .before_insert("app.customer", &mut Record::new())
            .unwrap_err(),
        "invalid code"
    );
    hooks
        .before_insert("app.helper", &mut Record::new())
        .unwrap();
}

#[test]
fn invalid_and_missing_callbacks_report_the_table_and_method() {
    let source = asqueel!(db [packages [package { name: "app" } [
        table { name: "customer" } [column { name: "name", onInserting: "trim" }],
    ]]])
    .unwrap();
    let mut hooks = InsertHooks::new(&source);
    assert!(hooks
        .register("app.absent", "trigger_trim", |_, _| Ok(()))
        .unwrap_err()
        .contains("app.absent"));
    assert!(hooks
        .register("app.customer", "trim", |_, _| Ok(()))
        .unwrap_err()
        .contains("app.customer.trim"));
    assert!(hooks
        .before_insert("app.customer", &mut Record::new())
        .unwrap_err()
        .contains("app.customer.trigger_trim"));
    assert!(asqueel!(db [packages [package { name: "app" } [
        table { name: "customer" } [column { name: "name", onInserting: ["trim"] }],
    ]]])
    .is_err());
}

#[test]
fn temporary_environment_restores_shadowed_keys_and_keeps_unrelated_hook_changes() {
    use asqueel::hooks::{Environment, WriteHooks};

    let source = asqueel!(db [packages [package { name: "sales" } [
        table { name: "customer" } [column { name: "created_by", onInserting: "setCurrentUser" }],
    ]]])
    .unwrap();
    let mut hooks = WriteHooks::new(&source);
    hooks.current_env_mut().insert("user".into(), json!("base"));
    hooks
        .register_mut("sales.customer", "trigger_onInserting", |record, ctx| {
            assert_eq!(record["created_by"], ctx.environment["user"]);
            ctx.environment.insert("changed".into(), json!(2));
            ctx.environment.insert("unrelated".into(), json!(true));
            Err("trigger rejected".into())
        })
        .unwrap();

    let overrides = Environment::from_iter([
        ("user".into(), json!("guest")),
        ("temporary".into(), json!(null)),
        ("changed".into(), json!(1)),
    ]);
    let mut record = Record::new();
    hooks
        .with_temp_env(overrides, |hooks| {
            hooks.before_insert("sales.customer", &mut record)
        })
        .unwrap_err();
    assert_eq!(record["created_by"], "guest");
    assert_eq!(
        hooks.current_env(),
        &Environment::from_iter([
            ("user".into(), json!("base")),
            ("changed".into(), json!(2)),
            ("unrelated".into(), json!(true)),
        ])
    );

    let mut other = WriteHooks::new(&source);
    other.before_insert("sales.customer", &mut record).unwrap();
    assert!(record["created_by"].is_null());
}
