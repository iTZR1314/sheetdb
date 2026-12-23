//! 精简电子表格公式词法与语法解析器（支持结构化引用与核心业务函数）。

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FormulaError {
    #[error("公式词法错误（位置 {pos}）：{msg}")]
    Lex { pos: usize, msg: String },
    #[error("公式语法错误（位置 {pos}）：{msg}")]
    Parse { pos: usize, msg: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Literal {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Concat,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Expr {
    Literal(Literal),
    /// 当前行字段引用：`[@col]`
    RowCol(String),
    /// 更新前原行字段引用：`OLD.col`
    OldCol(String),
    /// 跨表列引用：`Table[col]`
    TableCol { table: String, col: String },
    Unary { op: UnaryOp, expr: Box<Expr> },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// 函数调用（函数名统一转大写，如 `XLOOKUP`、`SUMIFS`、`IF`）。
    Call { name: String, args: Vec<Expr> },
}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Ident(String),
    RowCol(String),
    OldCol(String),
    TableCol { table: String, col: String },
    LParen,
    RParen,
    Comma,
    Plus,
    Minus,
    Star,
    Slash,
    Amp,
    Eq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    pos: usize,
}

fn lex(input: &str) -> Result<Vec<Token>, FormulaError> {
    let raw = input.trim();
    let s = raw.strip_prefix('=').unwrap_or(raw);
    let bytes = s.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();

    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        match ch {
            '(' => {
                tokens.push(Token { kind: TokenKind::LParen, pos: start });
                i += 1;
            }
            ')' => {
                tokens.push(Token { kind: TokenKind::RParen, pos: start });
                i += 1;
            }
            ',' => {
                tokens.push(Token { kind: TokenKind::Comma, pos: start });
                i += 1;
            }
            '+' => {
                tokens.push(Token { kind: TokenKind::Plus, pos: start });
                i += 1;
            }
            '-' => {
                tokens.push(Token { kind: TokenKind::Minus, pos: start });
                i += 1;
            }
            '*' => {
                tokens.push(Token { kind: TokenKind::Star, pos: start });
                i += 1;
            }
            '/' => {
                tokens.push(Token { kind: TokenKind::Slash, pos: start });
                i += 1;
            }
            '&' => {
                tokens.push(Token { kind: TokenKind::Amp, pos: start });
                i += 1;
            }
            '=' => {
                tokens.push(Token { kind: TokenKind::Eq, pos: start });
                i += 1;
            }
            '<' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    tokens.push(Token { kind: TokenKind::Neq, pos: start });
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token { kind: TokenKind::Lte, pos: start });
                    i += 2;
                } else {
                    tokens.push(Token { kind: TokenKind::Lt, pos: start });
                    i += 1;
                }
            }
            '>' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'=' {
                    tokens.push(Token { kind: TokenKind::Gte, pos: start });
                    i += 2;
                } else {
                    tokens.push(Token { kind: TokenKind::Gt, pos: start });
                    i += 1;
                }
            }
            '"' => {
                i += 1;
                let mut val = String::new();
                let mut closed = false;
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        if i + 1 < bytes.len() && bytes[i + 1] == b'"' {
                            val.push('"');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        let rest = &s[i..];
                        let c = rest.chars().next().unwrap();
                        val.push(c);
                        i += c.len_utf8();
                    }
                }
                if !closed {
                    return Err(FormulaError::Lex {
                        pos: start,
                        msg: "字符串字面量缺少闭合双引号".into(),
                    });
                }
                tokens.push(Token { kind: TokenKind::Str(val), pos: start });
            }
            '[' => {
                // [@col]
                let end = s[i..].find(']').ok_or_else(|| FormulaError::Lex {
                    pos: start,
                    msg: "缺少闭合的 `]`".into(),
                })?;
                let inner = &s[i + 1..i + end];
                let col = inner.strip_prefix('@').ok_or_else(|| FormulaError::Lex {
                    pos: start,
                    msg: format!("当前行引用必须以 `@` 开头，实际为 `[{inner}]`"),
                })?;
                tokens.push(Token {
                    kind: TokenKind::RowCol(col.trim().to_string()),
                    pos: start,
                });
                i += end + 1;
            }
            c if c.is_ascii_digit() => {
                let mut has_dot = false;
                while i < bytes.len() {
                    let b = bytes[i];
                    if b.is_ascii_digit() {
                        i += 1;
                    } else if b == b'.' && !has_dot {
                        has_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                let text = &s[start..i];
                if has_dot {
                    let v: f64 = text.parse().map_err(|_| FormulaError::Lex {
                        pos: start,
                        msg: format!("无效浮点数 `{text}`"),
                    })?;
                    tokens.push(Token { kind: TokenKind::Float(v), pos: start });
                } else {
                    let v: i64 = text.parse().map_err(|_| FormulaError::Lex {
                        pos: start,
                        msg: format!("无效整数 `{text}`"),
                    })?;
                    tokens.push(Token { kind: TokenKind::Int(v), pos: start });
                }
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                while i < bytes.len()
                    && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                let ident = &s[start..i];

                // OLD.col
                if ident.eq_ignore_ascii_case("OLD") && i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                    let col_start = i;
                    while i < bytes.len()
                        && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_')
                    {
                        i += 1;
                    }
                    let col = &s[col_start..i];
                    if col.is_empty() {
                        return Err(FormulaError::Lex {
                            pos: col_start,
                            msg: "`OLD.` 后缺少列名".into(),
                        });
                    }
                    tokens.push(Token {
                        kind: TokenKind::OldCol(col.to_string()),
                        pos: start,
                    });
                    continue;
                }

                // Table[col]
                if i < bytes.len() && bytes[i] == b'[' {
                    let end = s[i..].find(']').ok_or_else(|| FormulaError::Lex {
                        pos: i,
                        msg: format!("跨表引用 `{ident}[...]` 缺少闭合 `]`"),
                    })?;
                    let col = s[i + 1..i + end].trim();
                    tokens.push(Token {
                        kind: TokenKind::TableCol {
                            table: ident.to_string(),
                            col: col.to_string(),
                        },
                        pos: start,
                    });
                    i += end + 1;
                    continue;
                }

                if ident.eq_ignore_ascii_case("TRUE") {
                    tokens.push(Token { kind: TokenKind::Bool(true), pos: start });
                } else if ident.eq_ignore_ascii_case("FALSE") {
                    tokens.push(Token { kind: TokenKind::Bool(false), pos: start });
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Ident(ident.to_string()),
                        pos: start,
                    });
                }
            }
            other => {
                return Err(FormulaError::Lex {
                    pos: start,
                    msg: format!("无法识别的字符 `{other}`"),
                });
            }
        }
    }

    tokens.push(Token { kind: TokenKind::Eof, pos: s.len() });
    Ok(tokens)
}

struct Parser {
    tokens: Vec<Token>,
    idx: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.idx]
    }

    fn bump(&mut self) -> Token {
        let tok = self.tokens[self.idx].clone();
        if self.idx + 1 < self.tokens.len() {
            self.idx += 1;
        }
        tok
    }

    fn parse_expr(&mut self) -> Result<Expr, FormulaError> {
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_concat()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Eq => BinOp::Eq,
                TokenKind::Neq => BinOp::Neq,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Lte => BinOp::Lte,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::Gte => BinOp::Gte,
                _ => break,
            };
            self.bump();
            let right = self.parse_concat()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_concat(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_additive()?;
        while matches!(self.peek().kind, TokenKind::Amp) {
            self.bump();
            let right = self.parse_additive()?;
            left = Expr::Binary {
                op: BinOp::Concat,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let right = self.parse_multiplicative()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<Expr, FormulaError> {
        let mut left = self.parse_unary()?;
        loop {
            let op = match self.peek().kind {
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                _ => break,
            };
            self.bump();
            let right = self.parse_unary()?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, FormulaError> {
        if matches!(self.peek().kind, TokenKind::Minus) {
            self.bump();
            let expr = self.parse_unary()?;
            return Ok(Expr::Unary {
                op: UnaryOp::Neg,
                expr: Box::new(expr),
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<Expr, FormulaError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Int(v) => Ok(Expr::Literal(Literal::Int(v))),
            TokenKind::Float(v) => Ok(Expr::Literal(Literal::Float(v))),
            TokenKind::Str(v) => Ok(Expr::Literal(Literal::Str(v))),
            TokenKind::Bool(v) => Ok(Expr::Literal(Literal::Bool(v))),
            TokenKind::RowCol(c) => Ok(Expr::RowCol(c)),
            TokenKind::OldCol(c) => Ok(Expr::OldCol(c)),
            TokenKind::TableCol { table, col } => Ok(Expr::TableCol { table, col }),
            TokenKind::LParen => {
                let expr = self.parse_expr()?;
                if !matches!(self.peek().kind, TokenKind::RParen) {
                    return Err(FormulaError::Parse {
                        pos: self.peek().pos,
                        msg: "期望闭合括号 `)`".into(),
                    });
                }
                self.bump();
                Ok(expr)
            }
            TokenKind::Ident(name) => {
                if !matches!(self.peek().kind, TokenKind::LParen) {
                    return Err(FormulaError::Parse {
                        pos: tok.pos,
                        msg: format!("未预期的标识符 `{name}`，列名请使用 `[@{name}]`"),
                    });
                }
                self.bump(); // '('
                let mut args = Vec::new();
                if !matches!(self.peek().kind, TokenKind::RParen) {
                    loop {
                        args.push(self.parse_expr()?);
                        if matches!(self.peek().kind, TokenKind::Comma) {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
                if !matches!(self.peek().kind, TokenKind::RParen) {
                    return Err(FormulaError::Parse {
                        pos: self.peek().pos,
                        msg: format!("函数 `{name}` 缺少闭合括号 `)`"),
                    });
                }
                self.bump(); // ')'
                Ok(Expr::Call {
                    name: name.to_ascii_uppercase(),
                    args,
                })
            }
            _ => Err(FormulaError::Parse {
                pos: tok.pos,
                msg: "期望表达式或字面量".into(),
            }),
        }
    }
}

/// 解析电子表格公式字符串为 AST。
pub fn parse_formula(input: &str) -> Result<Expr, FormulaError> {
    let tokens = lex(input)?;
    let mut parser = Parser { tokens, idx: 0 };
    let expr = parser.parse_expr()?;
    if !matches!(parser.peek().kind, TokenKind::Eof) {
        return Err(FormulaError::Parse {
            pos: parser.peek().pos,
            msg: "公式末尾存在多余的 token".into(),
        });
    }
    Ok(expr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析基础公式与结构化引用() {
        let ast = parse_formula("=[@qty] * [@unit_price]").unwrap();
        assert_eq!(
            ast,
            Expr::Binary {
                op: BinOp::Mul,
                left: Box::new(Expr::RowCol("qty".into())),
                right: Box::new(Expr::RowCol("unit_price".into())),
            }
        );
    }

    #[test]
    fn 解析跨表_sumifs_差值公式() {
        let f = r#"=SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "IN", StockMoves[status], "APPROVED") - SUMIFS(StockMoves[qty], StockMoves[sku], [@sku], StockMoves[direction], "OUT", StockMoves[status], "APPROVED")"#;
        let ast = parse_formula(f).unwrap();
        assert!(matches!(ast, Expr::Binary { op: BinOp::Sub, .. }));
    }

    #[test]
    fn 解析_old_锁定规则() {
        let ast = parse_formula(r#"=OLD.status = "DRAFT""#).unwrap();
        assert_eq!(
            ast,
            Expr::Binary {
                op: BinOp::Eq,
                left: Box::new(Expr::OldCol("status".into())),
                right: Box::new(Expr::Literal(Literal::Str("DRAFT".into()))),
            }
        );
    }
}
