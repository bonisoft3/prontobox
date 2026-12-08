//! readlink [-f|-e|-m] [-n] [-q|-s|-v] [-z] FILE...: print symlink target or canonical path.
use crate::common::err_msg;
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Out, READLINK, REALPATH, STDERR, STDOUT};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CanonMode {
    None,
    Existing,
    Missing,
}

impl Default for CanonMode {
    fn default() -> Self { Self::None }
}

#[derive(Default)]
pub struct Readlink {
    canon: CanonMode,
    no_newline: bool,
    zero: bool,
    quiet: bool,
    verbose: bool,
    multi: bool,
    queue: VecDeque<String>,
    current: String,
    out_buf: Vec<u8>,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_resolve", "read_args", "request_resolve", "finish", "record_ok", "record_err",
];

fn normalize_lexical(raw: &str) -> Option<String> {
    if raw.starts_with('/') || raw.starts_with('\\') {
        return None;
    }
    let mut stack: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop()?;
        } else {
            stack.push(seg);
        }
    }
    Some(if stack.is_empty() { String::from(".") } else { stack.join("/") })
}

impl Readlink {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["readlink: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.queue.clear();
    }
    fn push_val(&mut self, val: &str) {
        self.out_buf.extend_from_slice(val.as_bytes());
        if self.zero {
            self.out_buf.push(0);
        } else if !(self.no_newline && !self.multi) {
            self.out_buf.push(b'\n');
        }
    }
}

impl Rules for Readlink {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_resolve" => !self.queue.is_empty(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let mut literal = false;
                for a in proto::args(event.data) {
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("readlink") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.queue.clear();
                        return;
                    } else if !literal && a.starts_with("--") {
                        match a.as_str() {
                            "--canonicalize" | "--canonicalize-existing" => self.canon = CanonMode::Existing,
                            "--canonicalize-missing" => self.canon = CanonMode::Missing,
                            "--no-newline" => self.no_newline = true,
                            "--quiet" | "--silent" => { self.quiet = true; self.verbose = false; }
                            "--verbose" => { self.verbose = true; self.quiet = false; }
                            "--zero" => self.zero = true,
                            _ => {
                                self.syntax_err(&help::invalid_opt("readlink", &a));
                                return;
                            }
                        }
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                'f' | 'e' => self.canon = CanonMode::Existing,
                                'm' => self.canon = CanonMode::Missing,
                                'n' => self.no_newline = true,
                                'q' | 's' => { self.quiet = true; self.verbose = false; }
                                'v' => { self.verbose = true; self.quiet = false; }
                                'z' => self.zero = true,
                                other => {
                                    self.syntax_err(&help::invalid_short("readlink", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        self.queue.push_back(a);
                    }
                }
                if self.queue.is_empty() {
                    self.syntax_err(&help::missing_operand("readlink"));
                }
                self.multi = self.queue.len() > 1;
            }
            "request_resolve" => {
                self.current = self.queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let op = if self.canon != CanonMode::None { REALPATH } else { READLINK };
                self.out().text(op, &p);
            }
            "record_ok" => {
                let val = if event.data.len() > 1 {
                    String::from_utf8_lossy(&event.data[1..]).into_owned()
                } else {
                    String::new()
                };
                self.push_val(&val);
            }
            "record_err" => {
                let cur = self.current.clone();
                let msg = err_msg(event.data, 0);
                if self.canon == CanonMode::Missing && !msg.contains("outside") {
                    if let Some(norm) = normalize_lexical(&cur) {
                        self.push_val(&norm);
                        return;
                    }
                }
                self.failed = true;
                if msg == "outside the working directory" || (self.verbose && !self.quiet) {
                    self.fail(&concat(&[&cur, ": ", &msg]));
                }
            }
            "finish" => {
                let buf = core::mem::take(&mut self.out_buf);
                let code = self.failed as u8;
                let mut w = self.out();
                if !buf.is_empty() {
                    w.emit(STDOUT, &buf);
                }
                w.exit(code);
            }
            _ => unreachable!(),
        }
    }
}
