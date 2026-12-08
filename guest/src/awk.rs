use crate::dispatch::ExecIo;
use crate::fs_extra::write_file_atomic;
use crate::system::normalize_host_rel;
use regex::Regex;
use std::collections::HashMap;

#[derive(Clone, Debug)]
enum Tok {
    Num(f64),
    Str(String),
    RegexLit(String),
    Ident(String),
    Plus, Minus, Star, Slash, Percent, Caret,
    PlusPlus, MinusMinus,
    Eq, Ne, Lt, Le, Gt, Ge, Match, NotMatch,
    Assign, PlusEq, MinusEq, StarEq, SlashEq, PctEq,
    And, Or, Bang, QMark, Colon,
    Dollar, Comma, Semi, Newline, AppendGt,
    LParen, RParen, LBrace, RBrace, LBrack, RBrack,
    KwBegin, KwEnd, KwIf, KwElse, KwWhile, KwFor, KwIn, KwDo,
    KwBreak, KwContinue, KwNext, KwExit, KwReturn, KwFunction, KwDelete,
    KwPrint, KwPrintf,
    Eof,
}

fn tokenize_awk(src: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0usize;
    let can_regex = |ts: &[Tok]| -> bool {
        matches!(
            ts.last(),
            None | Some(Tok::Assign | Tok::PlusEq | Tok::MinusEq | Tok::Match | Tok::NotMatch
                | Tok::Comma | Tok::LParen | Tok::LBrace | Tok::Semi | Tok::Newline
                | Tok::And | Tok::Or | Tok::Bang | Tok::KwPrint | Tok::KwPrintf
                | Tok::KwIf | Tok::KwWhile | Tok::KwReturn)
        )
    };
    while i < cs.len() {
        let c = cs[i];
        if matches!(c, ' ' | '\t' | '\r') { i += 1; continue; }
        if c == '#' {
            while i < cs.len() && cs[i] != '\n' { i += 1; }
            continue;
        }
        if c == '\\' && i + 1 < cs.len() && cs[i + 1] == '\n' {
            i += 2;
            continue;
        }
        if c == '\n' { toks.push(Tok::Newline); i += 1; continue; }
        if c == '"' {
            i += 1;
            let mut s = String::new();
            while i < cs.len() && cs[i] != '"' {
                if cs[i] == '\\' && i + 1 < cs.len() {
                    i += 1;
                    match cs[i] {
                        'n' => s.push('\n'),
                        't' => s.push('\t'),
                        'r' => s.push('\r'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        o => s.push(o),
                    }
                    i += 1;
                } else {
                    s.push(cs[i]);
                    i += 1;
                }
            }
            if i >= cs.len() { return Err(String::from("awk: unterminated string")); }
            i += 1;
            toks.push(Tok::Str(s));
            continue;
        }
        if c == '/' && can_regex(&toks) {
            i += 1;
            let mut pat = String::new();
            while i < cs.len() && cs[i] != '/' {
                if cs[i] == '\\' && i + 1 < cs.len() {
                    if cs[i + 1] == '/' { pat.push('/'); } else { pat.push('\\'); pat.push(cs[i + 1]); }
                    i += 2;
                } else {
                    pat.push(cs[i]);
                    i += 1;
                }
            }
            if i >= cs.len() { return Err(String::from("awk: unterminated regex literal")); }
            i += 1;
            toks.push(Tok::RegexLit(pat));
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && i + 1 < cs.len() && cs[i + 1].is_ascii_digit()) {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_digit() || cs[i] == '.') { i += 1; }
            if i < cs.len() && (cs[i] == 'e' || cs[i] == 'E') {
                i += 1;
                if i < cs.len() && (cs[i] == '+' || cs[i] == '-') { i += 1; }
                while i < cs.len() && cs[i].is_ascii_digit() { i += 1; }
            }
            let num_s: String = cs[start..i].iter().collect();
            let v: f64 = num_s.parse().map_err(|_| format!("awk: bad number {num_s}"))?;
            toks.push(Tok::Num(v));
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < cs.len() && (cs[i].is_ascii_alphanumeric() || cs[i] == '_') { i += 1; }
            let word: String = cs[start..i].iter().collect();
            let tok = match word.as_str() {
                "BEGIN" => Tok::KwBegin,
                "END" => Tok::KwEnd,
                "if" => Tok::KwIf,
                "else" => Tok::KwElse,
                "while" => Tok::KwWhile,
                "for" => Tok::KwFor,
                "in" => Tok::KwIn,
                "do" => Tok::KwDo,
                "break" => Tok::KwBreak,
                "continue" => Tok::KwContinue,
                "next" => Tok::KwNext,
                "exit" => Tok::KwExit,
                "return" => Tok::KwReturn,
                "function" => Tok::KwFunction,
                "delete" => Tok::KwDelete,
                "print" => Tok::KwPrint,
                "printf" => Tok::KwPrintf,
                _ => Tok::Ident(word),
            };
            toks.push(tok);
            continue;
        }
        let two = if i + 1 < cs.len() { Some((c, cs[i + 1])) } else { None };
        let matched_two = match two {
            Some(('+', '+')) => Some(Tok::PlusPlus),
            Some(('-', '-')) => Some(Tok::MinusMinus),
            Some(('=', '=')) => Some(Tok::Eq),
            Some(('!', '=')) => Some(Tok::Ne),
            Some(('<', '=')) => Some(Tok::Le),
            Some(('>', '=')) => Some(Tok::Ge),
            Some(('>', '>')) => Some(Tok::AppendGt),
            Some(('!', '~')) => Some(Tok::NotMatch),
            Some(('+', '=')) => Some(Tok::PlusEq),
            Some(('-', '=')) => Some(Tok::MinusEq),
            Some(('*', '=')) => Some(Tok::StarEq),
            Some(('/', '=')) => Some(Tok::SlashEq),
            Some(('%', '=')) => Some(Tok::PctEq),
            Some(('&', '&')) => Some(Tok::And),
            Some(('|', '|')) => Some(Tok::Or),
            _ => None,
        };
        if let Some(t) = matched_two {
            toks.push(t);
            i += 2;
            continue;
        }
        let one = match c {
            '+' => Tok::Plus, '-' => Tok::Minus, '*' => Tok::Star, '/' => Tok::Slash,
            '%' => Tok::Percent, '^' => Tok::Caret, '=' => Tok::Assign, '<' => Tok::Lt,
            '>' => Tok::Gt, '~' => Tok::Match, '!' => Tok::Bang, '?' => Tok::QMark,
            ':' => Tok::Colon, '$' => Tok::Dollar, ',' => Tok::Comma, ';' => Tok::Semi,
            '(' => Tok::LParen, ')' => Tok::RParen, '{' => Tok::LBrace, '}' => Tok::RBrace,
            '[' => Tok::LBrack, ']' => Tok::RBrack,
            other => return Err(format!("awk: unexpected char '{other}'")),
        };
        toks.push(one);
        i += 1;
    }
    toks.push(Tok::Eof);
    Ok(toks)
}

#[derive(Clone)]
enum Expr {
    Num(f64),
    Str(String),
    Regex(String),
    Var(String),
    Field(Box<Expr>),
    ArrayElem(String, Vec<Expr>),
    BinOp(BinOp, Box<Expr>, Box<Expr>),
    UnaryMinus(Box<Expr>),
    Not(Box<Expr>),
    IncDec { target: LVal, inc: bool, pre: bool },
    Assign(LVal, AssignOp, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    InArray(Vec<Expr>, String),
}

#[derive(Clone)]
enum LVal {
    Var(String),
    Field(Box<Expr>),
    Array(String, Vec<Expr>),
}

#[derive(Clone, Copy)]
enum AssignOp { Set, Add, Sub, Mul, Div, Mod }

#[derive(Clone, Copy)]
enum BinOp {
    Add, Sub, Mul, Div, Mod, Pow, Concat,
    Eq, Ne, Lt, Le, Gt, Ge, Match, NotMatch, And, Or,
}

#[derive(Clone)]
enum Redir {
    None,
    Trunc(Expr),
    Append(Expr),
}

#[derive(Clone)]
enum Stmt {
    Block(Vec<Stmt>),
    Expr(Expr),
    Print(Vec<Expr>, Redir),
    Printf(Vec<Expr>, Redir),
    If(Expr, Box<Stmt>, Option<Box<Stmt>>),
    While(Expr, Box<Stmt>),
    DoWhile(Box<Stmt>, Expr),
    For(Option<Box<Stmt>>, Option<Expr>, Option<Box<Stmt>>, Box<Stmt>),
    ForIn(String, String, Box<Stmt>),
    Delete(String, Option<Vec<Expr>>),
    Break,
    Continue,
    Next,
    Exit(Option<Expr>),
    Return(Option<Expr>),
}

#[derive(Clone)]
enum Pattern {
    Always,
    Expr(Expr),
    Range(Expr, Expr, bool),
}

#[derive(Clone)]
struct Rule {
    pattern: Pattern,
    body: Stmt,
}

#[derive(Clone)]
struct UserFn {
    params: Vec<String>,
    body: Stmt,
}

struct AwkProg {
    begins: Vec<Stmt>,
    ends: Vec<Stmt>,
    rules: Vec<Rule>,
    funcs: HashMap<String, UserFn>,
}

struct AwkParser {
    toks: Vec<Tok>,
    pos: usize,
}

impl AwkParser {
    fn peek(&self) -> &Tok { &self.toks[self.pos] }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() { self.pos += 1; }
        t
    }
    fn skip_nl(&mut self) {
        while matches!(self.peek(), Tok::Newline) { self.next(); }
    }
    fn skip_sep(&mut self) {
        while matches!(self.peek(), Tok::Semi | Tok::Newline) { self.next(); }
    }
    fn expect(&mut self, check: fn(&Tok) -> bool, msg: &str) -> Result<(), String> {
        if check(self.peek()) { self.next(); Ok(()) } else { Err(format!("awk: expected {msg}")) }
    }

    fn parse_prog(&mut self) -> Result<AwkProg, String> {
        let mut prog = AwkProg { begins: Vec::new(), ends: Vec::new(), rules: Vec::new(), funcs: HashMap::new() };
        loop {
            self.skip_sep();
            match self.peek() {
                Tok::Eof => break,
                Tok::KwBegin => { self.next(); self.skip_nl(); prog.begins.push(self.parse_block()?); }
                Tok::KwEnd => { self.next(); self.skip_nl(); prog.ends.push(self.parse_block()?); }
                Tok::KwFunction => {
                    self.next();
                    let Tok::Ident(name) = self.next() else { return Err(String::from("awk: expected function name")); };
                    self.expect(|t| matches!(t, Tok::LParen), "'('")?;
                    let mut params = Vec::new();
                    while !matches!(self.peek(), Tok::RParen) {
                        let Tok::Ident(p) = self.next() else { return Err(String::from("awk: expected param")); };
                        params.push(p);
                        if matches!(self.peek(), Tok::Comma) { self.next(); self.skip_nl(); } else { break; }
                    }
                    self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                    self.skip_nl();
                    let body = self.parse_block()?;
                    prog.funcs.insert(name, UserFn { params, body });
                }
                Tok::LBrace => {
                    let body = self.parse_block()?;
                    prog.rules.push(Rule { pattern: Pattern::Always, body });
                }
                _ => {
                    let p1 = self.parse_expr()?;
                    let pattern = if matches!(self.peek(), Tok::Comma) {
                        self.next();
                        self.skip_nl();
                        let p2 = self.parse_expr()?;
                        Pattern::Range(p1, p2, false)
                    } else {
                        Pattern::Expr(p1)
                    };
                    let body = if matches!(self.peek(), Tok::LBrace) {
                        self.parse_block()?
                    } else {
                        Stmt::Print(Vec::new(), Redir::None)
                    };
                    prog.rules.push(Rule { pattern, body });
                }
            }
        }
        Ok(prog)
    }

    fn parse_block(&mut self) -> Result<Stmt, String> {
        self.expect(|t| matches!(t, Tok::LBrace), "'{'")?;
        let mut stmts = Vec::new();
        loop {
            self.skip_sep();
            if matches!(self.peek(), Tok::RBrace) { self.next(); break; }
            if matches!(self.peek(), Tok::Eof) { return Err(String::from("awk: unclosed '{'")); }
            stmts.push(self.parse_stmt()?);
        }
        Ok(Stmt::Block(stmts))
    }

    fn parse_stmt(&mut self) -> Result<Stmt, String> {
        self.skip_nl();
        match self.peek().clone() {
            Tok::LBrace => self.parse_block(),
            Tok::KwIf => {
                self.next();
                self.expect(|t| matches!(t, Tok::LParen), "'('")?;
                let cond = self.parse_expr()?;
                self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                self.skip_nl();
                let then_b = self.parse_stmt()?;
                let sav = self.pos;
                self.skip_sep();
                let else_b = if matches!(self.peek(), Tok::KwElse) {
                    self.next();
                    self.skip_nl();
                    Some(Box::new(self.parse_stmt()?))
                } else {
                    self.pos = sav;
                    None
                };
                Ok(Stmt::If(cond, Box::new(then_b), else_b))
            }
            Tok::KwWhile => {
                self.next();
                self.expect(|t| matches!(t, Tok::LParen), "'('")?;
                let cond = self.parse_expr()?;
                self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                self.skip_nl();
                Ok(Stmt::While(cond, Box::new(self.parse_stmt()?)))
            }
            Tok::KwDo => {
                self.next();
                self.skip_nl();
                let body = self.parse_stmt()?;
                self.skip_sep();
                self.expect(|t| matches!(t, Tok::KwWhile), "'while'")?;
                self.expect(|t| matches!(t, Tok::LParen), "'('")?;
                let cond = self.parse_expr()?;
                self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                Ok(Stmt::DoWhile(Box::new(body), cond))
            }
            Tok::KwFor => {
                self.next();
                self.expect(|t| matches!(t, Tok::LParen), "'('")?;
                if let (Tok::Ident(var), Tok::KwIn, Tok::Ident(arr), Tok::RParen) = (
                    self.toks.get(self.pos).cloned().unwrap_or(Tok::Eof),
                    self.toks.get(self.pos + 1).cloned().unwrap_or(Tok::Eof),
                    self.toks.get(self.pos + 2).cloned().unwrap_or(Tok::Eof),
                    self.toks.get(self.pos + 3).cloned().unwrap_or(Tok::Eof),
                ) {
                    self.pos += 4;
                    self.skip_nl();
                    return Ok(Stmt::ForIn(var, arr, Box::new(self.parse_stmt()?)));
                }
                let init = if matches!(self.peek(), Tok::Semi) { None } else { Some(Box::new(Stmt::Expr(self.parse_expr()?))) };
                self.expect(|t| matches!(t, Tok::Semi), "';'")?;
                let cond = if matches!(self.peek(), Tok::Semi) { None } else { Some(self.parse_expr()?) };
                self.expect(|t| matches!(t, Tok::Semi), "';'")?;
                let step = if matches!(self.peek(), Tok::RParen) { None } else { Some(Box::new(Stmt::Expr(self.parse_expr()?))) };
                self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                self.skip_nl();
                let body = self.parse_stmt()?;
                Ok(Stmt::For(init, cond, step, Box::new(body)))
            }
            Tok::KwBreak => { self.next(); Ok(Stmt::Break) }
            Tok::KwContinue => { self.next(); Ok(Stmt::Continue) }
            Tok::KwNext => { self.next(); Ok(Stmt::Next) }
            Tok::KwExit => {
                self.next();
                let e = if matches!(self.peek(), Tok::Semi | Tok::Newline | Tok::RBrace | Tok::Eof) { None } else { Some(self.parse_expr()?) };
                Ok(Stmt::Exit(e))
            }
            Tok::KwReturn => {
                self.next();
                let e = if matches!(self.peek(), Tok::Semi | Tok::Newline | Tok::RBrace | Tok::Eof) { None } else { Some(self.parse_expr()?) };
                Ok(Stmt::Return(e))
            }
            Tok::KwDelete => {
                self.next();
                let Tok::Ident(arr) = self.next() else { return Err(String::from("awk: expected array after delete")); };
                let idx = if matches!(self.peek(), Tok::LBrack) {
                    self.next();
                    let list = self.parse_expr_list_until(|t| matches!(t, Tok::RBrack))?;
                    self.expect(|t| matches!(t, Tok::RBrack), "']'")?;
                    Some(list)
                } else {
                    None
                };
                Ok(Stmt::Delete(arr, idx))
            }
            Tok::KwPrint | Tok::KwPrintf => {
                let is_printf = matches!(self.next(), Tok::KwPrintf);
                let mut args = Vec::new();
                if !matches!(self.peek(), Tok::Semi | Tok::Newline | Tok::RBrace | Tok::Eof | Tok::Gt | Tok::AppendGt) {
                    loop {
                        args.push(self.parse_print_expr()?);
                        if matches!(self.peek(), Tok::Comma) { self.next(); self.skip_nl(); } else { break; }
                    }
                }
                let redir = match self.peek() {
                    Tok::Gt => { self.next(); Redir::Trunc(self.parse_unary()?) }
                    Tok::AppendGt => { self.next(); Redir::Append(self.parse_unary()?) }
                    _ => Redir::None,
                };
                Ok(if is_printf { Stmt::Printf(args, redir) } else { Stmt::Print(args, redir) })
            }
            _ => Ok(Stmt::Expr(self.parse_expr()?)),
        }
    }

    fn parse_print_expr(&mut self) -> Result<Expr, String> {
        self.parse_cond_or_assign(false)
    }
    fn parse_expr(&mut self) -> Result<Expr, String> {
        self.parse_cond_or_assign(true)
    }

    fn parse_cond_or_assign(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let lhs = self.parse_cond(allow_gt)?;
        let op = match self.peek() {
            Tok::Assign => Some(AssignOp::Set),
            Tok::PlusEq => Some(AssignOp::Add),
            Tok::MinusEq => Some(AssignOp::Sub),
            Tok::StarEq => Some(AssignOp::Mul),
            Tok::SlashEq => Some(AssignOp::Div),
            Tok::PctEq => Some(AssignOp::Mod),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let rhs = self.parse_cond_or_assign(allow_gt)?;
            let lv = expr_to_lval(lhs)?;
            return Ok(Expr::Assign(lv, op, Box::new(rhs)));
        }
        Ok(lhs)
    }

    fn parse_cond(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let e = self.parse_or(allow_gt)?;
        if matches!(self.peek(), Tok::QMark) {
            self.next();
            let a = self.parse_expr()?;
            self.expect(|t| matches!(t, Tok::Colon), "':'")?;
            let b = self.parse_cond(allow_gt)?;
            return Ok(Expr::Cond(Box::new(e), Box::new(a), Box::new(b)));
        }
        Ok(e)
    }

    fn parse_or(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let mut e = self.parse_and(allow_gt)?;
        while matches!(self.peek(), Tok::Or) {
            self.next(); self.skip_nl();
            e = Expr::BinOp(BinOp::Or, Box::new(e), Box::new(self.parse_and(allow_gt)?));
        }
        Ok(e)
    }
    fn parse_and(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let mut e = self.parse_in(allow_gt)?;
        while matches!(self.peek(), Tok::And) {
            self.next(); self.skip_nl();
            e = Expr::BinOp(BinOp::And, Box::new(e), Box::new(self.parse_in(allow_gt)?));
        }
        Ok(e)
    }
    fn parse_in(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let e = self.parse_match(allow_gt)?;
        if matches!(self.peek(), Tok::KwIn) {
            self.next();
            let Tok::Ident(arr) = self.next() else { return Err(String::from("awk: expected array after in")); };
            return Ok(Expr::InArray(vec![e], arr));
        }
        Ok(e)
    }
    fn parse_match(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let mut e = self.parse_cmp(allow_gt)?;
        while let Some(op) = match self.peek() { Tok::Match => Some(BinOp::Match), Tok::NotMatch => Some(BinOp::NotMatch), _ => None } {
            self.next();
            e = Expr::BinOp(op, Box::new(e), Box::new(self.parse_cmp(allow_gt)?));
        }
        Ok(e)
    }
    fn parse_cmp(&mut self, allow_gt: bool) -> Result<Expr, String> {
        let mut e = self.parse_concat()?;
        loop {
            let op = match self.peek() {
                Tok::Eq => Some(BinOp::Eq), Tok::Ne => Some(BinOp::Ne),
                Tok::Lt => Some(BinOp::Lt), Tok::Le => Some(BinOp::Le),
                Tok::Gt if allow_gt => Some(BinOp::Gt),
                Tok::Ge => Some(BinOp::Ge),
                _ => None,
            };
            let Some(op) = op else { break };
            self.next();
            e = Expr::BinOp(op, Box::new(e), Box::new(self.parse_concat()?));
        }
        Ok(e)
    }
    fn parse_concat(&mut self) -> Result<Expr, String> {
        let mut e = self.parse_add()?;
        while matches!(
            self.peek(),
            Tok::Num(_) | Tok::Str(_) | Tok::Ident(_) | Tok::Dollar | Tok::LParen | Tok::Bang
        ) {
            e = Expr::BinOp(BinOp::Concat, Box::new(e), Box::new(self.parse_add()?));
        }
        Ok(e)
    }
    fn parse_add(&mut self) -> Result<Expr, String> {
        let mut e = self.parse_mul()?;
        while let Some(op) = match self.peek() { Tok::Plus => Some(BinOp::Add), Tok::Minus => Some(BinOp::Sub), _ => None } {
            self.next();
            e = Expr::BinOp(op, Box::new(e), Box::new(self.parse_mul()?));
        }
        Ok(e)
    }
    fn parse_mul(&mut self) -> Result<Expr, String> {
        let mut e = self.parse_pow()?;
        while let Some(op) = match self.peek() { Tok::Star => Some(BinOp::Mul), Tok::Slash => Some(BinOp::Div), Tok::Percent => Some(BinOp::Mod), _ => None } {
            self.next();
            e = Expr::BinOp(op, Box::new(e), Box::new(self.parse_pow()?));
        }
        Ok(e)
    }
    fn parse_pow(&mut self) -> Result<Expr, String> {
        let e = self.parse_unary()?;
        if matches!(self.peek(), Tok::Caret) {
            self.next();
            return Ok(Expr::BinOp(BinOp::Pow, Box::new(e), Box::new(self.parse_pow()?)));
        }
        Ok(e)
    }
    fn parse_unary(&mut self) -> Result<Expr, String> {
        match self.peek().clone() {
            Tok::Minus => { self.next(); Ok(Expr::UnaryMinus(Box::new(self.parse_unary()?))) }
            Tok::Plus => { self.next(); self.parse_unary() }
            Tok::Bang => { self.next(); Ok(Expr::Not(Box::new(self.parse_unary()?))) }
            Tok::PlusPlus => { self.next(); Ok(Expr::IncDec { target: expr_to_lval(self.parse_unary()?)?, inc: true, pre: true }) }
            Tok::MinusMinus => { self.next(); Ok(Expr::IncDec { target: expr_to_lval(self.parse_unary()?)?, inc: false, pre: true }) }
            _ => self.parse_postfix(),
        }
    }
    fn parse_postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek() {
                Tok::PlusPlus => { self.next(); e = Expr::IncDec { target: expr_to_lval(e)?, inc: true, pre: false }; }
                Tok::MinusMinus => { self.next(); e = Expr::IncDec { target: expr_to_lval(e)?, inc: false, pre: false }; }
                _ => break,
            }
        }
        Ok(e)
    }
    fn parse_expr_list_until(&mut self, stop: fn(&Tok) -> bool) -> Result<Vec<Expr>, String> {
        let mut out = Vec::new();
        while !stop(self.peek()) {
            out.push(self.parse_expr()?);
            if matches!(self.peek(), Tok::Comma) { self.next(); self.skip_nl(); } else { break; }
        }
        Ok(out)
    }
    fn parse_primary(&mut self) -> Result<Expr, String> {
        match self.next() {
            Tok::Num(n) => Ok(Expr::Num(n)),
            Tok::Str(s) => Ok(Expr::Str(s)),
            Tok::RegexLit(p) => Ok(Expr::Regex(p)),
            Tok::Dollar => Ok(Expr::Field(Box::new(self.parse_unary()?))),
            Tok::LParen => {
                let first = self.parse_expr()?;
                if matches!(self.peek(), Tok::Comma) {
                    let mut list = vec![first];
                    while matches!(self.peek(), Tok::Comma) { self.next(); list.push(self.parse_expr()?); }
                    self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                    self.expect(|t| matches!(t, Tok::KwIn), "'in'")?;
                    let Tok::Ident(arr) = self.next() else { return Err(String::from("awk: expected array after in")); };
                    return Ok(Expr::InArray(list, arr));
                }
                self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                Ok(first)
            }
            Tok::Ident(name) => {
                if matches!(self.peek(), Tok::LParen) {
                    self.next();
                    let args = self.parse_expr_list_until(|t| matches!(t, Tok::RParen))?;
                    self.expect(|t| matches!(t, Tok::RParen), "')'")?;
                    Ok(Expr::Call(name, args))
                } else if matches!(self.peek(), Tok::LBrack) {
                    self.next();
                    let idxs = self.parse_expr_list_until(|t| matches!(t, Tok::RBrack))?;
                    self.expect(|t| matches!(t, Tok::RBrack), "']'")?;
                    Ok(Expr::ArrayElem(name, idxs))
                } else {
                    Ok(Expr::Var(name))
                }
            }
            other => Err(format!("awk: unexpected token {other:?}")),
        }
    }
}

fn expr_to_lval(e: Expr) -> Result<LVal, String> {
    match e {
        Expr::Var(n) => Ok(LVal::Var(n)),
        Expr::Field(i) => Ok(LVal::Field(i)),
        Expr::ArrayElem(n, k) => Ok(LVal::Array(n, k)),
        _ => Err(String::from("awk: invalid assignment target")),
    }
}

#[derive(Clone)]
enum AwkVal {
    Uninit,
    Num(f64),
    Str(String),
    NumStr(f64, String),
}

impl AwkVal {
    fn as_str(&self) -> String {
        match self {
            AwkVal::Uninit => String::new(),
            AwkVal::Str(s) => s.clone(),
            AwkVal::NumStr(_, s) => s.clone(),
            AwkVal::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 9e15 {
                    format!("{}", *n as i64)
                } else {
                    format!("{n:.6}").trim_end_matches('0').trim_end_matches('.').to_string()
                }
            }
        }
    }
    fn as_num(&self) -> f64 {
        match self {
            AwkVal::Uninit => 0.0,
            AwkVal::Num(n) | AwkVal::NumStr(n, _) => *n,
            AwkVal::Str(s) => parse_leading_f64(s),
        }
    }
    fn is_num_typed(&self) -> bool {
        matches!(self, AwkVal::Num(_) | AwkVal::NumStr(_, _))
    }
    fn truthy(&self) -> bool {
        match self {
            AwkVal::Uninit => false,
            AwkVal::Num(n) => *n != 0.0,
            AwkVal::Str(s) | AwkVal::NumStr(_, s) => !s.is_empty(),
        }
    }
}

fn parse_leading_f64(s: &str) -> f64 {
    let t = s.trim_start();
    let mut end = 0usize;
    let bytes = t.as_bytes();
    if end < bytes.len() && matches!(bytes[end], b'+' | b'-') { end += 1; }
    let mut seen_digit = false;
    while end < bytes.len() && bytes[end].is_ascii_digit() { seen_digit = true; end += 1; }
    if end < bytes.len() && bytes[end] == b'.' {
        end += 1;
        while end < bytes.len() && bytes[end].is_ascii_digit() { seen_digit = true; end += 1; }
    }
    if seen_digit && end < bytes.len() && matches!(bytes[end], b'e' | b'E') {
        let save = end;
        end += 1;
        if end < bytes.len() && matches!(bytes[end], b'+' | b'-') { end += 1; }
        let ds = end;
        while end < bytes.len() && bytes[end].is_ascii_digit() { end += 1; }
        if end == ds { end = save; }
    }
    if !seen_digit { 0.0 } else { t[..end].parse().unwrap_or(0.0) }
}

fn looks_numeric(s: &str) -> bool {
    let t = s.trim();
    !t.is_empty() && t.parse::<f64>().is_ok()
}

fn classify_field(s: &str) -> AwkVal {
    if looks_numeric(s) {
        AwkVal::NumStr(s.trim().parse().unwrap_or(0.0), String::from(s))
    } else {
        AwkVal::Str(String::from(s))
    }
}

struct Vm {
    vars: HashMap<String, AwkVal>,
    arrays: HashMap<String, HashMap<String, AwkVal>>,
    fields: Vec<String>, // $0, $1, ...
    out: Vec<u8>,
    files_out: HashMap<String, (bool, Vec<u8>)>,
    funcs: HashMap<String, UserFn>,
}

enum Signal {
    None,
    Break,
    Continue,
    Next,
    Exit(u8),
    Return(AwkVal),
}

impl Vm {
    fn get_var(&self, k: &str) -> AwkVal {
        self.vars.get(k).cloned().unwrap_or(AwkVal::Uninit)
    }
    fn set_var(&mut self, k: &str, v: AwkVal) {
        let is_fs = k == "FS";
        self.vars.insert(String::from(k), v);
        if is_fs { /* FS updated dynamically for next split */ }
    }

    fn set_record(&mut self, rec: &str) {
        let fs = self.get_var("FS").as_str();
        let parts: Vec<String> = if fs == " " {
            rec.split_whitespace().map(String::from).collect()
        } else if fs.chars().count() == 1 {
            rec.split(&fs).map(String::from).collect()
        } else if let Ok(re) = Regex::new(&fs) {
            if rec.is_empty() { Vec::new() } else { re.split(rec).map(String::from).collect() }
        } else {
            vec![String::from(rec)]
        };
        let nf = parts.len();
        self.fields = Vec::with_capacity(nf + 1);
        self.fields.push(String::from(rec));
        self.fields.extend(parts);
        self.set_var("NF", AwkVal::Num(nf as f64));
    }

    fn rebuild_dollar0(&mut self) {
        let ofs = self.get_var("OFS").as_str();
        let joined = if self.fields.len() > 1 { self.fields[1..].join(&ofs) } else { String::new() };
        if self.fields.is_empty() { self.fields.push(joined); } else { self.fields[0] = joined; }
    }

    fn subsep_key(&mut self, keys: &[Expr]) -> Result<String, String> {
        let sep = self.get_var("SUBSEP").as_str();
        let mut parts = Vec::with_capacity(keys.len());
        for k in keys { parts.push(self.eval_expr(k)?.as_str()); }
        Ok(parts.join(&sep))
    }

    fn read_lval(&mut self, lv: &LVal) -> Result<AwkVal, String> {
        match lv {
            LVal::Var(n) => Ok(self.get_var(n)),
            LVal::Field(idx_e) => {
                let idx = self.eval_expr(idx_e)?.as_num() as isize;
                if idx < 0 { return Ok(AwkVal::Str(String::new())); }
                Ok(self.fields.get(idx as usize).map(|s| classify_field(s)).unwrap_or(AwkVal::Str(String::new())))
            }
            LVal::Array(arr, keys) => {
                let key = self.subsep_key(keys)?;
                Ok(self.arrays.get(arr).and_then(|m| m.get(&key)).cloned().unwrap_or(AwkVal::Uninit))
            }
        }
    }

    fn write_lval(&mut self, lv: &LVal, val: AwkVal) -> Result<(), String> {
        match lv {
            LVal::Var(n) => { self.set_var(n, val); }
            LVal::Field(idx_e) => {
                let idx = self.eval_expr(idx_e)?.as_num() as isize;
                if idx == 0 {
                    let s = val.as_str();
                    self.set_record(&s);
                } else if idx > 0 {
                    let u = idx as usize;
                    if u >= self.fields.len() {
                        self.fields.resize(u + 1, String::new());
                        self.set_var("NF", AwkVal::Num(u as f64));
                    }
                    self.fields[u] = val.as_str();
                    self.rebuild_dollar0();
                }
            }
            LVal::Array(arr, keys) => {
                let key = self.subsep_key(keys)?;
                self.arrays.entry(arr.clone()).or_default().insert(key, val);
            }
        }
        Ok(())
    }

    fn eval_expr(&mut self, e: &Expr) -> Result<AwkVal, String> {
        match e {
            Expr::Num(n) => Ok(AwkVal::Num(*n)),
            Expr::Str(s) => Ok(AwkVal::Str(s.clone())),
            Expr::Regex(p) => {
                let rec = self.fields.first().cloned().unwrap_or_default();
                let re = Regex::new(p).map_err(|err| format!("awk: {err}"))?;
                Ok(AwkVal::Num(if re.is_match(&rec) { 1.0 } else { 0.0 }))
            }
            Expr::Var(n) => Ok(self.get_var(n)),
            Expr::Field(idx_e) => self.read_lval(&LVal::Field(idx_e.clone())),
            Expr::ArrayElem(a, k) => self.read_lval(&LVal::Array(a.clone(), k.clone())),
            Expr::UnaryMinus(x) => Ok(AwkVal::Num(-self.eval_expr(x)?.as_num())),
            Expr::Not(x) => Ok(AwkVal::Num(if self.eval_expr(x)?.truthy() { 0.0 } else { 1.0 })),
            Expr::IncDec { target, inc, pre } => {
                let old = self.read_lval(target)?.as_num();
                let new = if *inc { old + 1.0 } else { old - 1.0 };
                self.write_lval(target, AwkVal::Num(new))?;
                Ok(AwkVal::Num(if *pre { new } else { old }))
            }
            Expr::Assign(lv, op, rhs) => {
                let rv = self.eval_expr(rhs)?;
                let res = match op {
                    AssignOp::Set => rv,
                    AssignOp::Add => AwkVal::Num(self.read_lval(lv)?.as_num() + rv.as_num()),
                    AssignOp::Sub => AwkVal::Num(self.read_lval(lv)?.as_num() - rv.as_num()),
                    AssignOp::Mul => AwkVal::Num(self.read_lval(lv)?.as_num() * rv.as_num()),
                    AssignOp::Div => AwkVal::Num(self.read_lval(lv)?.as_num() / rv.as_num()),
                    AssignOp::Mod => AwkVal::Num(self.read_lval(lv)?.as_num() % rv.as_num()),
                };
                self.write_lval(lv, res.clone())?;
                Ok(res)
            }
            Expr::Cond(c, t, f) => {
                if self.eval_expr(c)?.truthy() { self.eval_expr(t) } else { self.eval_expr(f) }
            }
            Expr::InArray(keys, arr) => {
                let key = self.subsep_key(keys)?;
                let hit = self.arrays.get(arr).map(|m| m.contains_key(&key)).unwrap_or(false);
                Ok(AwkVal::Num(if hit { 1.0 } else { 0.0 }))
            }
            Expr::BinOp(op, l, r) => match op {
                BinOp::And => {
                    let ok = self.eval_expr(l)?.truthy() && self.eval_expr(r)?.truthy();
                    Ok(AwkVal::Num(if ok { 1.0 } else { 0.0 }))
                }
                BinOp::Or => {
                    let ok = self.eval_expr(l)?.truthy() || self.eval_expr(r)?.truthy();
                    Ok(AwkVal::Num(if ok { 1.0 } else { 0.0 }))
                }
                BinOp::Concat => Ok(AwkVal::Str(format!("{}{}", self.eval_expr(l)?.as_str(), self.eval_expr(r)?.as_str()))),
                BinOp::Add => Ok(AwkVal::Num(self.eval_expr(l)?.as_num() + self.eval_expr(r)?.as_num())),
                BinOp::Sub => Ok(AwkVal::Num(self.eval_expr(l)?.as_num() - self.eval_expr(r)?.as_num())),
                BinOp::Mul => Ok(AwkVal::Num(self.eval_expr(l)?.as_num() * self.eval_expr(r)?.as_num())),
                BinOp::Div => Ok(AwkVal::Num(self.eval_expr(l)?.as_num() / self.eval_expr(r)?.as_num())),
                BinOp::Mod => Ok(AwkVal::Num(self.eval_expr(l)?.as_num() % self.eval_expr(r)?.as_num())),
                BinOp::Pow => Ok(AwkVal::Num(self.eval_expr(l)?.as_num().powf(self.eval_expr(r)?.as_num()))),
                BinOp::Match | BinOp::NotMatch => {
                    let s = self.eval_expr(l)?.as_str();
                    let pat = match &**r { Expr::Regex(p) => p.clone(), other => self.eval_expr(other)?.as_str() };
                    let re = Regex::new(&pat).map_err(|err| format!("awk: {err}"))?;
                    let hit = re.is_match(&s);
                    let res = if matches!(op, BinOp::Match) { hit } else { !hit };
                    Ok(AwkVal::Num(if res { 1.0 } else { 0.0 }))
                }
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let lv = self.eval_expr(l)?;
                    let rv = self.eval_expr(r)?;
                    let num_cmp = lv.is_num_typed() && rv.is_num_typed();
                    let ord = if num_cmp {
                        lv.as_num().partial_cmp(&rv.as_num()).unwrap_or(std::cmp::Ordering::Equal)
                    } else {
                        lv.as_str().cmp(&rv.as_str())
                    };
                    let ok = match op {
                        BinOp::Eq => ord.is_eq(), BinOp::Ne => !ord.is_eq(),
                        BinOp::Lt => ord.is_lt(), BinOp::Le => ord.is_le(),
                        BinOp::Gt => ord.is_gt(), BinOp::Ge => ord.is_ge(),
                        _ => unreachable!(),
                    };
                    Ok(AwkVal::Num(if ok { 1.0 } else { 0.0 }))
                }
            },
            Expr::Call(name, args) => self.eval_call(name, args),
        }
    }

    fn eval_call(&mut self, name: &str, args: &[Expr]) -> Result<AwkVal, String> {
        match name {
            "length" => {
                let s = if let Some(a) = args.first() {
                    if let Expr::Var(arr_name) = a {
                        if let Some(m) = self.arrays.get(arr_name) {
                            return Ok(AwkVal::Num(m.len() as f64));
                        }
                    }
                    self.eval_expr(a)?.as_str()
                } else {
                    self.fields.first().cloned().unwrap_or_default()
                };
                Ok(AwkVal::Num(s.chars().count() as f64))
            }
            "substr" => {
                let s = self.eval_expr(args.first().ok_or("awk: substr arg")?)?.as_str();
                let start = (self.eval_expr(args.get(1).ok_or("awk: substr start")?)?.as_num() as isize).max(1) as usize - 1;
                let sub: String = if let Some(le) = args.get(2) {
                    let len = (self.eval_expr(le)?.as_num() as isize).max(0) as usize;
                    s.chars().skip(start).take(len).collect()
                } else {
                    s.chars().skip(start).collect()
                };
                Ok(AwkVal::Str(sub))
            }
            "index" => {
                let hay = self.eval_expr(args.first().ok_or("awk: index")?)?.as_str();
                let ndl = self.eval_expr(args.get(1).ok_or("awk: index")?)?.as_str();
                let pos = hay.find(&ndl).map(|b| hay[..b].chars().count() + 1).unwrap_or(0);
                Ok(AwkVal::Num(pos as f64))
            }
            "tolower" => Ok(AwkVal::Str(self.eval_expr(args.first().ok_or("awk: tolower")?)?.as_str().to_lowercase())),
            "toupper" => Ok(AwkVal::Str(self.eval_expr(args.first().ok_or("awk: toupper")?)?.as_str().to_uppercase())),
            "int" => Ok(AwkVal::Num(self.eval_expr(args.first().ok_or("awk: int")?)?.as_num().trunc())),
            "sqrt" => Ok(AwkVal::Num(self.eval_expr(args.first().ok_or("awk: sqrt")?)?.as_num().sqrt())),
            "sin" => Ok(AwkVal::Num(self.eval_expr(args.first().ok_or("awk: sin")?)?.as_num().sin())),
            "cos" => Ok(AwkVal::Num(self.eval_expr(args.first().ok_or("awk: cos")?)?.as_num().cos())),
            "log" => Ok(AwkVal::Num(self.eval_expr(args.first().ok_or("awk: log")?)?.as_num().ln())),
            "exp" => Ok(AwkVal::Num(self.eval_expr(args.first().ok_or("awk: exp")?)?.as_num().exp())),
            "atan2" => {
                let y = self.eval_expr(args.first().ok_or("awk: atan2")?)?.as_num();
                let x = self.eval_expr(args.get(1).ok_or("awk: atan2")?)?.as_num();
                Ok(AwkVal::Num(y.atan2(x)))
            }
            "sprintf" => {
                let fmt = self.eval_expr(args.first().ok_or("awk: sprintf")?)?.as_str();
                let mut vals = Vec::new();
                for a in &args[1..] { vals.push(self.eval_expr(a)?); }
                Ok(AwkVal::Str(awk_sprintf(&fmt, &vals)))
            }
            "split" => {
                let s = self.eval_expr(args.first().ok_or("awk: split")?)?.as_str();
                let Expr::Var(arr_name) = args.get(1).ok_or("awk: split array")? else {
                    return Err(String::from("awk: split target must be array"));
                };
                let sep = if let Some(se) = args.get(2) {
                    match se { Expr::Regex(p) => p.clone(), other => self.eval_expr(other)?.as_str() }
                } else {
                    self.get_var("FS").as_str()
                };
                let parts: Vec<String> = if sep == " " {
                    s.split_whitespace().map(String::from).collect()
                } else if sep.chars().count() == 1 {
                    if s.is_empty() { Vec::new() } else { s.split(&sep).map(String::from).collect() }
                } else if let Ok(re) = Regex::new(&sep) {
                    if s.is_empty() { Vec::new() } else { re.split(&s).map(String::from).collect() }
                } else {
                    vec![s]
                };
                let map = self.arrays.entry(arr_name.clone()).or_default();
                map.clear();
                let count = parts.len();
                for (i, p) in parts.into_iter().enumerate() {
                    map.insert(format!("{}", i + 1), classify_field(&p));
                }
                Ok(AwkVal::Num(count as f64))
            }
            "sub" | "gsub" => {
                let is_global = name == "gsub";
                let pat = match args.first().ok_or("awk: sub")? {
                    Expr::Regex(p) => p.clone(),
                    other => self.eval_expr(other)?.as_str(),
                };
                let repl = self.eval_expr(args.get(1).ok_or("awk: sub")?)?.as_str();
                let target_lv = match args.get(2) {
                    Some(e) => expr_to_lval(e.clone())?,
                    None => LVal::Field(Box::new(Expr::Num(0.0))),
                };
                let target_s = self.read_lval(&target_lv)?.as_str();
                let re = Regex::new(&pat).map_err(|err| format!("awk: {err}"))?;
                let mut count = 0usize;
                let mut new_s = String::new();
                let mut last = 0usize;
                for m in re.find_iter(&target_s) {
                    count += 1;
                    new_s.push_str(&target_s[last..m.start()]);
                    new_s.push_str(&repl.replace('&', m.as_str()));
                    last = m.end();
                    if !is_global { break; }
                }
                if count > 0 {
                    new_s.push_str(&target_s[last..]);
                    self.write_lval(&target_lv, AwkVal::Str(new_s))?;
                }
                Ok(AwkVal::Num(count as f64))
            }
            "match" => {
                let s = self.eval_expr(args.first().ok_or("awk: match")?)?.as_str();
                let pat = match args.get(1).ok_or("awk: match")? {
                    Expr::Regex(p) => p.clone(),
                    other => self.eval_expr(other)?.as_str(),
                };
                let re = Regex::new(&pat).map_err(|err| format!("awk: {err}"))?;
                if let Some(m) = re.find(&s) {
                    let rstart = s[..m.start()].chars().count() + 1;
                    let rlen = m.as_str().chars().count();
                    self.set_var("RSTART", AwkVal::Num(rstart as f64));
                    self.set_var("RLENGTH", AwkVal::Num(rlen as f64));
                    Ok(AwkVal::Num(rstart as f64))
                } else {
                    self.set_var("RSTART", AwkVal::Num(0.0));
                    self.set_var("RLENGTH", AwkVal::Num(-1.0));
                    Ok(AwkVal::Num(0.0))
                }
            }
            _ => {
                let Some(uf) = self.funcs.get(name).cloned() else {
                    return Err(format!("awk: undefined function {name}"));
                };
                let mut evaluated = Vec::with_capacity(args.len());
                for a in args { evaluated.push(self.eval_expr(a)?); }
                let saved = self.vars.clone();
                for (idx, p) in uf.params.iter().enumerate() {
                    self.vars.insert(p.clone(), evaluated.get(idx).cloned().unwrap_or(AwkVal::Uninit));
                }
                let sig = self.exec_stmt(&uf.body)?;
                // Restore params (globals written inside function stay updated!)
                for p in &uf.params {
                    if let Some(old) = saved.get(p) {
                        self.vars.insert(p.clone(), old.clone());
                    } else {
                        self.vars.remove(p);
                    }
                }
                match sig {
                    Signal::Return(v) => Ok(v),
                    Signal::Exit(c) => Err(format!("__EXIT__:{c}")),
                    _ => Ok(AwkVal::Num(0.0)),
                }
            }
        }
    }

    fn write_redir(&mut self, bytes: &[u8], redir: &Redir) -> Result<(), String> {
        match redir {
            Redir::None => { self.out.extend_from_slice(bytes); }
            Redir::Trunc(e) => {
                let p = self.eval_expr(e)?.as_str();
                let entry = self.files_out.entry(p).or_insert((false, Vec::new()));
                entry.1.extend_from_slice(bytes);
            }
            Redir::Append(e) => {
                let p = self.eval_expr(e)?.as_str();
                let entry = self.files_out.entry(p).or_insert((true, Vec::new()));
                entry.1.extend_from_slice(bytes);
            }
        }
        Ok(())
    }

    fn exec_stmt(&mut self, s: &Stmt) -> Result<Signal, String> {
        match s {
            Stmt::Block(list) => {
                for st in list {
                    let sig = self.exec_stmt(st)?;
                    if !matches!(sig, Signal::None) { return Ok(sig); }
                }
                Ok(Signal::None)
            }
            Stmt::Expr(e) => { let _ = self.eval_expr(e)?; Ok(Signal::None) }
            Stmt::Print(args, redir) => {
                let text = if args.is_empty() {
                    self.fields.first().cloned().unwrap_or_default()
                } else {
                    let ofs = self.get_var("OFS").as_str();
                    let mut parts = Vec::with_capacity(args.len());
                    for a in args { parts.push(self.eval_expr(a)?.as_str()); }
                    parts.join(&ofs)
                };
                let ors = self.get_var("ORS").as_str();
                let full = format!("{text}{ors}");
                self.write_redir(full.as_bytes(), redir)?;
                Ok(Signal::None)
            }
            Stmt::Printf(args, redir) => {
                if let Some(fe) = args.first() {
                    let fmt = self.eval_expr(fe)?.as_str();
                    let mut vals = Vec::new();
                    for a in &args[1..] { vals.push(self.eval_expr(a)?); }
                    let text = awk_sprintf(&fmt, &vals);
                    self.write_redir(text.as_bytes(), redir)?;
                }
                Ok(Signal::None)
            }
            Stmt::If(c, t, f) => {
                if self.eval_expr(c)?.truthy() { self.exec_stmt(t) }
                else if let Some(eb) = f { self.exec_stmt(eb) }
                else { Ok(Signal::None) }
            }
            Stmt::While(c, body) => {
                while self.eval_expr(c)?.truthy() {
                    match self.exec_stmt(body)? {
                        Signal::Break => break,
                        Signal::Continue | Signal::None => {}
                        other => return Ok(other),
                    }
                }
                Ok(Signal::None)
            }
            Stmt::DoWhile(body, c) => {
                loop {
                    match self.exec_stmt(body)? {
                        Signal::Break => break,
                        Signal::Continue | Signal::None => {}
                        other => return Ok(other),
                    }
                    if !self.eval_expr(c)?.truthy() { break; }
                }
                Ok(Signal::None)
            }
            Stmt::For(init, cond, step, body) => {
                if let Some(i_st) = init { let _ = self.exec_stmt(i_st)?; }
                loop {
                    if let Some(ce) = cond { if !self.eval_expr(ce)?.truthy() { break; } }
                    match self.exec_stmt(body)? {
                        Signal::Break => break,
                        Signal::Continue | Signal::None => {}
                        other => return Ok(other),
                    }
                    if let Some(st) = step { let _ = self.exec_stmt(st)?; }
                }
                Ok(Signal::None)
            }
            Stmt::ForIn(var, arr, body) => {
                let mut keys: Vec<String> = self.arrays.get(arr).map(|m| m.keys().cloned().collect()).unwrap_or_default();
                keys.sort();
                for k in keys {
                    self.set_var(var, AwkVal::Str(k));
                    match self.exec_stmt(body)? {
                        Signal::Break => break,
                        Signal::Continue | Signal::None => {}
                        other => return Ok(other),
                    }
                }
                Ok(Signal::None)
            }
            Stmt::Delete(arr, opt_keys) => {
                if let Some(ks) = opt_keys {
                    let key = self.subsep_key(ks)?;
                    if let Some(m) = self.arrays.get_mut(arr) { m.remove(&key); }
                } else {
                    self.arrays.remove(arr);
                }
                Ok(Signal::None)
            }
            Stmt::Break => Ok(Signal::Break),
            Stmt::Continue => Ok(Signal::Continue),
            Stmt::Next => Ok(Signal::Next),
            Stmt::Exit(opt) => {
                let code = match opt { Some(e) => self.eval_expr(e)?.as_num() as u8, None => 0 };
                Ok(Signal::Exit(code))
            }
            Stmt::Return(opt) => {
                let v = match opt { Some(e) => self.eval_expr(e)?, None => AwkVal::Num(0.0) };
                Ok(Signal::Return(v))
            }
        }
    }
}

fn awk_sprintf(fmt: &str, args: &[AwkVal]) -> String {
    let mut out = String::new();
    let cs: Vec<char> = fmt.chars().collect();
    let mut i = 0usize;
    let mut ai = 0usize;
    while i < cs.len() {
        if cs[i] != '%' { out.push(cs[i]); i += 1; continue; }
        i += 1;
        if i < cs.len() && cs[i] == '%' { out.push('%'); i += 1; continue; }
        let mut left = false;
        let mut zero = false;
        let mut plus = false;
        while i < cs.len() && matches!(cs[i], '-' | '0' | '+') {
            match cs[i] { '-' => left = true, '0' => zero = true, _ => plus = true }
            i += 1;
        }
        let mut width = 0usize;
        while i < cs.len() && cs[i].is_ascii_digit() {
            width = width * 10 + (cs[i] as usize - '0' as usize);
            i += 1;
        }
        let mut prec = None;
        if i < cs.len() && cs[i] == '.' {
            i += 1;
            let mut p = 0usize;
            while i < cs.len() && cs[i].is_ascii_digit() {
                p = p * 10 + (cs[i] as usize - '0' as usize);
                i += 1;
            }
            prec = Some(p);
        }
        if i >= cs.len() { break; }
        let spec = cs[i];
        i += 1;
        let v = args.get(ai).cloned().unwrap_or(AwkVal::Uninit);
        ai += 1;
        let mut rendered = match spec {
            'd' | 'i' => {
                let n = v.as_num() as i64;
                if plus && n >= 0 { format!("+{n}") } else { format!("{n}") }
            }
            'u' => format!("{}", v.as_num() as u64),
            'x' => format!("{:x}", v.as_num() as u64),
            'X' => format!("{:X}", v.as_num() as u64),
            'o' => format!("{:o}", v.as_num() as u64),
            'f' => {
                let p = prec.unwrap_or(6);
                format!("{:.*}", p, v.as_num())
            }
            'g' | 'G' => {
                let val = v.as_num();
                format!("{val}")
            }
            'c' => {
                let n = v.as_num() as u32;
                if n != 0 || matches!(v, AwkVal::Num(_)) {
                    char::from_u32(n).unwrap_or('?').to_string()
                } else {
                    v.as_str().chars().next().unwrap_or('\0').to_string()
                }
            }
            's' => {
                let s = v.as_str();
                match prec { Some(p) => s.chars().take(p).collect(), None => s }
            }
            other => format!("{other}"),
        };
        if rendered.chars().count() < width {
            let pad_len = width - rendered.chars().count();
            let ch = if zero && !left { '0' } else { ' ' };
            let pad: String = core::iter::repeat(ch).take(pad_len).collect();
            if left { rendered.push_str(&pad); } else { rendered = format!("{pad}{rendered}"); }
        }
        out.push_str(&rendered);
    }
    out
}

fn is_awk_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else { return false };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn check_awk_stmt(res: Result<Signal, String>, exit_code: &mut Option<u8>) -> Result<Signal, String> {
    match res {
        Ok(Signal::Exit(c)) => {
            *exit_code = Some(c);
            Ok(Signal::Exit(c))
        }
        Ok(sig) => Ok(sig),
        Err(e) => {
            if let Some(code_str) = e.strip_prefix("__EXIT__:") {
                if let Ok(c) = code_str.parse::<u8>() {
                    *exit_code = Some(c);
                    return Ok(Signal::Exit(c));
                }
            }
            Err(e)
        }
    }
}

pub async fn run_awk(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut fs_opt: Option<String> = None;
    let mut assigns: Vec<(String, String)> = Vec::new();
    let mut prog_files: Vec<String> = Vec::new();
    let mut rest: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut opts_done = false;

    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("awk").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with('-') && a.len() > 1 {
            if a == "-F" || a == "--field-separator" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("awk", "-F").as_bytes()).await;
                    return 2;
                };
                fs_opt = Some(f.clone());
            } else if let Some(f) = a.strip_prefix("--field-separator=").or_else(|| a.strip_prefix("-F")) {
                fs_opt = Some(String::from(f));
            } else if a == "-v" || a == "--assign" {
                i += 1;
                let Some(val) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("awk", "-v").as_bytes()).await;
                    return 2;
                };
                let Some((k, v)) = val.split_once('=').filter(|(k, _)| is_awk_ident(k)) else {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("awk", "assignment", val).as_bytes()).await;
                    return 2;
                };
                assigns.push((String::from(k), String::from(v)));
            } else if let Some(val) = a.strip_prefix("--assign=").or_else(|| a.strip_prefix("-v")) {
                let Some((k, v)) = val.split_once('=').filter(|(k, _)| is_awk_ident(k)) else {
                    let _ = ctx.write_stderr(prontobox::help::invalid_arg("awk", "assignment", val).as_bytes()).await;
                    return 2;
                };
                assigns.push((String::from(k), String::from(v)));
            } else if a == "-f" || a == "--file" {
                i += 1;
                let Some(pf) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("awk", "-f").as_bytes()).await;
                    return 2;
                };
                prog_files.push(pf.clone());
            } else if let Some(pf) = a.strip_prefix("--file=").or_else(|| a.strip_prefix("-f")) {
                prog_files.push(String::from(pf));
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("awk", a).as_bytes()).await;
                return 2;
            }
        } else {
            rest.extend(args[i..].iter().cloned());
            break;
        }
        i += 1;
    }

    let script = if !prog_files.is_empty() {
        let mut combined = String::new();
        for pf in &prog_files {
            match ctx.read_file(pf).await {
                Ok(b) => { combined.push_str(&String::from_utf8_lossy(&b)); combined.push('\n'); }
                Err(e) => { let _ = ctx.write_stderr(format!("awk: {pf}: {e}\n").as_bytes()).await; return 2; }
            }
        }
        combined
    } else if !rest.is_empty() {
        rest.remove(0)
    } else {
        let _ = ctx.write_stderr(prontobox::help::missing_operand("awk").as_bytes()).await;
        return 2;
    };

    let toks = match tokenize_awk(&script) {
        Ok(t) => t,
        Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 2; }
    };
    let mut parser = AwkParser { toks, pos: 0 };
    let mut prog = match parser.parse_prog() {
        Ok(p) => p,
        Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 2; }
    };

    let mut vm = Vm {
        vars: HashMap::new(),
        arrays: HashMap::new(),
        fields: vec![String::new()],
        out: Vec::new(),
        files_out: HashMap::new(),
        funcs: prog.funcs.clone(),
    };
    vm.set_var("FS", AwkVal::Str(fs_opt.unwrap_or_else(|| String::from(" "))));
    vm.set_var("OFS", AwkVal::Str(String::from(" ")));
    vm.set_var("ORS", AwkVal::Str(String::from("\n")));
    vm.set_var("RS", AwkVal::Str(String::from("\n")));
    vm.set_var("SUBSEP", AwkVal::Str(String::from("\x1c")));
    vm.set_var("NR", AwkVal::Num(0.0));
    vm.set_var("FNR", AwkVal::Num(0.0));
    vm.set_var("NF", AwkVal::Num(0.0));
    for (k, v) in assigns {
        vm.set_var(&k, classify_field(&v));
    }

    let mut exit_code: Option<u8> = None;
    for st in &prog.begins {
        match check_awk_stmt(vm.exec_stmt(st), &mut exit_code) {
            Ok(Signal::Exit(_)) => break,
            Ok(_) => {}
            Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 2; }
        }
    }

    let has_files = rest.iter().any(|s| s.split_once('=').filter(|(k, _)| is_awk_ident(k)).is_none());
    let inputs: Vec<String> = if has_files { rest } else {
        for s in rest {
            if let Some((k, v)) = s.split_once('=').filter(|(k, _)| is_awk_ident(k)) {
                vm.set_var(k, classify_field(v));
            }
        }
        vec![String::from("-")]
    };
    if exit_code.is_none() && (!prog.rules.is_empty() || !prog.ends.is_empty()) {
        let mut nr = 0usize;
        for inp in inputs {
            if let Some((k, v)) = inp.split_once('=').filter(|(k, _)| is_awk_ident(k)) {
                vm.set_var(k, classify_field(v));
                continue;
            }
            let bytes = if inp == "-" {
                match ctx.read_stdin_all().await {
                    Ok(b) => b,
                    Err(e) => { let _ = ctx.write_stderr(format!("awk: {e}\n").as_bytes()).await; return 2; }
                }
            } else {
                match ctx.read_file(&inp).await {
                    Ok(b) => b,
                    Err(e) => { let _ = ctx.write_stderr(format!("awk: {inp}: {e}\n").as_bytes()).await; return 2; }
                }
            };
            vm.set_var("FILENAME", AwkVal::Str(inp));
            let text = String::from_utf8_lossy(&bytes);
            let rs = vm.get_var("RS").as_str();
            let recs: Vec<&str> = if text.is_empty() {
                Vec::new()
            } else if rs.is_empty() {
                text.split("\n\n").collect()
            } else {
                let mut v: Vec<&str> = text.split(&rs).collect();
                if text.ends_with(&rs) { v.pop(); }
                v
            };
            for (fi, rec) in recs.into_iter().enumerate() {
                nr += 1;
                vm.set_var("NR", AwkVal::Num(nr as f64));
                vm.set_var("FNR", AwkVal::Num((fi + 1) as f64));
                vm.set_record(rec);
                for rule in &mut prog.rules {
                    let matched = match &mut rule.pattern {
                        Pattern::Always => true,
                        Pattern::Expr(e) => match vm.eval_expr(e) {
                            Ok(v) => v.truthy(),
                            Err(err) => { let _ = ctx.write_stderr(format!("{err}\n").as_bytes()).await; return 2; }
                        },
                        Pattern::Range(p1, p2, active) => {
                            if !*active {
                                if vm.eval_expr(p1).map(|v| v.truthy()).unwrap_or(false) {
                                    *active = true;
                                    if vm.eval_expr(p2).map(|v| v.truthy()).unwrap_or(false) { *active = false; }
                                    true
                                } else { false }
                            } else {
                                if vm.eval_expr(p2).map(|v| v.truthy()).unwrap_or(false) { *active = false; }
                                true
                            }
                        }
                    };
                    if matched {
                        match check_awk_stmt(vm.exec_stmt(&rule.body), &mut exit_code) {
                            Ok(Signal::Next) => break,
                            Ok(Signal::Exit(_)) => break,
                            Ok(_) => {}
                            Err(err) => { let _ = ctx.write_stderr(format!("{err}\n").as_bytes()).await; return 2; }
                        }
                    }
                }
                if exit_code.is_some() { break; }
            }
            if exit_code.is_some() { break; }
        }
    }

    for st in &prog.ends {
        match check_awk_stmt(vm.exec_stmt(st), &mut exit_code) {
            Ok(Signal::Exit(_)) => break,
            Ok(_) => {}
            Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 2; }
        }
    }

    if !vm.out.is_empty() {
        let _ = ctx.write_stdout(&vm.out).await;
    }
    for (fname, (append, bytes)) in vm.files_out {
        let hp = normalize_host_rel(&ctx.cwd(), &fname);
        let mut final_b = if append { ctx.read_file(&fname).await.unwrap_or_default() } else { Vec::new() };
        final_b.extend_from_slice(&bytes);
        if let Err(e) = write_file_atomic(ctx, &hp, 0o644, &final_b).await {
            let _ = ctx.write_stderr(format!("awk: {fname}: {e}\n").as_bytes()).await;
            return 2;
        }
        ctx.on_mutated().await;
    }
    exit_code.unwrap_or(0)
}
