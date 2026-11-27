//! Pine Script tokenizer with Pine's indentation rules.
//!
//! Blocks are indented by four spaces (or a tab) per level. A line whose
//! indentation is not a multiple of four continues the previous line, as do
//! lines inside open brackets and lines that follow a trailing operator or comma.

use super::PineError;
use crate::diagnostics::Span;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    /// ARGB colour from a `#RRGGBB` / `#RRGGBBAA` literal.
    Color(u32),
    Ident(String),
    Op(&'static str),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Dot,
    Newline,
    Indent,
    Dedent,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

const OPERATORS: [&str; 22] = [
    ":=", "+=", "-=", "*=", "/=", "%=", "==", "!=", "<=", ">=", "=>", "<", ">", "=", "+", "-", "*",
    "/", "%", "?", ":", "!",
];

fn is_continuation_end(tok: &Tok) -> bool {
    match tok {
        Tok::Op(op) => !matches!(*op, "=>"),
        Tok::Comma | Tok::LParen | Tok::LBracket | Tok::Dot => true,
        Tok::Ident(word) => matches!(word.as_str(), "and" | "or" | "not"),
        _ => false,
    }
}

fn is_continuation_start(tok: &Tok) -> bool {
    match tok {
        Tok::Op(op) => matches!(
            *op,
            "?" | ":" | "+" | "*" | "/" | "%" | "==" | "!=" | "<" | ">" | "<=" | ">="
        ),
        Tok::Ident(word) => matches!(word.as_str(), "and" | "or"),
        Tok::Dot | Tok::RParen | Tok::RBracket => true,
        _ => false,
    }
}

struct Raw {
    tok: Tok,
    span: Span,
    /// Indentation of the line when this token is the first one on it.
    line_indent: Option<usize>,
}

pub fn lex(source: &str) -> Result<Vec<Token>, PineError> {
    let raw = raw_tokens(source)?;
    layout(raw, source)
}

fn raw_tokens(source: &str) -> Result<Vec<Raw>, PineError> {
    let bytes = source.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut at_line_start = true;
    let mut indent = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if at_line_start {
            indent = 0;
            while index < bytes.len() && (bytes[index] == b' ' || bytes[index] == b'\t') {
                indent += if bytes[index] == b'\t' { 4 } else { 1 };
                index += 1;
            }
            at_line_start = false;
            continue;
        }
        match byte {
            b'\n' => {
                at_line_start = true;
                index += 1;
            }
            b' ' | b'\t' | b'\r' => index += 1,
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            _ => {
                let first_on_line = tokens
                    .last()
                    .is_none_or(|last: &Raw| source[last.span.end..index].contains('\n'));
                let start = index;
                let tok = if byte.is_ascii_digit()
                    || (byte == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
                {
                    let mut end = index;
                    let mut float = false;
                    while end < bytes.len() && bytes[end].is_ascii_digit() {
                        end += 1;
                    }
                    if end < bytes.len()
                        && bytes[end] == b'.'
                        && !bytes.get(end + 1).is_some_and(|b| b.is_ascii_alphabetic())
                    {
                        float = true;
                        end += 1;
                        while end < bytes.len() && bytes[end].is_ascii_digit() {
                            end += 1;
                        }
                    }
                    if end < bytes.len() && (bytes[end] == b'e' || bytes[end] == b'E') {
                        let mut probe = end + 1;
                        if probe < bytes.len() && (bytes[probe] == b'+' || bytes[probe] == b'-') {
                            probe += 1;
                        }
                        if probe < bytes.len() && bytes[probe].is_ascii_digit() {
                            float = true;
                            end = probe;
                            while end < bytes.len() && bytes[end].is_ascii_digit() {
                                end += 1;
                            }
                        }
                    }
                    let text = &source[start..end];
                    index = end;
                    if float {
                        Tok::Float(text.parse().map_err(|_| {
                            PineError::new(
                                Span::new(start, end),
                                format!("invalid number '{text}'"),
                            )
                        })?)
                    } else {
                        match text.parse::<i64>() {
                            Ok(value) => Tok::Int(value),
                            Err(_) => Tok::Float(text.parse().map_err(|_| {
                                PineError::new(
                                    Span::new(start, end),
                                    format!("invalid number '{text}'"),
                                )
                            })?),
                        }
                    }
                } else if byte.is_ascii_alphabetic() || byte == b'_' {
                    let mut end = index;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    index = end;
                    Tok::Ident(source[start..end].to_owned())
                } else if byte == b'"' || byte == b'\'' {
                    let quote = byte;
                    let mut text = String::new();
                    let mut end = index + 1;
                    loop {
                        let Some(&current) = bytes.get(end) else {
                            return Err(PineError::new(
                                Span::new(start, end),
                                "unterminated string",
                            ));
                        };
                        if current == quote {
                            end += 1;
                            break;
                        }
                        if current == b'\n' {
                            return Err(PineError::new(
                                Span::new(start, end),
                                "unterminated string",
                            ));
                        }
                        if current == b'\\' {
                            let escaped = bytes.get(end + 1).copied().unwrap_or(b'\\');
                            text.push(match escaped {
                                b'n' => '\n',
                                b't' => '\t',
                                other => other as char,
                            });
                            end += 2;
                            continue;
                        }
                        let ch = source[end..].chars().next().unwrap_or('\0');
                        text.push(ch);
                        end += ch.len_utf8();
                    }
                    index = end;
                    Tok::Str(text)
                } else if byte == b'#' {
                    let mut end = index + 1;
                    while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
                        end += 1;
                    }
                    let hex = &source[index + 1..end];
                    let value = u32::from_str_radix(hex, 16).ok();
                    index = end;
                    match (hex.len(), value) {
                        (6, Some(rgb)) => Tok::Color(0xff00_0000 | rgb),
                        (8, Some(rgba)) => Tok::Color(((rgba & 0xff) << 24) | (rgba >> 8)),
                        _ => {
                            return Err(PineError::new(
                                Span::new(start, end),
                                format!("invalid colour literal '#{hex}'"),
                            ));
                        }
                    }
                } else {
                    match byte {
                        b'(' => {
                            index += 1;
                            Tok::LParen
                        }
                        b')' => {
                            index += 1;
                            Tok::RParen
                        }
                        b'[' => {
                            index += 1;
                            Tok::LBracket
                        }
                        b']' => {
                            index += 1;
                            Tok::RBracket
                        }
                        b',' => {
                            index += 1;
                            Tok::Comma
                        }
                        b'.' => {
                            index += 1;
                            Tok::Dot
                        }
                        _ => {
                            let rest = &source[index..];
                            let Some(op) = OPERATORS.iter().find(|op| rest.starts_with(**op))
                            else {
                                let ch = rest.chars().next().unwrap_or('?');
                                return Err(PineError::new(
                                    Span::new(index, index + ch.len_utf8()),
                                    format!("unexpected character '{ch}'"),
                                ));
                            };
                            index += op.len();
                            Tok::Op(op)
                        }
                    }
                };
                tokens.push(Raw {
                    tok,
                    span: Span::new(start, index),
                    line_indent: first_on_line.then_some(indent),
                });
            }
        }
    }
    Ok(tokens)
}

fn layout(raw: Vec<Raw>, source: &str) -> Result<Vec<Token>, PineError> {
    let mut out: Vec<Token> = Vec::with_capacity(raw.len() + 16);
    let mut stack = vec![0usize];
    let mut depth = 0i32;
    for token in raw {
        if let Some(indent) = token.line_indent
            && !out.is_empty()
        {
            let previous = &out.last().expect("checked").tok;
            let top = *stack.last().expect("non-empty");
            let continues = depth > 0
                || (indent > top
                    && (indent % 4 != 0
                        || is_continuation_end(previous)
                        || is_continuation_start(&token.tok)));
            if !continues {
                let at = Span::new(token.span.start, token.span.start);
                if indent > top {
                    stack.push(indent);
                    out.push(Token {
                        tok: Tok::Indent,
                        span: at,
                    });
                } else {
                    out.push(Token {
                        tok: Tok::Newline,
                        span: at,
                    });
                    while indent < *stack.last().expect("non-empty") {
                        stack.pop();
                        out.push(Token {
                            tok: Tok::Dedent,
                            span: at,
                        });
                    }
                    if indent != *stack.last().expect("non-empty") {
                        return Err(PineError::new(
                            token.span,
                            "indentation does not match any enclosing block (blocks use 4 spaces or a tab)",
                        ));
                    }
                }
            }
        }
        match token.tok {
            Tok::LParen | Tok::LBracket => depth += 1,
            Tok::RParen | Tok::RBracket => depth -= 1,
            _ => {}
        }
        out.push(Token {
            tok: token.tok,
            span: token.span,
        });
    }
    let end = Span::new(source.len(), source.len());
    out.push(Token {
        tok: Tok::Newline,
        span: end,
    });
    while stack.len() > 1 {
        stack.pop();
        out.push(Token {
            tok: Tok::Dedent,
            span: end,
        });
    }
    out.push(Token {
        tok: Tok::Eof,
        span: end,
    });
    Ok(out)
}
