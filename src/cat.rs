//! cat [-nbseETvAu] [FILE...]: concatenate files or stdin.
use crate::common::{emit_u32, err_msg};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, right, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR,
    STDOUT,
};

#[derive(Default)]
pub struct Cat {
    number_all: bool,
    number_nonblank: bool,
    squeeze_blank: bool,
    show_ends: bool,
    show_tabs: bool,
    show_nonprint: bool,
    inputs: VecDeque<String>,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    line_num: u64,
    at_line_start: bool,
    prev_blank: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

fn push_nonprint(out: &mut Vec<u8>, b: u8) {
    if b < 0x20 {
        out.push(b'^');
        out.push(b + 64);
    } else if b == 0x7f {
        out.extend_from_slice(b"^?");
    } else if b >= 0x80 {
        out.extend_from_slice(b"M-");
        let lo = b - 0x80;
        if lo < 0x20 {
            out.push(b'^');
            out.push(lo + 64);
        } else if lo == 0x7f {
            out.extend_from_slice(b"^?");
        } else {
            out.push(lo);
        }
    } else {
        out.push(b);
    }
}

impl Cat {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["cat: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
    }
    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn emit_line_num(&mut self, out: &mut Vec<u8>) {
        self.line_num += 1;
        out.extend_from_slice(right(&decimal(self.line_num), 6).as_bytes());
        out.push(b'\t');
    }

    fn process_bytes(&mut self, data: &[u8]) {
        if !self.number_all
            && !self.number_nonblank
            && !self.squeeze_blank
            && !self.show_ends
            && !self.show_tabs
            && !self.show_nonprint
        {
            self.out().emit(STDOUT, data);
            return;
        }
        let mut out = Vec::with_capacity(data.len() + 64);
        for &b in data {
            if b == b'\n' {
                if self.at_line_start {
                    if self.squeeze_blank {
                        if self.prev_blank { continue }
                        self.prev_blank = true;
                    }
                    if self.number_all && !self.number_nonblank {
                        self.emit_line_num(&mut out);
                    }
                } else {
                    self.prev_blank = false;
                }
                if self.show_ends { out.push(b'$') }
                out.push(b'\n');
                self.at_line_start = true;
            } else {
                self.prev_blank = false;
                if self.at_line_start {
                    if self.number_all || self.number_nonblank {
                        self.emit_line_num(&mut out);
                    }
                    self.at_line_start = false;
                }
                if b == b'\t' && self.show_tabs {
                    out.extend_from_slice(b"^I");
                } else if b == b'\t' {
                    out.push(b'\t');
                } else if self.show_nonprint {
                    push_nonprint(&mut out, b);
                } else {
                    out.push(b);
                }
            }
        }
        if !out.is_empty() { self.out().emit(STDOUT, &out) }
    }
}

impl Rules for Cat {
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
                self.at_line_start = true;
                let mut literal = false;
                for a in proto::args(event.data) {
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("cat") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    } else if !literal && a.starts_with("--") {
                        match a.as_str() {
                            "--number" => if !self.number_nonblank { self.number_all = true; },
                            "--number-nonblank" => { self.number_nonblank = true; self.number_all = false; }
                            "--squeeze-blank" => self.squeeze_blank = true,
                            "--show-ends" => self.show_ends = true,
                            "--show-tabs" => self.show_tabs = true,
                            "--show-nonprinting" => self.show_nonprint = true,
                            "--show-all" => { self.show_ends = true; self.show_tabs = true; self.show_nonprint = true; }
                            _ => {
                                self.syntax_err(&help::invalid_opt("cat", &a));
                                return;
                            }
                        }
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                'n' => if !self.number_nonblank { self.number_all = true; },
                                'b' => { self.number_nonblank = true; self.number_all = false; }
                                's' => self.squeeze_blank = true,
                                'E' => self.show_ends = true,
                                'T' => self.show_tabs = true,
                                'v' => self.show_nonprint = true,
                                'e' => { self.show_ends = true; self.show_nonprint = true; }
                                't' => { self.show_tabs = true; self.show_nonprint = true; }
                                'A' => { self.show_ends = true; self.show_tabs = true; self.show_nonprint = true; }
                                'u' => {}
                                other => {
                                    self.syntax_err(&help::invalid_short("cat", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        self.inputs.push_back(a);
                    }
                }
                if self.inputs.is_empty() { self.inputs.push_back(String::from("-")) }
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
                if self.inputs.front().map(|s| s == "-").unwrap_or(false) {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                }
                self.at_eof = false;
                self.out().emit(READ_STDIN, &[]);
            }
            "process" => {
                if event.data.is_empty() {
                    self.at_eof = true;
                } else {
                    self.process_bytes(event.data);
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
