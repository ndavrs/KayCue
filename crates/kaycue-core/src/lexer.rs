//! Splits query text into tokens. It never stops early, because autocomplete needs
//! tokens from queries that are still being typed.

use crate::datetime;
use crate::diagnostic::{Diagnostic, DiagnosticCode, Span};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Tok {
    /// A name or keyword. `quoted` names, such as `['my column']`, are never keywords.
    Ident {
        name: String,
        quoted: bool,
    },
    /// A negated word operator, such as `!contains`, without the `!`.
    Bang(String),
    Long(u64),
    Real(f64),
    Timespan(i64),
    DateTime(i64),
    Str(String),
    Punct(&'static str),
    /// Text that was already reported as an error.
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Span,
}

impl Token {
    pub fn keyword(&self) -> Option<&str> {
        match &self.tok {
            Tok::Ident { name, quoted: false } => Some(name),
            _ => None,
        }
    }

    pub fn is(&self, punct: &str) -> bool {
        matches!(self.tok, Tok::Punct(p) if p == punct)
    }
}

pub(crate) struct Lexed {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
    /// The text ends inside a string or a comment, where nothing can be completed.
    pub ends_in_text: bool,
}

// Longer operators come first so that they win.
const PUNCTUATION: [&str; 23] = [
    "==", "!=", "=~", "!~", "<=", ">=", "..", ".", "|", "(", ")", ",", "=", "<", ">", "+", "-", "*", "/", "%", ";",
    "[", "]",
];

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_part(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

pub(crate) fn lex(text: &str) -> Lexed {
    let mut lexer = Lexer {
        text,
        bytes: text.as_bytes(),
        pos: 0,
        out: Lexed { tokens: Vec::new(), diagnostics: Vec::new(), ends_in_text: false },
    };
    lexer.run();
    lexer.out
}

struct Lexer<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    out: Lexed,
}

impl Lexer<'_> {
    fn peek(&self, ahead: usize) -> u8 {
        self.bytes.get(self.pos + ahead).copied().unwrap_or(0)
    }

    fn push(&mut self, start: usize, tok: Tok) {
        self.out.tokens.push(Token { tok, span: Span::new(start, self.pos) });
    }

    fn error(&mut self, start: usize, code: DiagnosticCode, message: impl Into<String>) {
        self.out.diagnostics.push(Diagnostic::new(code, Span::new(start, self.pos), message));
        self.push(start, Tok::Error);
    }

    fn skip_while(&mut self, f: impl Fn(u8) -> bool) {
        while self.pos < self.bytes.len() && f(self.bytes[self.pos]) {
            self.pos += 1;
        }
    }

    fn run(&mut self) {
        while self.pos < self.bytes.len() {
            let start = self.pos;
            let b = self.bytes[start];
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if self.text[start..].starts_with("//") {
                self.skip_while(|b| b != b'\n');
                self.out.ends_in_text = self.pos == self.bytes.len();
            } else if is_ident_start(b) {
                self.word();
            } else if b.is_ascii_digit() {
                self.number();
            } else if b == b'"' || b == b'\'' {
                self.string(start, false);
            } else if b == b'@' && matches!(self.peek(1), b'"' | b'\'') {
                self.pos += 1;
                self.string(start, true);
            } else if b == b'[' && matches!(self.peek(1), b'"' | b'\'') {
                self.quoted_name();
            } else if b == b'!' && is_ident_start(self.peek(1)) {
                self.pos += 1;
                self.skip_while(is_ident_part);
                if self.peek(0) == b'~' {
                    self.pos += 1;
                }
                let word = self.text[start + 1..self.pos].to_owned();
                self.push(start, Tok::Bang(word));
            } else if let Some(p) = PUNCTUATION.iter().find(|p| self.text[start..].starts_with(**p)) {
                self.pos += p.len();
                self.push(start, Tok::Punct(p));
            } else {
                let c = self.text[start..].chars().next().unwrap_or('\0');
                self.pos += c.len_utf8();
                self.error(start, DiagnosticCode::Syntax, format!("Unexpected character '{c}'."));
            }
        }
    }

    fn word(&mut self) {
        let start = self.pos;
        self.skip_while(is_ident_part);
        if &self.text[start..self.pos] == "in" && self.peek(0) == b'~' {
            self.pos += 1;
        }
        let word = &self.text[start..self.pos];
        let is_date = matches!(word, "datetime" | "date");
        if is_date || matches!(word, "timespan" | "time") {
            // The text inside `datetime(...)` does not follow the normal token rules.
            let after_word = self.pos;
            self.skip_while(|b| b.is_ascii_whitespace());
            if self.peek(0) == b'(' {
                let open = self.pos + 1;
                self.skip_while(|b| b != b')' && b != b'|');
                if self.peek(0) != b')' {
                    self.out.ends_in_text = self.pos == self.bytes.len();
                    let message = format!("Missing ')' after '{word}('.");
                    return self.error(start, DiagnosticCode::Syntax, message);
                }
                let inner = self.text[open..self.pos].trim();
                let unquoted =
                    ['"', '\''].iter().find_map(|q| inner.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(inner);
                self.pos += 1;
                if inner == "null" {
                    return self.error(
                        start,
                        DiagnosticCode::Unsupported,
                        "Null literals are not supported. Use isnull() to test for null.",
                    );
                }
                let parsed = if is_date {
                    datetime::parse_datetime(unquoted).map(Tok::DateTime)
                } else {
                    datetime::parse_timespan(unquoted).map(Tok::Timespan)
                };
                return match parsed {
                    Ok(tok) => self.push(start, tok),
                    Err(message) => self.error(start, DiagnosticCode::InvalidValue, message),
                };
            }
            self.pos = after_word;
        }
        let name = word.to_owned();
        self.push(start, Tok::Ident { name, quoted: false });
    }

    fn number(&mut self) {
        let start = self.pos;
        if self.peek(0) == b'0' && matches!(self.peek(1), b'x' | b'X') {
            self.pos += 2;
            self.skip_while(is_ident_part);
            return match u64::from_str_radix(&self.text[start + 2..self.pos], 16) {
                Ok(v) if v <= i64::MAX as u64 => self.push(start, Tok::Long(v)),
                _ => self.error(start, DiagnosticCode::InvalidValue, "This is not a valid 64-bit hexadecimal number."),
            };
        }
        self.skip_while(|b| b.is_ascii_digit());
        let mut real = false;
        if self.peek(0) == b'.' && self.peek(1).is_ascii_digit() {
            real = true;
            self.pos += 1;
            self.skip_while(|b| b.is_ascii_digit());
        }
        let mantissa_end = self.pos;
        if matches!(self.peek(0), b'e' | b'E') {
            let sign = usize::from(matches!(self.peek(1), b'+' | b'-'));
            if self.peek(1 + sign).is_ascii_digit() {
                real = true;
                self.pos += 1 + sign;
                self.skip_while(|b| b.is_ascii_digit());
            }
        }
        let number_end = self.pos;
        self.skip_while(is_ident_part);
        if self.pos > number_end {
            let unit = &self.text[number_end..self.pos];
            let span = if number_end == mantissa_end {
                datetime::parse_unit_literal(&self.text[start..number_end], unit)
            } else {
                None
            };
            return match span {
                Some(Ok(v)) => self.push(start, Tok::Timespan(v)),
                Some(Err(message)) => self.error(start, DiagnosticCode::InvalidValue, message),
                None => {
                    let message = format!("'{unit}' is not a timespan unit. Use d, h, m, s, ms, or microseconds.");
                    self.error(start, DiagnosticCode::Syntax, message)
                }
            };
        }
        let digits = &self.text[start..self.pos];
        if real {
            match digits.parse::<f64>() {
                Ok(v) if v.is_finite() => self.push(start, Tok::Real(v)),
                _ => self.error(start, DiagnosticCode::InvalidValue, "This number is too large."),
            }
        } else {
            match digits.parse::<u64>() {
                Ok(v) => self.push(start, Tok::Long(v)),
                Err(_) => self.error(start, DiagnosticCode::InvalidValue, "This integer does not fit in 64 bits."),
            }
        }
    }

    /// Reads a quoted string at the current position and reports any problem from `start`.
    fn read_string(&mut self, start: usize, verbatim: bool) -> Option<String> {
        let quote = self.bytes[self.pos] as char;
        self.pos += 1;
        let mut value = String::new();
        let mut problem = None;
        loop {
            let Some(c) = self.text[self.pos..].chars().next().filter(|c| *c != '\n') else {
                self.out.ends_in_text = self.pos == self.bytes.len();
                self.error(start, DiagnosticCode::Syntax, "This string has no closing quote.");
                return None;
            };
            self.pos += c.len_utf8();
            if c == quote {
                if verbatim && self.peek(0) == quote as u8 {
                    self.pos += 1;
                    value.push(quote);
                    continue;
                }
                break;
            }
            if c == '\\' && !verbatim {
                match self.escape() {
                    Some(c) => value.push(c),
                    None => {
                        problem =
                            problem.or(Some("This string has an invalid escape sequence. Use \\\\ for a backslash."))
                    }
                }
            } else {
                value.push(c);
            }
        }
        if value.contains('\0') {
            problem = Some("A string cannot contain the character U+0000, because Postgres cannot store it.");
        }
        if let Some(message) = problem {
            self.error(start, DiagnosticCode::InvalidValue, message);
            return None;
        }
        Some(value)
    }

    fn escape(&mut self) -> Option<char> {
        let c = self.text[self.pos..].chars().next().filter(|c| *c != '\n')?;
        self.pos += c.len_utf8();
        Some(match c {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            '\\' | '"' | '\'' => c,
            'u' => {
                let high = self.hex4()?;
                if (0xD800..0xDC00).contains(&high) && self.peek(0) == b'\\' && self.peek(1) == b'u' {
                    self.pos += 2;
                    let low = self.hex4().filter(|l| (0xDC00..0xE000).contains(l))?;
                    char::from_u32(0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00))?
                } else {
                    char::from_u32(high)?
                }
            }
            _ => return None,
        })
    }

    fn hex4(&mut self) -> Option<u32> {
        let hex = self.text.get(self.pos..self.pos + 4)?;
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.pos += 4;
        u32::from_str_radix(hex, 16).ok()
    }

    fn string(&mut self, start: usize, verbatim: bool) {
        if let Some(value) = self.read_string(start, verbatim) {
            self.push(start, Tok::Str(value));
        }
    }

    fn quoted_name(&mut self) {
        let start = self.pos;
        self.pos += 1;
        if let Some(name) = self.read_string(start, false) {
            if self.peek(0) == b']' {
                self.pos += 1;
                self.push(start, Tok::Ident { name, quoted: true });
            } else {
                self.error(start, DiagnosticCode::Syntax, "Missing ']' after the quoted name.");
            }
        }
    }
}
