//! md5sum, sha1sum, sha512sum, and cksum: `#![no_std]` streaming checksums.
use crate::common::{emit_u32, err_msg, hex_lower};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChecksumKind {
    Md5,
    Sha1,
    Sha512,
    Cksum,
}

// ---------------- MD5 (RFC 1321) ----------------
struct Md5 {
    state: [u32; 4],
    count: u64,
    buf: [u8; 64],
}
impl Md5 {
    fn new() -> Self {
        Self { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476], count: 0, buf: [0; 64] }
    }
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            let idx = (self.count & 63) as usize;
            self.buf[idx] = b;
            self.count += 1;
            if (self.count & 63) == 0 {
                let block = self.buf;
                self.compress(&block);
            }
        }
    }
    fn compress(&mut self, block: &[u8; 64]) {
        const S: [u32; 64] = [
            7,12,17,22,7,12,17,22,7,12,17,22,7,12,17,22,
            5,9,14,20,5,9,14,20,5,9,14,20,5,9,14,20,
            4,11,16,23,4,11,16,23,4,11,16,23,4,11,16,23,
            6,10,15,21,6,10,15,21,6,10,15,21,6,10,15,21,
        ];
        const K: [u32; 64] = [
            0xd76aa478,0xe8c7b756,0x242070db,0xc1bdceee,0xf57c0faf,0x4787c62a,0xa8304613,0xfd469501,
            0x698098d8,0x8b44f7af,0xffff5bb1,0x895cd7be,0x6b901122,0xfd987193,0xa679438e,0x49b40821,
            0xf61e2562,0xc040b340,0x265e5a51,0xe9b6c7aa,0xd62f105d,0x02441453,0xd8a1e681,0xe7d3fbc8,
            0x21e1cde6,0xc33707d6,0xf4d50d87,0x455a14ed,0xa9e3e905,0xfcefa3f8,0x676f02d9,0x8d2a4c8a,
            0xfffa3942,0x8771f681,0x6d9d6122,0xfde5380c,0xa4beea44,0x4bdecfa9,0xf6bb4b60,0xbebfbc70,
            0x289b7ec6,0xeaa127fa,0xd4ef3085,0x04881d05,0xd9d4d039,0xe6db99e5,0x1fa27cf8,0xc4ac5665,
            0xf4292244,0x432aff97,0xab9423a7,0xfc93a039,0x655b59c3,0x8f0ccc92,0xffeff47d,0x85845dd1,
            0x6fa87e4f,0xfe2ce6e0,0xa3014314,0x4e0811a1,0xf7537e82,0xbd3af235,0x2ad7d2bb,0xeb86d391,
        ];
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([block[i*4], block[i*4+1], block[i*4+2], block[i*4+3]]);
        }
        let [mut a, mut b, mut c, mut d] = self.state;
        for i in 0..64 {
            let (f, g) = if i < 16 {
                ((b & c) | ((!b) & d), i)
            } else if i < 32 {
                ((d & b) | ((!d) & c), (5 * i + 1) % 16)
            } else if i < 48 {
                (b ^ c ^ d, (3 * i + 5) % 16)
            } else {
                (c ^ (b | (!d)), (7 * i) % 16)
            };
            let temp = d;
            d = c;
            c = b;
            b = b.wrapping_add(a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]).rotate_left(S[i]));
            a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
    }
    fn finish(mut self) -> [u8; 16] {
        let bits = self.count * 8;
        self.update(&[0x80]);
        while (self.count & 63) != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_le_bytes());
        let mut out = [0u8; 16];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

// ---------------- SHA-1 (FIPS 180-4) ----------------
struct Sha1 {
    state: [u32; 5],
    count: u64,
    buf: [u8; 64],
}
impl Sha1 {
    fn new() -> Self {
        Self { state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0], count: 0, buf: [0; 64] }
    }
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            let idx = (self.count & 63) as usize;
            self.buf[idx] = b;
            self.count += 1;
            if (self.count & 63) == 0 {
                let block = self.buf;
                self.compress(&block);
            }
        }
    }
    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([block[i*4], block[i*4+1], block[i*4+2], block[i*4+3]]);
        }
        for i in 16..80 {
            w[i] = (w[i-3] ^ w[i-8] ^ w[i-14] ^ w[i-16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999u32),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdcu32),
                _ => (b ^ c ^ d, 0xca62c1d6u32),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(w[i]);
            e = d; d = c; c = b.rotate_left(30); b = a; a = temp;
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
    }
    fn finish(mut self) -> [u8; 20] {
        let bits = self.count * 8;
        self.update(&[0x80]);
        while (self.count & 63) != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 20];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

// ---------------- SHA-512 (FIPS 180-4) ----------------
const K512: [u64; 80] = [
    0x428a2f98d728ae22,0x7137449123ef65cd,0xb5c0fbcfec4d3b2f,0xe9b5dba58189dbbc,
    0x3956c25bf348b538,0x59f111f1b605d019,0x923f82a4af194f9b,0xab1c5ed5da6d8118,
    0xd807aa98a3030242,0x12835b0145706fbe,0x243185be4ee4b28c,0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,0x80deb1fe3b1696b1,0x9bdc06a725c71235,0xc19bf174cf692694,
    0xe49b69c19ef14ad2,0xefbe4786384f25e3,0x0fc19dc68b8cd5b5,0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,0x4a7484aa6ea6e483,0x5cb0a9dcbd41fbd4,0x76f988da831153b5,
    0x983e5152ee66dfab,0xa831c66d2db43210,0xb00327c898fb213f,0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,0xd5a79147930aa725,0x06ca6351e003826f,0x142929670a0e6e70,
    0x27b70a8546d22ffc,0x2e1b21385c26c926,0x4d2c6dfc5ac42aed,0x53380d139d95b3df,
    0x650a73548baf63de,0x766a0abb3c77b2a8,0x81c2c92e47edaee6,0x92722c851482353b,
    0xa2bfe8a14cf10364,0xa81a664bbc423001,0xc24b8b70d0f89791,0xc76c51a30654be30,
    0xd192e819d6ef5218,0xd69906245565a910,0xf40e35855771202a,0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,0x1e376c085141ab53,0x2748774cdf8eeb99,0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,0x4ed8aa4ae3418acb,0x5b9cca4f7763e373,0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,0x78a5636f43172f60,0x84c87814a1f0ab72,0x8cc702081a6439ec,
    0x90befffa23631e28,0xa4506cebde82bde9,0xbef9a3f7b2c67915,0xc67178f2e372532b,
    0xca273eceea26619c,0xd186b8c721c0c207,0xeada7dd6cde0eb1e,0xf57d4f7fee6ed178,
    0x06f067aa72176fba,0x0a637dc5a2c898a6,0x113f9804bef90dae,0x1b710b35131c471b,
    0x28db77f523047d84,0x32caab7b40c72493,0x3c9ebe0a15c9bebc,0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,0x597f299cfc657e2a,0x5fcb6fab3ad6faec,0x6c44198c4a475817,
];
struct Sha512 {
    state: [u64; 8],
    count: u128,
    buf: [u8; 128],
}
impl Sha512 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667f3bcc908,0xbb67ae8584caa73b,0x3c6ef372fe94f82b,0xa54ff53a5f1d36f1,
                0x510e527fade682d1,0x9b05688c2b3e6c1f,0x1f83d9abfb41bd6b,0x5be0cd19137e2179,
            ],
            count: 0,
            buf: [0; 128],
        }
    }
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            let idx = (self.count & 127) as usize;
            self.buf[idx] = b;
            self.count += 1;
            if (self.count & 127) == 0 {
                let block = self.buf;
                self.compress(&block);
            }
        }
    }
    fn compress(&mut self, block: &[u8; 128]) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            w[i] = u64::from_be_bytes([
                block[i*8], block[i*8+1], block[i*8+2], block[i*8+3],
                block[i*8+4], block[i*8+5], block[i*8+6], block[i*8+7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i-15].rotate_right(1) ^ w[i-15].rotate_right(8) ^ (w[i-15] >> 7);
            let s1 = w[i-2].rotate_right(19) ^ w[i-2].rotate_right(61) ^ (w[i-2] >> 6);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K512[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g; g = f; f = e; e = d.wrapping_add(t1);
            d = c; c = b; b = a; a = t1.wrapping_add(t2);
        }
        let delta = [a, b, c, d, e, f, g, h];
        for (slot, v) in self.state.iter_mut().zip(delta) {
            *slot = slot.wrapping_add(v);
        }
    }
    fn finish(mut self) -> [u8; 64] {
        let bits = self.count * 8;
        self.update(&[0x80]);
        while (self.count & 127) != 112 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut out = [0u8; 64];
        for (i, &w) in self.state.iter().enumerate() {
            out[i * 8..i * 8 + 8].copy_from_slice(&w.to_be_bytes());
        }
        out
    }
}

// ---------------- POSIX cksum (CRC-32) ----------------
struct PosixCksum {
    crc: u32,
    len: u64,
}
impl PosixCksum {
    fn new() -> Self { Self { crc: 0, len: 0 } }
    fn feed_byte(&mut self, b: u8) {
        self.crc ^= (b as u32) << 24;
        for _ in 0..8 {
            if (self.crc & 0x80000000) != 0 {
                self.crc = (self.crc << 1) ^ 0x04c11db7;
            } else {
                self.crc <<= 1;
            }
        }
    }
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.feed_byte(b);
            self.len += 1;
        }
    }
    fn finish(mut self) -> (u32, u64) {
        let total = self.len;
        let mut n = total;
        while n > 0 {
            self.feed_byte((n & 0xff) as u8);
            n >>= 8;
        }
        (!self.crc, total)
    }
}

enum ActiveHasher {
    None,
    Md5(Md5),
    Sha1(Sha1),
    Sha512(Sha512),
    Cksum(PosixCksum),
}

struct CheckItem {
    expected: String,
    path: String,
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "at_eof", "read_args", "request_open", "request_stdin", "finish",
    "open_and_read", "fail_open", "process", "request_close", "request_read", "next_input",
];

pub struct ChecksumCmd {
    kind: ChecksumKind,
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
    had_non_stdin_args: bool,
    checks: VecDeque<CheckItem>,
    checking_target: bool,
    expected_hex: String,
    current: String,
    handle: Option<u32>,
    at_eof: bool,
    failed: bool,
    active: ActiveHasher,
    checklist_buf: Vec<u8>,
    out_buf: Vec<u8>,
    rows: Vec<u8>,
}

impl ChecksumCmd {
    pub fn new(kind: ChecksumKind) -> Self {
        Self {
            kind,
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
            had_non_stdin_args: false,
            checks: VecDeque::new(),
            checking_target: false,
            expected_hex: String::new(),
            current: String::new(),
            handle: None,
            at_eof: false,
            failed: false,
            active: ActiveHasher::None,
            checklist_buf: Vec::new(),
            out_buf: Vec::new(),
            rows: Vec::new(),
        }
    }

    fn who(&self) -> &'static str {
        match self.kind {
            ChecksumKind::Md5 => "md5sum",
            ChecksumKind::Sha1 => "sha1sum",
            ChecksumKind::Sha512 => "sha512sum",
            ChecksumKind::Cksum => "cksum",
        }
    }

    fn hex_len(&self) -> usize {
        match self.kind {
            ChecksumKind::Md5 => 32,
            ChecksumKind::Sha1 => 40,
            ChecksumKind::Sha512 => 128,
            ChecksumKind::Cksum => 0,
        }
    }

    fn algo_tag(&self) -> &'static str {
        match self.kind {
            ChecksumKind::Md5 => "MD5",
            ChecksumKind::Sha1 => "SHA1",
            ChecksumKind::Sha512 => "SHA512",
            ChecksumKind::Cksum => "CKSUM",
        }
    }

    fn next_is_stdin(&self) -> bool { self.inputs.front().map(|s| s == "-").unwrap_or(false) }

    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.failed = true;
        self.inputs.clear();
        self.checks.clear();
    }

    fn fail(&mut self, msg: &str) {
        let who = self.who();
        Out(&mut self.rows).text(STDERR, &concat(&[who, ": ", msg, "\n"]));
        self.failed = true;
    }

    fn ensure_hasher(&mut self) {
        if matches!(self.active, ActiveHasher::None) {
            self.active = match self.kind {
                ChecksumKind::Md5 => ActiveHasher::Md5(Md5::new()),
                ChecksumKind::Sha1 => ActiveHasher::Sha1(Sha1::new()),
                ChecksumKind::Sha512 => ActiveHasher::Sha512(Sha512::new()),
                ChecksumKind::Cksum => ActiveHasher::Cksum(PosixCksum::new()),
            };
        }
    }

    fn parse_checklist(&mut self) {
        let raw = core::mem::take(&mut self.checklist_buf);
        let text = String::from_utf8_lossy(&raw);
        let hex_len = self.hex_len();
        let tag_prefix = concat(&[self.algo_tag(), " ("]);
        let mut any_valid = false;
        let mut any_bad = false;
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') { continue }
            if let Some(rest) = line.strip_prefix(&tag_prefix) {
                if let Some((path, hex_part)) = rest.split_once(") = ") {
                    if hex_part.len() == hex_len && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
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
            if b.len() > hex_len + 2
                && b[..hex_len].iter().all(|c| c.is_ascii_hexdigit())
                && b[hex_len] == b' '
                && (b[hex_len + 1] == b' ' || b[hex_len + 1] == b'*')
            {
                if let (Ok(hex), Ok(path)) = (
                    core::str::from_utf8(&b[..hex_len]),
                    core::str::from_utf8(&b[hex_len + 2..]),
                ) {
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
                let msg = concat(&[self.who(), ": improperly formatted checksum line\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            if self.strict {
                self.failed = true;
            }
        }
        if any_bad && !any_valid {
            self.fail("no properly formatted checksum lines found");
        }
    }

    fn end_input(&mut self) {
        self.ensure_hasher();
        let cur = core::mem::replace(&mut self.active, ActiveHasher::None);
        let eol = if self.zero_term { 0u8 } else { b'\n' };
        let eol_s = if self.zero_term { "\0" } else { "\n" };
        match cur {
            ActiveHasher::Cksum(h) => {
                let (crc, len) = h.finish();
                let line = if self.had_non_stdin_args {
                    concat(&[&decimal(crc as u64), " ", &decimal(len), " ", &self.current, "\n"])
                } else {
                    concat(&[&decimal(crc as u64), " ", &decimal(len), "\n"])
                };
                self.out_buf.extend_from_slice(line.as_bytes());
            }
            ActiveHasher::Md5(h) => self.finish_digest(&hex_lower(&h.finish()), eol, eol_s),
            ActiveHasher::Sha1(h) => self.finish_digest(&hex_lower(&h.finish()), eol, eol_s),
            ActiveHasher::Sha512(h) => self.finish_digest(&hex_lower(&h.finish()), eol, eol_s),
            ActiveHasher::None => {}
        }
    }

    fn finish_digest(&mut self, digest: &str, eol: u8, eol_s: &str) {
        if self.checking_target {
            let ok = digest == self.expected_hex;
            if !ok { self.failed = true; }
            if !self.status && (!ok || !self.quiet) {
                let line = concat(&[&self.current, ": ", if ok { "OK" } else { "FAILED" }, "\n"]);
                self.out_buf.extend_from_slice(line.as_bytes());
            }
        } else if self.tag {
            let line = concat(&[self.algo_tag(), " (", &self.current, ") = ", digest, eol_s]);
            self.out_buf.extend_from_slice(line.as_bytes());
        } else {
            let mode_mark = if self.binary { " *" } else { "  " };
            let line = concat(&[digest, mode_mark, &self.current, eol_s]);
            self.out_buf.extend_from_slice(line.as_bytes());
        }
        let _ = eol;
    }
}

impl Rules for ChecksumCmd {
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
                let who = self.who();
                let mut opts_done = false;
                let mut files = Vec::new();
                for a in proto::args(event.data) {
                    if !opts_done && a == "--" {
                        opts_done = true;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help(who) {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    }
                    if self.kind == ChecksumKind::Cksum {
                        if !opts_done && a.starts_with('-') && a.len() > 1 {
                            if a.starts_with("--") {
                                self.syntax_err(&help::invalid_opt(who, &a));
                            } else if let Some(ch) = a[1..].chars().next() {
                                self.syntax_err(&help::invalid_short(who, ch));
                            }
                            return;
                        }
                        files.push(a);
                        continue;
                    }
                    if !opts_done && a.starts_with("--") {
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
                                self.syntax_err(&help::invalid_opt(who, &a));
                                return;
                            }
                        }
                    } else if !opts_done && a.starts_with('-') && a.len() > 1 {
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
                                    self.syntax_err(&help::invalid_short(who, other));
                                    return;
                                }
                            }
                        }
                    } else {
                        files.push(a);
                    }
                }
                self.had_non_stdin_args = files.iter().any(|f| f != "-");
                if files.is_empty() {
                    self.inputs.push_back(String::from("-"));
                } else {
                    for f in files {
                        self.inputs.push_back(f);
                    }
                }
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
                self.active = ActiveHasher::None;
                self.checklist_buf.clear();
                let p = self.current.clone();
                Out(&mut self.rows).text(OPEN_READ, &p);
            }
            "open_and_read" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.handle = Some(h);
                self.at_eof = false;
                emit_u32(&mut Out(&mut self.rows), READ_FILE, h);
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
                if let Some(h) = self.handle { emit_u32(&mut Out(&mut self.rows), READ_FILE, h); }
            }
            "request_stdin" => {
                if self.next_is_stdin() {
                    self.current = self.inputs.pop_front().unwrap_or_default();
                    self.checking_target = false;
                    self.at_eof = false;
                    self.active = ActiveHasher::None;
                    self.checklist_buf.clear();
                }
                Out(&mut self.rows).emit(READ_STDIN, &[]);
            }
            "process" => {
                if event.data.is_empty() {
                    if self.check && !self.checking_target {
                        self.parse_checklist();
                    } else {
                        self.end_input();
                    }
                    self.at_eof = true;
                } else if self.check && !self.checking_target {
                    self.checklist_buf.extend_from_slice(event.data);
                } else {
                    self.ensure_hasher();
                    match &mut self.active {
                        ActiveHasher::Md5(h) => h.update(event.data),
                        ActiveHasher::Sha1(h) => h.update(event.data),
                        ActiveHasher::Sha512(h) => h.update(event.data),
                        ActiveHasher::Cksum(h) => h.update(event.data),
                        ActiveHasher::None => {}
                    }
                }
            }
            "request_close" => {
                if let Some(h) = self.handle.take() { emit_u32(&mut Out(&mut self.rows), CLOSE_FILE, h); }
            }
            "next_input" => {}
            "finish" => {
                let mut out = Out(&mut self.rows);
                if !self.out_buf.is_empty() {
                    out.emit(STDOUT, &self.out_buf);
                }
                out.exit(if self.failed { 1 } else { 0 });
            }
            _ => unreachable!(),
        }
    }
}
