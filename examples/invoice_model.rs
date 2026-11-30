use asqueel::{asqueel, declaration::validate_references};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let target = args.next().unwrap_or_else(|| "app.customer.id".into());
    let columns = args.next().unwrap_or_else(|| "customer_id,id".into());
    let source = asqueel!(db { name: "billing", implementation: "sqlite" } [
        packages [package { name: "app" } [
            table { name: "invoice", pkey: "id" } [
                column { name: "id", dtype: "I" },
                column { name: "customer_id", dtype: "I" } [
                    relation { related_column: target },
                ],
                index { columns: columns },
            ],
            table { name: "customer", pkey: "id" } [
                column { name: "id", dtype: "I" },
            ],
        ]],
    ])?;
    println!(
        "{}",
        source
            .to_tytx(
                &asqueel::declaration::registry(),
                genro_bag::genro_tytx::Transport::Json,
                false
            )?
            .cast_str()
    );
    validate_references(&source)
}
