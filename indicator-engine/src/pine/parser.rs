//! Recursive-descent parser for Pine Script v5/v6.

use super::PineError;
use super::ast::*;
use super::lexer::{Tok, Token};
use crate::diagnostics::Span;

const TYPE_WORDS: [&str; 17] = [
    "int", "float", "bool", "color", "string", "line", "label", "box", "table", "linefill",
    "array", "matrix", "map", "polyline", "series", "simple", "const",
];

pub fn parse(tokens: Vec<Token>) -> Result<Block, PineError> {
    let mut parser = Parser { tokens, pos: 0 };
    parser.program()
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

type Res<T> = Result<T, PineError>;

impl Parser {
    fn peek(&self) -> &Tok {
        &self.tokens[self.pos.min(self.tokens.len() - 1)].tok
    }

    fn peek_at(&self, offset: usize) -> &Tok {
        &self.tokens[(self.pos + offset).min(self.tokens.len() - 1)].tok
    }

    fn span(&self) -> Span {
        self.tokens[self.pos.min(self.tokens.len() - 1)].span
    }

    fn prev_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    fn bump(&mut self) -> Tok {
        let tok = self.peek().clone();
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        tok
    }

    fn is_word(&self, word: &str) -> bool {
        matches!(self.peek(), Tok::Ident(w) if w == word)
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.peek(), Tok::Op(o) if *o == op)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        if self.is_op(op) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn error<T>(&self, message: impl Into<String>) -> Res<T> {
        Err(PineError::new(self.span(), message))
    }

    fn expect(&mut self, tok: Tok, what: &str) -> Res<()> {
        if *self.peek() == tok {
            self.bump();
            Ok(())
        } else {
            self.error(format!("expected {what}, found {}", describe(self.peek())))
        }
    }

    fn ident(&mut self, what: &str) -> Res<String> {
        match self.peek().clone() {
            Tok::Ident(name) => {
                self.bump();
                Ok(name)
            }
            other => self.error(format!("expected {what}, found {}", describe(&other))),
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Tok::Newline) {
            self.bump();
        }
    }

    fn program(&mut self) -> Res<Block> {
        let mut statements = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Eof => break,
                Tok::Indent => return self.error("unexpected indentation"),
                Tok::Dedent => {
                    self.bump();
                }
                _ => self.statement_line(&mut statements)?,
            }
        }
        Ok(statements)
    }

    /// One logical line: statements separated by commas, ended by a newline or a block.
    fn statement_line(&mut self, out: &mut Block) -> Res<()> {
        loop {
            let ended_block = self.statement(out)?;
            if ended_block {
                return Ok(());
            }
            match self.peek() {
                Tok::Comma => {
                    self.bump();
                }
                Tok::Newline => {
                    self.bump();
                    return Ok(());
                }
                Tok::Eof | Tok::Dedent => return Ok(()),
                other => {
                    return self.error(format!("expected end of line, found {}", describe(other)));
                }
            }
        }
    }

    fn block(&mut self) -> Res<Block> {
        if !matches!(self.peek(), Tok::Indent) {
            return self.error("expected an indented block on the next line");
        }
        self.bump();
        let mut statements = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                Tok::Indent => return self.error("unexpected indentation"),
                _ => self.statement_line(&mut statements)?,
            }
        }
        Ok(statements)
    }

    /// The body after `=>`: an indented block or a single statement on the same line.
    fn arrow_body(&mut self) -> Res<(Block, bool)> {
        if matches!(self.peek(), Tok::Newline) && matches!(self.peek_at(1), Tok::Indent) {
            self.bump();
        }
        if matches!(self.peek(), Tok::Indent) {
            return Ok((self.block()?, true));
        }
        let mut statements = Vec::new();
        let ended = self.statement(&mut statements)?;
        Ok((statements, ended))
    }

    fn ends_with_block(expr: &Expr) -> bool {
        matches!(
            expr.kind,
            ExprKind::If { .. }
                | ExprKind::Switch { .. }
                | ExprKind::For { .. }
                | ExprKind::ForIn { .. }
                | ExprKind::While { .. }
        )
    }

    /// Parse one statement. Returns true when it ended with an indented block
    /// (whose closing dedent already terminated the line).
    fn statement(&mut self, out: &mut Block) -> Res<bool> {
        let start = self.span();
        if let Tok::Ident(word) = self.peek().clone() {
            match word.as_str() {
                "break" => {
                    self.bump();
                    out.push(Stmt {
                        kind: StmtKind::Break,
                        span: start,
                    });
                    return Ok(false);
                }
                "continue" => {
                    self.bump();
                    out.push(Stmt {
                        kind: StmtKind::Continue,
                        span: start,
                    });
                    return Ok(false);
                }
                "type"
                    if matches!(self.peek_at(1), Tok::Ident(_))
                        && matches!(self.peek_at(2), Tok::Indent) =>
                {
                    self.bump();
                    let name = self.ident("a type name")?;
                    let fields = self.type_fields()?;
                    out.push(Stmt {
                        kind: StmtKind::TypeDef { name, fields },
                        span: Span::new(start.start, self.prev_span().end),
                    });
                    return Ok(true);
                }
                "enum"
                    if matches!(self.peek_at(1), Tok::Ident(_))
                        && matches!(self.peek_at(2), Tok::Indent) =>
                {
                    self.bump();
                    let name = self.ident("an enum name")?;
                    let members = self.enum_members()?;
                    out.push(Stmt {
                        kind: StmtKind::EnumDef { name, members },
                        span: Span::new(start.start, self.prev_span().end),
                    });
                    return Ok(true);
                }
                "method"
                    if matches!(self.peek_at(1), Tok::Ident(_))
                        && matches!(self.peek_at(2), Tok::LParen) =>
                {
                    self.bump();
                    let name = self.ident("a method name")?;
                    let params = self.params()?;
                    self.expect(Tok::Op("=>"), "'=>'")?;
                    let (body, ended) = self.arrow_body()?;
                    out.push(Stmt {
                        span: Span::new(start.start, self.prev_span().end),
                        kind: StmtKind::FuncDef {
                            name,
                            params,
                            body,
                            method: true,
                        },
                    });
                    return Ok(ended);
                }
                "import" | "export" if self.unsupported_head(&word) => {
                    let ended = self.skip_statement()?;
                    let feature = match word.as_str() {
                        "import" => {
                            "library imports (`import`): paste the library's functions into the script instead"
                        }
                        _ => "library exports (`export`)",
                    };
                    out.push(Stmt {
                        kind: StmtKind::Unsupported(feature.to_owned()),
                        span: Span::new(start.start, self.prev_span().end),
                    });
                    return Ok(ended);
                }
                "var" | "varip" => {
                    self.bump();
                    let mode = if word == "var" {
                        DeclMode::Var
                    } else {
                        DeclMode::Varip
                    };
                    return self.declaration(out, mode, start);
                }
                _ => {}
            }
        }
        if matches!(self.peek(), Tok::LBracket) && self.tuple_decl_ahead() {
            self.bump();
            let mut names = vec![self.ident("a variable name")?];
            while matches!(self.peek(), Tok::Comma) {
                self.bump();
                names.push(self.ident("a variable name")?);
            }
            self.expect(Tok::RBracket, "']'")?;
            self.expect(Tok::Op("="), "'='")?;
            let value = self.expression()?;
            let ended = Self::ends_with_block(&value);
            out.push(Stmt {
                span: Span::new(start.start, value.span.end),
                kind: StmtKind::TupleDecl { names, value },
            });
            return Ok(ended);
        }
        if let Tok::Ident(name) = self.peek().clone()
            && matches!(self.peek_at(1), Tok::LParen)
            && self.function_def_ahead()
        {
            self.bump();
            let params = self.params()?;
            self.expect(Tok::Op("=>"), "'=>'")?;
            let (body, ended) = self.arrow_body()?;
            out.push(Stmt {
                span: Span::new(start.start, self.prev_span().end),
                kind: StmtKind::FuncDef {
                    name,
                    params,
                    body,
                    method: false,
                },
            });
            return Ok(ended);
        }
        if self.typed_decl_ahead() {
            return self.declaration(out, DeclMode::Plain, start);
        }
        if let Tok::Ident(name) = self.peek().clone() {
            let op = match self.peek_at(1) {
                Tok::Op(":=") => Some(AssignOp::Set),
                Tok::Op("+=") => Some(AssignOp::Add),
                Tok::Op("-=") => Some(AssignOp::Sub),
                Tok::Op("*=") => Some(AssignOp::Mul),
                Tok::Op("/=") => Some(AssignOp::Div),
                Tok::Op("%=") => Some(AssignOp::Mod),
                _ => None,
            };
            if let Some(op) = op {
                self.bump();
                self.bump();
                let value = self.expression()?;
                let ended = Self::ends_with_block(&value);
                out.push(Stmt {
                    span: Span::new(start.start, value.span.end),
                    kind: StmtKind::Assign { name, op, value },
                });
                return Ok(ended);
            }
            if matches!(self.peek_at(1), Tok::Op("=")) {
                self.bump();
                self.bump();
                let value = self.expression()?;
                let ended = Self::ends_with_block(&value);
                out.push(Stmt {
                    span: Span::new(start.start, value.span.end),
                    kind: StmtKind::Decl {
                        mode: DeclMode::Plain,
                        ty: None,
                        name,
                        value,
                    },
                });
                return Ok(ended);
            }
        }
        let expr = self.expression()?;
        if matches!(
            self.peek(),
            Tok::Op(":=" | "+=" | "-=" | "*=" | "/=" | "%=")
        ) {
            let op = match self.bump() {
                Tok::Op("+=") => AssignOp::Add,
                Tok::Op("-=") => AssignOp::Sub,
                Tok::Op("*=") => AssignOp::Mul,
                Tok::Op("/=") => AssignOp::Div,
                Tok::Op("%=") => AssignOp::Mod,
                _ => AssignOp::Set,
            };
            let value = self.expression()?;
            let ended = Self::ends_with_block(&value);
            out.push(Stmt {
                span: Span::new(start.start, value.span.end),
                kind: StmtKind::AssignTarget {
                    target: expr,
                    op,
                    value,
                },
            });
            return Ok(ended);
        }
        let ended = Self::ends_with_block(&expr);
        out.push(Stmt {
            span: expr.span,
            kind: StmtKind::Expr(expr),
        });
        Ok(ended)
    }

    fn unsupported_head(&self, word: &str) -> bool {
        match word {
            "import" | "export" => matches!(self.peek_at(1), Tok::Ident(_)),
            _ => false,
        }
    }

    /// The indented field lines of a `type`: `[varip] type name [= default]`.
    fn type_fields(&mut self) -> Res<Vec<FieldDef>> {
        self.expect(Tok::Indent, "the type's fields on indented lines")?;
        let mut fields = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                _ => {}
            }
            if self.is_word("varip") {
                self.bump();
            }
            let ty = self.type_annotation()?.unwrap_or_default();
            let name = self.ident("a field name")?;
            let default = if self.eat_op("=") {
                Some(self.expression()?)
            } else {
                None
            };
            fields.push(FieldDef { ty, name, default });
            match self.peek() {
                Tok::Newline => {
                    self.bump();
                }
                Tok::Dedent | Tok::Eof => {}
                other => {
                    return self.error(format!("expected end of field, found {}", describe(other)));
                }
            }
        }
        Ok(fields)
    }

    fn enum_members(&mut self) -> Res<Vec<(String, Option<String>)>> {
        self.expect(Tok::Indent, "the enum's members on indented lines")?;
        let mut members = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                _ => {}
            }
            let name = self.ident("an enum member")?;
            let title = if self.eat_op("=") {
                match self.bump() {
                    Tok::Str(text) => Some(text),
                    _ => return self.error("an enum member's title must be a string"),
                }
            } else {
                None
            };
            members.push((name, title));
            if matches!(self.peek(), Tok::Newline) {
                self.bump();
            }
        }
        Ok(members)
    }

    /// Skip the rest of a statement, including an indented block that follows it.
    fn skip_statement(&mut self) -> Res<bool> {
        let mut depth = 0i32;
        loop {
            match self.peek() {
                Tok::Eof => return Ok(false),
                Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RParen | Tok::RBracket => depth -= 1,
                Tok::Newline if depth <= 0 => {
                    if matches!(self.peek_at(1), Tok::Indent) {
                        self.bump();
                        self.skip_block();
                        return Ok(true);
                    }
                    return Ok(false);
                }
                Tok::Indent if depth <= 0 => {
                    self.skip_block();
                    return Ok(true);
                }
                Tok::Dedent if depth <= 0 => return Ok(false),
                _ => {}
            }
            self.bump();
        }
    }

    fn skip_block(&mut self) {
        let mut level = 0;
        loop {
            match self.bump() {
                Tok::Indent => level += 1,
                Tok::Dedent => {
                    level -= 1;
                    if level <= 0 {
                        return;
                    }
                }
                Tok::Eof => return,
                _ => {}
            }
        }
    }

    fn matching_close(&self, open_offset: usize) -> Option<usize> {
        let mut depth = 0i32;
        let mut offset = open_offset;
        loop {
            match self.peek_at(offset) {
                Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RParen | Tok::RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(offset);
                    }
                }
                Tok::Eof | Tok::Newline | Tok::Indent | Tok::Dedent => return None,
                _ => {}
            }
            offset += 1;
        }
    }

    fn tuple_decl_ahead(&self) -> bool {
        self.matching_close(0)
            .is_some_and(|close| matches!(self.peek_at(close + 1), Tok::Op("=")))
    }

    fn function_def_ahead(&self) -> bool {
        self.matching_close(1)
            .is_some_and(|close| matches!(self.peek_at(close + 1), Tok::Op("=>")))
    }

    /// `[qualifier] type[<...>|[]] name =` (also a user type: `Name name =`).
    fn typed_decl_ahead(&self) -> bool {
        let mut offset = 0;
        let Tok::Ident(first) = self.peek_at(0) else {
            return false;
        };
        if matches!(
            first.as_str(),
            "for" | "if" | "while" | "switch" | "else" | "not" | "and" | "or" | "return"
        ) {
            return false;
        }
        if matches!(first.as_str(), "series" | "simple" | "const") {
            offset += 1;
        }
        let Tok::Ident(_) = self.peek_at(offset) else {
            return false;
        };
        offset += 1;
        // dotted type such as chart.point
        while matches!(self.peek_at(offset), Tok::Dot)
            && matches!(self.peek_at(offset + 1), Tok::Ident(_))
        {
            offset += 2;
        }
        if matches!(self.peek_at(offset), Tok::Op("<")) {
            let mut depth = 0;
            loop {
                match self.peek_at(offset) {
                    Tok::Op("<") => depth += 1,
                    Tok::Op(">") => {
                        depth -= 1;
                        if depth == 0 {
                            offset += 1;
                            break;
                        }
                    }
                    Tok::Ident(_) | Tok::Comma | Tok::Dot => {}
                    _ => return false,
                }
                offset += 1;
            }
        } else if matches!(self.peek_at(offset), Tok::LBracket)
            && matches!(self.peek_at(offset + 1), Tok::RBracket)
        {
            offset += 2;
        }
        matches!(self.peek_at(offset), Tok::Ident(_))
            && matches!(self.peek_at(offset + 1), Tok::Op("="))
    }

    fn type_annotation(&mut self) -> Res<Option<String>> {
        // after `var`: either `name =` or a type first
        if matches!(self.peek(), Tok::Ident(_)) && matches!(self.peek_at(1), Tok::Op("=")) {
            return Ok(None);
        }
        let mut ty = String::new();
        if let Tok::Ident(word) = self.peek().clone()
            && matches!(word.as_str(), "series" | "simple" | "const")
        {
            self.bump();
        }
        ty.push_str(&self.ident("a type")?);
        while matches!(self.peek(), Tok::Dot) {
            self.bump();
            ty.push('.');
            ty.push_str(&self.ident("a type")?);
        }
        if self.is_op("<") {
            let mut depth = 0;
            loop {
                match self.bump() {
                    Tok::Op("<") => {
                        depth += 1;
                        ty.push('<');
                    }
                    Tok::Op(">") => {
                        depth -= 1;
                        ty.push('>');
                        if depth == 0 {
                            break;
                        }
                    }
                    Tok::Ident(word) => ty.push_str(&word),
                    Tok::Comma => ty.push(','),
                    Tok::Dot => ty.push('.'),
                    _ => return self.error("malformed type"),
                }
            }
        } else if matches!(self.peek(), Tok::LBracket) && matches!(self.peek_at(1), Tok::RBracket) {
            self.bump();
            self.bump();
            ty.push_str("[]");
        }
        Ok(Some(ty))
    }

    fn declaration(&mut self, out: &mut Block, mode: DeclMode, start: Span) -> Res<bool> {
        let ty = self.type_annotation()?;
        let name = self.ident("a variable name")?;
        self.expect(Tok::Op("="), "'='")?;
        let value = self.expression()?;
        let ended = Self::ends_with_block(&value);
        out.push(Stmt {
            span: Span::new(start.start, value.span.end),
            kind: StmtKind::Decl {
                mode,
                ty,
                name,
                value,
            },
        });
        Ok(ended)
    }

    fn params(&mut self) -> Res<Vec<Param>> {
        self.expect(Tok::LParen, "'('")?;
        let mut params = Vec::new();
        while !matches!(self.peek(), Tok::RParen) {
            // type words, then the name: `simple int len`, `array<float> a`, `chart.point p`, `float[] xs`
            let mut parts: Vec<String> = Vec::new();
            let mut depth = 0i32;
            loop {
                match self.peek().clone() {
                    Tok::Ident(word) => {
                        self.bump();
                        parts.push(word);
                    }
                    Tok::Op("<") => {
                        self.bump();
                        depth += 1;
                        parts.push("<".to_owned());
                    }
                    Tok::Op(">") => {
                        self.bump();
                        depth -= 1;
                        parts.push(">".to_owned());
                    }
                    Tok::Comma if depth > 0 => {
                        self.bump();
                        parts.push(",".to_owned());
                    }
                    Tok::Dot => {
                        self.bump();
                        parts.push(".".to_owned());
                    }
                    Tok::LBracket if matches!(self.peek_at(1), Tok::RBracket) => {
                        self.bump();
                        self.bump();
                        parts.push("[]".to_owned());
                    }
                    _ => break,
                }
            }
            let Some(name) = parts.pop() else {
                return self.error("expected a parameter name");
            };
            let mut text = String::new();
            for part in parts
                .iter()
                .filter(|w| !matches!(w.as_str(), "series" | "simple" | "const"))
            {
                let word = part
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_');
                if word
                    && text
                        .chars()
                        .last()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_')
                {
                    text.push(' ');
                }
                text.push_str(part);
            }
            let ty = (!text.is_empty()).then_some(text);
            let default = if self.eat_op("=") {
                Some(self.expression()?)
            } else {
                None
            };
            params.push(Param { name, default, ty });
            if matches!(self.peek(), Tok::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(Tok::RParen, "')'")?;
        Ok(params)
    }

    // ----- expressions -----

    pub fn expression(&mut self) -> Res<Expr> {
        self.ternary()
    }

    fn ternary(&mut self) -> Res<Expr> {
        let cond = self.binary(0)?;
        if Self::ends_with_block(&cond) {
            return Ok(cond);
        }
        if self.eat_op("?") {
            let then = self.ternary()?;
            if !self.eat_op(":") {
                return self.error("expected ':' in conditional expression");
            }
            let otherwise = self.ternary()?;
            let span = Span::new(cond.span.start, otherwise.span.end);
            return Ok(Expr {
                kind: ExprKind::Ternary(Box::new(cond), Box::new(then), Box::new(otherwise)),
                span,
            });
        }
        Ok(cond)
    }

    fn binary_op(&self, level: u8) -> Option<BinOp> {
        match (level, self.peek()) {
            (0, Tok::Ident(w)) if w == "or" => Some(BinOp::Or),
            (1, Tok::Ident(w)) if w == "and" => Some(BinOp::And),
            (2, Tok::Op("==")) => Some(BinOp::Eq),
            (2, Tok::Op("!=")) => Some(BinOp::Ne),
            (3, Tok::Op("<")) => Some(BinOp::Lt),
            (3, Tok::Op("<=")) => Some(BinOp::Le),
            (3, Tok::Op(">")) => Some(BinOp::Gt),
            (3, Tok::Op(">=")) => Some(BinOp::Ge),
            (4, Tok::Op("+")) => Some(BinOp::Add),
            (4, Tok::Op("-")) => Some(BinOp::Sub),
            (5, Tok::Op("*")) => Some(BinOp::Mul),
            (5, Tok::Op("/")) => Some(BinOp::Div),
            (5, Tok::Op("%")) => Some(BinOp::Mod),
            _ => None,
        }
    }

    fn binary(&mut self, level: u8) -> Res<Expr> {
        if level > 5 {
            return self.unary();
        }
        let mut left = self.binary(level + 1)?;
        if Self::ends_with_block(&left) {
            return Ok(left);
        }
        while let Some(op) = self.binary_op(level) {
            self.bump();
            let right = self.binary(level + 1)?;
            let span = Span::new(left.span.start, right.span.end);
            left = Expr {
                kind: ExprKind::Binary(op, Box::new(left), Box::new(right)),
                span,
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Res<Expr> {
        let start = self.span();
        let op = match self.peek() {
            Tok::Op("-") => Some(UnOp::Neg),
            Tok::Op("+") => Some(UnOp::Plus),
            Tok::Op("!") => Some(UnOp::Not),
            Tok::Ident(w) if w == "not" => Some(UnOp::Not),
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            let operand = self.unary()?;
            let span = Span::new(start.start, operand.span.end);
            return Ok(Expr {
                kind: ExprKind::Unary(op, Box::new(operand)),
                span,
            });
        }
        self.postfix()
    }

    fn generic_ahead(&self) -> bool {
        matches!(self.peek(), Tok::Op("<")) && matches!(self.peek_at(1), Tok::Ident(_)) && {
            let mut offset = 2;
            while matches!(self.peek_at(offset), Tok::Comma | Tok::Ident(_) | Tok::Dot) {
                offset += 1;
            }
            matches!(self.peek_at(offset), Tok::Op(">"))
                && matches!(self.peek_at(offset + 1), Tok::LParen)
        }
    }

    fn postfix(&mut self) -> Res<Expr> {
        let mut expr = self.primary()?;
        if Self::ends_with_block(&expr) {
            return Ok(expr);
        }
        loop {
            match self.peek() {
                Tok::LBracket => {
                    self.bump();
                    let index = self.expression()?;
                    self.expect(Tok::RBracket, "']'")?;
                    let span = Span::new(expr.span.start, self.prev_span().end);
                    expr = Expr {
                        kind: ExprKind::Index(Box::new(expr), Box::new(index)),
                        span,
                    };
                }
                Tok::Dot => {
                    self.bump();
                    let field = self.ident("a field name")?;
                    let span = Span::new(expr.span.start, self.prev_span().end);
                    if !matches!(expr.kind, ExprKind::Name(_)) && matches!(self.peek(), Tok::LParen)
                    {
                        let args = self.call_args()?;
                        let span = Span::new(expr.span.start, self.prev_span().end);
                        expr = Expr {
                            kind: ExprKind::MethodCall {
                                recv: Box::new(expr),
                                name: field,
                                args,
                            },
                            span,
                        };
                        continue;
                    }
                    expr = match expr.kind {
                        ExprKind::Name(name) => Expr {
                            kind: ExprKind::Name(format!("{name}.{field}")),
                            span,
                        },
                        other => Expr {
                            kind: ExprKind::Member(
                                Box::new(Expr {
                                    kind: other,
                                    span: expr.span,
                                }),
                                field,
                            ),
                            span,
                        },
                    };
                }
                Tok::Op("<") if matches!(expr.kind, ExprKind::Name(_)) && self.generic_ahead() => {
                    self.bump();
                    let mut generic = String::new();
                    while !self.is_op(">") {
                        match self.bump() {
                            Tok::Ident(word) => generic.push_str(&word),
                            Tok::Comma => generic.push(','),
                            Tok::Dot => generic.push('.'),
                            _ => return self.error("malformed type argument"),
                        }
                    }
                    self.bump();
                    let ExprKind::Name(callee) = expr.kind.clone() else {
                        unreachable!()
                    };
                    let args = self.call_args()?;
                    let span = Span::new(expr.span.start, self.prev_span().end);
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee,
                            generic: Some(generic),
                            args,
                        },
                        span,
                    };
                }
                Tok::LParen => {
                    let ExprKind::Name(callee) = expr.kind.clone() else {
                        return self.error("only named functions can be called");
                    };
                    let args = self.call_args()?;
                    let span = Span::new(expr.span.start, self.prev_span().end);
                    expr = Expr {
                        kind: ExprKind::Call {
                            callee,
                            generic: None,
                            args,
                        },
                        span,
                    };
                }
                _ => return Ok(expr),
            }
        }
    }

    fn call_args(&mut self) -> Res<Vec<Arg>> {
        self.expect(Tok::LParen, "'('")?;
        let mut args = Vec::new();
        while !matches!(self.peek(), Tok::RParen) {
            let name = if let Tok::Ident(name) = self.peek().clone()
                && matches!(self.peek_at(1), Tok::Op("="))
            {
                self.bump();
                self.bump();
                Some(name)
            } else {
                None
            };
            let value = self.expression()?;
            args.push(Arg { name, value });
            if matches!(self.peek(), Tok::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(Tok::RParen, "')'")?;
        Ok(args)
    }

    fn primary(&mut self) -> Res<Expr> {
        let start = self.span();
        let tok = self.peek().clone();
        let simple = |kind| Ok(Expr { kind, span: start });
        match tok {
            Tok::Int(value) => {
                self.bump();
                simple(ExprKind::Int(value))
            }
            Tok::Float(value) => {
                self.bump();
                simple(ExprKind::Float(value))
            }
            Tok::Str(value) => {
                self.bump();
                simple(ExprKind::Str(value))
            }
            Tok::Color(value) => {
                self.bump();
                simple(ExprKind::Color(value))
            }
            Tok::LParen => {
                self.bump();
                let inner = self.expression()?;
                self.expect(Tok::RParen, "')'")?;
                Ok(Expr {
                    kind: inner.kind,
                    span: Span::new(start.start, self.prev_span().end),
                })
            }
            Tok::LBracket => {
                self.bump();
                let mut items = Vec::new();
                while !matches!(self.peek(), Tok::RBracket) {
                    items.push(self.expression()?);
                    if matches!(self.peek(), Tok::Comma) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(Tok::RBracket, "']'")?;
                Ok(Expr {
                    kind: ExprKind::Tuple(items),
                    span: Span::new(start.start, self.prev_span().end),
                })
            }
            Tok::Ident(word) => match word.as_str() {
                "true" => {
                    self.bump();
                    simple(ExprKind::Bool(true))
                }
                "false" => {
                    self.bump();
                    simple(ExprKind::Bool(false))
                }
                "if" => self.if_expr(),
                "switch" => self.switch_expr(),
                "for" => self.for_expr(),
                "while" => {
                    self.bump();
                    let cond = self.expression()?;
                    let body = self.block()?;
                    Ok(Expr {
                        kind: ExprKind::While {
                            cond: Box::new(cond),
                            body,
                        },
                        span: Span::new(start.start, self.prev_span().end),
                    })
                }
                _ => {
                    self.bump();
                    simple(ExprKind::Name(word))
                }
            },
            other => self.error(format!(
                "expected an expression, found {}",
                describe(&other)
            )),
        }
    }

    fn if_expr(&mut self) -> Res<Expr> {
        let start = self.span();
        self.bump();
        let cond = self.expression()?;
        let then = self.block()?;
        let otherwise = if self.is_word("else") {
            let else_span = self.span();
            self.bump();
            if self.is_word("if") {
                let nested = self.if_expr()?;
                Some(vec![Stmt {
                    span: Span::new(else_span.start, nested.span.end),
                    kind: StmtKind::Expr(nested),
                }])
            } else {
                Some(self.block()?)
            }
        } else {
            None
        };
        Ok(Expr {
            kind: ExprKind::If {
                cond: Box::new(cond),
                then,
                otherwise,
            },
            span: Span::new(start.start, self.prev_span().end),
        })
    }

    fn switch_expr(&mut self) -> Res<Expr> {
        let start = self.span();
        self.bump();
        let subject = if matches!(self.peek(), Tok::Indent) {
            None
        } else {
            Some(Box::new(self.expression()?))
        };
        if !matches!(self.peek(), Tok::Indent) {
            return self.error("expected switch cases on the following indented lines");
        }
        self.bump();
        let mut cases = Vec::new();
        loop {
            self.skip_newlines();
            match self.peek() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                _ => {}
            }
            let value = if self.eat_op("=>") {
                None
            } else {
                let value = self.expression()?;
                self.expect(Tok::Op("=>"), "'=>'")?;
                Some(value)
            };
            let (body, ended) = self.arrow_body()?;
            cases.push(SwitchCase { value, body });
            if !ended {
                match self.peek() {
                    Tok::Newline => {
                        self.bump();
                    }
                    Tok::Dedent | Tok::Eof => {}
                    other => {
                        return self
                            .error(format!("expected end of case, found {}", describe(other)));
                    }
                }
            }
        }
        Ok(Expr {
            kind: ExprKind::Switch { subject, cases },
            span: Span::new(start.start, self.prev_span().end),
        })
    }

    fn for_expr(&mut self) -> Res<Expr> {
        let start = self.span();
        self.bump();
        if matches!(self.peek(), Tok::LBracket) {
            self.bump();
            let index = self.ident("an index variable")?;
            self.expect(Tok::Comma, "','")?;
            let item = self.ident("an item variable")?;
            self.expect(Tok::RBracket, "']'")?;
            if !self.is_word("in") {
                return self.error("expected 'in'");
            }
            self.bump();
            let iterable = self.expression()?;
            let body = self.block()?;
            return Ok(Expr {
                kind: ExprKind::ForIn {
                    index: Some(index),
                    item,
                    iterable: Box::new(iterable),
                    body,
                },
                span: Span::new(start.start, self.prev_span().end),
            });
        }
        let var = self.ident("a loop variable")?;
        if self.is_word("in") {
            self.bump();
            let iterable = self.expression()?;
            let body = self.block()?;
            return Ok(Expr {
                kind: ExprKind::ForIn {
                    index: None,
                    item: var,
                    iterable: Box::new(iterable),
                    body,
                },
                span: Span::new(start.start, self.prev_span().end),
            });
        }
        self.expect(Tok::Op("="), "'='")?;
        let from = self.expression()?;
        if !self.is_word("to") {
            return self.error("expected 'to' in for loop");
        }
        self.bump();
        let to = self.expression()?;
        let step = if self.is_word("by") {
            self.bump();
            Some(Box::new(self.expression()?))
        } else {
            None
        };
        let body = self.block()?;
        Ok(Expr {
            kind: ExprKind::For {
                var,
                from: Box::new(from),
                to: Box::new(to),
                step,
                body,
            },
            span: Span::new(start.start, self.prev_span().end),
        })
    }
}

fn describe(tok: &Tok) -> String {
    match tok {
        Tok::Int(v) => format!("number {v}"),
        Tok::Float(v) => format!("number {v}"),
        Tok::Str(s) => format!("string \"{s}\""),
        Tok::Color(_) => "a colour".to_owned(),
        Tok::Ident(w) => format!("'{w}'"),
        Tok::Op(op) => format!("'{op}'"),
        Tok::LParen => "'('".to_owned(),
        Tok::RParen => "')'".to_owned(),
        Tok::LBracket => "'['".to_owned(),
        Tok::RBracket => "']'".to_owned(),
        Tok::Comma => "','".to_owned(),
        Tok::Dot => "'.'".to_owned(),
        Tok::Newline => "end of line".to_owned(),
        Tok::Indent => "an indented line".to_owned(),
        Tok::Dedent => "end of block".to_owned(),
        Tok::Eof => "end of script".to_owned(),
    }
}

#[allow(dead_code)]
pub(crate) fn is_type_word(word: &str) -> bool {
    TYPE_WORDS.contains(&word)
}
