//! TradingView Pine Script (v5 / v6) support.
//!
//! Pine runs in its own interpreter rather than being lowered onto the
//! engine's HIR: Pine gives every variable a history series, keeps separate
//! state for each call of a function or `ta.*` builtin (including calls inside
//! functions and branches), and has its own `na`, int/float and `var` rules.
//! Lowering would mean relaxing those engine restrictions for every bundled
//! indicator; a separate interpreter keeps both exact. Pine programs emit the
//! engine's normal [`crate::FrameOutput`], and a generated native declaration
//! "shell" ([`shell`]) gives the host the same descriptor (inputs, plots,
//! styles, fills) it uses for native indicators.

mod ast;
mod calls;
mod compile;
mod deps;
mod drawings;
pub(crate) mod ir;
mod lexer;
mod objects;
mod parser;
pub(crate) mod runtime;
mod shell;
mod strategy;
mod value;

#[cfg(test)]
mod tests;

use crate::diagnostics::{Diagnostic, Span};
use std::path::Path;
use std::sync::Arc;

pub use ir::Program;

const PRELUDE: &str = include_str!("prelude.pine");

#[derive(Debug, Clone, PartialEq)]
pub struct PineError {
    pub span: Span,
    pub message: String,
}

impl PineError {
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// True for TradingView Pine sources (`//@version=N` annotation).
pub fn is_pine_source(source: &str) -> bool {
    version_annotation(source).is_some()
}

fn version_annotation(source: &str) -> Option<(usize, &str)> {
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("//") {
            let rest = rest.trim_start();
            if let Some(version) = rest.strip_prefix("@version=") {
                return Some((offset + line.find('@').unwrap_or(0), version.trim()));
            }
        } else if !trimmed.is_empty() {
            return None;
        }
        offset += line.len();
    }
    None
}

/// 1-based line and column of a byte offset.
pub fn line_col(source: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let before = &source[..offset];
    let line = before.matches('\n').count() + 1;
    let column = before
        .rsplit('\n')
        .next()
        .map_or(0, |tail| tail.chars().count())
        + 1;
    (line, column)
}

fn diagnostic(source: &str, path: &Path, error: &PineError) -> Diagnostic {
    let (line, column) = line_col(source, error.span.start);
    let text = source.lines().nth(line - 1).unwrap_or("").trim();
    let excerpt = if text.chars().count() > 80 {
        format!("{}…", text.chars().take(80).collect::<String>())
    } else {
        text.to_owned()
    };
    Diagnostic::error(
        path,
        error.span,
        format!(
            "line {line}, column {column}: {}{}",
            error.message,
            if excerpt.is_empty() {
                String::new()
            } else {
                format!("  →  {excerpt}")
            }
        ),
    )
}

/// Indicator ID for a Pine file: `<folder>.<file stem>`, normalised.
pub fn indicator_id_for(path: &Path) -> String {
    let clean = |text: &str| -> String {
        let mut out = String::new();
        for ch in text.chars().flat_map(char::to_lowercase) {
            if ch.is_ascii_alphanumeric() {
                out.push(ch);
            } else if !out.ends_with('-') && !out.is_empty() {
                out.push('-');
            }
        }
        out.trim_end_matches('-').to_owned()
    };
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(clean)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "script".to_owned());
    let namespace = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(clean)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "pine".to_owned());
    format!("{namespace}.{stem}")
}

/// A header comment `// @<key> <value>` before the first statement, e.g. `// @vaynex-id core.x`.
fn header_tag<'a>(source: &'a str, key: &str) -> Option<&'a str> {
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rest = trimmed.strip_prefix("//")?.trim_start();
        if let Some(value) = rest.strip_prefix('@').and_then(|r| r.strip_prefix(key)) {
            if value.starts_with(char::is_whitespace) {
                let value = value.trim();
                return (!value.is_empty()).then_some(value);
            }
        }
    }
    None
}

/// A Pine file shipped with VAYNEX (`indicators/sources/*.ind`) names its own built-in id and
/// description in its header (`// @vaynex-id core.…`, `// @vaynex-description …`); a user's
/// imported script keeps the folder-based id, so it can never take a built-in id.
fn bundled_header(source: &str, path: &Path) -> Option<(String, Option<String>)> {
    let in_sources = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        == Some("sources");
    let id = header_tag(source, "vaynex-id")?;
    (in_sources && id.starts_with("core.")).then(|| {
        (
            id.to_owned(),
            header_tag(source, "vaynex-description").map(str::to_owned),
        )
    })
}

/// Compile a Pine program without building the host descriptor.
pub fn compile_program(source: &str) -> Result<Program, Vec<PineError>> {
    let Some((offset, version)) = version_annotation(source) else {
        return Err(vec![PineError::new(
            Span::new(0, 0),
            "missing //@version=5 or //@version=6 on the first line",
        )]);
    };
    let version: u8 = match version {
        "5" => 5,
        "6" => 6,
        other => {
            return Err(vec![PineError::new(
                Span::new(offset, offset + 10),
                format!(
                    "Pine v{other} is not supported; use v5 or v6 (TradingView's editor can convert older scripts)"
                ),
            )]);
        }
    };
    let tokens = lexer::lex(source).map_err(|e| vec![e])?;
    let block = parser::parse(tokens).map_err(|e| vec![e])?;
    let mut compiler = compile::Compiler::new(version);
    let prelude_tokens = lexer::lex(PRELUDE).expect("prelude lexes");
    let prelude = parser::parse(prelude_tokens).expect("prelude parses");
    compiler.prelude(&prelude).expect("prelude compiles");
    compiler.finish(&block)
}

/// Compile a Pine source into an engine indicator.
pub fn compile(source: &str, path: &Path) -> Result<crate::CompiledIndicator, Vec<Diagnostic>> {
    let program = compile_program(source).map_err(|errors| {
        errors
            .iter()
            .map(|error| diagnostic(source, path, error))
            .collect::<Vec<_>>()
    })?;
    let (id, description) = bundled_header(source, path)
        .map_or_else(|| (indicator_id_for(path), None), |(id, d)| (id, d));
    let shell = shell::generate_with(&program, &id, description.as_deref());
    let mut compiled = crate::compile_with_limits(&shell, path, crate::CompileLimits::default())
        .map_err(|diagnostics| {
            diagnostics
                .into_iter()
                .map(|d| {
                    Diagnostic::error(
                        path,
                        Span::new(0, 0),
                        format!(
                            "internal error while preparing the indicator: {}",
                            d.message
                        ),
                    )
                })
                .collect::<Vec<_>>()
        })?;
    compiled.requirements.trades |= program.uses_wick;
    compiled.pine = Some(Arc::new(program));
    Ok(compiled)
}

/// Shell source generated for a Pine file (for debugging and tests).
pub fn shell_source(source: &str, path: &Path) -> Result<String, Vec<PineError>> {
    let program = compile_program(source)?;
    Ok(shell::generate(&program, &indicator_id_for(path)))
}
