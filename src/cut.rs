//! cut (-b|-c|-f) LIST [-d DELIM] [-s] [-z] [--complement] [--output-delimiter=STR] [FILE...].
use crate::common::{emit_u32, err_msg, parse_usize};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum CutMode { None, Bytes, Chars, Fields }

#[derive(Clone, Copy)]
struct Range { start: usize, end: usize }

pub struct Cut {
    mode: CutMode,
    ranges: Vec<Range>,
    delim: u8,
    only_delimited: bool,
    complement: bool,
    zero_term: bool,
    out_delim: Option<Vec<u8>>,
    inputs: VecDeque<String>,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    pending: Vec<u8>,
    rows: Vec<u8>,
}

impl Default for Cut {
    fn default() -> Self {
        Self {
            mode: CutMode::None,
            ranges: Vec::new(),
            delim: b'\t',
            only_delimited: false,
            complement: false,
            zero_term: false,
            out_delim: None,
            inputs: VecDeque::new(),
            current: String::new(),
            handle: None,
            at_eof: false,
            failed: false,
            pending: Vec::new(),
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

impl Cut {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["cut: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
    }
    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn parse_ranges(&mut self, spec: &str) -> bool {
        if spec.is_empty() {
            self.syntax_err(&help::invalid_arg("cut", "list", spec));
            return false;
        }
        let mut parsed = Vec::new();
        for part in spec.split(',') {
            if part.is_empty() {
                self.syntax_err(&help::invalid_arg("cut", "list", spec));
                return false;
            }
            if let Some(dash) = part.find('-') {
                let left = &part[..dash];
                let right = &part[dash + 1..];
                if left.is_empty() && right.is_empty() {
                    self.syntax_err(&help::try_help("cut", "invalid range with no endpoint: -"));
                    return false;
                }
                let s = if left.is_empty() { 1 } else {
                    match parse_usize(left) {
                        Some(n) if n >= 1 => n,
                        _ => { self.syntax_err(&help::invalid_arg("cut", "position", part)); return false; }
                    }
                };
                let e = if right.is_empty() { usize::MAX } else {
                    match parse_usize(right) {
                        Some(n) if n >= 1 => n,
                        _ => { self.syntax_err(&help::invalid_arg("cut", "position", part)); return false; }
                    }
                };
                if e < s {
                    self.syntax_err(&help::try_help("cut", "invalid decreasing range"));
                    return false;
                }
                parsed.push(Range { start: s, end: e });
            } else {
                let Some(n) = parse_usize(part).filter(|&v| v >= 1) else {
                    self.syntax_err(&help::invalid_arg("cut", "position", part));
                    return false;
                };
                parsed.push(Range { start: n, end: n });
            }
        }
        parsed.sort_by_key(|r| (r.start, r.end));
        let mut merged: Vec<Range> = Vec::new();
        for r in parsed {
            if let Some(last) = merged.last_mut() {
                if r.start <= last.end.saturating_add(1) {
                    last.end = last.end.max(r.end);
                    continue;
                }
            }
            merged.push(r);
        }
        self.ranges = merged;
        true
    }

    fn set_delim(&mut self, val: &str) -> bool {
        if val.is_empty() {
            self.delim = 0;
            true
        } else if val.len() == 1 {
            self.delim = val.as_bytes()[0];
            true
        } else {
            self.syntax_err(&help::try_help("cut", "the delimiter must be a single character"));
            false
        }
    }

    fn selected(&self, idx_1based: usize) -> bool {
        let hit = self.ranges.iter().any(|r| idx_1based >= r.start && idx_1based <= r.end);
        if self.complement { !hit } else { hit }
    }

    fn cut_line(&self, line: &[u8], out: &mut Vec<u8>) {
        let eol = if self.zero_term { 0 } else { b'\n' };
        match self.mode {
            CutMode::Bytes => {
                let sep = self.out_delim.as_deref();
                let mut in_sel = false;
                let mut first = true;
                for (i, &b) in line.iter().enumerate() {
                    if self.selected(i + 1) {
                        if let Some(d) = sep {
                            if !in_sel && !first { out.extend_from_slice(d) }
                        }
                        out.push(b);
                        in_sel = true;
                        first = false;
                    } else {
                        in_sel = false;
                    }
                }
            }
            CutMode::Chars => {
                let s = String::from_utf8_lossy(line);
                let sep = self.out_delim.as_deref();
                let mut in_sel = false;
                let mut first = true;
                let mut buf = [0u8; 4];
                for (i, ch) in s.chars().enumerate() {
                    if self.selected(i + 1) {
                        if let Some(d) = sep {
                            if !in_sel && !first { out.extend_from_slice(d) }
                        }
                        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        in_sel = true;
                        first = false;
                    } else {
                        in_sel = false;
                    }
                }
            }
            CutMode::Fields => {
                if !line.contains(&self.delim) {
                    if !self.only_delimited {
                        out.extend_from_slice(line);
                        out.push(eol);
                    }
                    return;
                }
                let d_arr = [self.delim];
                let sep = self.out_delim.as_deref().unwrap_or(&d_arr);
                let mut first = true;
                for (i, field) in line.split(|&b| b == self.delim).enumerate() {
                    if self.selected(i + 1) {
                        if !first { out.extend_from_slice(sep) }
                        out.extend_from_slice(field);
                        first = false;
                    }
                }
            }
            CutMode::None => {}
        }
        out.push(eol);
    }

    fn consume_chunk(&mut self, data: &[u8]) {
        let mut out = Vec::new();
        let eol = if self.zero_term { 0 } else { b'\n' };
        if data.is_empty() {
            if !self.pending.is_empty() {
                let last = core::mem::take(&mut self.pending);
                self.cut_line(&last, &mut out);
                if !out.is_empty() { self.out().emit(STDOUT, &out) }
            }
            self.at_eof = true;
            return;
        }
        self.pending.extend_from_slice(data);
        let mut start = 0;
        let buf = core::mem::take(&mut self.pending);
        for (i, &b) in buf.iter().enumerate() {
            if b == eol {
                self.cut_line(&buf[start..i], &mut out);
                start = i + 1;
            }
        }
        if start < buf.len() { self.pending.extend_from_slice(&buf[start..]) }
        if !out.is_empty() { self.out().emit(STDOUT, &out) }
    }
}

impl Rules for Cut {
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
                let mut spec: Option<String> = None;
                while i < args.len() {
                    let a = &args[i];
                    if !literal && a == "--" {
                        literal = true;
                        i += 1;
                        continue;
                    }
                    if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("cut") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    }
                    if !literal && a.starts_with("--") {
                        if a == "--complement" {
                            self.complement = true;
                        } else if a == "--only-delimited" {
                            self.only_delimited = true;
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else if let Some(v) = a.strip_prefix("--output-delimiter=") {
                            self.out_delim = Some(v.as_bytes().to_vec());
                        } else if a == "--output-delimiter" {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("cut", "--output-delimiter"));
                                return;
                            };
                            self.out_delim = Some(v.as_bytes().to_vec());
                        } else if let Some(v) = a.strip_prefix("--delimiter=") {
                            if !self.set_delim(v) { return; }
                        } else if a == "--delimiter" {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("cut", "--delimiter"));
                                return;
                            };
                            if !self.set_delim(v) { return; }
                        } else if let Some(v) = a.strip_prefix("--bytes=") {
                            self.mode = CutMode::Bytes;
                            spec = Some(String::from(v));
                        } else if a == "--bytes" {
                            self.mode = CutMode::Bytes;
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("cut", "--bytes"));
                                return;
                            };
                            spec = Some(v.clone());
                        } else if let Some(v) = a.strip_prefix("--characters=") {
                            self.mode = CutMode::Chars;
                            spec = Some(String::from(v));
                        } else if a == "--characters" {
                            self.mode = CutMode::Chars;
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("cut", "--characters"));
                                return;
                            };
                            spec = Some(v.clone());
                        } else if let Some(v) = a.strip_prefix("--fields=") {
                            self.mode = CutMode::Fields;
                            spec = Some(String::from(v));
                        } else if a == "--fields" {
                            self.mode = CutMode::Fields;
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("cut", "--fields"));
                                return;
                            };
                            spec = Some(v.clone());
                        } else {
                            self.syntax_err(&help::invalid_opt("cut", a));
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
                                's' => self.only_delimited = true,
                                'z' => self.zero_term = true,
                                'n' => {}
                                'b' | 'c' | 'f' => {
                                    self.mode = match ch { 'b' => CutMode::Bytes, 'c' => CutMode::Chars, _ => CutMode::Fields };
                                    let rest = &a[pos..];
                                    if !rest.is_empty() {
                                        spec = Some(String::from(rest));
                                    } else {
                                        i += 1;
                                        let opt = match ch { 'b' => "-b", 'c' => "-c", _ => "-f" };
                                        let Some(val) = args.get(i) else {
                                            self.syntax_err(&help::missing_arg("cut", opt));
                                            return;
                                        };
                                        spec = Some(val.clone());
                                    }
                                    break;
                                }
                                'd' => {
                                    let rest = &a[pos..];
                                    if !rest.is_empty() {
                                        if !self.set_delim(rest) { return; }
                                    } else {
                                        i += 1;
                                        let Some(val) = args.get(i) else {
                                            self.syntax_err(&help::missing_arg("cut", "-d"));
                                            return;
                                        };
                                        if !self.set_delim(val) { return; }
                                    }
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("cut", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        self.inputs.push_back(a.clone());
                    }
                    i += 1;
                }
                let Some(sp) = spec else {
                    self.syntax_err(&help::try_help("cut", "you must specify a list of bytes, characters, or fields"));
                    return;
                };
                if !self.parse_ranges(&sp) { return; }
                if self.inputs.is_empty() { self.inputs.push_back(String::from("-")) }
            }
            "request_open" => {
                self.current = self.inputs.pop_front().unwrap_or_default();
                self.at_eof = false;
                self.pending.clear();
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
                if self.next_is_stdin() {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                    self.at_eof = false;
                    self.pending.clear();
                }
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
