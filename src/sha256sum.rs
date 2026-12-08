//! sha256sum [-c] [-b|-t] [-s|-q] [-w] [-z] [--tag] [--strict] [--ignore-missing] [FILE...]: compute and check SHA-256 digests (FIPS 180-4).
use crate::common::{emit_u32, err_msg, hex_lower};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

#[derive(Clone)]
struct Sha256 {
    state: [u32; 8],
    len: u64,
    buf: [u8; 64],
    buf_len: usize,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            len: 0,
            buf: [0; 64],
            buf_len: 0,
        }
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i * 4], block[i * 4 + 1], block[i * 4 + 2], block[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g; g = f; f = e; e = d.wrapping_add(temp1);
            d = c; c = b; b = a; a = temp1.wrapping_add(temp2);
        }
        let add = [a, b, c, d, e, f, g, h];
        for (s, x) in self.state.iter_mut().zip(add) { *s = s.wrapping_add(x) }
    }

    fn update(&mut self, data: &[u8]) {
        self.len += data.len() as u64;
        let mut at = 0;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            at += take;
            if self.buf_len == 64 {
                let block = self.buf;
                self.compress(&block);
                self.buf_len = 0;
            }
        }
        while at + 64 <= data.len() {
            let block: [u8; 64] = data[at..at + 64].try_into().unwrap();
            self.compress(&block);
            at += 64;
        }
        if at < data.len() {
            let rem = data.len() - at;
            self.buf[..rem].copy_from_slice(&data[at..]);
            self.buf_len = rem;
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bits = self.len * 8;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 56 {
            self.buf[self.buf_len..].fill(0);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..56].fill(0);
        self.buf[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.buf;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

struct CheckItem {
    expected: String,
    path: String,
}

pub struct Sha256sum {
    check: bool,
    binary: bool,
    tag: bool,
    zero_term: bool,
    quiet: bool,
    status: bool,
    warn: bool,
    strict: bool,
    ignore_missing: bool,
    inputs: VecDeque<String>,
    checks: VecDeque<CheckItem>,
    checking_target: bool,
    expected_hex: String,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    hasher: Sha256,
    checklist_buf: Vec<u8>,
    out_buf: Vec<u8>,
    rows: Vec<u8>,
}

impl Default for Sha256sum {
    fn default() -> Self {
        Self {
            check: false,
            binary: false,
            tag: false,
            zero_term: false,
            quiet: false,
            status: false,
            warn: false,
            strict: false,
            ignore_missing: false,
            inputs: VecDeque::new(),
            checks: VecDeque::new(),
            checking_target: false,
            expected_hex: String::new(),
            current: String::new(),
            handle: None,
            at_eof: false,
            failed: false,
            hasher: Sha256::new(),
            checklist_buf: Vec::new(),
            out_buf: Vec::new(),
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

impl Sha256sum {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["sha256sum: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
        self.checks.clear();
    }
    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn parse_checklist(&mut self) {
        let raw = core::mem::take(&mut self.checklist_buf);
        let text = String::from_utf8_lossy(&raw);
        let mut any_valid = false;
        let mut any_bad = false;
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') { continue }
            if let Some(rest) = line.strip_prefix("SHA256 (") {
                if let Some((path, hex_part)) = rest.split_once(") = ") {
                    if hex_part.len() == 64 && hex_part.bytes().all(|c| c.is_ascii_hexdigit()) {
                        any_valid = true;
                        self.checks.push_back(CheckItem {
                            expected: hex_part.to_ascii_lowercase(),
                            path: String::from(path),
                        });
                        continue;
                    }
                }
            }
            let b = line.as_bytes();
            if b.len() > 66 && b[..64].iter().all(|c| c.is_ascii_hexdigit())
                && b[64] == b' '
                && (b[65] == b' ' || b[65] == b'*')
            {
                if let (Ok(hex), Ok(path)) = (core::str::from_utf8(&b[..64]), core::str::from_utf8(&b[66..])) {
                    any_valid = true;
                    self.checks.push_back(CheckItem {
                        expected: hex.to_ascii_lowercase(),
                        path: String::from(path),
                    });
                    continue;
                }
            }
            any_bad = true;
            if self.warn {
                self.out().text(STDERR, "sha256sum: improperly formatted SHA256 checksum line\n");
            }
            if self.strict {
                self.failed = true;
            }
        }
        if any_bad && !any_valid {
            self.fail("no properly formatted SHA256 checksum lines found");
        }
    }
}

impl Rules for Sha256sum {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_open" => (!self.inputs.is_empty() && !self.next_is_stdin()) || !self.checks.is_empty(),
            "to_stdin" => self.next_is_stdin(),
            "at_eof" => self.at_eof,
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
                        if let Some(txt) = help::full_help("sha256sum") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    } else if !literal && a.starts_with("--") {
                        match a.as_str() {
                            "--binary" => self.binary = true,
                            "--text" => self.binary = false,
                            "--check" => self.check = true,
                            "--quiet" => self.quiet = true,
                            "--status" => self.status = true,
                            "--warn" => self.warn = true,
                            "--strict" => self.strict = true,
                            "--ignore-missing" => self.ignore_missing = true,
                            "--tag" => self.tag = true,
                            "--zero" => self.zero_term = true,
                            _ => {
                                self.syntax_err(&help::invalid_opt("sha256sum", &a));
                                return;
                            }
                        }
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for ch in a[1..].chars() {
                            match ch {
                                'b' => self.binary = true,
                                't' => self.binary = false,
                                'c' => self.check = true,
                                'q' => self.quiet = true,
                                's' => self.status = true,
                                'w' => self.warn = true,
                                'z' => self.zero_term = true,
                                other => {
                                    self.syntax_err(&help::invalid_short("sha256sum", other));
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
                if !self.inputs.is_empty() {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                    self.checking_target = false;
                } else if let Some(item) = self.checks.pop_front() {
                    self.current = item.path;
                    self.expected_hex = item.expected;
                    self.checking_target = true;
                }
                self.at_eof = false;
                self.hasher = Sha256::new();
                self.checklist_buf.clear();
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
                let err_s = err_msg(event.data, 0);
                let missing = err_s.contains("no such file") || err_s.contains("No such file") || err_s.contains("not found");
                if self.checking_target && self.ignore_missing && missing {
                    return;
                }
                let msg = concat(&[&self.current, ": ", &err_s]);
                self.fail(&msg);
            }
            "request_read" => {
                if let Some(h) = self.handle { emit_u32(&mut self.out(), READ_FILE, h) }
            }
            "request_stdin" => {
                if self.next_is_stdin() {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                    self.checking_target = false;
                    self.at_eof = false;
                    self.hasher = Sha256::new();
                    self.checklist_buf.clear();
                }
                self.out().emit(READ_STDIN, &[]);
            }
            "process" => {
                if event.data.is_empty() {
                    if self.check && !self.checking_target {
                        self.parse_checklist();
                    } else {
                        let digest = hex_lower(&self.hasher.clone().finalize());
                        let eol_s = if self.zero_term { "\0" } else { "\n" };
                        if self.checking_target {
                            let ok = digest == self.expected_hex;
                            if !ok { self.failed = true; }
                            if !self.status && (!ok || !self.quiet) {
                                let line = concat(&[&self.current, ": ", if ok { "OK" } else { "FAILED" }, "\n"]);
                                self.out_buf.extend_from_slice(line.as_bytes());
                            }
                        } else if self.tag {
                            let line = concat(&["SHA256 (", &self.current, ") = ", &digest, eol_s]);
                            self.out_buf.extend_from_slice(line.as_bytes());
                        } else {
                            let mark = if self.binary { " *" } else { "  " };
                            let line = concat(&[&digest, mark, &self.current, eol_s]);
                            self.out_buf.extend_from_slice(line.as_bytes());
                        }
                    }
                    self.at_eof = true;
                } else if self.check && !self.checking_target {
                    self.checklist_buf.extend_from_slice(event.data);
                } else {
                    self.hasher.update(event.data);
                }
            }
            "request_close" => {
                if let Some(h) = self.handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, h) }
            }
            "next_input" => {}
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
