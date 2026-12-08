//! base64 [-d] [-i] [-w COLS] [FILE]: encode or decode Base64 (RFC 4648).
use crate::common::{emit_u32, err_msg, parse_usize};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub struct Base64 {
    decode: bool,
    ignore_garbage: bool,
    wrap: usize,
    inputs: VecDeque<String>,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    enc_rem: [u8; 3],
    enc_len: usize,
    col: usize,
    dec_quad: [u8; 4],
    dec_len: usize,
    saw_pad: bool,
    rows: Vec<u8>,
}

impl Default for Base64 {
    fn default() -> Self {
        Self {
            decode: false,
            ignore_garbage: false,
            wrap: 76,
            inputs: VecDeque::new(),
            current: String::new(),
            handle: None,
            at_eof: false,
            failed: false,
            enc_rem: [0; 3],
            enc_len: 0,
            col: 0,
            dec_quad: [0; 4],
            dec_len: 0,
            saw_pad: false,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

fn decode_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

impl Base64 {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["base64: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
    }
    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn reset_stream(&mut self) {
        self.at_eof = false;
        self.enc_len = 0;
        self.col = 0;
        self.dec_len = 0;
        self.saw_pad = false;
    }

    fn push_wrapped(&mut self, out: &mut Vec<u8>, chunk: &[u8]) {
        for &b in chunk {
            if self.wrap > 0 && self.col == self.wrap {
                out.push(b'\n');
                self.col = 0;
            }
            out.push(b);
            self.col += 1;
        }
    }

    fn process_encode(&mut self, data: &[u8]) {
        let mut out = Vec::with_capacity((data.len() / 3 + 2) * 5);
        if data.is_empty() {
            if self.enc_len == 1 {
                let a = self.enc_rem[0];
                let q = [ALPHABET[(a >> 2) as usize], ALPHABET[((a & 3) << 4) as usize], b'=', b'='];
                self.push_wrapped(&mut out, &q);
            } else if self.enc_len == 2 {
                let (a, b) = (self.enc_rem[0], self.enc_rem[1]);
                let q = [
                    ALPHABET[(a >> 2) as usize],
                    ALPHABET[(((a & 3) << 4) | (b >> 4)) as usize],
                    ALPHABET[((b & 0xf) << 2) as usize],
                    b'=',
                ];
                self.push_wrapped(&mut out, &q);
            }
            self.enc_len = 0;
            if self.wrap > 0 && self.col > 0 {
                out.push(b'\n');
                self.col = 0;
            }
            if !out.is_empty() { self.out().emit(STDOUT, &out); }
            return;
        }

        for &b in data {
            self.enc_rem[self.enc_len] = b;
            self.enc_len += 1;
            if self.enc_len == 3 {
                let [x, y, z] = self.enc_rem;
                let q = [
                    ALPHABET[(x >> 2) as usize],
                    ALPHABET[(((x & 3) << 4) | (y >> 4)) as usize],
                    ALPHABET[(((y & 0xf) << 2) | (z >> 6)) as usize],
                    ALPHABET[(z & 0x3f) as usize],
                ];
                self.push_wrapped(&mut out, &q);
                self.enc_len = 0;
            }
        }
        if !out.is_empty() { self.out().emit(STDOUT, &out); }
    }

    fn decode_fail(&mut self) {
        self.fail("invalid input");
        self.at_eof = true;
    }

    fn process_decode(&mut self, data: &[u8]) {
        if data.is_empty() {
            if self.dec_len != 0 {
                self.decode_fail();
            }
            self.dec_len = 0;
            return;
        }
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                continue;
            }
            if self.saw_pad && b != b'=' {
                if self.ignore_garbage { continue; }
                self.decode_fail();
                return;
            }
            if b == b'=' {
                self.saw_pad = true;
            } else if decode_val(b).is_none() {
                if self.ignore_garbage { continue; }
                self.decode_fail();
                return;
            }
            self.dec_quad[self.dec_len] = b;
            self.dec_len += 1;
            if self.dec_len == 4 {
                let q = self.dec_quad;
                self.dec_len = 0;
                let (Some(a), Some(c)) = (decode_val(q[0]), decode_val(q[1])) else {
                    self.decode_fail();
                    return;
                };
                out.push((a << 2) | (c >> 4));
                if q[2] != b'=' {
                    let Some(d) = decode_val(q[2]) else { self.decode_fail(); return; };
                    out.push((c << 4) | (d >> 2));
                    if q[3] != b'=' {
                        let Some(e) = decode_val(q[3]) else { self.decode_fail(); return; };
                        out.push((d << 6) | e);
                    }
                } else if q[3] != b'=' {
                    self.decode_fail();
                    return;
                }
            }
        }
        if !out.is_empty() { self.out().emit(STDOUT, &out); }
    }
}

impl Rules for Base64 {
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
                        if let Some(txt) = help::full_help("base64") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    }
                    if !literal && a.starts_with("--") {
                        if a == "--decode" {
                            self.decode = true;
                        } else if a == "--ignore-garbage" {
                            self.ignore_garbage = true;
                        } else if let Some(v) = a.strip_prefix("--wrap=") {
                            let Some(cols) = parse_usize(v) else {
                                self.syntax_err(&help::invalid_arg("base64", "wrap size", v));
                                return;
                            };
                            self.wrap = cols;
                        } else if a == "--wrap" {
                            i += 1;
                            let Some(v) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("base64", "--wrap"));
                                return;
                            };
                            let Some(cols) = parse_usize(v) else {
                                self.syntax_err(&help::invalid_arg("base64", "wrap size", v));
                                return;
                            };
                            self.wrap = cols;
                        } else {
                            self.syntax_err(&help::invalid_opt("base64", a));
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
                                'd' => self.decode = true,
                                'i' => self.ignore_garbage = true,
                                'w' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = args.get(i) else {
                                            self.syntax_err(&help::missing_arg("base64", "-w"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    let Some(cols) = parse_usize(&val) else {
                                        self.syntax_err(&help::invalid_arg("base64", "wrap size", &val));
                                        return;
                                    };
                                    self.wrap = cols;
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("base64", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        self.inputs.push_back(a.clone());
                    }
                    i += 1;
                }
                if self.inputs.is_empty() { self.inputs.push_back(String::from("-")); }
            }
            "request_open" => {
                self.current = self.inputs.pop_front().unwrap_or_default();
                self.reset_stream();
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
                if let Some(h) = self.handle { emit_u32(&mut self.out(), READ_FILE, h); }
            }
            "request_stdin" => {
                if self.next_is_stdin() {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                    self.reset_stream();
                }
                self.out().emit(READ_STDIN, &[]);
            }
            "process" => {
                if self.decode { self.process_decode(event.data); } else { self.process_encode(event.data); }
                if event.data.is_empty() { self.at_eof = true; }
            }
            "request_close" => {
                if let Some(h) = self.handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, h); }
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
