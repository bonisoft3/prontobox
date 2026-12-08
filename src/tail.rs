//! tail [-n [+]N] [-c [+]N] [-q] [-v] [-z] [FILE...]: output the last part of files.
use crate::common::{emit_u32, err_msg, parse_size_suffix};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode { Lines, Bytes }

pub struct Tail {
    mode: Mode,
    count: u64,
    from_start: bool,
    header_mode: Option<bool>,
    zero_term: bool,
    multi: bool,
    printed_header: bool,
    inputs: VecDeque<String>,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    seen: u64,
    buf: Vec<u8>,
    rows: Vec<u8>,
}

impl Default for Tail {
    fn default() -> Self {
        Self {
            mode: Mode::Lines,
            count: 10,
            from_start: false,
            header_mode: None,
            zero_term: false,
            multi: false,
            printed_header: false,
            inputs: VecDeque::new(),
            current: String::new(),
            handle: None,
            at_eof: false,
            failed: false,
            seen: 0,
            buf: Vec::new(),
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

impl Tail {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["tail: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
    }
    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn parse_count(&mut self, s: &str, what: &str) -> bool {
        let (plus, num) = if let Some(rest) = s.strip_prefix('+') { (true, rest) }
            else if let Some(rest) = s.strip_prefix('-') { (false, rest) }
            else { (false, s) };
        match parse_size_suffix(num) {
            Some(n) => {
                self.from_start = plus;
                self.count = n as u64;
                true
            }
            None => {
                self.syntax_err(&help::invalid_arg("tail", what, s));
                false
            }
        }
    }

    fn flush_header(&mut self) {
        let show = self.header_mode.unwrap_or(self.multi);
        if !show { return }
        let name = if self.current == "-" { "standard input" } else { self.current.as_str() };
        let prefix = if self.printed_header { "\n==> " } else { "==> " };
        self.printed_header = true;
        let line = concat(&[prefix, name, " <==\n"]);
        self.out().text(STDOUT, &line);
    }

    fn start_input(&mut self) {
        self.at_eof = false;
        self.seen = 0;
        self.buf.clear();
        self.flush_header();
    }

    fn trim_ring(&mut self) {
        let keep = self.count as usize;
        let delim = if self.zero_term { 0 } else { b'\n' };
        match self.mode {
            Mode::Bytes => {
                if self.buf.len() > keep {
                    let drop_n = self.buf.len() - keep;
                    self.buf.drain(..drop_n);
                }
            }
            Mode::Lines => {
                if keep == 0 { self.buf.clear(); return }
                let mut nls = 0usize;
                let mut start = 0usize;
                for (i, &b) in self.buf.iter().enumerate().rev() {
                    if b == delim {
                        if i + 1 == self.buf.len() && nls == 0 { continue }
                        nls += 1;
                        if nls == keep {
                            start = i + 1;
                            break;
                        }
                    }
                }
                if start > 0 { self.buf.drain(..start); }
            }
        }
    }
}

impl Rules for Tail {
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
                        if let Some(txt) = help::full_help("tail") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    }
                    if !literal && a.starts_with("--") {
                        if let Some(v) = a.strip_prefix("--lines=") {
                            self.mode = Mode::Lines;
                            if !self.parse_count(v, "number of lines") { return; }
                        } else if a == "--lines" {
                            self.mode = Mode::Lines;
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("tail", "--lines"));
                                return;
                            };
                            if !self.parse_count(v, "number of lines") { return; }
                        } else if let Some(v) = a.strip_prefix("--bytes=") {
                            self.mode = Mode::Bytes;
                            if !self.parse_count(v, "number of bytes") { return; }
                        } else if a == "--bytes" {
                            self.mode = Mode::Bytes;
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("tail", "--bytes"));
                                return;
                            };
                            if !self.parse_count(v, "number of bytes") { return; }
                        } else if a == "--quiet" || a == "--silent" {
                            self.header_mode = Some(false);
                        } else if a == "--verbose" {
                            self.header_mode = Some(true);
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else {
                            self.syntax_err(&help::invalid_opt("tail", a));
                            return;
                        }
                        i += 1;
                        continue;
                    }
                    if !literal && a.starts_with('+') && a.len() > 1 && a[1..].bytes().all(|b| b.is_ascii_digit()) {
                        self.mode = Mode::Lines;
                        if !self.parse_count(a, "number of lines") { return; }
                        i += 1;
                        continue;
                    }
                    if !literal && a.starts_with('-') && a.len() > 1 {
                        if a[1..].bytes().all(|b| b.is_ascii_digit()) {
                            self.mode = Mode::Lines;
                            if !self.parse_count(&a[1..], "number of lines") { return; }
                            i += 1;
                            continue;
                        }
                        let mut pos = 1;
                        while pos < a.len() {
                            let Some(ch) = a[pos..].chars().next() else { break };
                            pos += ch.len_utf8();
                            match ch {
                                'q' => self.header_mode = Some(false),
                                'v' => self.header_mode = Some(true),
                                'z' => self.zero_term = true,
                                'n' | 'c' => {
                                    self.mode = if ch == 'n' { Mode::Lines } else { Mode::Bytes };
                                    let what = if ch == 'n' { "number of lines" } else { "number of bytes" };
                                    let rest = &a[pos..];
                                    if !rest.is_empty() {
                                        if !self.parse_count(rest, what) { return; }
                                    } else {
                                        i += 1;
                                        let opt = if ch == 'n' { "-n" } else { "-c" };
                                        let Some(v) = args.get(i) else {
                                            self.syntax_err(&help::missing_arg("tail", opt));
                                            return;
                                        };
                                        if !self.parse_count(v, what) { return; }
                                    }
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("tail", other));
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
                self.multi = self.inputs.len() > 1;
            }
            "request_open" => {
                self.current = self.inputs.pop_front().unwrap_or_default();
                let p = self.current.clone();
                self.out().text(OPEN_READ, &p);
            }
            "open_and_read" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.handle = Some(h);
                self.start_input();
                emit_u32(&mut self.out(), READ_FILE, h);
            }
            "fail_open" => {
                let msg = concat(&["cannot open '", &self.current, "' for reading: ", &err_msg(event.data, 0)]);
                self.fail(&msg);
            }
            "request_read" => {
                if let Some(h) = self.handle { emit_u32(&mut self.out(), READ_FILE, h) }
            }
            "request_stdin" => {
                if self.next_is_stdin() {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                    self.start_input();
                }
                self.out().emit(READ_STDIN, &[]);
            }
            "process" => {
                if event.data.is_empty() {
                    if !self.from_start && !self.buf.is_empty() {
                        let out = core::mem::take(&mut self.buf);
                        self.out().emit(STDOUT, &out);
                    }
                    self.at_eof = true;
                    return;
                }
                if !self.from_start {
                    self.buf.extend_from_slice(event.data);
                    self.trim_ring();
                    return;
                }
                let skip = self.count.saturating_sub(1);
                if self.seen >= skip {
                    self.out().emit(STDOUT, event.data);
                    return;
                }
                match self.mode {
                    Mode::Bytes => {
                        let rem = (skip - self.seen) as usize;
                        if event.data.len() <= rem {
                            self.seen += event.data.len() as u64;
                        } else {
                            self.seen = skip;
                            self.out().emit(STDOUT, &event.data[rem..]);
                        }
                    }
                    Mode::Lines => {
                        let delim = if self.zero_term { 0 } else { b'\n' };
                        for (i, &b) in event.data.iter().enumerate() {
                            if b == delim {
                                self.seen += 1;
                                if self.seen >= skip {
                                    if i + 1 < event.data.len() {
                                        self.out().emit(STDOUT, &event.data[i + 1..]);
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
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
