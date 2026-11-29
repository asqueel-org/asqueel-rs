use asqueel::asqueel;
use genro_bag::Bag;

/// Customer model shared by the write-context and read-query examples.
pub fn source(database: &str) -> Result<Bag, String> {
    asqueel!(db { name: "contexts", implementation: "sqlite" } [
        connection { name: "main", database: database },
        packages [package { name: "sales", sqlschema: "main", sqlprefix: false } [
            table { name: "customer", pkey: "id" } [
                column { name: "id", dtype: "I" },
                column { name: "name", dtype: "T" },
                column { name: "created_by", dtype: "T", onInserting: "setCurrentUser" },
            ],
        ]],
    ])
}
