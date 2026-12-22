//! XML conversion is delayed until rows have been fetched, as in handleBagColumns.
use crate::{CompiledQuery, FetchConnection, FetchError, FetchRow};
use genro_bag::{genro_tytx::Registry, Bag, Value};
use indexmap::IndexMap;
use rusqlite::types::Value as SqlValue;

pub type BagRow = IndexMap<String, Value>;

pub trait IntoBagRow {
    fn into_bag_row(self) -> Result<BagRow, FetchError>;
}

impl IntoBagRow for FetchRow {
    fn into_bag_row(self) -> Result<BagRow, FetchError> {
        Ok(self
            .into_iter()
            .map(|(name, v)| {
                (
                    name,
                    match v {
                        SqlValue::Null => Value::default(),
                        SqlValue::Integer(i) => i.into(),
                        SqlValue::Real(f) => f.into(),
                        SqlValue::Text(s) => s.into(),
                        SqlValue::Blob(b) => b.into(),
                    },
                )
            })
            .collect())
    }
}

impl IntoBagRow for postgres::Row {
    fn into_bag_row(self) -> Result<BagRow, FetchError> {
        self.columns()
            .iter()
            .enumerate()
            .map(|(i, column)| {
                let value = if column.type_() == &postgres::types::Type::BYTEA {
                    self.try_get::<_, Option<Vec<u8>>>(i)?
                        .map(Value::from)
                        .unwrap_or_default()
                } else {
                    crate::hooks::read_scalar(&self, i)
                        .map_err(|e| FetchError::Bag(e.to_string()))?
                        .into()
                };
                Ok((column.name().to_owned(), value))
            })
            .collect()
    }
}

fn read_xml(registry: &Registry, value: &Value) -> Result<Bag, FetchError> {
    if value.is_null() {
        return Ok(Bag::new());
    }
    let text = match value {
        Value::Scalar(genro_bag::genro_tytx::Value::Bytes(bytes)) => {
            std::str::from_utf8(bytes).map_err(|e| FetchError::Bag(e.to_string()))?
        }
        _ => value
            .as_str()
            .ok_or_else(|| FetchError::Bag("expected XML text or bytes".into()))?,
    };
    match Bag::from_xml(registry, text) {
        Ok(bag) => Ok(bag),
        Err(error) => {
            // Older writers emitted sibling elements without a document root.
            let wrapped = format!("<fragment>{text}</fragment>");
            let parsed =
                roxmltree::Document::parse(&wrapped).map_err(|_| FetchError::Bag(error.clone()))?;
            let root = parsed.root_element();
            if root.children().filter(|n| n.is_element()).count() < 2
                || root
                    .children()
                    .any(|n| n.is_text() && !n.text().unwrap_or("").trim().is_empty())
            {
                return Err(FetchError::Bag(error));
            }
            Bag::from_xml(registry, &wrapped)
                .map_err(FetchError::Bag)?
                .get_node("fragment")
                .and_then(|n| n.value.as_bag())
                .cloned()
                .ok_or(FetchError::Bag(error))
        }
    }
}

impl CompiledQuery {
    /// Return Genro values, converting marked XML columns and expanding #BAGCOLS.
    /// The driver-native fetch() stays available for readers that want raw XML.
    pub fn fetch_bags<C: FetchConnection>(&self, conn: C) -> Result<Vec<BagRow>, FetchError>
    where
        C::Row: IntoBagRow,
    {
        let registry = crate::declaration::registry();
        let mut leaves = indexmap::IndexSet::new();
        let mut rows = self
            .fetch(conn)?
            .into_iter()
            .map(|raw| {
                let mut row = raw.into_bag_row()?;
                for (field, separate) in &self.evaluate_bag_columns {
                    let value = row
                        .get(field)
                        .ok_or_else(|| FetchError::Bag(format!("missing column {field}")))?;
                    let bag = read_xml(&registry, value)?;
                    if *separate {
                        for (path, leaf) in bag.get_leaves_static() {
                            let key = format!("{field}_{}", path.replace('.', "_"));
                            leaves.insert(key.clone());
                            row.insert(key, leaf.clone());
                        }
                        row.insert(field.clone(), Value::default());
                    } else {
                        row.insert(field.clone(), bag.into());
                    }
                }
                Ok(row)
            })
            .collect::<Result<Vec<_>, FetchError>>()?;
        for row in &mut rows {
            for field in &leaves {
                let value = row.shift_remove(field).unwrap_or_default();
                row.insert(field.clone(), value);
            }
        }
        Ok(rows)
    }
}
