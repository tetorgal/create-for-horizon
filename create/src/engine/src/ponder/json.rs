//! A small JSON reader for the generated storyboards: the engine has no dependencies.

use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    /// `text` as one JSON value; `None` if it isn't valid.
    pub fn parse(text: &str) -> Option<Json> {
        let mut p = Parser {
            text,
            bytes: text.as_bytes(),
            at: 0,
        };
        let value = p.value(0)?;
        p.space();
        (p.at == p.bytes.len()).then_some(value)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(o) => o.get(key),
            _ => None,
        }
    }

    pub fn at(&self, index: usize) -> Option<&Json> {
        self.list()?.get(index)
    }

    pub fn list(&self) -> Option<&[Json]> {
        match self {
            Json::List(l) => Some(l),
            _ => None,
        }
    }

    pub fn object(&self) -> Option<&BTreeMap<String, Json>> {
        match self {
            Json::Object(o) => Some(o),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Json::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn number(&self) -> Option<f32> {
        match self {
            Json::Number(n) => Some(*n as f32),
            _ => None,
        }
    }

    pub fn int(&self) -> Option<i32> {
        match self {
            Json::Number(n) if n.fract() == 0.0 => Some(*n as i32),
            _ => None,
        }
    }

    pub fn bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Three whole coordinates.
    pub fn pos(&self) -> Option<[i32; 3]> {
        match self.list()? {
            [x, y, z] => Some([x.int()?, y.int()?, z.int()?]),
            _ => None,
        }
    }

    pub fn positions(&self) -> Option<Vec<[i32; 3]>> {
        self.list()?.iter().map(Json::pos).collect()
    }

    /// Three numbers.
    pub fn vec3(&self) -> Option<[f32; 3]> {
        match self.list()? {
            [x, y, z] => Some([x.number()?, y.number()?, z.number()?]),
            _ => None,
        }
    }

    pub fn texts(&self) -> Option<Vec<String>> {
        self.list()?
            .iter()
            .map(|v| v.text().map(str::to_owned))
            .collect()
    }
}

/// How deep values may nest.
const DEPTH: usize = 32;

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        self.space();
        (self.bytes.get(self.at) == Some(&c)).then(|| self.at += 1)
    }

    fn word(&mut self, word: &str, value: Json) -> Option<Json> {
        self.text[self.at..].starts_with(word).then(|| {
            self.at += word.len();
            value
        })
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > DEPTH {
            return None;
        }
        self.space();
        match self.bytes.get(self.at)? {
            b'n' => self.word("null", Json::Null),
            b't' => self.word("true", Json::Bool(true)),
            b'f' => self.word("false", Json::Bool(false)),
            b'"' => self.string().map(Json::Text),
            b'[' => {
                self.at += 1;
                let mut out = Vec::new();
                if self.eat(b']').is_some() {
                    return Some(Json::List(out));
                }
                loop {
                    out.push(self.value(depth + 1)?);
                    if self.eat(b']').is_some() {
                        return Some(Json::List(out));
                    }
                    self.eat(b',')?;
                }
            }
            b'{' => {
                self.at += 1;
                let mut out = BTreeMap::new();
                if self.eat(b'}').is_some() {
                    return Some(Json::Object(out));
                }
                loop {
                    self.space();
                    let key = self.string()?;
                    self.eat(b':')?;
                    out.insert(key, self.value(depth + 1)?);
                    if self.eat(b'}').is_some() {
                        return Some(Json::Object(out));
                    }
                    self.eat(b',')?;
                }
            }
            _ => {
                let start = self.at;
                while matches!(
                    self.bytes.get(self.at),
                    Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
                ) {
                    self.at += 1;
                }
                self.text[start..self.at].parse().ok().map(Json::Number)
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out = String::new();
        loop {
            let rest = &self.text[self.at..];
            let stop = rest.find(['"', '\\'])?;
            out.push_str(&rest[..stop]);
            self.at += stop + 1;
            if rest.as_bytes()[stop] == b'"' {
                return Some(out);
            }
            let escape = *self.bytes.get(self.at)?;
            self.at += 1;
            out.push(match escape {
                b'n' => '\n',
                b't' => '\t',
                b'r' => '\r',
                b'u' => {
                    let code =
                        u32::from_str_radix(self.text.get(self.at..self.at + 4)?, 16).ok()?;
                    self.at += 4;
                    char::from_u32(code)?
                }
                c @ (b'"' | b'\\' | b'/') => char::from(c),
                _ => return None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_kind_of_value() {
        let j = Json::parse(r#" {"a":[1,-2.5,true,null],"b":"x\n\"é"} "#).unwrap();
        assert_eq!(j.get("a").unwrap().at(0).unwrap().int(), Some(1));
        assert_eq!(j.get("a").unwrap().at(1).unwrap().number(), Some(-2.5));
        assert_eq!(j.get("a").unwrap().at(1).unwrap().int(), None);
        assert_eq!(j.get("a").unwrap().at(3), Some(&Json::Null));
        assert_eq!(j.get("b").unwrap().text(), Some("x\n\"é"));
    }

    #[test]
    fn refuses_what_is_not_json() {
        for bad in ["", "[1,]", "{\"a\" 1}", "[1] 2", "\"a"] {
            assert_eq!(Json::parse(bad), None, "{bad}");
        }
    }
}
