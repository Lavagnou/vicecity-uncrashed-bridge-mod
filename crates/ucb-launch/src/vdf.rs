// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal reader for Valve's KeyValues text format (`.vdf`, `.acf`).
//!
//! A document is a sequence of `"key" "value"` pairs or `"key" { … }`; the root is returned as
//! an object. Handles the `\\` and `\"` escapes and `//` comments.

#[derive(Clone, Debug, PartialEq)]
pub enum Vdf {
    Str(String),
    Obj(Vec<(String, Vdf)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VdfError {
    pub offset: usize,
    pub what: &'static str,
}

impl std::fmt::Display for VdfError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "unreadable VDF at byte {}: {}", self.offset, self.what)
    }
}

impl std::error::Error for VdfError {}

impl Vdf {
    /// Value of the first `key` (case-insensitive) of an object.
    pub fn get(&self, key: &str) -> Option<&Vdf> {
        match self {
            Vdf::Obj(items) => items
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Vdf::Str(_) => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Vdf::Str(s) => Some(s),
            Vdf::Obj(_) => None,
        }
    }

    /// Pairs of an object (empty for a string).
    pub fn entries(&self) -> &[(String, Vdf)] {
        match self {
            Vdf::Obj(items) => items,
            Vdf::Str(_) => &[],
        }
    }
}

enum Token {
    Str(String),
    Open,
    Close,
}

struct Lexer<'a> {
    text: &'a [u8],
    pos: usize,
}

impl Lexer<'_> {
    fn err(&self, what: &'static str) -> VdfError {
        VdfError {
            offset: self.pos,
            what,
        }
    }

    fn next(&mut self) -> Result<Option<Token>, VdfError> {
        loop {
            match self.text.get(self.pos) {
                None => return Ok(None),
                Some(c) if c.is_ascii_whitespace() => self.pos += 1,
                Some(b'/') if self.text.get(self.pos + 1) == Some(&b'/') => {
                    while self.text.get(self.pos).is_some_and(|&c| c != b'\n') {
                        self.pos += 1;
                    }
                }
                Some(b'{') => {
                    self.pos += 1;
                    return Ok(Some(Token::Open));
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Some(Token::Close));
                }
                Some(b'"') => {
                    self.pos += 1;
                    let mut out = Vec::new();
                    loop {
                        match self.text.get(self.pos) {
                            None => return Err(self.err("unterminated string")),
                            Some(b'"') => {
                                self.pos += 1;
                                break;
                            }
                            Some(b'\\') => {
                                match self.text.get(self.pos + 1) {
                                    Some(&c @ (b'\\' | b'"')) => out.push(c),
                                    Some(b'n') => out.push(b'\n'),
                                    Some(b't') => out.push(b'\t'),
                                    Some(&c) => out.extend_from_slice(&[b'\\', c]),
                                    None => return Err(self.err("unterminated string")),
                                }
                                self.pos += 2;
                            }
                            Some(&c) => {
                                out.push(c);
                                self.pos += 1;
                            }
                        }
                    }
                    let s = String::from_utf8(out).map_err(|_| self.err("invalid UTF-8"))?;
                    return Ok(Some(Token::Str(s)));
                }
                Some(_) => return Err(self.err("unexpected character")),
            }
        }
    }
}

/// Parses a whole document.
pub fn parse(text: &str) -> Result<Vdf, VdfError> {
    let mut lx = Lexer {
        text: text.as_bytes(),
        pos: 0,
    };
    let root = parse_items(&mut lx, false)?;
    Ok(Vdf::Obj(root))
}

fn parse_items(lx: &mut Lexer<'_>, nested: bool) -> Result<Vec<(String, Vdf)>, VdfError> {
    let mut items = Vec::new();
    loop {
        let key = match lx.next()? {
            None if nested => return Err(lx.err("unterminated object")),
            None => return Ok(items),
            Some(Token::Close) if nested => return Ok(items),
            Some(Token::Close) => return Err(lx.err("extra closing brace")),
            Some(Token::Open) => return Err(lx.err("key expected")),
            Some(Token::Str(k)) => k,
        };
        let value = match lx.next()? {
            None => return Err(lx.err("value expected")),
            Some(Token::Str(v)) => Vdf::Str(v),
            Some(Token::Open) => Vdf::Obj(parse_items(lx, true)?),
            Some(Token::Close) => return Err(lx.err("value expected")),
        };
        items.push((key, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_vdf() {
        let v = parse(r#""a" { "b" "1" "c" { "d" "x\"y" } }"#).unwrap();
        let d = v.get("a").and_then(|a| a.get("c")).and_then(|c| c.get("d"));
        assert_eq!(d.and_then(Vdf::as_str), Some("x\"y"));
        assert_eq!(
            v.get("A").and_then(|a| a.get("B")).and_then(Vdf::as_str),
            Some("1")
        );
    }

    #[test]
    fn vdf_escapes_and_comments() {
        let v = parse("// header\n\"p\" \"D:\\\\SteamLibrary\" // end\n").unwrap();
        assert_eq!(v.get("p").and_then(Vdf::as_str), Some("D:\\SteamLibrary"));
    }

    #[test]
    fn truncated_vdf_rejected() {
        assert!(parse(r#""a" { "b" "1""#).is_err());
        assert!(parse(r#""a" "#).is_err());
        assert!(parse(r#""a" { "b" "1" } }"#).is_err());
    }
}
