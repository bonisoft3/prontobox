//! uniq [-c] [-d|-D|-u] [-i] [-f N] [-s N] [-w N] [-z] [FILE]: filter repeated adjacent lines.
use crate::common::{emit_u32, err_msg, parse_usize};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, right, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR,
    STDOUT,
};

#[derive(Default)]
pub struct Uniq {
    count: bool,
    only_dup: bool,
    all_dup: bool,
    only_unique: bool,
    ignore_case: bool,
    zero_term: bool,
    skip_fields: usize,
    skip_chars: usize,
    check_chars: Option<usize>,
    inputs: VecDeque<String>,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    pending: Vec<u8>,
    group_key: Vec<u8>,
    group_first: Vec<u8>,
    group_lines: Vec<Vec<u8>>,
    group_count: u64,
    has_group: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

impl Uniq {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["uniq: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
    }
    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn key_slice<'a>(&self, line: &'a [u8]) -> &'a [u8] {
        let mut p = 0usize;
        for _ in 0..self.skip_fields {
            while p < line.len() && (line[p] == b' ' || line[p] == b'\t') { p += 1 }
            while p < line.len() && line[p] != b' ' && line[p] != b'\t' { p += 1 }
        }
        let skip = self.skip_chars.min(line.len() - p);
        let rest = &line[p + skip..];
        match self.check_chars {
            Some(n) => &rest[..n.min(rest.len())],
            None => rest,
        }
    }

    fn keys_equal(&self, a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() { return false }
        if !self.ignore_case { return a == b }
        a.iter().zip(b.iter()).all(|(&x, &y)| x.to_ascii_lowercase() == y.to_ascii_lowercase())
    }

    fn flush_group(&mut self) {
        if !self.has_group { return }
        let mut out = Vec::new();
        let eol = if self.zero_term { 0 } else { b'\n' };
        if self.all_dup {
            if self.group_count > 1 && !self.only_unique {
                for l in &self.group_lines {
                    out.extend_from_slice(l);
                    out.push(eol);
                }
            }
        } else {
            let show = if self.only_dup && self.only_unique {
                false
            } else if self.only_dup {
                self.group_count > 1
            } else if self.only_unique {
                self.group_count == 1
            } else {
                true
            };
            if show {
                if self.count {
                    out.extend_from_slice(right(&decimal(self.group_count), 7).as_bytes());
                    out.push(b' ');
                }
                out.extend_from_slice(&self.group_first);
                out.push(eol);
            }
        }
        if !out.is_empty() { self.out().emit(STDOUT, &out) }
        self.group_lines.clear();
        self.has_group = false;
        self.group_count = 0;
    }

    fn feed_line(&mut self, line: &[u8]) {
        let key = self.key_slice(line);
        if self.has_group && self.keys_equal(&self.group_key, key) {
            self.group_count += 1;
            if self.all_dup { self.group_lines.push(line.to_vec()) }
        } else {
            self.flush_group();
            self.has_group = true;
            self.group_key = key.to_vec();
            self.group_first = line.to_vec();
            self.group_count = 1;
            if self.all_dup { self.group_lines.push(line.to_vec()) }
        }
    }

    fn consume_chunk(&mut self, data: &[u8]) {
        let eol = if self.zero_term { 0 } else { b'\n' };
        if data.is_empty() {
            if !self.pending.is_empty() {
                let last = core::mem::take(&mut self.pending);
                self.feed_line(&last);
            }
            self.flush_group();
            self.at_eof = true;
            return;
        }
        self.pending.extend_from_slice(data);
        let mut start = 0;
        let buf = core::mem::take(&mut self.pending);
        for (i, &b) in buf.iter().enumerate() {
            if b == eol {
                self.feed_line(&buf[start..i]);
                start = i + 1;
            }
        }
        if start < buf.len() { self.pending.extend_from_slice(&buf[start..]) }
    }
}

impl Rules for Uniq {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_open" => !self.inputs.is_empty() && !self.next_is_stdin(),
            "to_stdin" => self.next_is_stdin(),
            "at_eof" => self.at_eof,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let args = proto::args(event.data);
                let mut i = 0;
                let mut literal = false;
                while i < args.len() {
                    let a = &args[i];
                    if !literal && a == "--" {
                        literal = true;
                        i += 1;
                        continue;
                    }
                    if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("uniq") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    }
                    if !literal && a.starts_with("--") {
                        if a == "--count" {
                            self.count = true;
                        } else if a == "--repeated" {
                            self.only_dup = true;
                        } else if a == "--all-repeated" || a.starts_with("--all-repeated=") {
                            self.all_dup = true;
                        } else if a == "--unique" {
                            self.only_unique = true;
                        } else if a == "--ignore-case" {
                            self.ignore_case = true;
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else if let Some(v) = a.strip_prefix("--skip-fields=") {
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("uniq", "number of fields", v)); return; };
                            self.skip_fields = n;
                        } else if a == "--skip-fields" {
                            i += 1;
                            let Some(n) = args.get(i).and_then(|s| parse_usize(s)) else { self.syntax_err(&help::try_help("uniq", "invalid number of fields to skip")); return; };
                            self.skip_fields = n;
                        } else if let Some(v) = a.strip_prefix("--skip-chars=") {
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("uniq", "number of bytes", v)); return; };
                            self.skip_chars = n;
                        } else if a == "--skip-chars" {
                            i += 1;
                            let Some(n) = args.get(i).and_then(|s| parse_usize(s)) else { self.syntax_err(&help::try_help("uniq", "invalid number of bytes to skip")); return; };
                            self.skip_chars = n;
                        } else if let Some(v) = a.strip_prefix("--check-chars=") {
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("uniq", "number of bytes", v)); return; };
                            self.check_chars = Some(n);
                        } else if a == "--check-chars" {
                            i += 1;
                            let Some(n) = args.get(i).and_then(|s| parse_usize(s)) else { self.syntax_err(&help::try_help("uniq", "invalid number of bytes to compare")); return; };
                            self.check_chars = Some(n);
                        } else {
                            self.syntax_err(&help::invalid_opt("uniq", a));
                            return;
                        }
                        i += 1;
                        continue;
                    }
                    if !literal && a.starts_with('-') && a.len() > 1 {
                        let mut pos = 1;
                        while pos < a.len() {
                            let Some(ch) = a[pos..].chars().next() else { break };
                            pos += ch.len_utf8();
                            match ch {
                                'c' => self.count = true,
                                'd' => self.only_dup = true,
                                'D' => self.all_dup = true,
                                'u' => self.only_unique = true,
                                'i' => self.ignore_case = true,
                                'z' => self.zero_term = true,
                                'f' | 's' | 'w' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = args.get(i) else {
                                            let opt = match ch { 'f' => "-f", 's' => "-s", _ => "-w" };
                                            self.syntax_err(&help::missing_arg("uniq", opt));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    let Some(n) = parse_usize(&val) else {
                                        self.syntax_err(&help::invalid_arg("uniq", "count", &val));
                                        return;
                                    };
                                    match ch {
                                        'f' => self.skip_fields = n,
                                        's' => self.skip_chars = n,
                                        _ => self.check_chars = Some(n),
                                    }
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("uniq", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        self.inputs.push_back(a.clone());
                    }
                    i += 1;
                }
                if self.inputs.is_empty() { self.inputs.push_back(String::from("-")) }
                if self.inputs.len() > 1 {
                    let extra = self.inputs[1].clone();
                    self.syntax_err(&help::try_help("uniq", &concat(&["extra operand '", &extra, "'"])));
                }
            }
            "request_open" => {
                self.current = self.inputs.pop_front().unwrap_or_default();
                self.at_eof = false;
                let p = self.current.clone();
                self.out().text(OPEN_READ, &p);
            }
            "open_and_read" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.handle = Some(h);
                self.at_eof = false;
                emit_u32(&mut self.out(), READ_FILE, h);
            }
            "fail_open" => {
                let msg = concat(&[&self.current, ": ", &err_msg(event.data, 0)]);
                self.fail(&msg);
            }
            "request_read" => {
                if let Some(h) = self.handle { emit_u32(&mut self.out(), READ_FILE, h) }
            }
            "request_stdin" => {
                if self.next_is_stdin() { self.current = self.inputs.pop_front().unwrap_or_default() }
                self.at_eof = false;
                self.out().emit(READ_STDIN, &[]);
            }
            "process" => self.consume_chunk(event.data),
            "request_close" => {
                if let Some(h) = self.handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, h) }
            }
            "next_input" => {}
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
