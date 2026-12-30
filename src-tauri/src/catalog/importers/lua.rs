#[derive(Debug, Clone, PartialEq)]
pub enum Lua {
    Nil,
    Bool(bool),
    Num(f64),
    Str(String),
    Table(LuaTable),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LuaTable {
    pub items: Vec<Lua>,
    pub fields: Vec<(String, Lua)>,
}

impl LuaTable {
    pub fn get(&self, key: &str) -> Option<&Lua> {
        self.fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }
}

impl Lua {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Lua::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_num(&self) -> Option<f64> {
        match self {
            Lua::Num(value) => Some(*value),
            Lua::Str(text) => text.trim().parse().ok(),
            Lua::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Lua::Bool(value) => Some(*value),
            Lua::Num(value) => Some(*value != 0.0),
            Lua::Str(text) => match text.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Some(true),
                "false" | "no" | "0" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&LuaTable> {
        match self {
            Lua::Table(table) => Some(table),
            _ => None,
        }
    }
}

const MAX_DEPTH: usize = 64;

pub fn parse(text: &str) -> Result<Lua, String> {
    let mut parser = Parser {
        src: text.as_bytes(),
        pos: 0,
        depth: 0,
    };
    parser.skip_space();
    if parser.peek_word("return") {
        parser.pos += 6;
    } else {
        let start = parser.pos;
        if parser.ident().is_some() {
            parser.skip_space();
            if parser.peek() == Some(b'=') && parser.src.get(parser.pos + 1) != Some(&b'=') {
                parser.pos += 1;
            } else {
                parser.pos = start;
            }
        }
    }
    let value = parser.value()?;
    parser.skip_space();
    if parser.pos < parser.src.len() {
        return Err(format!("unexpected text at {}", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    src: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.src.get(self.pos).copied()
    }

    fn peek_word(&self, word: &str) -> bool {
        let end = self.pos + word.len();
        self.src.get(self.pos..end) == Some(word.as_bytes())
            && !self
                .src
                .get(end)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    }

    fn skip_space(&mut self) {
        loop {
            while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                self.pos += 1;
            }
            if self.src.get(self.pos..self.pos + 2) != Some(b"--") {
                return;
            }
            self.pos += 2;
            if let Some(level) = self.long_bracket_level() {
                let _ = self.long_string(level);
            } else {
                while self.peek().is_some_and(|c| c != b'\n') {
                    self.pos += 1;
                }
            }
        }
    }

    fn ident(&mut self) -> Option<String> {
        let start = self.pos;
        if !self
            .peek()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        {
            return None;
        }
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
        {
            self.pos += 1;
        }
        Some(String::from_utf8_lossy(&self.src[start..self.pos]).into_owned())
    }

    fn value(&mut self) -> Result<Lua, String> {
        self.skip_space();
        match self.peek() {
            None => Err("unexpected end".to_string()),
            Some(b'{') => self.table(),
            Some(b'"') | Some(b'\'') => self.quoted().map(Lua::Str),
            Some(b'[') => {
                let level = self
                    .long_bracket_level()
                    .ok_or_else(|| format!("unexpected '[' at {}", self.pos))?;
                self.long_string(level).map(Lua::Str)
            }
            Some(c) if c == b'-' || c == b'.' || c.is_ascii_digit() => self.number(),
            Some(_) => {
                let word = self
                    .ident()
                    .ok_or_else(|| format!("unexpected character at {}", self.pos))?;
                match word.as_str() {
                    "true" => Ok(Lua::Bool(true)),
                    "false" => Ok(Lua::Bool(false)),
                    "nil" => Ok(Lua::Nil),
                    _ => Err(format!("unsupported expression '{}'", word)),
                }
            }
        }
    }

    fn table(&mut self) -> Result<Lua, String> {
        if self.depth >= MAX_DEPTH {
            return Err(format!("tables nested too deeply at {}", self.pos));
        }
        self.depth += 1;
        self.pos += 1;
        let mut table = LuaTable::default();
        loop {
            self.skip_space();
            match self.peek() {
                None => return Err("unterminated table".to_string()),
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(Lua::Table(table));
                }
                Some(b'[') if self.long_bracket_level().is_none() => {
                    self.pos += 1;
                    let key = match self.value()? {
                        Lua::Str(text) => text,
                        Lua::Num(value) => format_number(value),
                        Lua::Bool(value) => value.to_string(),
                        _ => return Err("unsupported table key".to_string()),
                    };
                    self.skip_space();
                    self.expect(b']')?;
                    self.skip_space();
                    self.expect(b'=')?;
                    let value = self.value()?;
                    table.fields.push((key, value));
                }
                Some(_) => {
                    let start = self.pos;
                    let mut keyed = false;
                    if let Some(name) = self.ident() {
                        self.skip_space();
                        if self.peek() == Some(b'=') && self.src.get(self.pos + 1) != Some(&b'=') {
                            self.pos += 1;
                            let value = self.value()?;
                            table.fields.push((name, value));
                            keyed = true;
                        } else {
                            self.pos = start;
                        }
                    }
                    if !keyed {
                        let value = self.value()?;
                        table.items.push(value);
                    }
                }
            }
            self.skip_space();
            match self.peek() {
                Some(b',') | Some(b';') => self.pos += 1,
                Some(b'}') => {}
                _ => return Err(format!("expected ',' or '}}' at {}", self.pos)),
            }
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected '{}' at {}", byte as char, self.pos))
        }
    }

    fn number(&mut self) -> Result<Lua, String> {
        let negative = self.peek() == Some(b'-');
        if negative {
            self.pos += 1;
            self.skip_space();
        }
        let start = self.pos;
        let value = if self
            .src
            .get(self.pos..self.pos + 2)
            .is_some_and(|p| p.eq_ignore_ascii_case(b"0x"))
        {
            self.pos += 2;
            while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.pos += 1;
            }
            let digits = std::str::from_utf8(&self.src[start + 2..self.pos]).unwrap_or("");
            u64::from_str_radix(digits, 16)
                .map(|v| v as f64)
                .map_err(|_| format!("bad hex number at {}", start))?
        } else {
            while let Some(c) = self.peek() {
                let exponent_sign = (c == b'-' || c == b'+')
                    && self.pos > start
                    && matches!(self.src[self.pos - 1], b'e' | b'E');
                if c.is_ascii_digit() || c == b'.' || c == b'e' || c == b'E' || exponent_sign {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            let text = std::str::from_utf8(&self.src[start..self.pos]).unwrap_or("");
            text.parse::<f64>()
                .map_err(|_| format!("bad number '{}' at {}", text, start))?
        };
        Ok(Lua::Num(if negative { -value } else { value }))
    }

    fn quoted(&mut self) -> Result<String, String> {
        let quote = self.src[self.pos];
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let Some(c) = self.peek() else {
                return Err("unterminated string".to_string());
            };
            self.pos += 1;
            if c == quote {
                return Ok(String::from_utf8_lossy(&out).into_owned());
            }
            if c != b'\\' {
                out.push(c);
                continue;
            }
            let Some(e) = self.peek() else {
                return Err("unterminated string".to_string());
            };
            self.pos += 1;
            match e {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'a' => out.push(7),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'v' => out.push(11),
                b'\n' => out.push(b'\n'),
                b'\r' => {
                    out.push(b'\n');
                    if self.peek() == Some(b'\n') {
                        self.pos += 1;
                    }
                }
                b'z' => {
                    while self.peek().is_some_and(|c| c.is_ascii_whitespace()) {
                        self.pos += 1;
                    }
                }
                b'x' => {
                    let hex = self
                        .src
                        .get(self.pos..self.pos + 2)
                        .and_then(|h| std::str::from_utf8(h).ok())
                        .and_then(|h| u8::from_str_radix(h, 16).ok())
                        .ok_or("bad \\x escape")?;
                    self.pos += 2;
                    out.push(hex);
                }
                b'u' => {
                    self.expect(b'{')?;
                    let start = self.pos;
                    while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                        self.pos += 1;
                    }
                    let code = std::str::from_utf8(&self.src[start..self.pos])
                        .ok()
                        .and_then(|h| u32::from_str_radix(h, 16).ok())
                        .and_then(char::from_u32)
                        .ok_or("bad \\u escape")?;
                    self.expect(b'}')?;
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(code.encode_utf8(&mut buf).as_bytes());
                }
                d if d.is_ascii_digit() => {
                    let mut value: u32 = (d - b'0') as u32;
                    for _ in 0..2 {
                        match self.peek() {
                            Some(n) if n.is_ascii_digit() => {
                                value = value * 10 + (n - b'0') as u32;
                                self.pos += 1;
                            }
                            _ => break,
                        }
                    }
                    out.push(u8::try_from(value).map_err(|_| "bad decimal escape")?);
                }
                other => out.push(other),
            }
        }
    }

    fn long_bracket_level(&self) -> Option<usize> {
        if self.peek() != Some(b'[') {
            return None;
        }
        let mut level = 0;
        let mut pos = self.pos + 1;
        while self.src.get(pos) == Some(&b'=') {
            level += 1;
            pos += 1;
        }
        (self.src.get(pos) == Some(&b'[')).then_some(level)
    }

    fn long_string(&mut self, level: usize) -> Result<String, String> {
        self.pos += level + 2;
        if self.peek() == Some(b'\r') {
            self.pos += 1;
        }
        if self.peek() == Some(b'\n') {
            self.pos += 1;
        }
        let mut close = Vec::with_capacity(level + 2);
        close.push(b']');
        close.extend(std::iter::repeat_n(b'=', level));
        close.push(b']');
        let rest = &self.src[self.pos..];
        let end = rest
            .windows(close.len())
            .position(|w| w == close.as_slice())
            .ok_or("unterminated long string")?;
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.pos += end + close.len();
        Ok(text)
    }
}

pub fn format_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{}", value)
    }
}
