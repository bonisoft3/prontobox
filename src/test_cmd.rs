//! test / [: evaluate POSIX conditional expressions, stating paths on demand.
use crate::common::err_msg;
use alloc::{collections::BTreeMap, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Entry, Out, DIR, FILE, STAT, STAT_FOLLOW, STDERR, SYMLINK_KIND};

const NAMES: &[&str] = &[
    "needs_stat", "parse_args", "request_stat", "finish", "observe_stat", "observe_missing",
];

enum Eval {
    Done(bool),
    NeedStat { path: String, follow: bool },
    SyntaxErr(String),
}

pub struct Test {
    bracket: bool,
    args: Vec<String>,
    /// Cached stat results keyed by `(follow, path)`.
    stats: BTreeMap<(bool, String), Option<Entry>>,
    pending_probe: Option<(bool, String)>,
    result_code: u8,
    rows: Vec<u8>,
}

impl Test {
    pub fn new(bracket: bool) -> Self {
        Self {
            bracket,
            args: Vec::new(),
            stats: BTreeMap::new(),
            pending_probe: None,
            result_code: 1,
            rows: Vec::new(),
        }
    }

    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }

    fn lookup_stat(&self, follow: bool, path: &str) -> Result<&Option<Entry>, Eval> {
        match self.stats.get(&(follow, String::from(path))) {
            Some(entry) => Ok(entry),
            None => Err(Eval::NeedStat { path: String::from(path), follow }),
        }
    }

    fn parse_int(s: &str) -> Result<i64, Eval> {
        let t = s.trim();
        t.parse::<i64>().map_err(|_| Eval::SyntaxErr(concat(&["integer expression expected: ", s])))
    }

    fn eval_or(&self, slice: &[String]) -> Result<bool, Eval> {
        let mut p = Parser { args: slice, pos: 0, host: self };
        let v = p.parse_or()?;
        if p.pos < p.args.len() {
            return Err(Eval::SyntaxErr(concat(&["unexpected argument: ", &p.args[p.pos]])));
        }
        Ok(v)
    }

    fn evaluate(&self) -> Eval {
        if self.bracket {
            if self.args.last().map(|s| s.as_str()) != Some("]") {
                return Eval::SyntaxErr(String::from("missing `]'"));
            }
            return self.eval_slice(&self.args[..self.args.len() - 1]);
        }
        self.eval_slice(&self.args)
    }

    fn eval_slice(&self, expr: &[String]) -> Eval {
        match expr.len() {
            0 => Eval::Done(false),
            1 => Eval::Done(!expr[0].is_empty()),
            2 if expr[0] == "!" => match self.eval_slice(&expr[1..]) {
                Eval::Done(v) => Eval::Done(!v),
                other => other,
            },
            3 if is_binary(&expr[1]) => match self.eval_binary(&expr[0], &expr[1], &expr[2]) {
                Ok(v) => Eval::Done(v),
                Err(e) => e,
            },
            _ => match self.eval_or(expr) {
                Ok(v) => Eval::Done(v),
                Err(e) => e,
            },
        }
    }

    fn eval_binary(&self, lhs: &str, op: &str, rhs: &str) -> Result<bool, Eval> {
        Ok(match op {
            "=" | "==" => lhs == rhs,
            "!=" => lhs != rhs,
            "<" => lhs < rhs,
            ">" => lhs > rhs,
            "-eq" => Self::parse_int(lhs)? == Self::parse_int(rhs)?,
            "-ne" => Self::parse_int(lhs)? != Self::parse_int(rhs)?,
            "-lt" => Self::parse_int(lhs)? < Self::parse_int(rhs)?,
            "-le" => Self::parse_int(lhs)? <= Self::parse_int(rhs)?,
            "-gt" => Self::parse_int(lhs)? > Self::parse_int(rhs)?,
            "-ge" => Self::parse_int(lhs)? >= Self::parse_int(rhs)?,
            "-nt" => match (self.lookup_stat(true, lhs)?, self.lookup_stat(true, rhs)?) {
                (Some(a), Some(b)) => a.mtime > b.mtime,
                (Some(_), None) => true,
                _ => false,
            },
            "-ot" => match (self.lookup_stat(true, lhs)?, self.lookup_stat(true, rhs)?) {
                (Some(a), Some(b)) => a.mtime < b.mtime,
                (None, Some(_)) => true,
                _ => false,
            },
            "-ef" => match (self.lookup_stat(true, lhs)?, self.lookup_stat(true, rhs)?) {
                (Some(a), Some(b)) => a.ino != 0 && a.dev == b.dev && a.ino == b.ino,
                _ => false,
            },
            _ => unreachable!(),
        })
    }

    fn step_eval(&mut self) {
        self.pending_probe = None;
        match self.evaluate() {
            Eval::Done(v) => self.result_code = if v { 0 } else { 1 },
            Eval::NeedStat { path, follow } => self.pending_probe = Some((follow, path)),
            Eval::SyntaxErr(msg) => {
                let prefix = if self.bracket { "[: " } else { "test: " };
                let full = concat(&[prefix, &msg, "\n"]);
                self.out().text(STDERR, &full);
                self.result_code = 2;
                let _ = err_msg(&[], 0);
            }
        }
    }
}

fn is_unary(s: &str) -> bool {
    matches!(
        s,
        "-n" | "-z" | "-e" | "-f" | "-d" | "-L" | "-h" | "-s" | "-r" | "-w" | "-x"
            | "-b" | "-c" | "-p" | "-S" | "-u" | "-g" | "-k"
    )
}

fn is_binary(s: &str) -> bool {
    matches!(
        s,
        "=" | "==" | "!=" | "<" | ">" | "-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge" | "-nt"
            | "-ot" | "-ef"
    )
}

struct Parser<'a> {
    args: &'a [String],
    pos: usize,
    host: &'a Test,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a str> { self.args.get(self.pos).map(String::as_str) }

    fn parse_or(&mut self) -> Result<bool, Eval> {
        let mut lhs = self.parse_and()?;
        while self.peek() == Some("-o") {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = lhs || rhs;
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<bool, Eval> {
        let mut lhs = self.parse_not()?;
        while self.peek() == Some("-a") {
            self.pos += 1;
            let rhs = self.parse_not()?;
            lhs = lhs && rhs;
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<bool, Eval> {
        if self.peek() == Some("!") {
            self.pos += 1;
            return Ok(!self.parse_not()?);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<bool, Eval> {
        let Some(tok) = self.peek() else {
            return Err(Eval::SyntaxErr(String::from("argument expected")));
        };
        if tok == "(" {
            self.pos += 1;
            if self.peek() == Some(")") {
                return Err(Eval::SyntaxErr(String::from("empty parentheses")));
            }
            let v = self.parse_or()?;
            if self.peek() != Some(")") {
                return Err(Eval::SyntaxErr(String::from("missing `)'")));
            }
            self.pos += 1;
            return Ok(v);
        }
        if let Some(op) = self.args.get(self.pos + 1).map(String::as_str) {
            if is_binary(op) && self.args.get(self.pos + 2).is_some() {
                let lhs = tok;
                let rhs = &self.args[self.pos + 2];
                self.pos += 3;
                return self.host.eval_binary(lhs, op, rhs);
            }
        }
        if is_unary(tok) && self.args.get(self.pos + 1).is_some() {
            let arg = &self.args[self.pos + 1];
            self.pos += 2;
            return match tok {
                "-n" => Ok(!arg.is_empty()),
                "-z" => Ok(arg.is_empty()),
                "-L" | "-h" => Ok(self.host.lookup_stat(false, arg)?.as_ref().map(|e| e.kind == SYMLINK_KIND).unwrap_or(false)),
                op => {
                    let entry = self.host.lookup_stat(true, arg)?;
                    Ok(match (op, entry) {
                        (_, None) => false,
                        ("-e", Some(_)) => true,
                        ("-f", Some(e)) => e.kind == FILE,
                        ("-d", Some(e)) => e.kind == DIR,
                        ("-s", Some(e)) => e.size > 0,
                        ("-r", Some(e)) => (e.mode & 0o444) != 0,
                        ("-w", Some(e)) => (e.mode & 0o222) != 0,
                        ("-x", Some(e)) => (e.mode & 0o111) != 0,
                        ("-u", Some(e)) => (e.mode & 0o4000) != 0,
                        ("-g", Some(e)) => (e.mode & 0o2000) != 0,
                        ("-k", Some(e)) => (e.mode & 0o1000) != 0,
                        ("-b" | "-c" | "-p" | "-S", Some(e)) => e.kind != FILE && e.kind != DIR && e.kind != SYMLINK_KIND,
                        _ => false,
                    })
                }
            };
        }
        self.pos += 1;
        Ok(!tok.is_empty())
    }
}

impl Rules for Test {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "needs_stat" => self.pending_probe.is_some(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "parse_args" => {
                self.args = proto::args(event.data);
                self.step_eval();
            }
            "request_stat" => {
                if let Some((follow, ref path)) = self.pending_probe {
                    let op = if follow { STAT_FOLLOW } else { STAT };
                    let p = path.clone();
                    self.out().text(op, &p);
                }
            }
            "observe_stat" => {
                if let Some(key) = self.pending_probe.take() {
                    let entry = proto::entries(event.data).into_iter().next();
                    self.stats.insert(key, entry);
                }
                self.step_eval();
            }
            "observe_missing" => {
                if let Some(key) = self.pending_probe.take() {
                    self.stats.insert(key, None);
                }
                self.step_eval();
            }
            "finish" => {
                let code = self.result_code;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
