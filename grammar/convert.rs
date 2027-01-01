//! Deterministic EBNF to Parol conversion, shared by build.rs and integration tests.
//! No target-language production is maintained separately.
use std::collections::{BTreeMap, BTreeSet};

pub const ENTRIES: [&str; 6] = [
    "columns", "where", "having", "group_by", "order_by", "formula",
];

pub struct Output {
    pub grammar: String,
    pub tokens: String,
}

fn name(s: &str) -> String {
    match s {
        "result" => "ChoiceResult".into(),
        "option" => "ChoiceOption".into(),
        _ => s
            .split('_')
            .map(|w| w[..1].to_ascii_uppercase() + &w[1..])
            .collect(),
    }
}

fn rules(src: &str) -> Result<Vec<(String, String)>, String> {
    let mut txt = String::new();
    let mut rest = src;
    while let Some((before, comment)) = rest.split_once("/*") {
        txt.push_str(before);
        rest = comment.split_once("*/").ok_or("unfinished comment")?.1;
    }
    txt.push_str(rest);
    let mut result: Vec<(String, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for line in txt.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((key, value)) = line.split_once("::=") {
            let key = key.trim();
            if !seen.insert(key) {
                return Err(format!("duplicate production {key}"));
            }
            result.push((key.into(), value.trim().into()));
        } else {
            let last = &mut result.last_mut().ok_or("orphaned continuation")?.1;
            last.push(' ');
            last.push_str(line);
        }
    }
    Ok(result)
}

fn tokenize(mut text: &str) -> Result<Vec<&str>, String> {
    let mut out = vec![];
    while !text.is_empty() {
        let len = match text.as_bytes()[0] {
            b'"' => text[1..].find('"').ok_or("unfinished quoted terminal")? + 2,
            b'(' | b')' | b'*' | b'+' | b'?' | b'|' => 1,
            _ => text
                .bytes()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                .count(),
        };
        if len == 0 {
            return Err(format!("invalid EBNF near {text}"));
        }
        out.push(&text[..len]);
        text = text[len..].trim_start();
    }
    Ok(out)
}

pub fn generate(src: &str) -> Result<Output, String> {
    let source = rules(src)?;
    let names: BTreeSet<_> = source.iter().map(|(k, _)| k.as_str()).collect();
    let mut terminals = BTreeMap::<String, String>::new();
    let mut terminal = |s: &str| {
        let id = terminals.len();
        let token = terminals
            .entry(s.to_owned())
            .or_insert_with(|| format!("T{id:03}"));
        format!("'{token}'")
    };
    let mut entries = vec![];
    for key in ENTRIES {
        if !names.contains(key) {
            return Err(format!("missing entry {key}"));
        }
        entries.push(format!("{} {}", terminal(&format!("{key}:")), name(key)));
    }
    let mut grammar = format!(
        "%start Entry\n%grammar_type 'lalr(1)'\n%%\nEntry: {};\n",
        entries.join(" | ")
    );
    let mut mapping = String::new();
    for (key, body) in &source {
        let mut stack = vec![Vec::<String>::new()];
        for word in tokenize(body)? {
            let seq = stack.last_mut().unwrap();
            match word {
                "(" => stack.push(vec![]),
                ")" => {
                    if stack.len() == 1 {
                        return Err(format!("extra ) in {key}"));
                    }
                    let group = stack.pop().unwrap().join(" ");
                    stack.last_mut().unwrap().push(format!("( {group} )"));
                }
                "|" => seq.push("|".into()),
                "?" | "*" | "+" => {
                    let prev = seq.pop().ok_or("postfix without operand")?;
                    seq.push(match word {
                        "?" => format!("[ {prev} ]"),
                        "*" => format!("{{ {prev} }}"),
                        _ => format!("{prev} {{ {prev} }}"),
                    });
                }
                literal if literal.starts_with('"') => {
                    let literal = &literal[1..literal.len() - 1];
                    // Distinguish an ordering continuation from the next option or item.
                    // Both separators remain commas in the source language.
                    let token = if matches!(key.as_str(), "terms" | "sorts") && literal == "," {
                        "TERM_COMMA"
                    } else if key == "rows" && literal == "@" {
                        // The lexer looks past the closing parenthesis.
                        "ROWS"
                    } else {
                        literal
                    };
                    seq.push(terminal(token));
                }
                t if t.bytes().all(|c| c.is_ascii_uppercase() || c == b'_') => {
                    seq.push(terminal(t))
                }
                nonterminal if names.contains(nonterminal) => seq.push(name(nonterminal)),
                _ => return Err(format!("{key}: undefined production {word}")),
            }
        }
        if stack.len() != 1 {
            return Err(format!("unclosed group in {key}"));
        }
        let seq = stack.pop().unwrap();
        let rule = name(key);
        // A delimiter shared by path extension and its following field would
        // need two-token lookahead. Convert X (sep X)* to left recursion.
        let rhs = if key == "path"
            && seq.len() == 2
            && seq[1].starts_with("{ ( ")
            && seq[1].ends_with(" ) }")
        {
            let continuation = &seq[1][4..seq[1].len() - 4];
            format!("{} | {rule} {continuation}", seq[0])
        } else {
            seq.join(" ")
        };
        grammar.push_str(&format!("{rule}: {rhs};\n"));
        mapping.push_str(&format!("({rule:?},{key:?}),\n"));
    }
    let mut tokens = String::from("pub fn terminal(key:&str)->Option<&'static str>{match key{\n");
    for (key, token) in terminals {
        tokens.push_str(&format!("{key:?}=>Some({token:?}),\n"));
    }
    tokens.push_str("_=>None}}\n");
    tokens.push_str(&format!(
        "pub const PRODUCTIONS:&[(&str,&str)]=&[{mapping}];\n"
    ));
    Ok(Output { grammar, tokens })
}
