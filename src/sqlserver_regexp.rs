//! SQL Server version checks for the functions that the `#REGEXP_*` macros use.
use crate::{CompiledQuery, Error};
use regex::Regex;
use std::sync::LazyLock;

/// SQL Server 2025.
const MAJOR: u32 = 17;
/// REGEXP_LIKE also depends on the database compatibility level.
const LIKE_COMPATIBILITY: u32 = 170;

impl CompiledQuery {
    /// Check the regular expression functions of this query against a server.
    ///
    /// The compiler has no server connection. Read `major` from
    /// `SERVERPROPERTY('ProductMajorVersion')` and `compatibility` from
    /// `sys.databases.compatibility_level`. The result is
    /// `Error::UnsupportedFeature` for the first function that is not available.
    /// Call this function only for a query of the SQL Server dialect.
    pub fn require_sqlserver_regexp(&self, major: u32, compatibility: u32) -> Result<(), Error> {
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"(?i)'(?:''|[^'])*'|"(?:""|[^"])*"|\[(?:\]\]|[^\]])*\]|--[^\r\n]*|/\*(?s:.*?)\*/|(?:\b(REGEXP_LIKE|REGEXP_COUNT|REGEXP_SUBSTR|REGEXP_REPLACE)\s*\()"#,
            )
            .unwrap()
        });
        for name in TOKEN.captures_iter(&self.sql).filter_map(|m| m.get(1)) {
            let name = name.as_str().to_ascii_uppercase();
            if major < MAJOR {
                return Err(Error::UnsupportedFeature(format!(
                    "{name} requires SQL Server 2025 (major version {MAJOR}), not {major}"
                )));
            }
            if name == "REGEXP_LIKE" && compatibility < LIKE_COMPATIBILITY {
                return Err(Error::UnsupportedFeature(format!(
                    "{name} requires database compatibility level {LIKE_COMPATIBILITY}, not {compatibility}"
                )));
            }
        }
        Ok(())
    }
}
