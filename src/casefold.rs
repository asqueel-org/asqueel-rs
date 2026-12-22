//! Python str.casefold() for public name comparisons. SQL identifiers retain
//! their original spelling. Each Unicode 15.0 data line maps the first scalar
//! to the rest of the line, including expansions such as ß to ss.
//! Regenerate with tests/support/fold_table.py under Python 3.12.
use std::{collections::HashMap, sync::LazyLock};

static MAPPINGS: LazyLock<HashMap<char, &str>> = LazyLock::new(|| {
    include_str!("casefold.txt")
        .lines()
        .map(|line| {
            let mut chars = line.chars();
            (chars.next().unwrap(), chars.as_str())
        })
        .collect()
});

pub(crate) fn casefold(name: &str) -> String {
    if name.is_ascii() {
        return name.to_ascii_lowercase();
    }
    let mut result = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii() {
            result.push(c.to_ascii_lowercase());
        } else if let Some(mapped) = MAPPINGS.get(&c) {
            result.push_str(mapped);
        } else {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_name_keys() {
        assert_eq!(MAPPINGS.len(), 1504);
        for (&scalar, &expected) in MAPPINGS.iter() {
            assert_eq!(casefold(&scalar.to_string()), expected);
            assert_eq!(casefold(expected), expected);
        }
        assert_eq!(
            casefold("Straße_ΟΣ_ﬃ_İ_東京"),
            "strasse_οσ_ffi_i\u{307}_東京"
        );
        assert_ne!(casefold("é"), casefold("e\u{301}"));
    }
}
