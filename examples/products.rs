//! cargo run --example products -- Drinks
use asqueel::Table;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let category = std::env::args().nth(1).unwrap_or_else(|| "Drinks".into());
    let products = Table::new(
        "main",
        "shop_product",
        &[
            ("code", "code"),
            ("name", "display name"),
            ("category", "category"),
            ("stock", "stock"),
        ],
    )?;
    let query = products.select(
        "$name, $stock",
        Some(("$category = :category", category.into())),
        Some("$stock DESC"),
    )?;
    println!("{}", serde_json::to_string_pretty(&query)?);
    Ok(())
}
