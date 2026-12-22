//! Python _legacy_sql._in_range. Keep the typed comparisons first so that
//! PostgreSQL can infer the type of nullable bound parameters.
pub(super) fn in_range(value: &str, low: &str, high: &str) -> String {
    format!(
        "(({value}>={low} AND {value}<={high} AND \
             {low} IS NOT NULL AND {high} IS NOT NULL) OR \
             ({low} IS NULL AND {high} IS NOT NULL AND {value}<={high}) OR \
             ({low} IS NOT NULL AND {high} IS NULL AND {value}>={low}) OR \
             ({low} IS NULL AND {high} IS NULL))"
    )
}
