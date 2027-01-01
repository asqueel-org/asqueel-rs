//! Row streams use the same CSV header, JSON array and TYTX lines as Python and JS.
use super::SqlQuery;
use crate::{
    hooks::{Record, SelectionDriver, WriteError},
    Session,
};
use genro_bag::genro_tytx::{self as wire, Encoded};
use serde_json::Value;
use std::io::Write;

pub(crate) fn io_error(e: impl std::fmt::Display) -> WriteError {
    WriteError::Model(e.to_string())
}

pub(crate) fn decode_row(line: &str) -> Result<Record, WriteError> {
    let value = wire::from_tytx(
        &crate::declaration::registry(),
        Some(&Encoded::from(line)),
        None,
    )
    .map_err(io_error)?;
    let wire::Value::Dict(row) = value else {
        return Err(io_error("Expected a TYTX record"));
    };
    row.into_iter()
        .map(|(key, value)| {
            use wire::Value as V;
            let v = match value {
                V::Date(d) => d.to_string().into(),
                V::Time(t) => t.to_string().into(),
                V::DateTime(t) => t.to_rfc3339().into(),
                V::NaiveDateTime(t) => t.to_string().into(),
                V::Decimal(n) => n.to_string().into(),
                v => crate::declaration::json_data(&v.into())
                    .ok_or_else(|| io_error(format!("Unsupported TYTX value for {key}")))?,
            };
            Ok((key, v))
        })
        .collect()
}

impl SqlQuery<'_> {
    pub fn fetch_to(
        &self,
        session: &mut Session<impl SelectionDriver>,
        mut output: impl Write,
        format: &str,
    ) -> Result<usize, WriteError> {
        if !matches!(format, "json" | "csv" | "tytx") {
            return Err(io_error("Expected csv, json or tytx"));
        }
        let rows = self.fetch(session)?;
        match format {
            "json" => serde_json::to_writer(&mut output, &rows).map_err(io_error)?,
            "csv" => {
                if let Some(first) = rows.first() {
                    let mut writer = csv::WriterBuilder::new()
                        .terminator(csv::Terminator::CRLF)
                        .from_writer(&mut output);
                    writer.write_record(first.keys()).map_err(io_error)?;
                    for row in &rows {
                        writer
                            .write_record(first.keys().map(|key| match &row[key] {
                                Value::String(s) => s.clone(),
                                Value::Null => String::new(),
                                v => v.to_string(),
                            }))
                            .map_err(io_error)?;
                    }
                    writer.flush().map_err(io_error)?;
                }
            }
            _ => {
                let registry = crate::declaration::registry();
                for row in &rows {
                    let encoded = wire::json_loads(serde_json::to_vec(row).map_err(io_error)?)
                        .map_err(io_error)?;
                    let Encoded::Str(line) =
                        wire::to_tytx(&registry, &encoded, None, false, false, false)
                            .map_err(io_error)?
                    else {
                        return Err(io_error("Expected a text record"));
                    };
                    writeln!(output, "{line}").map_err(io_error)?;
                }
            }
        }
        Ok(rows.len())
    }
}
