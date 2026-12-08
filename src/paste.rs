//! paste [-d LIST] [-s] [-z] [FILE...]: merge lines of files side by side or serially.
use crate::common::{err_msg, StreamState, STREAM_NAMES};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, Out, STDERR, STDOUT};

#[derive(Default)]
pub struct Paste {
    custom_delims: Option<Vec<u8>>,
    serial: bool,
    zero_term: bool,
    buffers: Vec<Vec<u8>>,
    cur_buf: Vec<u8>,
    stream: StreamState,
    rows: Vec<u8>,
}

impl Paste {
    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.stream.failed = true;
        self.stream.inputs.clear();
    }
}

impl Rules for Paste {
    fn implements(&self, name: &str) -> bool { STREAM_NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, name: &str, _: &Event) -> bool { self.stream.guard(name) }

    fn reduce(&mut self, name: &str, event: &Event) {
        if self.stream.handle_mechanical(name, event, &mut self.rows) {
            return;
        }
        match name {
            "read_args" => {
                let argv = args(event.data);
                let mut i = 0;
                let mut opts_done = false;
                let mut files = Vec::new();
                while i < argv.len() {
                    let a = &argv[i];
                    if !opts_done && a == "--" {
                        opts_done = true;
                        i += 1;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("paste") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.stream.inputs.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if let Some(d) = a.strip_prefix("--delimiters=") {
                            self.custom_delims = Some(parse_delims(d));
                        } else if a == "--delimiters" {
                            i += 1;
                            let Some(d) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("paste", "--delimiters"));
                                return;
                            };
                            self.custom_delims = Some(parse_delims(d));
                        } else if a == "--serial" {
                            self.serial = true;
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else {
                            self.syntax_err(&help::invalid_opt("paste", a));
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
                                's' => self.serial = true,
                                'z' => self.zero_term = true,
                                'd' => {
                                    let rest = &a[pos..];
                                    let d = if !rest.is_empty() || a.len() > pos {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.syntax_err(&help::missing_arg("paste", "-d"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    self.custom_delims = Some(parse_delims(&d));
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("paste", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        files.push(a.clone());
                    }
                    i += 1;
                }
                self.stream.set_inputs(files);
            }
            "fail_open" => {
                self.stream.failed = true;
                let msg = concat(&["paste: ", &self.stream.current, ": ", &err_msg(event.data, 0), "\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            "process" => {
                if event.data.is_empty() {
                    self.stream.at_eof = true;
                    let b = core::mem::take(&mut self.cur_buf);
                    self.buffers.push(b);
                } else {
                    self.cur_buf.extend_from_slice(event.data);
                }
            }
            "finish" => {
                let mut out_bytes = Vec::new();
                let eol = if self.zero_term { 0 } else { b'\n' };
                let parsed: Vec<Vec<&[u8]>> = self.buffers.iter().map(|b| split_lines_strip(b, eol)).collect();
                let default_delims = [b'\t'];
                let empty_delims = [0u8];
                let delims: &[u8] = match &self.custom_delims {
                    None => &default_delims,
                    Some(v) if v.is_empty() => &empty_delims,
                    Some(v) => v.as_slice(),
                };
                if self.serial {
                    for lines in &parsed {
                        for (idx, line) in lines.iter().enumerate() {
                            if idx > 0 {
                                let d = delims[(idx - 1) % delims.len()];
                                if d != 0 { out_bytes.push(d); }
                            }
                            out_bytes.extend_from_slice(line);
                        }
                        out_bytes.push(eol);
                    }
                } else {
                    let max_rows = parsed.iter().map(Vec::len).max().unwrap_or(0);
                    for r in 0..max_rows {
                        for (c, lines) in parsed.iter().enumerate() {
                            if c > 0 {
                                let d = delims[(c - 1) % delims.len()];
                                if d != 0 { out_bytes.push(d); }
                            }
                            if let Some(cell) = lines.get(r) {
                                out_bytes.extend_from_slice(cell);
                            }
                        }
                        out_bytes.push(eol);
                    }
                }
                let mut out = Out(&mut self.rows);
                if !out_bytes.is_empty() {
                    out.emit(STDOUT, &out_bytes);
                }
                out.exit(if self.stream.failed { 1 } else { 0 });
            }
            _ => unreachable!(),
        }
    }
}

fn parse_delims(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            match b[i + 1] {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'0' => out.push(0),
                other => out.push(other),
            }
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn split_lines_strip(data: &[u8], delim: u8) -> Vec<&[u8]> {
    if data.is_empty() { return Vec::new() }
    let mut out = Vec::new();
    let mut start = 0;
    for (i, &b) in data.iter().enumerate() {
        if b == delim {
            out.push(&data[start..i]);
            start = i + 1;
        }
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}
