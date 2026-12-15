use std::{collections::BTreeMap, fmt::Write};

#[derive(Debug)]
pub(super) enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

impl JsonValue {
    pub fn object<const N: usize>(entries: [(&str, Self); N]) -> Self {
        Self::Object(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries.get(key),
            _ => None,
        }
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn u64(&self) -> Option<u64> {
        match self {
            Self::Number(value) => value.parse().ok(),
            _ => None,
        }
    }

    pub fn array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(values) => Some(values),
            _ => None,
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        let mut parser = Parser(input);
        let result = parser.value(0)?;
        parser.whitespace();
        parser.0.is_empty().then_some(result)
    }

    pub fn encode(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(value) => out.push_str(value),
            Self::String(value) => write_string(value, out),
            Self::Array(values) => {
                out.push('[');
                for (index, value) in values.iter().enumerate() {
                    if index != 0 {
                        out.push(',');
                    }
                    value.write(out);
                }
                out.push(']');
            }
            Self::Object(entries) => {
                out.push('{');
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index != 0 {
                        out.push(',');
                    }
                    write_string(key, out);
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

impl From<&str> for JsonValue {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

fn write_string(value: &str, out: &mut String) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\0'..='\u{1f}' => write!(out, "\\u{:04x}", u32::from(ch)).unwrap(),
            _ => out.push(ch),
        }
    }
    out.push('"');
}

struct Parser<'a>(&'a str);

impl Parser<'_> {
    fn whitespace(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    fn eat(&mut self, prefix: &str) -> bool {
        if let Some(rest) = self.0.strip_prefix(prefix) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > 128 {
            return None;
        }
        self.whitespace();
        Some(match self.0.as_bytes().first()? {
            b'n' if self.eat("null") => JsonValue::Null,
            b't' if self.eat("true") => JsonValue::Bool(true),
            b'f' if self.eat("false") => JsonValue::Bool(false),
            b'"' => JsonValue::String(self.string()?),
            b'-' | b'0'..=b'9' => JsonValue::Number(self.number()?),
            b'[' => {
                self.eat("[");
                self.whitespace();
                let mut values = Vec::new();
                if !self.eat("]") {
                    loop {
                        values.push(self.value(depth + 1)?);
                        self.whitespace();
                        if self.eat("]") {
                            break;
                        }
                        self.eat(",").then_some(())?;
                    }
                }
                JsonValue::Array(values)
            }
            b'{' => {
                self.eat("{");
                self.whitespace();
                let mut entries = BTreeMap::new();
                if !self.eat("}") {
                    loop {
                        self.whitespace();
                        let key = self.string()?;
                        self.whitespace();
                        self.eat(":").then_some(())?;
                        entries.insert(key, self.value(depth + 1)?);
                        self.whitespace();
                        if self.eat("}") {
                            break;
                        }
                        self.eat(",").then_some(())?;
                    }
                }
                JsonValue::Object(entries)
            }
            _ => return None,
        })
    }

    fn number(&mut self) -> Option<String> {
        let initial = self.0;
        self.eat("-");
        if !self.eat("0") {
            self.digits()?;
        }
        if self.eat(".") {
            self.digits()?;
        }
        if self.eat("e") || self.eat("E") {
            if !self.eat("+") {
                self.eat("-");
            }
            self.digits()?;
        }
        Some(initial[..initial.len() - self.0.len()].into())
    }

    fn digits(&mut self) -> Option<()> {
        let rest = self.0.trim_start_matches(|ch: char| ch.is_ascii_digit());
        (rest.len() < self.0.len()).then_some(())?;
        self.0 = rest;
        Some(())
    }

    fn string(&mut self) -> Option<String> {
        self.eat("\"").then_some(())?;
        let mut value = String::new();
        loop {
            let ch = self.char()?;
            value.push(match ch {
                '"' => return Some(value),
                '\\' => match self.char()? {
                    ch @ ('"' | '\\' | '/') => ch,
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => {
                        let first = self.hex()?;
                        let scalar = if (0xd800..=0xdbff).contains(&first) {
                            self.eat("\\u").then_some(())?;
                            let second = self.hex()?;
                            (0xdc00..=0xdfff).contains(&second).then_some(())?;
                            0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00)
                        } else {
                            first
                        };
                        char::from_u32(scalar)?
                    }
                    _ => return None,
                },
                '\0'..='\u{1f}' => return None,
                ch => ch,
            });
        }
    }

    fn char(&mut self) -> Option<char> {
        let ch = self.0.chars().next()?;
        self.0 = &self.0[ch.len_utf8()..];
        Some(ch)
    }

    fn hex(&mut self) -> Option<u32> {
        let digits = self.0.get(..4)?;
        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        self.0 = &self.0[4..];
        u32::from_str_radix(digits, 16).ok()
    }
}
