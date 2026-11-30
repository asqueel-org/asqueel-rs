use asqueel::asqueel;

fn main() -> Result<(), String> {
    let database = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "customers.sqlite".into());
    let model = asqueel!(db { name: "gallery_customers", implementation: "sqlite" } [
        connection { name: "main", database: database },
        packages [
            package { name: "app", sqlschema: "main", sqlprefix: false } [
                table { name: "customer", pkey: "id" } [
                    column { name: "id", size: ":22" },
                    column { name: "name", notnull: true },
                    column { name: "email", notnull: true, unique: true },
                ],
            ],
        ],
    ])?;
    println!(
        "{}",
        model
            .to_tytx(
                &asqueel::declaration::registry(),
                genro_bag::genro_tytx::Transport::Json,
                false
            )?
            .cast_str()
    );
    Ok(())
}
