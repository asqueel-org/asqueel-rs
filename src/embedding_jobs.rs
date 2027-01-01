//! Shared scheduler plans. Providers run outside the locking transaction.
use crate::{Dialect, Error, Table};
use serde_json::{json, Value};

impl Table {
    pub(crate) fn embedding_task(&self, args: &Value) -> Result<Value, Error> {
        let missing =
            || Error::Query("Expected a PostgreSQL embedding field and physical key".into());
        if self.dialect != Dialect::Postgres {
            return Err(missing());
        }
        let field = args["field"].as_str().ok_or_else(missing)?;
        let profile = self.model.embedding_fields.get(field).ok_or_else(missing)?;
        let pk = self.model.pkey.as_deref().ok_or_else(missing)?;
        let physical = |k: &str| self.model.columns.get(k).ok_or_else(missing);
        let stamp = format!("{field}_emb_hash");
        let emb = format!("{field}_emb");
        let stale = format!("${field}_emb_stale");
        if let Some(job) = args.get("job") {
            if job["table"] != self.model.fullname
                || job["signature"] != profile["signature"]
                || job["field"] != field
            {
                return Ok(Value::Null);
            }
            let text = job["text"].as_str().ok_or_else(missing)?;
            let hash = job["source_hash"].as_str().ok_or_else(missing)?;
            let signature = profile["signature"].as_str().ok_or_else(missing)?;
            let size = profile["dimensions"].as_u64().ok_or_else(missing)?;
            let vector = crate::select::search::encode(&args["vector"], size as usize)?;
            let predicate=format!("${pk}=:job_key AND ${field}_hash=:source_hash AND ${field}=:source_text AND ${stamp} IS NOT DISTINCT FROM :previous AND {stale}");
            let params = json!({"job_key":job["pkey"],"source_hash":hash,"source_text":text,"previous":job["previous"]});
            return Ok(
                json!({"options":{"columns":format!("${pk}"),"where":predicate,"for_update":true,"sqlparams":params},
                "write":{"operation":"update","table":self.model.name,"schema":self.model.schema,
                  "keys":[[physical(pk)?,job["pkey"]]],"partition":null,
                  "fields":[{"name":emb,"physical":physical(&emb)?,"returning":false},
                    {"name":stamp,"physical":physical(&stamp)?,"returning":true}],
                  "data":{(emb.clone()):vector,(stamp.clone()):format!("{signature}{hash}")}}}),
            );
        }
        let limit = args["limit"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| Error::Query("Expected a positive limit".into()))?;
        let mut options = json!({"columns":format!("${pk},${field},${field}_hash,${stamp}"),"where":stale,"order_by":format!("${pk}"),"limit":limit});
        if !args["after"].is_null() {
            options["where"] = json!(format!("{stale} AND ${pk} > :embedding_after"));
            options["sqlparams"] = json!({"embedding_after":args["after"]});
        }
        Ok(json!({"options":options,"profile":profile,"pk":pk}))
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use crate::{
        hooks::{physical::prepare_write, SelectionDriver, WriteError},
        kw, Session,
    };
    impl Table {
        pub fn embedding_jobs(
            &self,
            session: &mut Session<impl SelectionDriver>,
            field: &str,
            limit: usize,
            after: Option<Value>,
        ) -> Result<Vec<Value>, WriteError> {
            let task = self.embedding_task(&json!({"field":field,"limit":limit,"after":after}))?;
            let options = &task["options"];
            let q=self.sql_query(kw!{columns:options["columns"].clone(),where:options["where"].clone(),limit:options["limit"].clone(),order_by:options["order_by"].clone(),sqlparams:options["sqlparams"].clone()});
            let pk = task["pk"].as_str().unwrap();
            Ok(q.fetch(session)?
                .into_iter()
                .map(|row| {
                    let mut job = task["profile"].clone();
                    job["field"] = json!(field);
                    job["table"] = json!(self.model.fullname);
                    job["pkey"] = row[pk].clone();
                    job["text"] = row[field].clone();
                    job["source_hash"] = row[&format!("{field}_hash")].clone();
                    job["previous"] = row[&format!("{field}_emb_hash")].clone();
                    job
                })
                .collect())
        }

        pub fn store_embedding<D: SelectionDriver>(
            &self,
            session: &mut Session<D>,
            job: &Value,
            vector: &Value,
        ) -> Result<bool, WriteError> {
            let task =
                self.embedding_task(&json!({"field":job["field"],"job":job,"vector":vector}))?;
            if task.is_null() {
                return Ok(false);
            }
            let o = &task["options"];
            let q=self.sql_query(kw!{columns:o["columns"].clone(),where:o["where"].clone(),sqlparams:o["sqlparams"].clone(),for_update:true});
            if q.fetch(session)?.is_empty() {
                return Ok(false);
            }
            let raw = crate::record_plan::compile(task["write"].clone(), D::DIALECT)?;
            let update = prepare_write::<D>(
                raw["sql"].as_str().unwrap().into(),
                raw["params"].as_object().unwrap().clone(),
            );
            session.write(|s| Ok(s.execution()?.first_record(&update)?.is_some()))
        }
    }
}
