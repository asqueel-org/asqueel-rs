//! Native candidate probes on the original PGExercises schema. No database access here.
use asqueel::{prelude::*, CompiledQuery};
use serde_json::{json, Value};

fn compiled(query: CompiledQuery) -> Value {
    json!({"sql": query.sql, "params": query.params})
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("club", kw! {implementation:"postgres"})?;
    let mut pkg = db.package("cd", kw! {sqlschema:"cd",sqlprefix:false})?;
    let mut m = pkg.table("members", kw! {pkey:"memid"})?;
    m.column("memid", kw! {dtype:"I"})?;
    m.column("firstname", kw! {dtype:"T"})?;
    m.column("surname", kw! {dtype:"T"})?;
    m.column("recommendedby", kw! {dtype:"I"})?
        .relation("cd.members.memid", kw! {relation_name:"referrals"})?;
    m.recursive_relation("ancestors", kw! {relation:"@recommendedby"})?;
    m.recursive_relation("descendants", kw! {relation:"@referrals"})?;
    let t = Table::from_source(&model.finish()?, "cd.members")?.into_raw_sql();
    let mut queries = json!({});
    queries["getupward"] = compiled(t.query(kw! {
        columns:"$memid,$firstname,$surname", where:"@descendants.exists($memid=:member)",
        member:27,order_by:"$memid DESC"
    })?);
    queries["getdownward"] = compiled(t.query(kw! {
        columns:"$memid,$firstname,$surname", where:"@ancestors.exists($memid=:member)",
        member:1,order_by:"$memid"
    })?);
    let pairs = t.sql_query(kw!{
        columns:"$memid AS recommender,$firstname,$surname,@descendants.aggregate(to_json($memid) AS children)"
    }).query(kw!{
        columns:"CAST(jsonb_array_elements($children)->>'memid' AS INTEGER) AS member,$recommender,$firstname,$surname"
    }).cte("recommenders", None)?;
    queries["getupwardall"] = compiled(
        pairs
            .query(kw! {
                columns:"$member,$recommender,$firstname,$surname",where:"$member IN :ids",
                sqlparams:json!({"ids":[12,22]}),order_by:"$member,$recommender DESC"
            })
            .compiled()?,
    );
    queries["all_pairs"] = compiled(
        pairs
            .query(kw! {
                columns:"$member,$recommender",order_by:"$member,$recommender DESC"
            })
            .compiled()?,
    );
    for (name, ids) in [("common", [9, 12]), ("separate", [12, 22])] {
        queries[name] = compiled(t.query(kw!{
            columns:"$memid,@descendants.@($memid IN :ids).aggregate(sum($memid, ', ') AS members, order_by=$memid)",
            where:"@descendants.exists($memid IN :ids)", sqlparams:json!({"ids":ids}),order_by:"$memid"
        })?);
    }
    println!("{queries}");
    Ok(())
}
