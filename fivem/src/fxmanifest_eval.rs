//! Sandboxed pure-Rust Lua evaluator for dynamic FiveM `fxmanifest.lua` / `__resource.lua` files.
//!
//! Executes manifests with strictly zero I/O, zero network, and zero OS access, bounded by hard
//! instruction, recursion, string-size, table-size, and directive caps. Supports local/global
//! variables, tables, string concatenation, arithmetic, conditionals, `for` / `while` / `repeat`
//! loops, functions, `ipairs`/`pairs`, safe `table.*`/`string.*`/`math.*` helpers, and chained
//! FiveM manifest directives (`data_file 'A' 'b'`, `files { ... }`, `provide 'es_extended'`,
//! `use_experimental_fxv2_oal 'yes'`, `escrow_ignore { ... }`, `dependency '/onesync'`).

use std::collections::BTreeMap;

use crate::ResourceError;
use crate::fxmanifest::{FxDirective, FxManifest, MAX_MANIFEST_BYTES};

/// Hard cap on evaluator steps to prevent infinite loops or DoS manifests.
pub const MAX_EVAL_STEPS: usize = 50_000;
/// Hard cap on function call recursion depth.
const MAX_CALL_DEPTH: usize = 32;
/// Hard cap on parser/AST nesting depth.
const MAX_PARSE_DEPTH: usize = 64;
/// Hard cap on expression evaluation recursion depth.
const MAX_EXPR_DEPTH: usize = 64;
/// Hard cap on entries in a single Lua table.
const MAX_TABLE_ENTRIES: usize = 4_096;
/// Hard cap on total table allocations across one manifest evaluation.
const MAX_TOTAL_TABLES: usize = 2_048;
/// Hard cap on bytes in a single dynamically built string.
const MAX_STRING_BYTES: usize = 64 * 1024;
/// Hard cap on recorded directives and chained directive calls per manifest.
const MAX_DIRECTIVES: usize = 4_096;
/// Hard cap on chained calls on a single directive (`data_file 'A' 'b' ...`).
const MAX_DIRECTIVE_CHAIN_CALLS: usize = 128;
/// Hard cap on flattened string items per directive call.
const MAX_FLATTEN_ITEMS: usize = 4_096;
/// Hard cap on cumulative flattened bytes per directive call.
const MAX_FLATTEN_BYTES: usize = 512 * 1024;
/// Hard cap on visited AST/table nodes in a single `flatten_arg` traversal (stops DAG blowup).
const MAX_FLATTEN_NODES: usize = 8_192;
/// Hard cap on replacement matches in a single `string.gsub` call.
const MAX_GSUB_REPLACEMENTS: usize = 4_096;
/// Hard cap on aggregate heap bytes allocated across strings, tables, and directives (4 MiB).
const MAX_HEAP_BYTES: usize = 4 * 1024 * 1024;

/// Globals that are explicitly forbidden in `fxmanifest.lua` (fail closed with a clear error).
const FORBIDDEN_GLOBALS: &[&str] = &[
    "io",
    "os",
    "require",
    "dofile",
    "loadfile",
    "load",
    "loadstring",
    "debug",
    "package",
    "collectgarbage",
    "getfenv",
    "setfenv",
];

fn err(line: usize, msg: impl std::fmt::Display) -> ResourceError {
    ResourceError::InvalidManifest(format!("fxmanifest line {line}: {msg}"))
}

// ============================================================================
// Lexer
// ============================================================================

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Num(f64, String),
    // Keywords
    Local,
    Function,
    End,
    If,
    Then,
    ElseIf,
    Else,
    For,
    In,
    Do,
    While,
    Repeat,
    Until,
    Return,
    Break,
    And,
    Or,
    Not,
    True,
    False,
    Nil,
    // Multi-char operators
    Concat,   // ..
    Eq,       // ==
    Neq,      // ~=
    Le,       // <=
    Ge,       // >=
    FloorDiv, // //
    Dots,     // ...
    // Single-char punctuation
    Punct(char),
}

struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            src: text.as_bytes(),
            pos: 0,
            line: 1,
        }
    }

    fn peek(&self, off: usize) -> Option<u8> {
        self.src.get(self.pos + off).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.src.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
        }
        Some(b)
    }

    fn long_bracket_level(&self) -> Option<usize> {
        if self.peek(0) != Some(b'[') {
            return None;
        }
        let mut level = 0;
        while self.peek(1 + level) == Some(b'=') {
            level += 1;
        }
        (self.peek(1 + level) == Some(b'[')).then_some(level)
    }

    fn read_long_bracket(&mut self, level: usize) -> Result<String, ResourceError> {
        let start_line = self.line;
        for _ in 0..level + 2 {
            self.bump();
        }
        if self.peek(0) == Some(b'\r') {
            self.bump();
        }
        if self.peek(0) == Some(b'\n') {
            self.bump();
        }
        let mut out = Vec::new();
        while let Some(b) = self.peek(0) {
            if b == b']'
                && (0..level).all(|i| self.peek(1 + i) == Some(b'='))
                && self.peek(1 + level) == Some(b']')
            {
                for _ in 0..level + 2 {
                    self.bump();
                }
                return String::from_utf8(out)
                    .map_err(|_| err(start_line, "long string is not valid UTF-8"));
            }
            if out.len() >= MAX_STRING_BYTES {
                return Err(err(start_line, "string exceeds maximum allowed size"));
            }
            out.push(b);
            self.bump();
        }
        Err(err(start_line, "unterminated long string"))
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), ResourceError> {
        loop {
            while self.peek(0).is_some_and(|b| b.is_ascii_whitespace()) {
                self.bump();
            }
            if self.peek(0) == Some(b'-') && self.peek(1) == Some(b'-') {
                self.bump();
                self.bump();
                if let Some(level) = self.long_bracket_level() {
                    let _ = self.read_long_bracket(level)?;
                } else {
                    while let Some(b) = self.bump() {
                        if b == b'\n' {
                            break;
                        }
                    }
                }
                continue;
            }
            break;
        }
        Ok(())
    }

    fn read_quoted_string(&mut self, quote: u8) -> Result<String, ResourceError> {
        let start_line = self.line;
        self.bump();
        let mut out = String::new();
        while let Some(b) = self.bump() {
            if b == quote {
                return Ok(out);
            }
            if b == b'\n' || b == b'\r' {
                return Err(err(start_line, "unterminated string"));
            }
            if b == b'\\' {
                let Some(esc) = self.bump() else {
                    return Err(err(start_line, "unterminated escape in string"));
                };
                match esc {
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'\\' => out.push('\\'),
                    b'\'' => out.push('\''),
                    b'"' => out.push('"'),
                    b'\n' => out.push('\n'),
                    b'z' => {
                        while self.peek(0).is_some_and(|c| c.is_ascii_whitespace()) {
                            self.bump();
                        }
                    }
                    other => out.push(other as char),
                }
                if out.len() > MAX_STRING_BYTES {
                    return Err(err(start_line, "string exceeds maximum allowed size"));
                }
                continue;
            }
            // Preserve UTF-8 multi-byte sequences cleanly.
            if b < 0x80 {
                out.push(b as char);
            } else {
                let start = self.pos - 1;
                while self.peek(0).is_some_and(|c| (c & 0xC0) == 0x80) {
                    self.bump();
                }
                let slice = &self.src[start..self.pos];
                let s = std::str::from_utf8(slice)
                    .map_err(|_| err(start_line, "invalid UTF-8 in string"))?;
                out.push_str(s);
            }
            if out.len() > MAX_STRING_BYTES {
                return Err(err(start_line, "string exceeds maximum allowed size"));
            }
        }
        Err(err(start_line, "unterminated string"))
    }

    fn tokenize(mut self) -> Result<Vec<(Tok, usize)>, ResourceError> {
        let mut toks = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            let Some(b) = self.peek(0) else {
                break;
            };
            let line = self.line;
            let tok = match b {
                b'\'' | b'"' => Tok::Str(self.read_quoted_string(b)?),
                b'[' if self.long_bracket_level().is_some() => {
                    let level = self.long_bracket_level().unwrap_or(0);
                    Tok::Str(self.read_long_bracket(level)?)
                }
                b'.' => {
                    if self.peek(1) == Some(b'.') {
                        self.bump();
                        self.bump();
                        if self.peek(0) == Some(b'.') {
                            self.bump();
                            Tok::Dots
                        } else {
                            Tok::Concat
                        }
                    } else if self.peek(1).is_some_and(|c| c.is_ascii_digit()) {
                        self.read_number(line)?
                    } else {
                        self.bump();
                        Tok::Punct('.')
                    }
                }
                b'=' => {
                    self.bump();
                    if self.peek(0) == Some(b'=') {
                        self.bump();
                        Tok::Eq
                    } else {
                        Tok::Punct('=')
                    }
                }
                b'~' => {
                    self.bump();
                    if self.peek(0) == Some(b'=') {
                        self.bump();
                        Tok::Neq
                    } else {
                        Tok::Punct('~')
                    }
                }
                b'<' => {
                    self.bump();
                    if self.peek(0) == Some(b'=') {
                        self.bump();
                        Tok::Le
                    } else {
                        Tok::Punct('<')
                    }
                }
                b'>' => {
                    self.bump();
                    if self.peek(0) == Some(b'=') {
                        self.bump();
                        Tok::Ge
                    } else {
                        Tok::Punct('>')
                    }
                }
                b'/' => {
                    self.bump();
                    if self.peek(0) == Some(b'/') {
                        self.bump();
                        Tok::FloorDiv
                    } else {
                        Tok::Punct('/')
                    }
                }
                b'{' | b'}' | b'(' | b')' | b'[' | b']' | b',' | b';' | b':' | b'+' | b'-'
                | b'*' | b'%' | b'^' | b'#' => {
                    self.bump();
                    Tok::Punct(b as char)
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    let begin = self.pos;
                    while self
                        .peek(0)
                        .is_some_and(|x| x.is_ascii_alphanumeric() || x == b'_')
                    {
                        self.bump();
                    }
                    let word = String::from_utf8_lossy(&self.src[begin..self.pos]).into_owned();
                    match word.as_str() {
                        "local" => Tok::Local,
                        "function" => Tok::Function,
                        "end" => Tok::End,
                        "if" => Tok::If,
                        "then" => Tok::Then,
                        "elseif" => Tok::ElseIf,
                        "else" => Tok::Else,
                        "for" => Tok::For,
                        "in" => Tok::In,
                        "do" => Tok::Do,
                        "while" => Tok::While,
                        "repeat" => Tok::Repeat,
                        "until" => Tok::Until,
                        "return" => Tok::Return,
                        "break" => Tok::Break,
                        "and" => Tok::And,
                        "or" => Tok::Or,
                        "not" => Tok::Not,
                        "true" => Tok::True,
                        "false" => Tok::False,
                        "nil" => Tok::Nil,
                        _ => Tok::Ident(word),
                    }
                }
                c if c.is_ascii_digit() => self.read_number(line)?,
                other => {
                    return Err(err(
                        line,
                        format!("unsupported character '{}'", other as char),
                    ));
                }
            };
            toks.push((tok, line));
        }
        Ok(toks)
    }

    fn read_number(&mut self, line: usize) -> Result<Tok, ResourceError> {
        let begin = self.pos;
        if self.peek(0) == Some(b'0') && matches!(self.peek(1), Some(b'x' | b'X')) {
            self.bump();
            self.bump();
            let hex_start = self.pos;
            while self.peek(0).is_some_and(|c| c.is_ascii_hexdigit()) {
                self.bump();
            }
            let raw = String::from_utf8_lossy(&self.src[begin..self.pos]).into_owned();
            let hex = std::str::from_utf8(&self.src[hex_start..self.pos])
                .map_err(|_| err(line, "invalid hex number"))?;
            let n = u64::from_str_radix(hex, 16)
                .map_err(|_| err(line, format!("invalid hex number '{raw}'")))?;
            return Ok(Tok::Num(n as f64, raw));
        }
        while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
            self.bump();
        }
        if self.peek(0) == Some(b'.') && self.peek(1) != Some(b'.') {
            self.bump();
            while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
            }
        }
        if matches!(self.peek(0), Some(b'e' | b'E')) {
            self.bump();
            if matches!(self.peek(0), Some(b'+' | b'-')) {
                self.bump();
            }
            while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                self.bump();
            }
        }
        let raw = String::from_utf8_lossy(&self.src[begin..self.pos]).into_owned();
        let n = raw
            .parse::<f64>()
            .map_err(|_| err(line, format!("invalid number '{raw}'")))?;
        Ok(Tok::Num(n, raw))
    }
}

// ============================================================================
// AST
// ============================================================================

#[derive(Clone, Debug)]
enum Stmt {
    Local {
        names: Vec<String>,
        values: Vec<Expr>,
        line: usize,
    },
    Assign {
        targets: Vec<Expr>,
        values: Vec<Expr>,
        line: usize,
    },
    ExprCall {
        expr: Expr,
        line: usize,
    },
    If {
        branches: Vec<(Expr, Vec<Stmt>)>,
        else_block: Vec<Stmt>,
        line: usize,
    },
    ForNum {
        var: String,
        start: Expr,
        stop: Expr,
        step: Option<Expr>,
        body: Vec<Stmt>,
        line: usize,
    },
    ForIn {
        vars: Vec<String>,
        iter: Expr,
        body: Vec<Stmt>,
        line: usize,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
        line: usize,
    },
    Repeat {
        body: Vec<Stmt>,
        until: Expr,
        line: usize,
    },
    Do(Vec<Stmt>),
    Return(Vec<Expr>),
    Break,
}

#[derive(Clone, Debug)]
enum Expr {
    Nil,
    Bool(bool),
    Num(f64, String),
    Str(String),
    Var(String, usize),
    Table(Vec<TableField>, usize),
    Func {
        params: Vec<String>,
        body: Vec<Stmt>,
    },
    Index {
        target: Box<Expr>,
        key: Box<Expr>,
        line: usize,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
        line: usize,
    },
    MethodCall {
        target: Box<Expr>,
        method: String,
        args: Vec<Expr>,
        line: usize,
    },
    Unary {
        op: UnOp,
        expr: Box<Expr>,
        line: usize,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
        line: usize,
    },
}

#[derive(Clone, Debug)]
enum TableField {
    Array(Expr),
    Keyed(Expr, Expr),
}

#[derive(Clone, Copy, Debug)]
enum UnOp {
    Neg,
    Not,
    Len,
}

#[derive(Clone, Copy, Debug)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Concat,
    Eq,
    Neq,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

// ============================================================================
// Parser
// ============================================================================

struct Parser {
    toks: Vec<(Tok, usize)>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn new(toks: Vec<(Tok, usize)>) -> Self {
        Self {
            toks,
            pos: 0,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos).map(|(t, _)| t)
    }

    fn line(&self) -> usize {
        self.toks
            .get(self.pos)
            .or_else(|| self.toks.last())
            .map_or(1, |(_, l)| *l)
    }

    fn bump(&mut self) -> Option<(Tok, usize)> {
        let t = self.toks.get(self.pos).cloned()?;
        self.pos += 1;
        Some(t)
    }

    fn expect(&mut self, expected: &Tok) -> Result<usize, ResourceError> {
        let line = self.line();
        match self.bump() {
            Some((t, l)) if &t == expected => Ok(l),
            Some((t, l)) => Err(err(l, format!("expected {expected:?}, found {t:?}"))),
            None => Err(err(
                line,
                format!("unexpected end of file, expected {expected:?}"),
            )),
        }
    }

    fn expect_ident(&mut self) -> Result<(String, usize), ResourceError> {
        let line = self.line();
        match self.bump() {
            Some((Tok::Ident(s), l)) => Ok((s, l)),
            Some((t, l)) => Err(err(l, format!("expected identifier, found {t:?}"))),
            None => Err(err(line, "unexpected end of file, expected identifier")),
        }
    }

    fn enter(&mut self) -> Result<(), ResourceError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            return Err(err(self.line(), "nesting too deep"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_chunk(&mut self) -> Result<Vec<Stmt>, ResourceError> {
        let stmts = self.parse_block(&[])?;
        if let Some((t, l)) = self.toks.get(self.pos) {
            return Err(err(*l, format!("unexpected token {t:?}")));
        }
        Ok(stmts)
    }

    fn parse_block(&mut self, stop: &[Tok]) -> Result<Vec<Stmt>, ResourceError> {
        self.enter()?;
        let mut stmts = Vec::new();
        while let Some(t) = self.peek() {
            if stop.contains(t) {
                break;
            }
            if matches!(t, Tok::Punct(';')) {
                self.bump();
                continue;
            }
            stmts.push(self.parse_stmt()?);
        }
        self.leave();
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ResourceError> {
        let line = self.line();
        match self.peek().cloned() {
            Some(Tok::Local) => {
                self.bump();
                if matches!(self.peek(), Some(Tok::Function)) {
                    self.bump();
                    let (name, _) = self.expect_ident()?;
                    let func = self.parse_func_body()?;
                    return Ok(Stmt::Local {
                        names: vec![name],
                        values: vec![func],
                        line,
                    });
                }
                let mut names = vec![self.expect_ident()?.0];
                while matches!(self.peek(), Some(Tok::Punct(','))) {
                    self.bump();
                    names.push(self.expect_ident()?.0);
                }
                let values = if matches!(self.peek(), Some(Tok::Punct('='))) {
                    self.bump();
                    self.parse_expr_list()?
                } else {
                    Vec::new()
                };
                Ok(Stmt::Local {
                    names,
                    values,
                    line,
                })
            }
            Some(Tok::Function) => {
                self.bump();
                let (first, fline) = self.expect_ident()?;
                let mut target = Expr::Var(first, fline);
                let mut chain_len = 0usize;
                while matches!(self.peek(), Some(Tok::Punct('.'))) {
                    chain_len += 1;
                    if self.depth + chain_len > MAX_PARSE_DEPTH {
                        return Err(err(self.line(), "nesting too deep"));
                    }
                    self.bump();
                    let (field, kline) = self.expect_ident()?;
                    target = Expr::Index {
                        target: Box::new(target),
                        key: Box::new(Expr::Str(field)),
                        line: kline,
                    };
                }
                let func = self.parse_func_body()?;
                Ok(Stmt::Assign {
                    targets: vec![target],
                    values: vec![func],
                    line,
                })
            }
            Some(Tok::If) => {
                self.bump();
                let cond = self.parse_expr()?;
                self.expect(&Tok::Then)?;
                let mut branches =
                    vec![(cond, self.parse_block(&[Tok::ElseIf, Tok::Else, Tok::End])?)];
                while matches!(self.peek(), Some(Tok::ElseIf)) {
                    self.bump();
                    let c = self.parse_expr()?;
                    self.expect(&Tok::Then)?;
                    let b = self.parse_block(&[Tok::ElseIf, Tok::Else, Tok::End])?;
                    branches.push((c, b));
                }
                let else_block = if matches!(self.peek(), Some(Tok::Else)) {
                    self.bump();
                    self.parse_block(&[Tok::End])?
                } else {
                    Vec::new()
                };
                self.expect(&Tok::End)?;
                Ok(Stmt::If {
                    branches,
                    else_block,
                    line,
                })
            }
            Some(Tok::For) => {
                self.bump();
                let (first, _) = self.expect_ident()?;
                if matches!(self.peek(), Some(Tok::Punct('='))) {
                    self.bump();
                    let start = self.parse_expr()?;
                    self.expect(&Tok::Punct(','))?;
                    let stop = self.parse_expr()?;
                    let step = if matches!(self.peek(), Some(Tok::Punct(','))) {
                        self.bump();
                        Some(self.parse_expr()?)
                    } else {
                        None
                    };
                    self.expect(&Tok::Do)?;
                    let body = self.parse_block(&[Tok::End])?;
                    self.expect(&Tok::End)?;
                    Ok(Stmt::ForNum {
                        var: first,
                        start,
                        stop,
                        step,
                        body,
                        line,
                    })
                } else {
                    let mut vars = vec![first];
                    while matches!(self.peek(), Some(Tok::Punct(','))) {
                        self.bump();
                        vars.push(self.expect_ident()?.0);
                    }
                    self.expect(&Tok::In)?;
                    let iter = self.parse_expr()?;
                    self.expect(&Tok::Do)?;
                    let body = self.parse_block(&[Tok::End])?;
                    self.expect(&Tok::End)?;
                    Ok(Stmt::ForIn {
                        vars,
                        iter,
                        body,
                        line,
                    })
                }
            }
            Some(Tok::While) => {
                self.bump();
                let cond = self.parse_expr()?;
                self.expect(&Tok::Do)?;
                let body = self.parse_block(&[Tok::End])?;
                self.expect(&Tok::End)?;
                Ok(Stmt::While { cond, body, line })
            }
            Some(Tok::Repeat) => {
                self.bump();
                let body = self.parse_block(&[Tok::Until])?;
                self.expect(&Tok::Until)?;
                let until = self.parse_expr()?;
                Ok(Stmt::Repeat { body, until, line })
            }
            Some(Tok::Do) => {
                self.bump();
                let body = self.parse_block(&[Tok::End])?;
                self.expect(&Tok::End)?;
                Ok(Stmt::Do(body))
            }
            Some(Tok::Return) => {
                self.bump();
                let vals = match self.peek() {
                    None
                    | Some(Tok::End | Tok::Else | Tok::ElseIf | Tok::Until | Tok::Punct(';')) => {
                        Vec::new()
                    }
                    _ => self.parse_expr_list()?,
                };
                if matches!(self.peek(), Some(Tok::Punct(';'))) {
                    self.bump();
                }
                Ok(Stmt::Return(vals))
            }
            Some(Tok::Break) => {
                self.bump();
                Ok(Stmt::Break)
            }
            _ => {
                let first = self.parse_prefix_expr()?;
                if matches!(self.peek(), Some(Tok::Punct('=') | Tok::Punct(','))) {
                    let mut targets = vec![first];
                    while matches!(self.peek(), Some(Tok::Punct(','))) {
                        self.bump();
                        targets.push(self.parse_prefix_expr()?);
                    }
                    self.expect(&Tok::Punct('='))?;
                    let values = self.parse_expr_list()?;
                    for t in &targets {
                        if !matches!(t, Expr::Var(..) | Expr::Index { .. }) {
                            return Err(err(line, "invalid assignment target"));
                        }
                    }
                    Ok(Stmt::Assign {
                        targets,
                        values,
                        line,
                    })
                } else if matches!(first, Expr::Call { .. } | Expr::MethodCall { .. }) {
                    Ok(Stmt::ExprCall { expr: first, line })
                } else {
                    Err(err(line, "expected a directive call or assignment"))
                }
            }
        }
    }

    fn parse_func_body(&mut self) -> Result<Expr, ResourceError> {
        self.expect(&Tok::Punct('('))?;
        let mut params = Vec::new();
        while !matches!(self.peek(), Some(Tok::Punct(')')) | None) {
            if matches!(self.peek(), Some(Tok::Dots)) {
                self.bump();
                break;
            }
            params.push(self.expect_ident()?.0);
            if matches!(self.peek(), Some(Tok::Punct(','))) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(&Tok::Punct(')'))?;
        let body = self.parse_block(&[Tok::End])?;
        self.expect(&Tok::End)?;
        Ok(Expr::Func { params, body })
    }

    fn parse_expr_list(&mut self) -> Result<Vec<Expr>, ResourceError> {
        let mut list = vec![self.parse_expr()?];
        while matches!(self.peek(), Some(Tok::Punct(','))) {
            self.bump();
            list.push(self.parse_expr()?);
        }
        Ok(list)
    }

    fn parse_expr(&mut self) -> Result<Expr, ResourceError> {
        self.enter()?;
        let res = self.parse_or();
        self.leave();
        res
    }

    fn parse_or(&mut self) -> Result<Expr, ResourceError> {
        let mut left = self.parse_and()?;
        let mut chain = 0usize;
        while matches!(self.peek(), Some(Tok::Or)) {
            chain += 1;
            if self.depth + chain > MAX_PARSE_DEPTH {
                return Err(err(self.line(), "expression nesting too deep"));
            }
            let line = self.line();
            self.bump();
            let right = self.parse_and()?;
            left = Expr::Binary {
                op: BinOp::Or,
                left: Box::new(left),
                right: Box::new(right),
                line,
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, ResourceError> {
        let mut left = self.parse_cmp()?;
        let mut chain = 0usize;
        while matches!(self.peek(), Some(Tok::And)) {
            chain += 1;
            if self.depth + chain > MAX_PARSE_DEPTH {
                return Err(err(self.line(), "expression nesting too deep"));
            }
            let line = self.line();
            self.bump();
            let right = self.parse_cmp()?;
            left = Expr::Binary {
                op: BinOp::And,
                left: Box::new(left),
                right: Box::new(right),
                line,
            };
        }
        Ok(left)
    }

    fn parse_cmp(&mut self) -> Result<Expr, ResourceError> {
        let mut left = self.parse_concat()?;
        let mut chain = 0usize;
        loop {
            let op = match self.peek() {
                Some(Tok::Eq) => BinOp::Eq,
                Some(Tok::Neq) => BinOp::Neq,
                Some(Tok::Punct('<')) => BinOp::Lt,
                Some(Tok::Le) => BinOp::Le,
                Some(Tok::Punct('>')) => BinOp::Gt,
                Some(Tok::Ge) => BinOp::Ge,
                _ => break,
            };
            chain += 1;
            if self.depth + chain > MAX_PARSE_DEPTH {
                return Err(err(self.line(), "expression nesting too deep"));
            }
            let line = self.line();
            self.bump();
            let right = self.parse_concat()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                line,
            };
        }
        Ok(left)
    }

    fn parse_concat(&mut self) -> Result<Expr, ResourceError> {
        let left = self.parse_add()?;
        if matches!(self.peek(), Some(Tok::Concat)) {
            self.enter()?;
            let line = self.line();
            self.bump();
            let right = self.parse_concat();
            self.leave();
            Ok(Expr::Binary {
                op: BinOp::Concat,
                left: Box::new(left),
                right: Box::new(right?),
                line,
            })
        } else {
            Ok(left)
        }
    }

    fn parse_add(&mut self) -> Result<Expr, ResourceError> {
        let mut left = self.parse_mul()?;
        let mut chain = 0usize;
        loop {
            let op = match self.peek() {
                Some(Tok::Punct('+')) => BinOp::Add,
                Some(Tok::Punct('-')) => BinOp::Sub,
                _ => break,
            };
            chain += 1;
            if self.depth + chain > MAX_PARSE_DEPTH {
                return Err(err(self.line(), "expression nesting too deep"));
            }
            let line = self.line();
            self.bump();
            let right = self.parse_mul()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                line,
            };
        }
        Ok(left)
    }

    fn parse_mul(&mut self) -> Result<Expr, ResourceError> {
        let mut left = self.parse_unary()?;
        let mut chain = 0usize;
        loop {
            let op = match self.peek() {
                Some(Tok::Punct('*')) => BinOp::Mul,
                Some(Tok::Punct('/')) => BinOp::Div,
                Some(Tok::FloorDiv) => BinOp::FloorDiv,
                Some(Tok::Punct('%')) => BinOp::Mod,
                _ => break,
            };
            chain += 1;
            if self.depth + chain > MAX_PARSE_DEPTH {
                return Err(err(self.line(), "expression nesting too deep"));
            }
            let line = self.line();
            self.bump();
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
                line,
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ResourceError> {
        let line = self.line();
        match self.peek() {
            Some(Tok::Not) => {
                self.enter()?;
                self.bump();
                let expr = self.parse_unary();
                self.leave();
                Ok(Expr::Unary {
                    op: UnOp::Not,
                    expr: Box::new(expr?),
                    line,
                })
            }
            Some(Tok::Punct('-')) => {
                self.enter()?;
                self.bump();
                let expr = self.parse_unary();
                self.leave();
                Ok(Expr::Unary {
                    op: UnOp::Neg,
                    expr: Box::new(expr?),
                    line,
                })
            }
            Some(Tok::Punct('#')) => {
                self.enter()?;
                self.bump();
                let expr = self.parse_unary();
                self.leave();
                Ok(Expr::Unary {
                    op: UnOp::Len,
                    expr: Box::new(expr?),
                    line,
                })
            }
            _ => self.parse_pow(),
        }
    }

    fn parse_pow(&mut self) -> Result<Expr, ResourceError> {
        let left = self.parse_primary()?;
        if matches!(self.peek(), Some(Tok::Punct('^'))) {
            self.enter()?;
            let line = self.line();
            self.bump();
            let right = self.parse_unary();
            self.leave();
            Ok(Expr::Binary {
                op: BinOp::Pow,
                left: Box::new(left),
                right: Box::new(right?),
                line,
            })
        } else {
            Ok(left)
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, ResourceError> {
        match self.peek().cloned() {
            Some(Tok::Nil) => {
                self.bump();
                Ok(Expr::Nil)
            }
            Some(Tok::True) => {
                self.bump();
                Ok(Expr::Bool(true))
            }
            Some(Tok::False) => {
                self.bump();
                Ok(Expr::Bool(false))
            }
            Some(Tok::Num(n, raw)) => {
                self.bump();
                Ok(Expr::Num(n, raw))
            }
            Some(Tok::Str(s)) => {
                self.bump();
                Ok(Expr::Str(s))
            }
            Some(Tok::Punct('{')) => self.parse_table_ctor(),
            Some(Tok::Function) => {
                self.bump();
                self.parse_func_body()
            }
            _ => self.parse_prefix_expr(),
        }
    }

    fn parse_prefix_expr(&mut self) -> Result<Expr, ResourceError> {
        let line = self.line();
        let mut expr = match self.peek().cloned() {
            Some(Tok::Ident(name)) => {
                self.bump();
                Expr::Var(name, line)
            }
            Some(Tok::Punct('(')) => {
                self.bump();
                let inner = self.parse_expr()?;
                self.expect(&Tok::Punct(')'))?;
                inner
            }
            Some(other) => {
                return Err(err(line, format!("unexpected token {other:?}")));
            }
            None => {
                return Err(err(line, "unexpected end of file"));
            }
        };

        let mut chain = 0usize;
        loop {
            let cline = self.line();
            match self.peek().cloned() {
                Some(Tok::Punct('.')) => {
                    chain += 1;
                    if self.depth + chain > MAX_PARSE_DEPTH {
                        return Err(err(cline, "expression nesting too deep"));
                    }
                    self.bump();
                    let (field, _) = self.expect_ident()?;
                    expr = Expr::Index {
                        target: Box::new(expr),
                        key: Box::new(Expr::Str(field)),
                        line: cline,
                    };
                }
                Some(Tok::Punct('[')) => {
                    chain += 1;
                    if self.depth + chain > MAX_PARSE_DEPTH {
                        return Err(err(cline, "expression nesting too deep"));
                    }
                    self.bump();
                    let key = self.parse_expr()?;
                    self.expect(&Tok::Punct(']'))?;
                    expr = Expr::Index {
                        target: Box::new(expr),
                        key: Box::new(key),
                        line: cline,
                    };
                }
                Some(Tok::Punct(':')) => {
                    chain += 1;
                    if self.depth + chain > MAX_PARSE_DEPTH {
                        return Err(err(cline, "expression nesting too deep"));
                    }
                    self.bump();
                    let (method, _) = self.expect_ident()?;
                    let args = self.parse_call_args_expr()?;
                    expr = Expr::MethodCall {
                        target: Box::new(expr),
                        method,
                        args,
                        line: cline,
                    };
                }
                Some(Tok::Punct('(') | Tok::Punct('{') | Tok::Str(_)) => {
                    chain += 1;
                    if self.depth + chain > MAX_PARSE_DEPTH {
                        return Err(err(cline, "expression nesting too deep"));
                    }
                    let args = self.parse_call_args_expr()?;
                    expr = Expr::Call {
                        callee: Box::new(expr),
                        args,
                        line: cline,
                    };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_call_args_expr(&mut self) -> Result<Vec<Expr>, ResourceError> {
        match self.peek().cloned() {
            Some(Tok::Punct('(')) => {
                self.bump();
                let mut args = Vec::new();
                if !matches!(self.peek(), Some(Tok::Punct(')'))) {
                    args = self.parse_expr_list()?;
                }
                self.expect(&Tok::Punct(')'))?;
                Ok(args)
            }
            Some(Tok::Punct('{')) => Ok(vec![self.parse_table_ctor()?]),
            Some(Tok::Str(s)) => {
                self.bump();
                Ok(vec![Expr::Str(s)])
            }
            _ => Err(err(self.line(), "expected function arguments")),
        }
    }

    fn parse_table_ctor(&mut self) -> Result<Expr, ResourceError> {
        self.enter()?;
        let line = self.expect(&Tok::Punct('{'))?;
        let mut fields = Vec::new();
        while !matches!(self.peek(), Some(Tok::Punct('}')) | None) {
            if matches!(self.peek(), Some(Tok::Punct(',') | Tok::Punct(';'))) {
                self.bump();
                continue;
            }
            if matches!(self.peek(), Some(Tok::Punct('['))) {
                self.bump();
                let key = self.parse_expr()?;
                self.expect(&Tok::Punct(']'))?;
                self.expect(&Tok::Punct('='))?;
                let val = self.parse_expr()?;
                fields.push(TableField::Keyed(key, val));
            } else if matches!(self.peek(), Some(Tok::Ident(_)))
                && matches!(
                    self.toks.get(self.pos + 1).map(|(t, _)| t),
                    Some(Tok::Punct('='))
                )
            {
                let (k, _) = self.expect_ident()?;
                self.expect(&Tok::Punct('='))?;
                let val = self.parse_expr()?;
                fields.push(TableField::Keyed(Expr::Str(k), val));
            } else {
                let val = self.parse_expr()?;
                fields.push(TableField::Array(val));
            }
            if matches!(self.peek(), Some(Tok::Punct(',') | Tok::Punct(';'))) {
                self.bump();
            }
        }
        if !matches!(self.peek(), Some(Tok::Punct('}'))) {
            self.leave();
            return Err(ResourceError::InvalidManifest(
                "fxmanifest: unclosed '{'".to_owned(),
            ));
        }
        self.bump();
        self.leave();
        Ok(Expr::Table(fields, line))
    }
}

// ============================================================================
// Evaluator
// ============================================================================

#[derive(Clone, Debug)]
enum Val {
    Nil,
    Bool(bool),
    Num(f64, Option<String>),
    Str(String),
    Table(usize),
    Func {
        params: Vec<String>,
        body: Vec<Stmt>,
    },
    Builtin(&'static str),
    DirectiveChain(usize),
}

impl Val {
    fn truthy(&self) -> bool {
        !matches!(self, Val::Nil | Val::Bool(false))
    }

    fn type_name(&self) -> &'static str {
        match self {
            Val::Nil => "nil",
            Val::Bool(_) => "boolean",
            Val::Num(_, _) => "number",
            Val::Str(_) => "string",
            Val::Table(_) => "table",
            Val::Func { .. } | Val::Builtin(_) | Val::DirectiveChain(_) => "function",
        }
    }

    fn as_num(&self) -> Option<f64> {
        match self {
            Val::Num(n, _) => Some(*n),
            Val::Str(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    fn to_lua_string(&self) -> String {
        match self {
            Val::Nil => "nil".to_owned(),
            Val::Bool(b) => b.to_string(),
            Val::Num(n, Some(raw)) => {
                if n.is_finite() {
                    raw.clone()
                } else {
                    n.to_string()
                }
            }
            Val::Num(n, None) => {
                if n.fract() == 0.0 && n.abs() < 1e15 {
                    format!("{}", *n as i64)
                } else {
                    n.to_string()
                }
            }
            Val::Str(s) => s.clone(),
            Val::Table(id) => format!("table:{id}"),
            Val::Func { .. } | Val::Builtin(_) | Val::DirectiveChain(_) => "function".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct LuaTable {
    array: Vec<Val>,
    map: BTreeMap<String, Val>,
    /// Preserves insertion order for non-array string keys so manifest table flattening is deterministic.
    key_order: Vec<String>,
}

impl LuaTable {
    fn len_entries(&self) -> usize {
        self.array.len() + self.map.len()
    }

    fn get(&self, key: &Val) -> Val {
        match key {
            Val::Num(n, _) if n.fract() == 0.0 && *n >= 1.0 => {
                let idx = (*n as usize).saturating_sub(1);
                self.array.get(idx).cloned().unwrap_or(Val::Nil)
            }
            Val::Str(s) => self.map.get(s).cloned().unwrap_or(Val::Nil),
            _ => Val::Nil,
        }
    }

    fn set(&mut self, key: Val, val: Val, line: usize) -> Result<(), ResourceError> {
        match key {
            Val::Num(n, _) if n.fract() == 0.0 && n >= 1.0 => {
                let idx = (n as usize) - 1;
                if idx >= MAX_TABLE_ENTRIES {
                    return Err(err(line, "table index exceeds sandbox limit"));
                }
                if idx < self.array.len() {
                    self.array[idx] = val;
                } else if idx == self.array.len() {
                    if self.len_entries() >= MAX_TABLE_ENTRIES {
                        return Err(err(line, "table exceeds maximum entry limit"));
                    }
                    self.array.push(val);
                } else {
                    if self.len_entries() + (idx - self.array.len() + 1) > MAX_TABLE_ENTRIES {
                        return Err(err(line, "table exceeds maximum entry limit"));
                    }
                    self.array.resize(idx, Val::Nil);
                    self.array.push(val);
                }
                Ok(())
            }
            Val::Str(s) => {
                if matches!(val, Val::Nil) {
                    self.map.remove(&s);
                    self.key_order.retain(|k| k != &s);
                } else {
                    if !self.map.contains_key(&s) {
                        if self.len_entries() >= MAX_TABLE_ENTRIES {
                            return Err(err(line, "table exceeds maximum entry limit"));
                        }
                        self.key_order.push(s.clone());
                    }
                    self.map.insert(s, val);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn push(&mut self, val: Val, line: usize) -> Result<(), ResourceError> {
        if self.len_entries() >= MAX_TABLE_ENTRIES {
            return Err(err(line, "table exceeds maximum entry limit"));
        }
        self.array.push(val);
        Ok(())
    }
}

enum Flow {
    None,
    Break,
    Return(Vec<Val>),
}

struct Evaluator {
    steps: usize,
    call_depth: usize,
    expr_depth: usize,
    heap_bytes: usize,
    total_directive_calls: usize,
    tables: Vec<LuaTable>,
    globals: BTreeMap<String, Val>,
    scopes: Vec<BTreeMap<String, Val>>,
    directives: Vec<FxDirective>,
}

fn val_heap_size(val: &Val) -> usize {
    match val {
        Val::Str(s) => 24 + s.len(),
        Val::Num(_, Some(raw)) => 24 + raw.len(),
        _ => 16,
    }
}

impl Evaluator {
    fn new() -> Self {
        let mut ev = Self {
            steps: 0,
            call_depth: 0,
            expr_depth: 0,
            heap_bytes: 0,
            total_directive_calls: 0,
            tables: Vec::new(),
            globals: BTreeMap::new(),
            scopes: vec![BTreeMap::new()],
            directives: Vec::new(),
        };
        ev.install_builtins();
        ev
    }

    fn charge_heap(&mut self, bytes: usize, line: usize) -> Result<(), ResourceError> {
        self.heap_bytes = self.heap_bytes.saturating_add(bytes);
        if self.heap_bytes > MAX_HEAP_BYTES {
            return Err(err(
                line,
                format!("fxmanifest sandbox: heap memory limit ({MAX_HEAP_BYTES} bytes) exceeded"),
            ));
        }
        Ok(())
    }

    fn alloc_table(&mut self, line: usize) -> Result<usize, ResourceError> {
        if self.tables.len() >= MAX_TOTAL_TABLES {
            return Err(err(line, "manifest allocated too many tables"));
        }
        self.charge_heap(64, line)?;
        let id = self.tables.len();
        self.tables.push(LuaTable::default());
        Ok(id)
    }

    fn install_builtins(&mut self) {
        let table_id = self.tables.len();
        let mut t_tbl = LuaTable::default();
        for (k, b) in [
            ("insert", "table.insert"),
            ("remove", "table.remove"),
            ("concat", "table.concat"),
            ("unpack", "unpack"),
        ] {
            t_tbl.map.insert(k.to_owned(), Val::Builtin(b));
        }
        self.tables.push(t_tbl);
        self.globals
            .insert("table".to_owned(), Val::Table(table_id));

        let str_id = self.tables.len();
        let mut s_tbl = LuaTable::default();
        for (k, b) in [
            ("format", "string.format"),
            ("lower", "string.lower"),
            ("upper", "string.upper"),
            ("sub", "string.sub"),
            ("len", "string.len"),
            ("rep", "string.rep"),
            ("find", "string.find"),
            ("gsub", "string.gsub"),
        ] {
            s_tbl.map.insert(k.to_owned(), Val::Builtin(b));
        }
        self.tables.push(s_tbl);
        self.globals.insert("string".to_owned(), Val::Table(str_id));

        let math_id = self.tables.len();
        let mut m_tbl = LuaTable::default();
        for (k, b) in [
            ("floor", "math.floor"),
            ("ceil", "math.ceil"),
            ("abs", "math.abs"),
            ("min", "math.min"),
            ("max", "math.max"),
        ] {
            m_tbl.map.insert(k.to_owned(), Val::Builtin(b));
        }
        self.tables.push(m_tbl);
        self.globals.insert("math".to_owned(), Val::Table(math_id));

        for name in [
            "tostring",
            "tonumber",
            "type",
            "select",
            "unpack",
            "ipairs",
            "pairs",
            "GetCurrentResourceName",
            "GetConvar",
            "GetConvarInt",
            "IsDuplicityVersion",
        ] {
            self.globals.insert(name.to_owned(), Val::Builtin(name));
        }
    }

    fn step(&mut self, line: usize) -> Result<(), ResourceError> {
        self.steps += 1;
        if self.steps > MAX_EVAL_STEPS {
            return Err(err(
                line,
                format!("fxmanifest sandbox: instruction limit ({MAX_EVAL_STEPS}) exceeded"),
            ));
        }
        Ok(())
    }

    fn lookup(&self, name: &str) -> Option<Val> {
        for scope in self.scopes.iter().rev() {
            if let Some(v) = scope.get(name) {
                return Some(v.clone());
            }
        }
        self.globals.get(name).cloned()
    }

    fn set_var(&mut self, name: &str, val: Val) {
        for scope in self.scopes.iter_mut().rev() {
            if scope.contains_key(name) {
                scope.insert(name.to_owned(), val);
                return;
            }
        }
        self.globals.insert(name.to_owned(), val);
    }

    fn eval_block(&mut self, stmts: &[Stmt]) -> Result<Flow, ResourceError> {
        self.scopes.push(BTreeMap::new());
        let mut flow = Flow::None;
        for s in stmts {
            match self.eval_stmt(s)? {
                Flow::None => {}
                other => {
                    flow = other;
                    break;
                }
            }
        }
        self.scopes.pop();
        Ok(flow)
    }

    fn eval_stmt(&mut self, stmt: &Stmt) -> Result<Flow, ResourceError> {
        match stmt {
            Stmt::Local {
                names,
                values,
                line,
            } => {
                self.step(*line)?;
                let mut evaled = Vec::with_capacity(values.len());
                for e in values {
                    evaled.push(self.eval_expr(e)?);
                }
                if let Some(scope) = self.scopes.last_mut() {
                    for (idx, name) in names.iter().enumerate() {
                        let v = evaled.get(idx).cloned().unwrap_or(Val::Nil);
                        scope.insert(name.clone(), v);
                    }
                }
                Ok(Flow::None)
            }
            Stmt::Assign {
                targets,
                values,
                line,
            } => {
                self.step(*line)?;
                let mut evaled = Vec::with_capacity(values.len());
                for e in values {
                    evaled.push(self.eval_expr(e)?);
                }
                for (idx, target) in targets.iter().enumerate() {
                    let v = evaled.get(idx).cloned().unwrap_or(Val::Nil);
                    match target {
                        Expr::Var(name, _) => {
                            if FORBIDDEN_GLOBALS.contains(&name.as_str()) {
                                return Err(err(
                                    *line,
                                    format!("fxmanifest sandbox: '{name}' is not permitted"),
                                ));
                            }
                            self.set_var(name, v);
                        }
                        Expr::Index {
                            target: tbl_expr,
                            key: key_expr,
                            line: iline,
                        } => {
                            let tbl = self.eval_expr(tbl_expr)?;
                            let key = self.eval_expr(key_expr)?;
                            let charge = val_heap_size(&key) + val_heap_size(&v);
                            self.charge_heap(charge, *iline)?;
                            if let Val::Table(tid) = tbl {
                                if let Some(t) = self.tables.get_mut(tid) {
                                    t.set(key, v, *iline)?;
                                }
                            } else {
                                return Err(err(*iline, "attempt to index a non-table value"));
                            }
                        }
                        _ => return Err(err(*line, "invalid assignment target")),
                    }
                }
                Ok(Flow::None)
            }
            Stmt::ExprCall { expr, line } => {
                self.step(*line)?;
                let _ = self.eval_expr(expr)?;
                Ok(Flow::None)
            }
            Stmt::If {
                branches,
                else_block,
                line,
            } => {
                self.step(*line)?;
                for (cond, block) in branches {
                    if self.eval_expr(cond)?.truthy() {
                        return self.eval_block(block);
                    }
                }
                self.eval_block(else_block)
            }
            Stmt::ForNum {
                var,
                start,
                stop,
                step,
                body,
                line,
            } => {
                self.step(*line)?;
                let mut cur = self
                    .eval_expr(start)?
                    .as_num()
                    .ok_or_else(|| err(*line, "'for' initial value must be a number"))?;
                let limit = self
                    .eval_expr(stop)?
                    .as_num()
                    .ok_or_else(|| err(*line, "'for' limit must be a number"))?;
                let st = match step {
                    Some(e) => self
                        .eval_expr(e)?
                        .as_num()
                        .ok_or_else(|| err(*line, "'for' step must be a number"))?,
                    None => 1.0,
                };
                if st == 0.0 || !st.is_finite() || !cur.is_finite() || !limit.is_finite() {
                    return Err(err(*line, "'for' step must be a finite non-zero number"));
                }
                while (st > 0.0 && cur <= limit) || (st < 0.0 && cur >= limit) {
                    self.step(*line)?;
                    self.scopes.push(BTreeMap::new());
                    if let Some(scope) = self.scopes.last_mut() {
                        scope.insert(var.clone(), Val::Num(cur, None));
                    }
                    let mut broken = false;
                    let mut returned = None;
                    for s in body {
                        match self.eval_stmt(s)? {
                            Flow::None => {}
                            Flow::Break => {
                                broken = true;
                                break;
                            }
                            Flow::Return(v) => {
                                returned = Some(v);
                                break;
                            }
                        }
                    }
                    self.scopes.pop();
                    if let Some(v) = returned {
                        return Ok(Flow::Return(v));
                    }
                    if broken {
                        break;
                    }
                    cur += st;
                }
                Ok(Flow::None)
            }
            Stmt::ForIn {
                vars,
                iter,
                body,
                line,
            } => {
                self.step(*line)?;
                let pairs_list = self.eval_for_in_iter(iter, *line)?;
                for (k, v) in pairs_list {
                    self.step(*line)?;
                    self.scopes.push(BTreeMap::new());
                    if let Some(scope) = self.scopes.last_mut() {
                        if let Some(kname) = vars.first() {
                            scope.insert(kname.clone(), k);
                        }
                        if let Some(vname) = vars.get(1) {
                            scope.insert(vname.clone(), v);
                        }
                    }
                    let mut broken = false;
                    let mut returned = None;
                    for s in body {
                        match self.eval_stmt(s)? {
                            Flow::None => {}
                            Flow::Break => {
                                broken = true;
                                break;
                            }
                            Flow::Return(rv) => {
                                returned = Some(rv);
                                break;
                            }
                        }
                    }
                    self.scopes.pop();
                    if let Some(rv) = returned {
                        return Ok(Flow::Return(rv));
                    }
                    if broken {
                        break;
                    }
                }
                Ok(Flow::None)
            }
            Stmt::While { cond, body, line } => {
                while self.eval_expr(cond)?.truthy() {
                    self.step(*line)?;
                    match self.eval_block(body)? {
                        Flow::None => {}
                        Flow::Break => break,
                        Flow::Return(v) => return Ok(Flow::Return(v)),
                    }
                }
                Ok(Flow::None)
            }
            Stmt::Repeat { body, until, line } => {
                loop {
                    self.step(*line)?;
                    self.scopes.push(BTreeMap::new());
                    let mut broken = false;
                    let mut returned = None;
                    for s in body {
                        match self.eval_stmt(s)? {
                            Flow::None => {}
                            Flow::Break => {
                                broken = true;
                                break;
                            }
                            Flow::Return(v) => {
                                returned = Some(v);
                                break;
                            }
                        }
                    }
                    let done = if broken || returned.is_some() {
                        true
                    } else {
                        self.eval_expr(until)?.truthy()
                    };
                    self.scopes.pop();
                    if let Some(v) = returned {
                        return Ok(Flow::Return(v));
                    }
                    if done {
                        break;
                    }
                }
                Ok(Flow::None)
            }
            Stmt::Do(body) => self.eval_block(body),
            Stmt::Return(exprs) => {
                let mut vals = Vec::with_capacity(exprs.len());
                for e in exprs {
                    vals.push(self.eval_expr(e)?);
                }
                Ok(Flow::Return(vals))
            }
            Stmt::Break => Ok(Flow::Break),
        }
    }

    fn eval_for_in_iter(
        &mut self,
        iter: &Expr,
        line: usize,
    ) -> Result<Vec<(Val, Val)>, ResourceError> {
        if let Expr::Call { callee, args, .. } = iter
            && let Expr::Var(fname, _) = callee.as_ref()
            && (fname == "ipairs" || fname == "pairs")
        {
            let Some(arg) = args.first() else {
                return Err(err(line, format!("{fname} expects a table argument")));
            };
            let Val::Table(tid) = self.eval_expr(arg)? else {
                return Err(err(line, format!("{fname} expects a table")));
            };
            let Some(t) = self.tables.get(tid) else {
                return Ok(Vec::new());
            };
            let mut out = Vec::new();
            for (i, v) in t.array.iter().enumerate() {
                self.steps += 1;
                if self.steps > MAX_EVAL_STEPS {
                    return Err(err(
                        line,
                        format!(
                            "fxmanifest sandbox: instruction limit ({MAX_EVAL_STEPS}) exceeded"
                        ),
                    ));
                }
                if matches!(v, Val::Nil) && fname == "ipairs" {
                    break;
                }
                if !matches!(v, Val::Nil) {
                    self.heap_bytes = self.heap_bytes.saturating_add(val_heap_size(v) + 16);
                    if self.heap_bytes > MAX_HEAP_BYTES {
                        return Err(err(
                            line,
                            format!(
                                "fxmanifest sandbox: heap memory limit ({MAX_HEAP_BYTES} bytes) exceeded"
                            ),
                        ));
                    }
                    out.push((Val::Num((i + 1) as f64, None), v.clone()));
                }
            }
            if fname == "pairs" {
                for k in &t.key_order {
                    self.steps += 1;
                    if self.steps > MAX_EVAL_STEPS {
                        return Err(err(
                            line,
                            format!(
                                "fxmanifest sandbox: instruction limit ({MAX_EVAL_STEPS}) exceeded"
                            ),
                        ));
                    }
                    if let Some(v) = t.map.get(k) {
                        self.heap_bytes = self
                            .heap_bytes
                            .saturating_add(k.len() + val_heap_size(v) + 24);
                        if self.heap_bytes > MAX_HEAP_BYTES {
                            return Err(err(
                                line,
                                format!(
                                    "fxmanifest sandbox: heap memory limit ({MAX_HEAP_BYTES} bytes) exceeded"
                                ),
                            ));
                        }
                        out.push((Val::Str(k.clone()), v.clone()));
                    }
                }
            }
            return Ok(out);
        }
        Err(err(
            line,
            "generic 'for' supports ipairs(t) and pairs(t) in fxmanifest.lua",
        ))
    }

    fn eval_expr(&mut self, expr: &Expr) -> Result<Val, ResourceError> {
        if self.expr_depth >= MAX_EXPR_DEPTH {
            return Err(err(
                1,
                format!(
                    "fxmanifest sandbox: expression recursion depth ({MAX_EXPR_DEPTH}) exceeded"
                ),
            ));
        }
        self.expr_depth += 1;
        let res = self.eval_expr_inner(expr);
        self.expr_depth -= 1;
        res
    }

    fn eval_expr_inner(&mut self, expr: &Expr) -> Result<Val, ResourceError> {
        match expr {
            Expr::Nil => Ok(Val::Nil),
            Expr::Bool(b) => Ok(Val::Bool(*b)),
            Expr::Num(n, raw) => Ok(Val::Num(*n, Some(raw.clone()))),
            Expr::Str(s) => Ok(Val::Str(s.clone())),
            Expr::Var(name, line) => {
                if FORBIDDEN_GLOBALS.contains(&name.as_str()) {
                    return Err(err(
                        *line,
                        format!("fxmanifest sandbox: '{name}' is not permitted in fxmanifest.lua"),
                    ));
                }
                Ok(self.lookup(name).unwrap_or(Val::Nil))
            }
            Expr::Table(fields, line) => {
                let tid = self.alloc_table(*line)?;
                for f in fields {
                    match f {
                        TableField::Array(e) => {
                            let v = self.eval_expr(e)?;
                            self.charge_heap(val_heap_size(&v), *line)?;
                            if let Some(t) = self.tables.get_mut(tid) {
                                t.push(v, *line)?;
                            }
                        }
                        TableField::Keyed(k, e) => {
                            let kv = self.eval_expr(k)?;
                            let v = self.eval_expr(e)?;
                            self.charge_heap(val_heap_size(&kv) + val_heap_size(&v), *line)?;
                            if let Some(t) = self.tables.get_mut(tid) {
                                t.set(kv, v, *line)?;
                            }
                        }
                    }
                }
                Ok(Val::Table(tid))
            }
            Expr::Func { params, body, .. } => Ok(Val::Func {
                params: params.clone(),
                body: body.clone(),
            }),
            Expr::Index { target, key, line } => {
                self.step(*line)?;
                let tv = self.eval_expr(target)?;
                let kv = self.eval_expr(key)?;
                match tv {
                    Val::Table(tid) => Ok(self.tables.get(tid).map_or(Val::Nil, |t| t.get(&kv))),
                    _ => Err(err(*line, "attempt to index a non-table value")),
                }
            }
            Expr::MethodCall {
                target,
                method,
                args,
                line,
            } => {
                self.step(*line)?;
                let recv = self.eval_expr(target)?;
                let mut eval_args = Vec::with_capacity(args.len() + 1);
                eval_args.push(recv.clone());
                for a in args {
                    eval_args.push(self.eval_expr(a)?);
                }
                match recv {
                    Val::Str(_) => {
                        let builtin = match method.as_str() {
                            "format" => "string.format",
                            "lower" => "string.lower",
                            "upper" => "string.upper",
                            "sub" => "string.sub",
                            "len" => "string.len",
                            "rep" => "string.rep",
                            "find" => "string.find",
                            "gsub" => "string.gsub",
                            other => {
                                return Err(err(
                                    *line,
                                    format!("unsupported string method ':{other}'"),
                                ));
                            }
                        };
                        self.call_builtin(builtin, eval_args, *line)
                    }
                    Val::Table(tid) => {
                        let func = self
                            .tables
                            .get(tid)
                            .map_or(Val::Nil, |t| t.get(&Val::Str(method.clone())));
                        self.call_value(func, eval_args, *line)
                    }
                    _ => Err(err(*line, format!("cannot call method ':{method}'"))),
                }
            }
            Expr::Call { callee, args, line } => {
                self.step(*line)?;
                // Direct unknown global call => FiveM manifest directive!
                if let Expr::Var(name, vline) = callee.as_ref() {
                    if FORBIDDEN_GLOBALS.contains(&name.as_str()) {
                        return Err(err(
                            *vline,
                            format!(
                                "fxmanifest sandbox: '{name}' is not permitted in fxmanifest.lua"
                            ),
                        ));
                    }
                    if self.lookup(name).is_none() {
                        let mut eval_args = Vec::with_capacity(args.len());
                        for a in args {
                            eval_args.push(self.eval_expr(a)?);
                        }
                        return self.record_directive(name, eval_args, *vline);
                    }
                }
                let func = self.eval_expr(callee)?;
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_expr(a)?);
                }
                self.call_value(func, eval_args, *line)
            }
            Expr::Unary { op, expr, line } => {
                self.step(*line)?;
                let v = self.eval_expr(expr)?;
                match op {
                    UnOp::Not => Ok(Val::Bool(!v.truthy())),
                    UnOp::Neg => {
                        let n = v
                            .as_num()
                            .ok_or_else(|| err(*line, "unary '-' requires a number"))?;
                        Ok(Val::Num(-n, None))
                    }
                    UnOp::Len => match v {
                        Val::Str(s) => Ok(Val::Num(s.len() as f64, None)),
                        Val::Table(tid) => {
                            let len = self.tables.get(tid).map_or(0, |t| t.array.len());
                            Ok(Val::Num(len as f64, None))
                        }
                        _ => Err(err(*line, "'#' requires a string or table")),
                    },
                }
            }
            Expr::Binary {
                op,
                left,
                right,
                line,
            } => {
                self.step(*line)?;
                match op {
                    BinOp::And => {
                        let l = self.eval_expr(left)?;
                        if !l.truthy() {
                            return Ok(l);
                        }
                        self.eval_expr(right)
                    }
                    BinOp::Or => {
                        let l = self.eval_expr(left)?;
                        if l.truthy() {
                            return Ok(l);
                        }
                        self.eval_expr(right)
                    }
                    _ => {
                        let l = self.eval_expr(left)?;
                        let r = self.eval_expr(right)?;
                        self.eval_binary(*op, l, r, *line)
                    }
                }
            }
        }
    }

    fn eval_binary(
        &mut self,
        op: BinOp,
        l: Val,
        r: Val,
        line: usize,
    ) -> Result<Val, ResourceError> {
        match op {
            BinOp::Concat => {
                let ls = l.to_lua_string();
                let rs = r.to_lua_string();
                let total = ls.len().saturating_add(rs.len());
                if total > MAX_STRING_BYTES {
                    return Err(err(line, "concatenated string exceeds sandbox limit"));
                }
                self.charge_heap(total, line)?;
                Ok(Val::Str(format!("{ls}{rs}")))
            }
            BinOp::Eq => Ok(Val::Bool(vals_eq(&l, &r))),
            BinOp::Neq => Ok(Val::Bool(!vals_eq(&l, &r))),
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let cmp = match (&l, &r) {
                    (Val::Num(a, _), Val::Num(b, _)) => a.partial_cmp(b),
                    (Val::Str(a), Val::Str(b)) => Some(a.cmp(b)),
                    _ => return Err(err(line, "cannot compare incompatible values")),
                };
                let Some(ord) = cmp else {
                    return Ok(Val::Bool(false));
                };
                let res = match op {
                    BinOp::Lt => ord.is_lt(),
                    BinOp::Le => ord.is_le(),
                    BinOp::Gt => ord.is_gt(),
                    BinOp::Ge => ord.is_ge(),
                    _ => false,
                };
                Ok(Val::Bool(res))
            }
            BinOp::Add
            | BinOp::Sub
            | BinOp::Mul
            | BinOp::Div
            | BinOp::FloorDiv
            | BinOp::Mod
            | BinOp::Pow => {
                let a = l
                    .as_num()
                    .ok_or_else(|| err(line, "arithmetic requires numbers"))?;
                let b = r
                    .as_num()
                    .ok_or_else(|| err(line, "arithmetic requires numbers"))?;
                let out = match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => a / b,
                    BinOp::FloorDiv => (a / b).floor(),
                    BinOp::Mod => a - (a / b).floor() * b,
                    BinOp::Pow => a.powf(b),
                    _ => 0.0,
                };
                Ok(Val::Num(out, None))
            }
            BinOp::And | BinOp::Or => unreachable!(),
        }
    }

    fn flatten_args(&mut self, args: &[Val], line: usize) -> Result<Vec<String>, ResourceError> {
        let mut flat = Vec::new();
        let mut ctx = FlattenCtx {
            tables: &self.tables,
            out: &mut flat,
            ancestors: Vec::new(),
            visited_nodes: 0,
            total_bytes: 0,
            steps: &mut self.steps,
            heap_bytes: &mut self.heap_bytes,
            line,
        };
        for a in args {
            ctx.flatten(a, 0)?;
        }
        Ok(flat)
    }

    fn record_directive(
        &mut self,
        name: &str,
        args: Vec<Val>,
        line: usize,
    ) -> Result<Val, ResourceError> {
        if self.directives.len() >= MAX_DIRECTIVES || self.total_directive_calls >= MAX_DIRECTIVES {
            return Err(err(
                line,
                format!("fxmanifest sandbox: directive limit ({MAX_DIRECTIVES}) exceeded"),
            ));
        }
        let flat = self.flatten_args(&args, line)?;
        self.total_directive_calls += 1;
        let idx = self.directives.len();
        self.directives.push(FxDirective {
            name: name.to_owned(),
            calls: vec![flat],
            line,
        });
        Ok(Val::DirectiveChain(idx))
    }

    fn call_value(
        &mut self,
        callee: Val,
        args: Vec<Val>,
        line: usize,
    ) -> Result<Val, ResourceError> {
        match callee {
            Val::DirectiveChain(idx) => {
                if self.total_directive_calls >= MAX_DIRECTIVES {
                    return Err(err(
                        line,
                        format!("fxmanifest sandbox: directive limit ({MAX_DIRECTIVES}) exceeded"),
                    ));
                }
                if self
                    .directives
                    .get(idx)
                    .is_some_and(|d| d.calls.len() >= MAX_DIRECTIVE_CHAIN_CALLS)
                {
                    return Err(err(
                        line,
                        format!(
                            "fxmanifest sandbox: chained directive limit ({MAX_DIRECTIVE_CHAIN_CALLS}) exceeded"
                        ),
                    ));
                }
                let flat = self.flatten_args(&args, line)?;
                self.total_directive_calls += 1;
                if let Some(d) = self.directives.get_mut(idx) {
                    d.calls.push(flat);
                }
                Ok(Val::DirectiveChain(idx))
            }
            Val::Builtin(name) => self.call_builtin(name, args, line),
            Val::Func { params, body } => {
                if self.call_depth >= MAX_CALL_DEPTH {
                    return Err(err(line, "fxmanifest sandbox: call depth limit exceeded"));
                }
                self.call_depth += 1;
                self.scopes.push(BTreeMap::new());
                if let Some(scope) = self.scopes.last_mut() {
                    for (i, p) in params.iter().enumerate() {
                        scope.insert(p.clone(), args.get(i).cloned().unwrap_or(Val::Nil));
                    }
                }
                let mut ret = Val::Nil;
                for s in &body {
                    match self.eval_stmt(s)? {
                        Flow::None => {}
                        Flow::Break => break,
                        Flow::Return(vals) => {
                            ret = vals.into_iter().next().unwrap_or(Val::Nil);
                            break;
                        }
                    }
                }
                self.scopes.pop();
                self.call_depth -= 1;
                Ok(ret)
            }
            _ => Err(err(line, "attempt to call a non-function value")),
        }
    }

    fn call_builtin(
        &mut self,
        name: &str,
        args: Vec<Val>,
        line: usize,
    ) -> Result<Val, ResourceError> {
        match name {
            "tostring" => Ok(Val::Str(
                args.first()
                    .map_or_else(|| "nil".to_owned(), Val::to_lua_string),
            )),
            "tonumber" => Ok(args
                .first()
                .and_then(Val::as_num)
                .map_or(Val::Nil, |n| Val::Num(n, None))),
            "type" => Ok(Val::Str(
                args.first().map_or("nil", Val::type_name).to_owned(),
            )),
            "select" => {
                if let Some(Val::Str(s)) = args.first()
                    && s == "#"
                {
                    return Ok(Val::Num(args.len().saturating_sub(1) as f64, None));
                }
                let idx = args.first().and_then(Val::as_num).unwrap_or(1.0) as usize;
                Ok(args.get(idx).cloned().unwrap_or(Val::Nil))
            }
            "unpack" => {
                if let Some(Val::Table(tid)) = args.first() {
                    return Ok(self
                        .tables
                        .get(*tid)
                        .and_then(|t| t.array.first().cloned())
                        .unwrap_or(Val::Nil));
                }
                Ok(Val::Nil)
            }
            "GetCurrentResourceName" => Ok(Val::Str(String::new())),
            "GetConvar" => Ok(args
                .get(1)
                .cloned()
                .unwrap_or_else(|| Val::Str(String::new()))),
            "GetConvarInt" => Ok(args.get(1).cloned().unwrap_or(Val::Num(0.0, None))),
            "IsDuplicityVersion" => Ok(Val::Bool(true)),
            "table.insert" => {
                let Some(Val::Table(tid)) = args.first().cloned() else {
                    return Err(err(line, "table.insert expects a table"));
                };
                if args.len() == 2 {
                    self.charge_heap(val_heap_size(&args[1]), line)?;
                    if let Some(t) = self.tables.get_mut(tid) {
                        t.push(args[1].clone(), line)?;
                    }
                } else if args.len() >= 3 {
                    let pos = args[1].as_num().unwrap_or(1.0).max(1.0) as usize;
                    self.charge_heap(val_heap_size(&args[2]), line)?;
                    if let Some(t) = self.tables.get_mut(tid) {
                        if t.len_entries() >= MAX_TABLE_ENTRIES {
                            return Err(err(line, "table exceeds maximum entry limit"));
                        }
                        let idx = (pos - 1).min(t.array.len());
                        t.array.insert(idx, args[2].clone());
                    }
                }
                Ok(Val::Nil)
            }
            "table.remove" => {
                let Some(Val::Table(tid)) = args.first().cloned() else {
                    return Err(err(line, "table.remove expects a table"));
                };
                if let Some(t) = self.tables.get_mut(tid) {
                    if t.array.is_empty() {
                        return Ok(Val::Nil);
                    }
                    let idx = args
                        .get(1)
                        .and_then(Val::as_num)
                        .map_or(t.array.len() - 1, |n| {
                            (n.max(1.0) as usize - 1).min(t.array.len() - 1)
                        });
                    return Ok(t.array.remove(idx));
                }
                Ok(Val::Nil)
            }
            "table.concat" => {
                let Some(Val::Table(tid)) = args.first().cloned() else {
                    return Err(err(line, "table.concat expects a table"));
                };
                let sep = args.get(1).map_or_else(String::new, Val::to_lua_string);
                let mut out = String::new();
                if let Some(t) = self.tables.get(tid) {
                    for (i, v) in t.array.iter().enumerate() {
                        self.steps += 1;
                        if self.steps > MAX_EVAL_STEPS {
                            return Err(err(
                                line,
                                format!(
                                    "fxmanifest sandbox: instruction limit ({MAX_EVAL_STEPS}) exceeded"
                                ),
                            ));
                        }
                        let piece = v.to_lua_string();
                        let extra = if i > 0 {
                            sep.len().saturating_add(piece.len())
                        } else {
                            piece.len()
                        };
                        if out.len().saturating_add(extra) > MAX_STRING_BYTES {
                            return Err(err(line, "table.concat result exceeds sandbox limit"));
                        }
                        if i > 0 {
                            out.push_str(&sep);
                        }
                        out.push_str(&piece);
                    }
                }
                self.charge_heap(out.len(), line)?;
                Ok(Val::Str(out))
            }
            "string.lower" => {
                let s = args
                    .first()
                    .map_or_else(String::new, Val::to_lua_string)
                    .to_ascii_lowercase();
                self.charge_heap(s.len(), line)?;
                Ok(Val::Str(s))
            }
            "string.upper" => {
                let s = args
                    .first()
                    .map_or_else(String::new, Val::to_lua_string)
                    .to_ascii_uppercase();
                self.charge_heap(s.len(), line)?;
                Ok(Val::Str(s))
            }
            "string.len" => Ok(Val::Num(
                args.first().map_or(0, |v| v.to_lua_string().len()) as f64,
                None,
            )),
            "string.rep" => {
                let s = args.first().map_or_else(String::new, Val::to_lua_string);
                let n = args.get(1).and_then(Val::as_num).unwrap_or(0.0).max(0.0) as usize;
                let total = s.len().saturating_mul(n);
                if total > MAX_STRING_BYTES {
                    return Err(err(line, "string.rep result exceeds sandbox limit"));
                }
                self.charge_heap(total, line)?;
                Ok(Val::Str(s.repeat(n)))
            }
            "string.sub" => {
                let s = args.first().map_or_else(String::new, Val::to_lua_string);
                let bytes = s.as_bytes();
                let len = bytes.len() as isize;
                let norm = |idx: isize| -> isize {
                    if idx < 0 {
                        (len + idx + 1).max(1)
                    } else {
                        idx.max(1)
                    }
                };
                let i = norm(args.get(1).and_then(Val::as_num).unwrap_or(1.0) as isize);
                let j = args
                    .get(2)
                    .and_then(Val::as_num)
                    .map_or(len, |n| {
                        let v = n as isize;
                        if v < 0 { len + v + 1 } else { v }
                    })
                    .min(len);
                if i > j || i > len || j < 1 {
                    return Ok(Val::Str(String::new()));
                }
                let start = (i - 1) as usize;
                let end = j as usize;
                let out = String::from_utf8_lossy(&bytes[start..end]).into_owned();
                self.charge_heap(out.len(), line)?;
                Ok(Val::Str(out))
            }
            "string.find" => {
                let hay = args.first().map_or_else(String::new, Val::to_lua_string);
                let needle = args.get(1).map_or_else(String::new, Val::to_lua_string);
                Ok(hay
                    .find(&needle)
                    .map_or(Val::Nil, |idx| Val::Num((idx + 1) as f64, None)))
            }
            "string.gsub" => {
                let hay = args.first().map_or_else(String::new, Val::to_lua_string);
                let needle = args.get(1).map_or_else(String::new, Val::to_lua_string);
                let repl = args.get(2).map_or_else(String::new, Val::to_lua_string);
                let max_repl = args
                    .get(3)
                    .and_then(Val::as_num)
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .map_or(MAX_GSUB_REPLACEMENTS, |n| {
                        (n as usize).min(MAX_GSUB_REPLACEMENTS)
                    });
                if needle.is_empty() || max_repl == 0 {
                    if hay.len() > MAX_STRING_BYTES {
                        return Err(err(line, "string.gsub result exceeds sandbox limit"));
                    }
                    self.charge_heap(hay.len(), line)?;
                    return Ok(Val::Str(hay));
                }
                let mut out = String::new();
                let mut rest = hay.as_str();
                let mut replacements = 0usize;
                while let Some(pos) = rest.find(&needle) {
                    if replacements >= max_repl {
                        if args.get(3).is_none() {
                            return Err(err(line, "string.gsub replacement limit exceeded"));
                        }
                        break;
                    }
                    self.step(line)?;
                    replacements += 1;
                    let prefix = &rest[..pos];
                    let next_len = out
                        .len()
                        .saturating_add(prefix.len())
                        .saturating_add(repl.len());
                    if next_len > MAX_STRING_BYTES {
                        return Err(err(line, "string.gsub result exceeds sandbox limit"));
                    }
                    out.push_str(prefix);
                    out.push_str(&repl);
                    rest = &rest[pos + needle.len()..];
                }
                if out.len().saturating_add(rest.len()) > MAX_STRING_BYTES {
                    return Err(err(line, "string.gsub result exceeds sandbox limit"));
                }
                out.push_str(rest);
                self.charge_heap(out.len(), line)?;
                Ok(Val::Str(out))
            }
            "string.format" => {
                let fmt = args.first().map_or_else(String::new, Val::to_lua_string);
                let mut out = String::new();
                let mut chars = fmt.chars().peekable();
                let mut arg_i = 1usize;
                while let Some(c) = chars.next() {
                    if c != '%' {
                        if out.len().saturating_add(c.len_utf8()) > MAX_STRING_BYTES {
                            return Err(err(line, "string.format result exceeds sandbox limit"));
                        }
                        out.push(c);
                        continue;
                    }
                    if chars.peek() == Some(&'%') {
                        chars.next();
                        if out.len().saturating_add(1) > MAX_STRING_BYTES {
                            return Err(err(line, "string.format result exceeds sandbox limit"));
                        }
                        out.push('%');
                        continue;
                    }
                    self.step(line)?;
                    // Skip simple flags/width/precision until specifier letter.
                    while let Some(&ch) = chars.peek() {
                        if ch.is_ascii_alphabetic() {
                            break;
                        }
                        chars.next();
                    }
                    let spec = chars.next().unwrap_or('s');
                    let val = args.get(arg_i).cloned().unwrap_or(Val::Nil);
                    arg_i += 1;
                    let piece = match spec {
                        's' | 'q' => val.to_lua_string(),
                        'd' | 'i' => (val.as_num().unwrap_or(0.0) as i64).to_string(),
                        'x' => format!("{:x}", val.as_num().unwrap_or(0.0) as u64),
                        'X' => format!("{:X}", val.as_num().unwrap_or(0.0) as u64),
                        'f' | 'g' => val.as_num().unwrap_or(0.0).to_string(),
                        _ => val.to_lua_string(),
                    };
                    if out.len().saturating_add(piece.len()) > MAX_STRING_BYTES {
                        return Err(err(line, "string.format result exceeds sandbox limit"));
                    }
                    out.push_str(&piece);
                }
                self.charge_heap(out.len(), line)?;
                Ok(Val::Str(out))
            }
            "math.floor" => Ok(Val::Num(
                args.first().and_then(Val::as_num).unwrap_or(0.0).floor(),
                None,
            )),
            "math.ceil" => Ok(Val::Num(
                args.first().and_then(Val::as_num).unwrap_or(0.0).ceil(),
                None,
            )),
            "math.abs" => Ok(Val::Num(
                args.first().and_then(Val::as_num).unwrap_or(0.0).abs(),
                None,
            )),
            "math.min" => {
                let mut best = f64::INFINITY;
                for a in &args {
                    if let Some(n) = a.as_num()
                        && n < best
                    {
                        best = n;
                    }
                }
                Ok(Val::Num(if best.is_finite() { best } else { 0.0 }, None))
            }
            "math.max" => {
                let mut best = f64::NEG_INFINITY;
                for a in &args {
                    if let Some(n) = a.as_num()
                        && n > best
                    {
                        best = n;
                    }
                }
                Ok(Val::Num(if best.is_finite() { best } else { 0.0 }, None))
            }
            _ => Err(err(line, format!("unknown builtin '{name}'"))),
        }
    }
}

fn vals_eq(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Nil, Val::Nil) => true,
        (Val::Bool(x), Val::Bool(y)) => x == y,
        (Val::Num(x, _), Val::Num(y, _)) => x == y,
        (Val::Str(x), Val::Str(y)) => x == y,
        (Val::Table(x), Val::Table(y)) => x == y,
        _ => false,
    }
}

struct FlattenCtx<'a> {
    tables: &'a [LuaTable],
    out: &'a mut Vec<String>,
    ancestors: Vec<usize>,
    visited_nodes: usize,
    total_bytes: usize,
    steps: &'a mut usize,
    heap_bytes: &'a mut usize,
    line: usize,
}

impl FlattenCtx<'_> {
    fn push_str(&mut self, s: String) -> Result<(), ResourceError> {
        if self.out.len() >= MAX_FLATTEN_ITEMS {
            return Err(err(
                self.line,
                format!("fxmanifest sandbox: directive item limit ({MAX_FLATTEN_ITEMS}) exceeded"),
            ));
        }
        self.total_bytes = self.total_bytes.saturating_add(s.len());
        if self.total_bytes > MAX_FLATTEN_BYTES {
            return Err(err(
                self.line,
                format!("fxmanifest sandbox: directive byte limit ({MAX_FLATTEN_BYTES}) exceeded"),
            ));
        }
        *self.heap_bytes = self.heap_bytes.saturating_add(s.len() + 24);
        if *self.heap_bytes > MAX_HEAP_BYTES {
            return Err(err(
                self.line,
                format!("fxmanifest sandbox: heap memory limit ({MAX_HEAP_BYTES} bytes) exceeded"),
            ));
        }
        self.out.push(s);
        Ok(())
    }

    fn flatten(&mut self, val: &Val, depth: usize) -> Result<(), ResourceError> {
        if depth > 16 {
            return Err(err(self.line, "fxmanifest: table nesting too deep"));
        }
        self.visited_nodes += 1;
        if self.visited_nodes > MAX_FLATTEN_NODES {
            return Err(err(
                self.line,
                format!(
                    "fxmanifest sandbox: directive table node limit ({MAX_FLATTEN_NODES}) exceeded"
                ),
            ));
        }
        *self.steps += 1;
        if *self.steps > MAX_EVAL_STEPS {
            return Err(err(
                self.line,
                format!("fxmanifest sandbox: instruction limit ({MAX_EVAL_STEPS}) exceeded"),
            ));
        }
        match val {
            Val::Str(s) => self.push_str(s.clone())?,
            Val::Num(_, _) | Val::Bool(_) => self.push_str(val.to_lua_string())?,
            Val::Nil => {}
            Val::Table(tid) => {
                if self.ancestors.contains(tid) {
                    return Err(err(
                        self.line,
                        "fxmanifest sandbox: cyclic table in directive argument",
                    ));
                }
                self.ancestors.push(*tid);
                let mut inner_res = Ok(());
                if let Some(t) = self.tables.get(*tid) {
                    for v in &t.array {
                        if let Err(e) = self.flatten(v, depth + 1) {
                            inner_res = Err(e);
                            break;
                        }
                    }
                    if inner_res.is_ok() {
                        for k in &t.key_order {
                            if let Some(v) = t.map.get(k)
                                && let Err(e) = self.flatten(v, depth + 1)
                            {
                                inner_res = Err(e);
                                break;
                            }
                        }
                    }
                }
                self.ancestors.pop();
                inner_res?;
            }
            Val::Func { .. } | Val::Builtin(_) | Val::DirectiveChain(_) => {}
        }
        Ok(())
    }
}

/// Evaluates `fxmanifest.lua` / `__resource.lua` in a strictly sandboxed, zero-I/O,
/// instruction-capped pure-Rust Lua VM and returns the recorded [`FxManifest`] directives.
pub fn eval_fxmanifest(text: &str) -> Result<FxManifest, ResourceError> {
    if text.len() > MAX_MANIFEST_BYTES {
        return Err(ResourceError::InvalidManifest(format!(
            "fxmanifest is larger than {MAX_MANIFEST_BYTES} bytes"
        )));
    }
    let text = text.trim_start_matches('\u{FEFF}');
    let toks = Lexer::new(text).tokenize()?;
    let stmts = Parser::new(toks).parse_chunk()?;
    let mut ev = Evaluator::new();
    for s in &stmts {
        match ev.eval_stmt(s)? {
            Flow::None => {}
            Flow::Break => return Err(err(1, "break outside loop")),
            Flow::Return(_) => break,
        }
    }
    Ok(FxManifest {
        directives: ev.directives,
    })
}
