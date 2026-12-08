//! shuf [-e] [-i LO-HI] [-n COUNT] [-r] [-z] [FILE]: generate random permutations using recorded ENTROPY.
use crate::common::{decimal_i64, err_msg, parse_u64, parse_usize};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    args, concat, handle_from, Out, CLOSE_FILE, ENTROPY, OPEN_READ, READ_FILE, READ_STDIN, STDERR,
    STDOUT,
};

const NAMES: &[&str] = &[
    "failed",
    "to_open",
    "to_stdin",
    "at_eof",
    "read_args",
    "request_open",
    "request_stdin",
    "request_rand",
    "open_and_read",
    "fail_open",
    "process",
    "request_close",
    "request_read",
    "on_entropy",
    "finish",
];

#[derive(Default)]
pub struct Shuf {
    echo_mode: bool,
    range: Option<(i64, i64)>,
    head_count: Option<usize>,
    repeat: bool,
    zero_term: bool,
    help_shown: bool,
    file: Option<String>,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    err_msg: Option<String>,
    buf: Vec<u8>,
    items: Vec<Vec<u8>>,
    seed: [u64; 4],
    rows: Vec<u8>,
}

fn parse_signed(s: &str) -> Option<i64> {
    if let Some(r) = s.strip_prefix('-') {
        parse_u64(r).and_then(|v| i64::try_from(v).ok()).map(|v| -v)
    } else {
        parse_u64(s).and_then(|v| i64::try_from(v).ok())
    }
}

fn parse_range(spec: &str) -> Option<(i64, i64)> {
    let bytes = spec.as_bytes();
    if bytes.is_empty() { return None; }
    let split = bytes[1..].iter().position(|&b| b == b'-').map(|p| p + 1)?;
    let lo = parse_signed(&spec[..split])?;
    let hi = parse_signed(&spec[split + 1..])?;
    if hi < lo { None } else { Some((lo, hi)) }
}

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }
    fn gen_range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }
}

impl Rules for Shuf {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "failed" => self.failed || self.help_shown,
            "to_open" => matches!(self.file.as_deref(), Some(f) if f != "-") && !self.echo_mode && self.range.is_none(),
            "to_stdin" => !self.echo_mode && self.range.is_none() && (self.file.is_none() || self.file.as_deref() == Some("-")),
            "at_eof" => self.at_eof,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let argv = args(event.data);
                let mut i = 0;
                let mut opts_done = false;
                let mut positional = Vec::new();
                while i < argv.len() {
                    let a = &argv[i];
                    if !opts_done && a == "--" {
                        opts_done = true;
                        i += 1;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("shuf") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.help_shown = true;
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a == "--echo" {
                            self.echo_mode = true;
                        } else if a == "--repeat" {
                            self.repeat = true;
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else if let Some(v) = a.strip_prefix("--head-count=") {
                            let Some(n) = parse_usize(v) else {
                                self.failed = true;
                                self.err_msg = Some(help::invalid_arg("shuf", "line count", v));
                                return;
                            };
                            self.head_count = Some(n);
                        } else if a == "--head-count" {
                            i += 1;
                            let Some(v) = argv.get(i) else {
                                self.failed = true;
                                self.err_msg = Some(help::missing_arg("shuf", "--head-count"));
                                return;
                            };
                            let Some(n) = parse_usize(v) else {
                                self.failed = true;
                                self.err_msg = Some(help::invalid_arg("shuf", "line count", v));
                                return;
                            };
                            self.head_count = Some(n);
                        } else if let Some(spec) = a.strip_prefix("--input-range=") {
                            let Some(r) = parse_range(spec) else {
                                self.failed = true;
                                self.err_msg = Some(help::invalid_arg("shuf", "input range", spec));
                                return;
                            };
                            self.range = Some(r);
                        } else if a == "--input-range" {
                            i += 1;
                            let Some(spec) = argv.get(i) else {
                                self.failed = true;
                                self.err_msg = Some(help::missing_arg("shuf", "--input-range"));
                                return;
                            };
                            let Some(r) = parse_range(spec) else {
                                self.failed = true;
                                self.err_msg = Some(help::invalid_arg("shuf", "input range", spec));
                                return;
                            };
                            self.range = Some(r);
                        } else {
                            self.failed = true;
                            self.err_msg = Some(help::invalid_opt("shuf", a));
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
                                'e' => self.echo_mode = true,
                                'r' => self.repeat = true,
                                'z' => self.zero_term = true,
                                'n' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.failed = true;
                                            self.err_msg = Some(help::missing_arg("shuf", "-n"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    let Some(n) = parse_usize(&val) else {
                                        self.failed = true;
                                        self.err_msg = Some(help::invalid_arg("shuf", "line count", &val));
                                        return;
                                    };
                                    self.head_count = Some(n);
                                    break;
                                }
                                'i' => {
                                    let rest = &a[pos..];
                                    let spec = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.failed = true;
                                            self.err_msg = Some(help::missing_arg("shuf", "-i"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    let Some(r) = parse_range(&spec) else {
                                        self.failed = true;
                                        self.err_msg = Some(help::invalid_arg("shuf", "input range", &spec));
                                        return;
                                    };
                                    self.range = Some(r);
                                    break;
                                }
                                other => {
                                    self.failed = true;
                                    self.err_msg = Some(help::invalid_short("shuf", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        positional.push(a.clone());
                    }
                    i += 1;
                }
                if self.echo_mode {
                    for p in positional {
                        self.items.push(p.into_bytes());
                    }
                } else if let Some((lo, hi)) = self.range {
                    if !positional.is_empty() {
                        self.failed = true;
                        self.err_msg = Some(help::try_help("shuf", &concat(&["extra operand '", &positional[0], "'"])));
                        return;
                    }
                    for v in lo..=hi {
                        self.items.push(decimal_i64(v).into_bytes());
                    }
                } else if positional.len() > 1 {
                    self.failed = true;
                    self.err_msg = Some(help::try_help("shuf", &concat(&["extra operand '", &positional[1], "'"])));
                } else {
                    self.file = positional.into_iter().next();
                }
            }
            "request_open" => {
                if let Some(p) = self.file.clone() {
                    Out(&mut self.rows).text(OPEN_READ, &p);
                }
            }
            "request_stdin" => Out(&mut self.rows).emit(READ_STDIN, &[]),
            "open_and_read" => {
                self.handle = handle_from(event.data);
                if let Some(h) = self.handle {
                    Out(&mut self.rows).emit(READ_FILE, &h.to_le_bytes());
                } else {
                    self.failed = true;
                }
            }
            "fail_open" => {
                self.failed = true;
                let fname = self.file.as_deref().unwrap_or("");
                let msg = concat(&["shuf: ", fname, ": ", &err_msg(event.data, 0), "\n"]);
                let mut out = Out(&mut self.rows);
                out.text(STDERR, &msg);
                out.exit(1);
            }
            "process" => {
                if event.data.is_empty() {
                    self.at_eof = true;
                    let delim = if self.zero_term { 0 } else { b'\n' };
                    let trimmed = self.buf.strip_suffix(&[delim]).unwrap_or(&self.buf);
                    if !trimmed.is_empty() {
                        for part in trimmed.split(|&b| b == delim) {
                            self.items.push(part.to_vec());
                        }
                    }
                } else {
                    self.buf.extend_from_slice(event.data);
                }
            }
            "request_close" => {
                if let Some(h) = self.handle.take() {
                    Out(&mut self.rows).emit(CLOSE_FILE, &h.to_le_bytes());
                }
            }
            "request_read" => {
                if let Some(h) = self.handle {
                    Out(&mut self.rows).emit(READ_FILE, &h.to_le_bytes());
                }
            }
            "request_rand" => {
                Out(&mut self.rows).emit(ENTROPY, &32u32.to_le_bytes());
            }
            "on_entropy" => {
                let b = if event.data.len() > 1 { &event.data[1..] } else { &[] };
                for idx in 0..4 {
                    let off = idx * 8;
                    if off + 8 <= b.len() {
                        self.seed[idx] = u64::from_le_bytes(b[off..off + 8].try_into().unwrap());
                    }
                }
                let mut rng = Rng(self.seed[0] ^ self.seed[1] ^ self.seed[2] ^ self.seed[3]);
                let delim = if self.zero_term { 0 } else { b'\n' };
                let mut out_bytes = Vec::new();
                if self.repeat {
                    if !self.items.is_empty() {
                        let count = self.head_count.unwrap_or(self.items.len());
                        for _ in 0..count {
                            let idx = rng.gen_range(self.items.len());
                            out_bytes.extend_from_slice(&self.items[idx]);
                            out_bytes.push(delim);
                        }
                    }
                } else {
                    let n = self.items.len();
                    for i in (1..n).rev() {
                        let j = rng.gen_range(i + 1);
                        self.items.swap(i, j);
                    }
                    let count = self.head_count.unwrap_or(n).min(n);
                    for item in &self.items[..count] {
                        out_bytes.extend_from_slice(item);
                        out_bytes.push(delim);
                    }
                }
                let mut out = Out(&mut self.rows);
                if !out_bytes.is_empty() {
                    out.emit(STDOUT, &out_bytes);
                }
                out.exit(0);
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                if self.help_shown {
                    out.exit(0);
                } else {
                    if let Some(msg) = &self.err_msg {
                        out.text(STDERR, msg);
                    }
                    out.exit(1);
                }
            }
            _ => unreachable!(),
        }
    }
}
