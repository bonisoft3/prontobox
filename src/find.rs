//! find [-H|-L|-P] [PATH...] [EXPR]: walk directory trees deterministically and filter entries.
use crate::common::{
    base_name, err_msg, join_path, parse_u64, parse_usize, trim_trailing_slashes, ModeSpec,
};
use crate::help;
use alloc::{boxed::Box, collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Entry, Out, DIR, FILE, LIST, STAT, STAT_FOLLOW, STDERR, STDOUT, SYMLINK_KIND,
};

const NAMES: &[&str] = &[
    "to_stat", "to_list", "read_args", "request_stat", "request_list", "finish", "observe_stat",
    "observe_list", "fail_op",
];

#[derive(Clone, Copy)]
enum NumCmp {
    Exact(u64),
    Greater(u64),
    Less(u64),
}

impl NumCmp {
    fn parse(s: &str) -> Option<Self> {
        if let Some(rest) = s.strip_prefix('+') {
            Some(Self::Greater(parse_u64(rest)?))
        } else if let Some(rest) = s.strip_prefix('-') {
            Some(Self::Less(parse_u64(rest)?))
        } else {
            Some(Self::Exact(parse_u64(s)?))
        }
    }

    fn matches(&self, val: u64) -> bool {
        match *self {
            Self::Exact(n) => val == n,
            Self::Greater(n) => val > n,
            Self::Less(n) => val < n,
        }
    }
}

#[derive(Clone, Copy)]
enum PermMode {
    Exact(u32),
    All(u32),
    Any(u32),
}

#[derive(Clone)]
enum Expr {
    True,
    Name { pat: String, ci: bool },
    Path { pat: String, ci: bool },
    Type(u8),
    Empty,
    Size { cmp: NumCmp, unit: u64 },
    Perm(PermMode),
    Inum(NumCmp),
    Links(NumCmp),
    Uid(NumCmp),
    Gid(NumCmp),
    Print(bool),
    Prune,
    Quit,
    Not(Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
}

impl Expr {
    fn uses_empty(&self) -> bool {
        match self {
            Expr::Empty => true,
            Expr::Not(e) => e.uses_empty(),
            Expr::And(a, b) | Expr::Or(a, b) => a.uses_empty() || b.uses_empty(),
            _ => false,
        }
    }

    fn has_action(&self) -> bool {
        match self {
            Expr::Print(_) => true,
            Expr::Not(e) => e.has_action(),
            Expr::And(a, b) | Expr::Or(a, b) => a.has_action() || b.has_action(),
            _ => false,
        }
    }
}

fn match_char_class(pat: &[u8], ch: u8, ci: bool) -> Option<(bool, usize)> {
    let mut i = 0;
    let neg = pat.first().copied() == Some(b'!') || pat.first().copied() == Some(b'^');
    if neg { i += 1; }
    let norm = |b: u8| if ci { b.to_ascii_lowercase() } else { b };
    let target = norm(ch);
    let mut matched = false;
    let start = i;
    while i < pat.len() {
        if i > start && pat[i] == b']' {
            return Some((if neg { !matched } else { matched }, i + 1));
        }
        if i + 2 < pat.len() && pat[i + 1] == b'-' && pat[i + 2] != b']' {
            let lo = norm(pat[i]);
            let hi = norm(pat[i + 2]);
            if lo <= target && target <= hi { matched = true; }
            i += 3;
        } else {
            if norm(pat[i]) == target { matched = true; }
            i += 1;
        }
    }
    None
}

fn glob_match(pat: &str, text: &str, ci: bool) -> bool {
    fn inner(p: &[u8], s: &[u8], ci: bool) -> bool {
        let norm = |b: u8| if ci { b.to_ascii_lowercase() } else { b };
        let (mut pi, mut si) = (0, 0);
        let (mut star_p, mut star_s) = (None, 0);
        while si < s.len() {
            if pi < p.len() && p[pi] == b'*' {
                star_p = Some(pi);
                star_s = si;
                pi += 1;
            } else if pi < p.len() && p[pi] == b'?' {
                pi += 1;
                si += 1;
            } else if pi < p.len() && p[pi] == b'[' {
                if let Some((ok, skip)) = match_char_class(&p[pi + 1..], s[si], ci) {
                    if ok {
                        pi += 1 + skip;
                        si += 1;
                        continue;
                    }
                }
                if let Some(sp) = star_p {
                    pi = sp + 1;
                    star_s += 1;
                    si = star_s;
                } else { return false }
            } else if pi < p.len() && norm(p[pi]) == norm(s[si]) {
                pi += 1;
                si += 1;
            } else if let Some(sp) = star_p {
                pi = sp + 1;
                star_s += 1;
                si = star_s;
            } else {
                return false;
            }
        }
        while pi < p.len() && p[pi] == b'*' { pi += 1; }
        pi == p.len()
    }
    inner(pat.as_bytes(), text.as_bytes(), ci)
}

fn parse_size_arg(s: &str) -> Option<(NumCmp, u64)> {
    let bytes = s.as_bytes();
    if bytes.is_empty() { return None; }
    let (body, unit) = match bytes[bytes.len() - 1] {
        b'c' => (&s[..s.len() - 1], 1),
        b'w' => (&s[..s.len() - 1], 2),
        b'b' => (&s[..s.len() - 1], 512),
        b'k' => (&s[..s.len() - 1], 1024),
        b'M' => (&s[..s.len() - 1], 1048576),
        b'G' => (&s[..s.len() - 1], 1073741824),
        _ => (s, 512),
    };
    let cmp = NumCmp::parse(body)?;
    Some((cmp, unit))
}

fn parse_perm_arg(s: &str) -> Option<PermMode> {
    if let Some(rest) = s.strip_prefix('-') {
        let spec = ModeSpec::parse(rest)?;
        Some(PermMode::All(spec.apply(0, false)))
    } else if let Some(rest) = s.strip_prefix('/') {
        let spec = ModeSpec::parse(rest)?;
        Some(PermMode::Any(spec.apply(0, false)))
    } else {
        let spec = ModeSpec::parse(s)?;
        Some(PermMode::Exact(spec.apply(0, false)))
    }
}

#[derive(Clone)]
struct Node {
    path: String,
    depth: usize,
    root_dev: Option<u64>,
    entry: Option<Entry>,
    post_emit: bool,
    dir_empty: Option<bool>,
}

pub struct Find {
    roots: Vec<String>,
    expr: Expr,
    need_empty: bool,
    implicit_print: bool,
    maxdepth: Option<usize>,
    mindepth: usize,
    follow_cli: bool,
    follow_all: bool,
    depth_first: bool,
    xdev: bool,
    reversing_roots: bool,
    quit_now: bool,
    stat_queue: VecDeque<Node>,
    list_queue: VecDeque<Node>,
    traversal: Vec<Node>,
    cur_node: Option<Node>,
    out_buf: Vec<u8>,
    failed: bool,
    rows: Vec<u8>,
}

impl Default for Find {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            expr: Expr::True,
            need_empty: false,
            implicit_print: true,
            maxdepth: None,
            mindepth: 0,
            follow_cli: false,
            follow_all: false,
            depth_first: false,
            xdev: false,
            reversing_roots: true,
            quit_now: false,
            stat_queue: VecDeque::new(),
            list_queue: VecDeque::new(),
            traversal: Vec::new(),
            cur_node: None,
            out_buf: Vec::new(),
            failed: false,
            rows: Vec::new(),
        }
    }
}

struct ExprParser<'a> {
    args: &'a [String],
    pos: usize,
    maxdepth: &'a mut Option<usize>,
    mindepth: &'a mut usize,
    depth_first: &'a mut bool,
    xdev: &'a mut bool,
    help_requested: &'a mut bool,
}

impl<'a> ExprParser<'a> {
    fn peek(&self) -> Option<&'a str> { self.args.get(self.pos).map(String::as_str) }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_and()?;
        if *self.help_requested { return Ok(Expr::True); }
        while matches!(self.peek(), Some("-o" | "-or")) {
            self.pos += 1;
            let rhs = self.parse_and()?;
            if *self.help_requested { return Ok(Expr::True); }
            lhs = Expr::Or(Box::new(lhs), Box::new(rhs));
        }
        Ok(lhs)
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut lhs = self.parse_not()?;
        if *self.help_requested { return Ok(Expr::True); }
        loop {
            if matches!(self.peek(), Some("-a" | "-and")) {
                self.pos += 1;
                let rhs = self.parse_not()?;
                if *self.help_requested { return Ok(Expr::True); }
                lhs = Expr::And(Box::new(lhs), Box::new(rhs));
            } else if let Some(tok) = self.peek() {
                if tok == "-o" || tok == "-or" || tok == ")" { break; }
                let rhs = self.parse_not()?;
                if *self.help_requested { return Ok(Expr::True); }
                lhs = Expr::And(Box::new(lhs), Box::new(rhs));
            } else {
                break;
            }
        }
        Ok(lhs)
    }

    fn parse_not(&mut self) -> Result<Expr, String> {
        if matches!(self.peek(), Some("!" | "-not")) {
            self.pos += 1;
            return Ok(Expr::Not(Box::new(self.parse_not()?)));
        }
        self.parse_primary()
    }

    fn next_arg(&mut self, opt: &str) -> Result<String, String> {
        let Some(v) = self.args.get(self.pos).cloned() else {
            return Err(concat(&["missing argument to `", opt, "'"]));
        };
        self.pos += 1;
        Ok(v)
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        let Some(tok) = self.peek() else {
            return Err(String::from("expected expression"));
        };
        if tok == "--help" {
            *self.help_requested = true;
            return Ok(Expr::True);
        }
        self.pos += 1;
        Ok(match tok {
            "(" => {
                let inner = self.parse_or()?;
                if *self.help_requested { return Ok(Expr::True); }
                if self.peek() != Some(")") { return Err(String::from("missing `)'")); }
                self.pos += 1;
                inner
            }
            "-name" => Expr::Name { pat: self.next_arg("-name")?, ci: false },
            "-iname" => Expr::Name { pat: self.next_arg("-iname")?, ci: true },
            "-path" | "-wholename" => Expr::Path { pat: self.next_arg(tok)?, ci: false },
            "-ipath" | "-iwholename" => Expr::Path { pat: self.next_arg(tok)?, ci: true },
            "-type" => {
                let t = self.next_arg("-type")?;
                let kind = match t.as_str() {
                    "f" => FILE,
                    "d" => DIR,
                    "l" => SYMLINK_KIND,
                    "b" => 201,
                    "c" => 202,
                    "p" => 203,
                    "s" => 204,
                    _ => return Err(concat(&["unknown argument to -type: ", &t])),
                };
                Expr::Type(kind)
            }
            "-size" => {
                let s = self.next_arg("-size")?;
                let (cmp, unit) = parse_size_arg(&s).ok_or_else(|| concat(&["invalid argument `", &s, "' to `-size'"]))?;
                Expr::Size { cmp, unit }
            }
            "-perm" => {
                let s = self.next_arg("-perm")?;
                let perm = parse_perm_arg(&s).ok_or_else(|| concat(&["invalid mode `", &s, "'"]))?;
                Expr::Perm(perm)
            }
            "-inum" => {
                let s = self.next_arg("-inum")?;
                Expr::Inum(NumCmp::parse(&s).ok_or_else(|| concat(&["invalid argument `", &s, "' to `-inum'"]))?)
            }
            "-links" => {
                let s = self.next_arg("-links")?;
                Expr::Links(NumCmp::parse(&s).ok_or_else(|| concat(&["invalid argument `", &s, "' to `-links'"]))?)
            }
            "-uid" => {
                let s = self.next_arg("-uid")?;
                Expr::Uid(NumCmp::parse(&s).ok_or_else(|| concat(&["invalid argument `", &s, "' to `-uid'"]))?)
            }
            "-gid" => {
                let s = self.next_arg("-gid")?;
                Expr::Gid(NumCmp::parse(&s).ok_or_else(|| concat(&["invalid argument `", &s, "' to `-gid'"]))?)
            }
            "-empty" => Expr::Empty,
            "-print" => Expr::Print(false),
            "-print0" => Expr::Print(true),
            "-prune" => Expr::Prune,
            "-quit" => Expr::Quit,
            "-true" => Expr::True,
            "-false" => Expr::Not(Box::new(Expr::True)),
            "-depth" | "-d" => { *self.depth_first = true; Expr::True }
            "-xdev" | "-mount" => { *self.xdev = true; Expr::True }
            "-maxdepth" => {
                let s = self.next_arg("-maxdepth")?;
                let n = parse_usize(&s).ok_or_else(|| concat(&["invalid maxdepth '", &s, "'"]))?;
                *self.maxdepth = Some(n);
                Expr::True
            }
            "-mindepth" => {
                let s = self.next_arg("-mindepth")?;
                let n = parse_usize(&s).ok_or_else(|| concat(&["invalid mindepth '", &s, "'"]))?;
                *self.mindepth = n;
                Expr::True
            }
            other => return Err(concat(&["unknown predicate `", other, "'"])),
        })
    }
}

struct EvalResult {
    matched: bool,
    pruned: bool,
    quit: bool,
}

impl Find {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["find: ", msg, "\n"]));
        self.failed = true;
    }

    fn eval_expr(expr: &Expr, path: &str, entry: &Entry, dir_empty: Option<bool>, out: &mut Vec<u8>) -> EvalResult {
        match expr {
            Expr::True => EvalResult { matched: true, pruned: false, quit: false },
            Expr::Name { pat, ci } => EvalResult { matched: glob_match(pat, base_name(path), *ci), pruned: false, quit: false },
            Expr::Path { pat, ci } => EvalResult { matched: glob_match(pat, path, *ci), pruned: false, quit: false },
            Expr::Type(k) => EvalResult { matched: entry.kind == *k, pruned: false, quit: false },
            Expr::Empty => {
                let m = if entry.kind == DIR { dir_empty.unwrap_or(false) } else { entry.kind == FILE && entry.size == 0 };
                EvalResult { matched: m, pruned: false, quit: false }
            }
            Expr::Size { cmp, unit } => {
                let val = if entry.size == 0 { 0 } else { (entry.size + unit - 1) / unit };
                EvalResult { matched: cmp.matches(val), pruned: false, quit: false }
            }
            Expr::Perm(p) => {
                let mode = entry.mode & 0o7777;
                let m = match *p {
                    PermMode::Exact(v) => mode == v,
                    PermMode::All(v) => (mode & v) == v,
                    PermMode::Any(v) => v == 0 || (mode & v) != 0,
                };
                EvalResult { matched: m, pruned: false, quit: false }
            }
            Expr::Inum(c) => EvalResult { matched: c.matches(entry.ino), pruned: false, quit: false },
            Expr::Links(c) => EvalResult { matched: c.matches(entry.nlink), pruned: false, quit: false },
            Expr::Uid(c) => EvalResult { matched: c.matches(entry.uid as u64), pruned: false, quit: false },
            Expr::Gid(c) => EvalResult { matched: c.matches(entry.gid as u64), pruned: false, quit: false },
            Expr::Print(nul) => {
                out.extend_from_slice(path.as_bytes());
                out.push(if *nul { 0 } else { b'\n' });
                EvalResult { matched: true, pruned: false, quit: false }
            }
            Expr::Prune => EvalResult { matched: true, pruned: true, quit: false },
            Expr::Quit => EvalResult { matched: true, pruned: false, quit: true },
            Expr::Not(e) => {
                let r = Self::eval_expr(e, path, entry, dir_empty, out);
                EvalResult { matched: !r.matched, pruned: r.pruned, quit: r.quit }
            }
            Expr::And(a, b) => {
                let ra = Self::eval_expr(a, path, entry, dir_empty, out);
                if ra.quit || !ra.matched { return ra; }
                let rb = Self::eval_expr(b, path, entry, dir_empty, out);
                EvalResult { matched: rb.matched, pruned: ra.pruned || rb.pruned, quit: rb.quit }
            }
            Expr::Or(a, b) => {
                let ra = Self::eval_expr(a, path, entry, dir_empty, out);
                if ra.quit || ra.matched { return ra; }
                let rb = Self::eval_expr(b, path, entry, dir_empty, out);
                EvalResult { matched: rb.matched, pruned: ra.pruned || rb.pruned, quit: rb.quit }
            }
        }
    }

    fn emit_match(&mut self, path: &str, depth: usize, entry: &Entry, dir_empty: Option<bool>) -> bool {
        if depth < self.mindepth { return false; }
        let res = Self::eval_expr(&self.expr, path, entry, dir_empty, &mut self.out_buf);
        if res.quit {
            self.quit_now = true;
            self.stat_queue.clear();
            self.list_queue.clear();
            self.traversal.clear();
            return true;
        }
        if res.matched && self.implicit_print {
            self.out_buf.extend_from_slice(path.as_bytes());
            self.out_buf.push(b'\n');
        }
        res.pruned
    }

    fn advance(&mut self) {
        if self.quit_now { return; }
        while let Some(node) = self.traversal.pop() {
            if node.post_emit {
                if let Some(ref e) = node.entry {
                    let e = e.clone();
                    self.emit_match(&node.path, node.depth, &e, node.dir_empty);
                }
                if self.quit_now { return; }
                continue;
            }
            let Some(ref entry) = node.entry else { continue };
            let can_descend = self.maxdepth.map(|m| node.depth < m).unwrap_or(true);
            let same_dev = !self.xdev || node.root_dev.map(|d| d == entry.dev).unwrap_or(true);
            if entry.kind == DIR && same_dev && (can_descend || self.need_empty) {
                self.list_queue.push_back(node);
                return;
            }
            let e = entry.clone();
            self.emit_match(&node.path, node.depth, &e, None);
            if self.quit_now { return; }
        }
    }
}

impl Rules for Find {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => !self.stat_queue.is_empty(),
            "to_list" => !self.list_queue.is_empty(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let args = proto::args(event.data);
                let mut i = 0;
                while i < args.len() {
                    match args[i].as_str() {
                        "--help" => {
                            if let Some(txt) = help::full_help("find") {
                                self.out().text(STDOUT, &txt);
                            }
                            return;
                        }
                        "-H" => { self.follow_cli = true; self.follow_all = false; i += 1; }
                        "-L" => { self.follow_all = true; self.follow_cli = false; i += 1; }
                        "-P" => { self.follow_cli = false; self.follow_all = false; i += 1; }
                        "--" => { i += 1; break; }
                        _ => break,
                    }
                }
                while i < args.len() {
                    let a = &args[i];
                    if a.starts_with('-') || a == "!" || a == "(" || a == ")" { break; }
                    let p = trim_trailing_slashes(a);
                    self.roots.push(if a == "/" { String::from("/") } else { String::from(p) });
                    i += 1;
                }
                if self.roots.is_empty() { self.roots.push(String::from(".")); }
                let expr_args = &args[i..];
                if !expr_args.is_empty() {
                    let mut help_req = false;
                    let parsed = {
                        let mut p = ExprParser {
                            args: expr_args,
                            pos: 0,
                            maxdepth: &mut self.maxdepth,
                            mindepth: &mut self.mindepth,
                            depth_first: &mut self.depth_first,
                            xdev: &mut self.xdev,
                            help_requested: &mut help_req,
                        };
                        match p.parse_or() {
                            Ok(_expr) if *p.help_requested => Ok(Expr::True),
                            Ok(_expr) if p.pos < expr_args.len() => {
                                Err(concat(&["unexpected argument `", &expr_args[p.pos], "'"]))
                            }
                            other => other,
                        }
                    };
                    if help_req {
                        if let Some(txt) = help::full_help("find") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.roots.clear();
                        return;
                    }
                    match parsed {
                        Ok(expr) => {
                            self.need_empty = expr.uses_empty();
                            self.implicit_print = !expr.has_action();
                            self.expr = expr;
                        }
                        Err(msg) => {
                            self.out().text(STDERR, &help::try_help("find", &msg));
                            self.failed = true;
                            self.roots.clear();
                            return;
                        }
                    }
                }
                for r in self.roots.clone() {
                    self.stat_queue.push_back(Node {
                        path: r,
                        depth: 0,
                        root_dev: None,
                        entry: None,
                        post_emit: false,
                        dir_empty: None,
                    });
                }
            }
            "request_stat" => {
                if let Some(node) = self.stat_queue.pop_front() {
                    let p = node.path.clone();
                    let op = if self.follow_all || (self.follow_cli && node.depth == 0) {
                        STAT_FOLLOW
                    } else {
                        STAT
                    };
                    self.cur_node = Some(node);
                    self.out().text(op, &p);
                }
            }
            "observe_stat" => {
                if let Some(mut node) = self.cur_node.take() {
                    let e = proto::entries(event.data).into_iter().next();
                    if node.depth == 0 {
                        node.root_dev = e.as_ref().map(|x| x.dev);
                    }
                    node.entry = e;
                    self.traversal.push(node);
                    if self.stat_queue.is_empty() {
                        if self.reversing_roots {
                            self.reversing_roots = false;
                            self.traversal.reverse();
                        }
                        self.advance();
                    }
                }
            }
            "request_list" => {
                if let Some(node) = self.list_queue.pop_front() {
                    let p = node.path.clone();
                    self.cur_node = Some(node);
                    self.out().text(LIST, &p);
                }
            }
            "observe_list" => {
                if let Some(node) = self.cur_node.take() {
                    let mut children = proto::entries(event.data);
                    let empty = children.is_empty();
                    let pruned = if !self.depth_first {
                        if let Some(ref e) = node.entry {
                            self.emit_match(&node.path, node.depth, e, Some(empty))
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if self.quit_now { return; }
                    if self.depth_first {
                        self.traversal.push(Node {
                            path: node.path.clone(),
                            depth: node.depth,
                            root_dev: node.root_dev,
                            entry: node.entry.clone(),
                            post_emit: true,
                            dir_empty: Some(empty),
                        });
                    }
                    let can_descend = self.maxdepth.map(|m| node.depth < m).unwrap_or(true);
                    if can_descend && !pruned {
                        children.sort_by(|a, b| a.name.cmp(&b.name));
                        let mut symlink_nodes = Vec::new();
                        for child in children.into_iter().rev() {
                            let child_path = join_path(&node.path, &child.name);
                            if self.follow_all && child.kind == SYMLINK_KIND {
                                symlink_nodes.push(Node {
                                    path: child_path,
                                    depth: node.depth + 1,
                                    root_dev: node.root_dev,
                                    entry: None,
                                    post_emit: false,
                                    dir_empty: None,
                                });
                            } else {
                                self.traversal.push(Node {
                                    path: child_path,
                                    depth: node.depth + 1,
                                    root_dev: node.root_dev,
                                    entry: Some(child),
                                    post_emit: false,
                                    dir_empty: None,
                                });
                            }
                        }
                        for sn in symlink_nodes.into_iter().rev() {
                            self.stat_queue.push_back(sn);
                        }
                    }
                    if self.stat_queue.is_empty() {
                        self.advance();
                    }
                }
            }
            "fail_op" => {
                if let Some(node) = self.cur_node.take() {
                    let msg = concat(&["'", &node.path, "': ", &err_msg(event.data, 0)]);
                    self.fail(&msg);
                }
                if self.stat_queue.is_empty() {
                    if self.reversing_roots {
                        self.reversing_roots = false;
                        self.traversal.reverse();
                    }
                    self.advance();
                }
            }
            "finish" => {
                let buf = core::mem::take(&mut self.out_buf);
                let code = self.failed as u8;
                let mut w = self.out();
                if !buf.is_empty() { w.emit(STDOUT, &buf); }
                w.exit(code);
            }
            _ => unreachable!(),
        }
    }
}
