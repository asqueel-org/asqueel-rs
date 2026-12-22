use serde_json::Value;

pub(crate) fn python_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::String(s) => {
            let quote = if s.contains('\'') && !s.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut text = String::from(quote);
            for c in s.chars() {
                match c {
                    '\n' => text.push_str("\\n"),
                    '\r' => text.push_str("\\r"),
                    '\t' => text.push_str("\\t"),
                    c if c == quote || c == '\\' => {
                        text.push('\\');
                        text.push(c);
                    }
                    c if c.is_control() && (c as u32) < 256 => {
                        text.push_str(&format!("\\x{:02x}", c as u32))
                    }
                    c => text.push(c),
                }
            }
            text.push(quote);
            text
        }
        Value::Array(array) => format!(
            "[{}]",
            array.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter()
                .map(|(k, v)| format!(
                    "{}: {}",
                    python_repr(&Value::String(k.clone())),
                    python_repr(v)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Number(n) if n.is_f64() => {
            let text = format!("{:?}", n.as_f64().unwrap());
            if let Some((mantissa, exponent)) = text.split_once('e') {
                let exponent: i32 = exponent.parse().expect("formatted float exponent");
                format!("{mantissa}e{exponent:+03}")
            } else {
                text
            }
        }
        Value::Number(n) => n.to_string(),
    }
}
