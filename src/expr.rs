//! expr EXPRESSION: POSIX expression evaluator (`#![no_std]`).
use crate::common::decimal_i128;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, Out, STDERR, STDOUT};

#[derive(Clone)]
enum Val {
    Int(i128),
    Str(String),
}

impl Val {
    fn as_str(&self) -> String {
        match self {
            Val::Int(n) => decimal_i128(*n),
            Val::Str(s) => s.clone(),
        }
    }
    fn as_int(&self) -> Option<i128> {
        match self {
            Val::Int(n) => Some(*n),
            Val::Str(s) => parse_i128(s),
        }
    }
    fn is_truthy(&self) -> bool {
        match self {
            Val::Int(n) => *n != 0,
            Val::Str(s) => !s.is_empty() && parse_i128(s) != Some(0),
        }
    }
}

fn parse_i128(s: &str) -> Option<i128> {
    if s.is_empty() { return None }
    let (neg, digits) = if let Some(r) = s.strip_prefix('-') { (true, r) } else { (false, s) };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) { return None }
    let mut v: i128 = 0;
    for b in digits.bytes() {
        let d = (b - b'0') as i128;
        v = v.checked_mul(10)?;
        v = if neg { v.checked_sub(d)? } else { v.checked_add(d)? };
    }
    Some(v)
}

struct Parser {
    toks: Vec<String>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&str> { self.toks.get(self.pos).map(String::as_str) }
    fn next(&mut self) -> Option<String> {
        let s = self.toks.get(self.pos)?.clone();
        self.pos += 1;
        Some(s)
    }

    fn eval_or(&mut self) -> Result<Val, &'static str> {
        let mut lhs = self.eval_and()?;
        while self.peek() == Some("|") {
            self.next();
            let rhs = self.eval_and()?;
            if !lhs.is_truthy() {
                lhs = if rhs.is_truthy() { rhs } else { Val::Int(0) };
            }
        }
        Ok(lhs)
    }

    fn eval_and(&mut self) -> Result<Val, &'static str> {
        let mut lhs = self.eval_cmp()?;
        while self.peek() == Some("&") {
            self.next();
            let rhs = self.eval_cmp()?;
            if !(lhs.is_truthy() && rhs.is_truthy()) {
                lhs = Val::Int(0);
            }
        }
        Ok(lhs)
    }

    fn eval_cmp(&mut self) -> Result<Val, &'static str> {
        let mut lhs = self.eval_add()?;
        while let Some(op) = self.peek().filter(|op| matches!(*op, "=" | "!=" | "<" | "<=" | ">" | ">=")) {
            let op = String::from(op);
            self.next();
            let rhs = self.eval_add()?;
            let ord = match (lhs.as_int(), rhs.as_int()) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => lhs.as_str().cmp(&rhs.as_str()),
            };
            let ok = match op.as_str() {
                "=" => ord.is_eq(),
                "!=" => !ord.is_eq(),
                "<" => ord.is_lt(),
                "<=" => ord.is_le(),
                ">" => ord.is_gt(),
                ">=" => ord.is_ge(),
                _ => unreachable!(),
            };
            lhs = Val::Int(if ok { 1 } else { 0 });
        }
        Ok(lhs)
    }

    fn eval_add(&mut self) -> Result<Val, &'static str> {
        let mut lhs = self.eval_mul()?;
        while let Some(op) = self.peek().filter(|op| *op == "+" || *op == "-") {
            let plus = op == "+";
            self.next();
            let rhs = self.eval_mul()?;
            let a = lhs.as_int().ok_or("non-integer argument")?;
            let b = rhs.as_int().ok_or("non-integer argument")?;
            let res = if plus { a.checked_add(b) } else { a.checked_sub(b) }.ok_or("integer overflow")?;
            lhs = Val::Int(res);
        }
        Ok(lhs)
    }

    fn eval_mul(&mut self) -> Result<Val, &'static str> {
        let mut lhs = self.eval_colon()?;
        while let Some(op) = self.peek().filter(|op| matches!(*op, "*" | "/" | "%")) {
            let op = String::from(op);
            self.next();
            let rhs = self.eval_colon()?;
            let a = lhs.as_int().ok_or("non-integer argument")?;
            let b = rhs.as_int().ok_or("non-integer argument")?;
            let res = match op.as_str() {
                "*" => a.checked_mul(b).ok_or("integer overflow")?,
                "/" => {
                    if b == 0 { return Err("division by zero") }
                    a.checked_div(b).ok_or("integer overflow")?
                }
                "%" => {
                    if b == 0 { return Err("division by zero") }
                    a.checked_rem(b).ok_or("integer overflow")?
                }
                _ => unreachable!(),
            };
            lhs = Val::Int(res);
        }
        Ok(lhs)
    }

    fn eval_colon(&mut self) -> Result<Val, &'static str> {
        let mut lhs = self.eval_primary()?;
        while self.peek() == Some(":") {
            self.next();
            let rhs = self.eval_primary()?;
            lhs = bre_match(&lhs.as_str(), &rhs.as_str());
        }
        Ok(lhs)
    }

    fn eval_primary(&mut self) -> Result<Val, &'static str> {
        let tok = self.next().ok_or("syntax error: missing operand")?;
        match tok.as_str() {
            "(" => {
                let v = self.eval_or()?;
                if self.next().as_deref() != Some(")") {
                    return Err("syntax error: missing ')'");
                }
                Ok(v)
            }
            "match" => {
                let s = self.eval_primary()?.as_str();
                let re = self.eval_primary()?.as_str();
                Ok(bre_match(&s, &re))
            }
            "substr" => {
                let s = self.eval_primary()?.as_str();
                let pos = self.eval_primary()?.as_int().ok_or("non-integer argument")?;
                let len = self.eval_primary()?.as_int().ok_or("non-integer argument")?;
                if pos <= 0 || len <= 0 {
                    return Ok(Val::Str(String::new()));
                }
                let start = (pos - 1) as usize;
                let sub: String = s.chars().skip(start).take(len as usize).collect();
                Ok(Val::Str(sub))
            }
            "index" => {
                let s = self.eval_primary()?.as_str();
                let chars = self.eval_primary()?.as_str();
                for (idx, ch) in s.chars().enumerate() {
                    if chars.contains(ch) {
                        return Ok(Val::Int((idx + 1) as i128));
                    }
                }
                Ok(Val::Int(0))
            }
            "length" => {
                let s = self.eval_primary()?.as_str();
                Ok(Val::Int(s.chars().count() as i128))
            }
            "+" => {
                let literal = self.next().ok_or("syntax error: missing operand after '+'")?;
                Ok(Val::Str(literal))
            }
            _ => Ok(Val::Str(tok)),
        }
    }
}

/// Anchored POSIX BRE matcher supporting `.`, `*`, `+`, `?` (BRE literals unless `\+` etc.), `[abc]`, `\(...\)`.
fn bre_match(text: &str, pat: &str) -> Val {
    let tb: Vec<char> = text.chars().collect();
    let atoms = parse_bre(pat);
    let mut cap: Option<String> = None;
    let has_cap = atoms.iter().any(|a| matches!(a.kind, AtomKind::CapOpen | AtomKind::CapClose));
    if let Some(end) = match_atoms(&atoms, 0, &tb, 0, None, &mut cap) {
        if has_cap {
            Val::Str(cap.unwrap_or_default())
        } else {
            Val::Int(end as i128)
        }
    } else if has_cap {
        Val::Str(String::new())
    } else {
        Val::Int(0)
    }
}

#[derive(Clone)]
enum AtomKind {
    Any,
    Lit(char),
    Class { neg: bool, chars: Vec<char>, ranges: Vec<(char, char)> },
    CapOpen,
    CapClose,
    End,
}
#[derive(Clone)]
struct Atom {
    kind: AtomKind,
    star: bool,
}

fn parse_bre(pat: &str) -> Vec<Atom> {
    let cs: Vec<char> = pat.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        if i == 0 && cs[i] == '^' { i += 1; continue; }
        if i + 1 == cs.len() && cs[i] == '$' {
            i += 1;
            out.push(Atom { kind: AtomKind::End, star: false });
            continue;
        }
        let kind = if cs[i] == '\\' && i + 1 < cs.len() {
            i += 1;
            let c = cs[i];
            i += 1;
            match c {
                '(' => { out.push(Atom { kind: AtomKind::CapOpen, star: false }); continue; }
                ')' => { out.push(Atom { kind: AtomKind::CapClose, star: false }); continue; }
                other => AtomKind::Lit(other),
            }
        } else if cs[i] == '.' {
            i += 1;
            AtomKind::Any
        } else if cs[i] == '[' {
            i += 1;
            let neg = i < cs.len() && cs[i] == '^';
            if neg { i += 1; }
            let mut chars = Vec::new();
            let mut ranges = Vec::new();
            let mut first = true;
            while i < cs.len() && (cs[i] != ']' || first) {
                first = false;
                let c = cs[i];
                if i + 2 < cs.len() && cs[i + 1] == '-' && cs[i + 2] != ']' {
                    ranges.push((c, cs[i + 2]));
                    i += 3;
                } else {
                    chars.push(c);
                    i += 1;
                }
            }
            if i < cs.len() && cs[i] == ']' { i += 1; }
            AtomKind::Class { neg, chars, ranges }
        } else {
            let c = cs[i];
            i += 1;
            AtomKind::Lit(c)
        };
        let star = i < cs.len() && cs[i] == '*';
        if star { i += 1; }
        out.push(Atom { kind, star });
    }
    out
}

fn atom_matches(kind: &AtomKind, c: char) -> bool {
    match kind {
        AtomKind::Any => true,
        AtomKind::Lit(x) => *x == c,
        AtomKind::Class { neg, chars, ranges } => {
            let hit = chars.contains(&c) || ranges.iter().any(|&(a, b)| c >= a && c <= b);
            if *neg { !hit } else { hit }
        }
        AtomKind::CapOpen | AtomKind::CapClose | AtomKind::End => false,
    }
}

fn match_atoms(
    atoms: &[Atom],
    ai: usize,
    text: &[char],
    ti: usize,
    cap_start: Option<usize>,
    cap_out: &mut Option<String>,
) -> Option<usize> {
    if ai == atoms.len() {
        return Some(ti);
    }
    match atoms[ai].kind {
        AtomKind::CapOpen => return match_atoms(atoms, ai + 1, text, ti, Some(ti), cap_out),
        AtomKind::CapClose => {
            if let Some(cs) = cap_start {
                *cap_out = Some(text[cs..ti].iter().collect());
            }
            return match_atoms(atoms, ai + 1, text, ti, None, cap_out);
        }
        AtomKind::End => {
            return if ti == text.len() { match_atoms(atoms, ai + 1, text, ti, cap_start, cap_out) } else { None };
        }
        _ => {}
    }
    if atoms[ai].star {
        let mut max_ti = ti;
        while max_ti < text.len() && atom_matches(&atoms[ai].kind, text[max_ti]) {
            max_ti += 1;
        }
        for k in (ti..=max_ti).rev() {
            if let Some(end) = match_atoms(atoms, ai + 1, text, k, cap_start, cap_out) {
                return Some(end);
            }
        }
        None
    } else if ti < text.len() && atom_matches(&atoms[ai].kind, text[ti]) {
        match_atoms(atoms, ai + 1, text, ti + 1, cap_start, cap_out)
    } else {
        None
    }
}

#[derive(Default)]
pub struct Expr {
    rows: Vec<u8>,
}

impl Rules for Expr {
    fn implements(&self, name: &str) -> bool { name == "run" }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }
    fn reduce(&mut self, name: &str, event: &Event) {
        if name != "run" { unreachable!() }
        let argv = args(event.data);
        let toks = if argv.first().map(String::as_str) == Some("--") {
            argv[1..].to_vec()
        } else {
            argv
        };
        let mut out = Out(&mut self.rows);
        if toks.is_empty() {
            out.text(STDERR, "expr: missing operand\n");
            out.exit(2);
            return;
        }
        let mut parser = Parser { toks, pos: 0 };
        match parser.eval_or() {
            Ok(v) if parser.pos == parser.toks.len() => {
                let line = concat(&[&v.as_str(), "\n"]);
                out.text(STDOUT, &line);
                out.exit(if v.is_truthy() { 0 } else { 1 });
            }
            Ok(_) => {
                out.text(STDERR, "expr: syntax error: unexpected argument\n");
                out.exit(2);
            }
            Err(e) => {
                out.text(STDERR, &concat(&["expr: ", e, "\n"]));
                out.exit(2);
            }
        }
        let _ = decimal;
    }
}
