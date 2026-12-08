//! truncate [-c] [-r RFILE] [-s SIZE] FILE...: shrink or extend file size.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use crate::common::{emit_truncate, parse_size_suffix};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, entries, Out, STAT_FOLLOW, STDERR, STDOUT};

const NAMES: &[&str] = &[
    "to_stat",
    "to_trunc",
    "read_args",
    "request_stat",
    "request_trunc",
    "stat_ok",
    "stat_err",
    "trunc_ok",
    "trunc_err",
    "finish",
];

#[derive(Clone, Copy)]
enum SizeOp {
    Exact(u64),
    Add(u64),
    Sub(u64),
    AtMost(u64),
    AtLeast(u64),
    RoundDown(u64),
    RoundUp(u64),
}

impl SizeOp {
    fn parse(s: &str) -> Option<Self> {
        if let Some(rest) = s.strip_prefix('+') {
            Some(Self::Add(parse_size_suffix(rest)? as u64))
        } else if let Some(rest) = s.strip_prefix('-') {
            Some(Self::Sub(parse_size_suffix(rest)? as u64))
        } else if let Some(rest) = s.strip_prefix('<') {
            Some(Self::AtMost(parse_size_suffix(rest)? as u64))
        } else if let Some(rest) = s.strip_prefix('>') {
            Some(Self::AtLeast(parse_size_suffix(rest)? as u64))
        } else if let Some(rest) = s.strip_prefix('/') {
            let d = parse_size_suffix(rest)? as u64;
            if d == 0 { None } else { Some(Self::RoundDown(d)) }
        } else if let Some(rest) = s.strip_prefix('%') {
            let d = parse_size_suffix(rest)? as u64;
            if d == 0 { None } else { Some(Self::RoundUp(d)) }
        } else {
            Some(Self::Exact(parse_size_suffix(s)? as u64))
        }
    }

    fn needs_cur(&self) -> bool {
        !matches!(self, Self::Exact(_))
    }

    fn apply(&self, cur: u64) -> u64 {
        match *self {
            Self::Exact(n) => n,
            Self::Add(n) => cur.saturating_add(n),
            Self::Sub(n) => cur.saturating_sub(n),
            Self::AtMost(n) => cur.min(n),
            Self::AtLeast(n) => cur.max(n),
            Self::RoundDown(d) => (cur / d) * d,
            Self::RoundUp(d) => ((cur.saturating_add(d - 1)) / d) * d,
        }
    }
}

enum Task {
    RefStat(String),
    FileStat(String),
    Trunc(String, u64),
}

#[derive(Default)]
pub struct Truncate {
    no_create: bool,
    size_op: Option<SizeOp>,
    ref_file: Option<String>,
    files: Vec<String>,
    queue: VecDeque<Task>,
    current: Option<Task>,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Truncate {
    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.exit_code = 1;
        self.queue.clear();
    }

    fn parse_size(&mut self, v: &str) -> bool {
        match SizeOp::parse(v) {
            Some(op) => {
                self.size_op = Some(op);
                true
            }
            None => {
                self.syntax_err(&help::invalid_arg("truncate", "size", v));
                false
            }
        }
    }

    fn enqueue_targets(&mut self, op: SizeOp) {
        for f in self.files.clone() {
            if op.needs_cur() || self.no_create {
                self.queue.push_back(Task::FileStat(f));
            } else {
                self.queue.push_back(Task::Trunc(f, op.apply(0)));
            }
        }
    }

    fn parse_args(&mut self, argv: &[String]) {
        let mut i = 0;
        let mut opts_done = false;
        while i < argv.len() {
            let a = &argv[i];
            if !opts_done && a == "--" {
                opts_done = true;
                i += 1;
                continue;
            }
            if !opts_done && a == "--help" {
                if let Some(txt) = help::full_help("truncate") {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.queue.clear();
                return;
            }
            if !opts_done && a.starts_with("--") {
                if a == "--no-create" {
                    self.no_create = true;
                } else if let Some(v) = a.strip_prefix("--size=") {
                    if !self.parse_size(v) { return; }
                } else if a == "--size" {
                    i += 1;
                    let Some(v) = argv.get(i) else {
                        self.syntax_err(&help::missing_arg("truncate", "--size"));
                        return;
                    };
                    if !self.parse_size(v) { return; }
                } else if let Some(v) = a.strip_prefix("--reference=") {
                    self.ref_file = Some(String::from(v));
                } else if a == "--reference" {
                    i += 1;
                    let Some(v) = argv.get(i) else {
                        self.syntax_err(&help::missing_arg("truncate", "--reference"));
                        return;
                    };
                    self.ref_file = Some(v.clone());
                } else {
                    self.syntax_err(&help::invalid_opt("truncate", a));
                    return;
                }
                i += 1;
                continue;
            }
            if !opts_done && a.starts_with('-') && a.len() > 1 {
                let mut pos = 1;
                while pos < a.len() {
                    let Some(ch) = a[pos..].chars().next() else { break };
                    pos += ch.len_utf8();
                    match ch {
                        'c' => self.no_create = true,
                        's' => {
                            let rest = &a[pos..];
                            let val = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.syntax_err(&help::missing_arg("truncate", "-s"));
                                    return;
                                };
                                v.clone()
                            };
                            if !self.parse_size(&val) { return; }
                            break;
                        }
                        'r' => {
                            let rest = &a[pos..];
                            let val = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.syntax_err(&help::missing_arg("truncate", "-r"));
                                    return;
                                };
                                v.clone()
                            };
                            self.ref_file = Some(val);
                            break;
                        }
                        other => {
                            self.syntax_err(&help::invalid_short("truncate", other));
                            return;
                        }
                    }
                }
            } else {
                self.files.push(a.clone());
            }
            i += 1;
        }
        if self.files.is_empty() {
            self.syntax_err(&help::missing_operand("truncate"));
            return;
        }
        if self.size_op.is_none() && self.ref_file.is_none() {
            self.syntax_err(&help::try_help("truncate", "you must specify either '--size' or '--reference'"));
            return;
        }
        if let Some(rf) = self.ref_file.clone() {
            self.queue.push_back(Task::RefStat(rf));
        } else if let Some(op) = self.size_op {
            self.enqueue_targets(op);
        }
    }
}

impl Rules for Truncate {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => matches!(self.queue.front(), Some(Task::RefStat(_)) | Some(Task::FileStat(_))),
            "to_trunc" => matches!(self.queue.front(), Some(Task::Trunc(_, _))),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => self.parse_args(&args(event.data)),
            "request_stat" => match self.queue.pop_front() {
                Some(Task::RefStat(p)) => {
                    Out(&mut self.rows).text(STAT_FOLLOW, &p);
                    self.current = Some(Task::RefStat(p));
                }
                Some(Task::FileStat(p)) => {
                    Out(&mut self.rows).text(STAT_FOLLOW, &p);
                    self.current = Some(Task::FileStat(p));
                }
                _ => {}
            },
            "request_trunc" => {
                if let Some(Task::Trunc(p, sz)) = self.queue.pop_front() {
                    emit_truncate(&mut Out(&mut self.rows), !self.no_create, sz, &p);
                    self.current = Some(Task::Trunc(p, sz));
                }
            }
            "stat_ok" => {
                let sz = entries(event.data).first().map(|e| e.size).unwrap_or(0);
                match self.current.take() {
                    Some(Task::RefStat(_)) => {
                        let resolved = match self.size_op {
                            Some(op) => SizeOp::Exact(op.apply(sz)),
                            None => SizeOp::Exact(sz),
                        };
                        self.size_op = Some(resolved);
                        self.enqueue_targets(resolved);
                    }
                    Some(Task::FileStat(p)) => {
                        let target = self.size_op.map(|op| op.apply(sz)).unwrap_or(sz);
                        self.queue.push_front(Task::Trunc(p, target));
                    }
                    _ => {}
                }
            }
            "stat_err" => match self.current.take() {
                Some(Task::RefStat(rf)) => {
                    let msg = concat(&["truncate: cannot stat '", &rf, "': ", &String::from_utf8_lossy(event.data), "\n"]);
                    Out(&mut self.rows).text(STDERR, &msg);
                    self.exit_code = 1;
                }
                Some(Task::FileStat(p)) => {
                    let err_s = String::from_utf8_lossy(event.data);
                    let missing = err_s.contains("no such file")
                        || err_s.contains("No such file")
                        || err_s.contains("not found")
                        || err_s.contains("does not exist");
                    if missing {
                        if !self.no_create {
                            let target = self.size_op.map(|op| op.apply(0)).unwrap_or(0);
                            self.queue.push_front(Task::Trunc(p, target));
                        }
                    } else {
                        let msg = concat(&["truncate: cannot stat '", &p, "': ", &err_s, "\n"]);
                        Out(&mut self.rows).text(STDERR, &msg);
                        self.exit_code = 1;
                    }
                }
                _ => {}
            },
            "trunc_ok" => { self.current = None; }
            "trunc_err" => {
                if let Some(Task::Trunc(p, _)) = self.current.take() {
                    self.exit_code = 1;
                    let msg = concat(&["truncate: cannot open '", &p, "' for writing: ", &String::from_utf8_lossy(event.data), "\n"]);
                    Out(&mut self.rows).text(STDERR, &msg);
                }
            }
            "finish" => Out(&mut self.rows).exit(self.exit_code),
            _ => unreachable!(),
        }
    }
}
