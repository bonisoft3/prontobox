//! comm [-1] [-2] [-3] [-i] [-z] [--output-delimiter=STR] [--total] FILE1 FILE2.
use crate::common::{emit_u32, err_msg};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

#[derive(Default)]
struct Stream {
    path: String,
    is_stdin: bool,
    handle: Option<u32>,
    opened: bool,
    eof: bool,
    buf: Vec<u8>,
    lines: VecDeque<Vec<u8>>,
    prev: Option<Vec<u8>>,
    unsorted_warned: bool,
}

impl Stream {
    fn feed(&mut self, data: &[u8], delim: u8) {
        if data.is_empty() {
            if !self.buf.is_empty() {
                self.lines.push_back(core::mem::take(&mut self.buf));
            }
            self.eof = true;
            return;
        }
        self.buf.extend_from_slice(data);
        let mut start = 0;
        let raw = core::mem::take(&mut self.buf);
        for (i, &b) in raw.iter().enumerate() {
            if b == delim {
                self.lines.push_back(raw[start..i].to_vec());
                start = i + 1;
            }
        }
        if start < raw.len() { self.buf.extend_from_slice(&raw[start..]) }
    }
    fn needs_data(&self) -> bool { self.opened && !self.eof && self.lines.is_empty() }
    fn ready_or_eof(&self) -> bool { !self.lines.is_empty() || self.eof }
}

pub struct Comm {
    suppress1: bool,
    suppress2: bool,
    suppress3: bool,
    case_insensitive: bool,
    zero_term: bool,
    check_order: Option<bool>,
    show_total: bool,
    counts: [u64; 3],
    delim: Vec<u8>,
    streams: [Stream; 2],
    active: usize,
    failed: bool,
    stopped: bool,
    rows: Vec<u8>,
}

impl Default for Comm {
    fn default() -> Self {
        Self {
            suppress1: false,
            suppress2: false,
            suppress3: false,
            case_insensitive: false,
            zero_term: false,
            check_order: None,
            show_total: false,
            counts: [0; 3],
            delim: alloc::vec![b'\t'],
            streams: [Stream::default(), Stream::default()],
            active: 0,
            failed: false,
            stopped: false,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_open", "need_file", "need_stdin", "to_close",
    "read_args", "request_open", "request_read", "request_stdin", "request_close",
    "finish", "open_ok", "fail_open", "feed", "close_ok",
];

fn cmp_bytes(a: &[u8], b: &[u8], ci: bool) -> core::cmp::Ordering {
    if !ci {
        return a.cmp(b);
    }
    let min = a.len().min(b.len());
    for i in 0..min {
        let x = a[i].to_ascii_lowercase();
        let y = b[i].to_ascii_lowercase();
        if x != y {
            return x.cmp(&y);
        }
    }
    a.len().cmp(&b.len())
}

impl Comm {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["comm: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.stopped = true;
    }

    fn next_open(&self) -> Option<usize> {
        if self.failed || self.stopped { return None }
        (0..2).find(|&i| !self.streams[i].is_stdin && !self.streams[i].opened && !self.streams[i].path.is_empty())
    }
    fn next_read(&self, stdin: bool) -> Option<usize> {
        if self.failed || self.stopped { return None }
        (0..2).find(|&i| self.streams[i].is_stdin == stdin && self.streams[i].needs_data())
    }
    fn next_close(&self) -> Option<usize> {
        (0..2).find(|&i| self.streams[i].handle.is_some() && (self.failed || self.stopped || self.streams[i].eof))
    }

    fn check_sorted(&mut self, idx: usize, line: &[u8]) -> bool {
        if self.check_order == Some(false) { return true; }
        let ci = self.case_insensitive;
        if let Some(ref prev) = self.streams[idx].prev {
            if cmp_bytes(line, prev, ci) == core::cmp::Ordering::Less && !self.streams[idx].unsorted_warned {
                self.streams[idx].unsorted_warned = true;
                let msg = concat(&["file ", if idx == 0 { "1" } else { "2" }, " is not in sorted order"]);
                self.fail(&msg);
                if self.check_order == Some(true) {
                    self.stopped = true;
                    return false;
                }
            }
        }
        self.streams[idx].prev = Some(line.to_vec());
        true
    }

    fn emit_col(&mut self, col: u8, line: &[u8], out: &mut Vec<u8>) {
        self.counts[(col - 1) as usize] += 1;
        match col {
            1 => if self.suppress1 { return },
            2 => {
                if self.suppress2 { return }
                if !self.suppress1 { out.extend_from_slice(&self.delim) }
            }
            3 => {
                if self.suppress3 { return }
                if !self.suppress1 { out.extend_from_slice(&self.delim) }
                if !self.suppress2 { out.extend_from_slice(&self.delim) }
            }
            _ => return,
        }
        out.extend_from_slice(line);
        out.push(if self.zero_term { 0 } else { b'\n' });
    }

    fn compare(&mut self) {
        if self.stopped { return }
        let mut out = Vec::new();
        while !self.stopped && self.streams[0].ready_or_eof() && self.streams[1].ready_or_eof() {
            let l0 = self.streams[0].lines.front().cloned();
            let l1 = self.streams[1].lines.front().cloned();
            match (l0, l1) {
                (Some(a), Some(b)) => match cmp_bytes(&a, &b, self.case_insensitive) {
                    core::cmp::Ordering::Less => {
                        self.streams[0].lines.pop_front();
                        if !self.check_sorted(0, &a) { break; }
                        self.emit_col(1, &a, &mut out);
                    }
                    core::cmp::Ordering::Greater => {
                        self.streams[1].lines.pop_front();
                        if !self.check_sorted(1, &b) { break; }
                        self.emit_col(2, &b, &mut out);
                    }
                    core::cmp::Ordering::Equal => {
                        self.streams[0].lines.pop_front();
                        self.streams[1].lines.pop_front();
                        if !self.check_sorted(0, &a) || !self.check_sorted(1, &b) { break; }
                        self.emit_col(3, &a, &mut out);
                    }
                },
                (Some(a), None) => {
                    self.streams[0].lines.pop_front();
                    if !self.check_sorted(0, &a) { break; }
                    self.emit_col(1, &a, &mut out);
                }
                (None, Some(b)) => {
                    self.streams[1].lines.pop_front();
                    if !self.check_sorted(1, &b) { break; }
                    self.emit_col(2, &b, &mut out);
                }
                (None, None) => break,
            }
        }
        if !out.is_empty() { self.out().emit(STDOUT, &out) }
    }
}

impl Rules for Comm {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_open" => self.next_open().is_some(),
            "need_file" => self.next_read(false).is_some(),
            "need_stdin" => self.next_read(true).is_some(),
            "to_close" => self.next_close().is_some(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let argv = proto::args(event.data);
                let mut files = Vec::new();
                let mut literal = false;
                let mut i = 0;
                while i < argv.len() {
                    let a = &argv[i];
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("comm") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.stopped = true;
                        return;
                    } else if !literal && a.starts_with("--") {
                        if let Some(d) = a.strip_prefix("--output-delimiter=") {
                            self.delim = d.as_bytes().to_vec();
                        } else if a == "--output-delimiter" {
                            i += 1;
                            let Some(d) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("comm", "--output-delimiter"));
                                return;
                            };
                            self.delim = d.as_bytes().to_vec();
                        } else if a == "--check-order" {
                            self.check_order = Some(true);
                        } else if a == "--nocheck-order" {
                            self.check_order = Some(false);
                        } else if a == "--total" {
                            self.show_total = true;
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else if a == "--case-insensitive" {
                            self.case_insensitive = true;
                        } else {
                            self.syntax_err(&help::invalid_opt("comm", a));
                            return;
                        }
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                '1' => self.suppress1 = true,
                                '2' => self.suppress2 = true,
                                '3' => self.suppress3 = true,
                                'i' => self.case_insensitive = true,
                                'z' => self.zero_term = true,
                                other => {
                                    self.syntax_err(&help::invalid_short("comm", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        files.push(a.clone());
                    }
                    i += 1;
                }
                if files.len() < 2 {
                    self.syntax_err(&help::missing_operand("comm"));
                    return;
                }
                if files.len() > 2 {
                    let msg = concat(&["extra operand '", &files[2], "'"]);
                    self.syntax_err(&help::try_help("comm", &msg));
                    return;
                }
                for (idx, f) in files.into_iter().enumerate() {
                    self.streams[idx].is_stdin = f == "-";
                    self.streams[idx].opened = f == "-";
                    self.streams[idx].path = f;
                }
            }
            "request_open" => {
                let idx = self.next_open().unwrap_or(0);
                self.active = idx;
                let p = self.streams[idx].path.clone();
                self.out().text(OPEN_READ, &p);
            }
            "open_ok" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.streams[self.active].handle = Some(h);
                self.streams[self.active].opened = true;
            }
            "fail_open" => {
                let p = self.streams[self.active].path.clone();
                self.stopped = true;
                self.fail(&concat(&[&p, ": ", &err_msg(event.data, 0)]));
            }
            "request_read" => {
                let idx = self.next_read(false).unwrap_or(0);
                self.active = idx;
                if let Some(h) = self.streams[idx].handle { emit_u32(&mut self.out(), READ_FILE, h) }
            }
            "request_stdin" => {
                let idx = self.next_read(true).unwrap_or(0);
                self.active = idx;
                self.out().emit(READ_STDIN, &[]);
            }
            "feed" => {
                let delim = if self.zero_term { 0 } else { b'\n' };
                self.streams[self.active].feed(event.data, delim);
                self.compare();
            }
            "request_close" => {
                let idx = self.next_close().unwrap_or(0);
                self.active = idx;
                if let Some(h) = self.streams[idx].handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, h) }
            }
            "close_ok" => {}
            "finish" => {
                if self.show_total && !self.stopped && !self.failed {
                    let sep = String::from_utf8_lossy(&self.delim).into_owned();
                    let line = concat(&[
                        &decimal(self.counts[0]), &sep,
                        &decimal(self.counts[1]), &sep,
                        &decimal(self.counts[2]), &sep, "total",
                        if self.zero_term { "\0" } else { "\n" },
                    ]);
                    self.out().text(STDOUT, &line);
                }
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
