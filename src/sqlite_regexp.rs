//! SQLite functions for the `#REGEXP_*` macros. The names differ from the
//! legacy `regexp` function, which stays anchored at the start of the text.
use rusqlite::{
    functions::{Context, FunctionFlags},
    types::ValueRef,
    Connection,
};
use std::sync::Arc;

type PatternError = Box<dyn std::error::Error + Send + Sync>;

/// Register the functions that the `#REGEXP_*` macros call on SQLite.
///
/// Sessions from `SqliteSession::open` have these functions. Call this function
/// for a connection that you own. It adds six names with the prefix
/// `asqueel_regexp_` and does not change the function `regexp`.
pub fn register_sqlite_regexp(connection: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    for (suffix, insensitive) in [("", false), ("_ci", true)] {
        connection.create_scalar_function(
            format!("asqueel_regexp_match{suffix}").as_str(),
            2,
            flags,
            move |ctx| {
                if has_null(ctx) {
                    return Ok(None);
                }
                let text = ctx.get::<String>(0)?;
                Ok(Some(pattern(ctx, insensitive)?.is_match(&text)))
            },
        )?;
        connection.create_scalar_function(
            format!("asqueel_regexp_extract{suffix}").as_str(),
            2,
            flags,
            move |ctx| {
                if has_null(ctx) {
                    return Ok(None);
                }
                let text = ctx.get::<String>(0)?;
                let found = pattern(ctx, insensitive)?
                    .find(&text)
                    .map(|m| m.as_str().to_owned());
                Ok(found)
            },
        )?;
        connection.create_scalar_function(
            format!("asqueel_regexp_replace{suffix}").as_str(),
            3,
            flags,
            move |ctx| {
                if has_null(ctx) {
                    return Ok(None);
                }
                let text = ctx.get::<String>(0)?;
                let replacement = ctx.get::<String>(2)?;
                let result = pattern(ctx, insensitive)?
                    .replace_all(&text, regex::NoExpand(&replacement))
                    .into_owned();
                Ok(Some(result))
            },
        )?;
    }
    Ok(())
}

fn has_null(ctx: &Context<'_>) -> bool {
    (0..ctx.len()).any(|index| matches!(ctx.get_raw(index), ValueRef::Null))
}

/// SQLite keeps the compiled pattern while the argument is constant.
fn pattern(ctx: &Context<'_>, insensitive: bool) -> rusqlite::Result<Arc<regex::Regex>> {
    ctx.get_or_create_aux(1, |value| -> Result<_, PatternError> {
        Ok(regex::RegexBuilder::new(value.as_str()?)
            .case_insensitive(insensitive)
            .build()?)
    })
}
