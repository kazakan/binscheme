use std::iter::Peekable;
use std::str::CharIndices;

use crate::error::{Error, Pos, Result};

#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    Ident(String),
    Integer(i128),
    Float(f64),
    String(String),
    /// Punctuation or an operator.
    Symbol(&'static str),
    End,
}

impl Token {
    pub fn describe(&self) -> String {
        match self {
            Self::Ident(name) => format!("`{name}`"),
            Self::Integer(_) | Self::Float(_) => "a number".to_string(),
            Self::String(_) => "a string".to_string(),
            Self::Symbol(symbol) => format!("`{symbol}`"),
            Self::End => "the end of the file".to_string(),
        }
    }
}

/// Longer symbols come before their prefixes.
const SYMBOLS: [&str; 32] = [
    "...", "==", "!=", ">=", "<=", "&&", "||", "<<", ">>", "{", "}", "(", ")", "[", "]", "<", ">",
    ",", ";", ":", "=", ".", "$", "+", "-", "*", "/", "%", "&", "^", "|", "?",
];

pub fn tokenize(source: &str) -> Result<Vec<(Token, Pos)>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut lexer = Lexer {
        source,
        chars: source.char_indices().peekable(),
        pos: Pos { line: 1, column: 1 },
    };
    let mut tokens = Vec::new();
    loop {
        let (token, pos) = lexer.next_token()?;
        let done = token == Token::End;
        tokens.push((token, pos));
        if done {
            return Ok(tokens);
        }
    }
}

struct Lexer<'a> {
    source: &'a str,
    chars: Peekable<CharIndices<'a>>,
    pos: Pos,
}

impl<'a> Lexer<'a> {
    fn offset(&mut self) -> usize {
        self.chars.peek().map_or(self.source.len(), |&(i, _)| i)
    }

    fn rest(&mut self) -> &'a str {
        let offset = self.offset();
        &self.source[offset..]
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().map(|&(_, c)| c)
    }

    fn bump(&mut self) -> Option<char> {
        let (_, c) = self.chars.next()?;
        if c == '\n' {
            self.pos.line += 1;
            self.pos.column = 1;
        } else {
            self.pos.column += 1;
        }
        Some(c)
    }

    fn take_while(&mut self, accept: impl Fn(char) -> bool) -> &'a str {
        let start = self.offset();
        while self.peek().is_some_and(&accept) {
            self.bump();
        }
        let end = self.offset();
        &self.source[start..end]
    }

    fn skip_space_and_comments(&mut self) -> Result<()> {
        loop {
            self.take_while(char::is_whitespace);
            let rest = self.rest();
            if rest.starts_with("//") {
                self.take_while(|c| c != '\n');
            } else if rest.starts_with("/*") {
                let start = self.pos;
                self.bump();
                self.bump();
                while !self.rest().starts_with("*/") {
                    if self.bump().is_none() {
                        return Err(Error::syntax(start, "this comment is never closed"));
                    }
                }
                self.bump();
                self.bump();
            } else {
                return Ok(());
            }
        }
    }

    fn next_token(&mut self) -> Result<(Token, Pos)> {
        self.skip_space_and_comments()?;
        let pos = self.pos;
        let token = match self.peek() {
            None => Token::End,
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let text = self.take_while(|c| c.is_ascii_alphanumeric() || c == '_');
                Token::Ident(text.to_string())
            }
            Some(c) if c.is_ascii_digit() => self.number(pos)?,
            Some('"') => Token::String(self.string(pos)?),
            Some(c) => {
                let rest = self.rest();
                let Some(symbol) = SYMBOLS.into_iter().find(|s| rest.starts_with(s)) else {
                    return Err(Error::syntax(pos, format!("unexpected character `{c}`")));
                };
                for _ in 0..symbol.len() {
                    self.bump();
                }
                Token::Symbol(symbol)
            }
        };
        Ok((token, pos))
    }

    fn number(&mut self, pos: Pos) -> Result<Token> {
        let start = self.offset();
        if let Some(digits) = self.rest().strip_prefix("0x") {
            let end = digits.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
            let digits = &digits[..end.unwrap_or(digits.len())];
            self.take_while(|c| c.is_ascii_alphanumeric() || c == '_');
            // `from_str_radix` accepts a sign, but there is none among these characters.
            return i128::from_str_radix(digits, 16)
                .map(Token::Integer)
                .map_err(|_| Error::syntax(pos, format!("invalid number `0x{digits}`")));
        }
        self.take_while(|c| c.is_ascii_digit());
        let mut is_float = false;
        if self.peek() == Some('.') && !self.rest().starts_with("..") {
            is_float = true;
            self.bump();
            self.take_while(|c| c.is_ascii_digit());
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            self.take_while(|c| c.is_ascii_digit());
        }
        let end = self.offset();
        let text = &self.source[start..end];
        let invalid = || Error::syntax(pos, format!("invalid number `{text}`"));
        if self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(invalid());
        }
        if is_float {
            match text.parse::<f64>() {
                Ok(value) if value.is_finite() => Ok(Token::Float(value)),
                _ => Err(invalid()),
            }
        } else {
            text.parse().map(Token::Integer).map_err(|_| invalid())
        }
    }

    fn string(&mut self, start: Pos) -> Result<String> {
        self.bump();
        let mut text = String::new();
        loop {
            let pos = self.pos;
            match self.bump() {
                Some('"') => return Ok(text),
                None | Some('\n') => {
                    return Err(Error::syntax(start, "this string is never closed"));
                }
                Some('\\') => text.push(match self.bump() {
                    Some('"') => '"',
                    Some('\\') => '\\',
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some('0') => '\0',
                    _ => {
                        return Err(Error::syntax(
                            pos,
                            "unknown escape; use one of \\\" \\\\ \\n \\r \\t \\0",
                        ));
                    }
                }),
                Some(c) => text.push(c),
            }
        }
    }
}
