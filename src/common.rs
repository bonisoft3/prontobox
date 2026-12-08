//! Shared `#![no_std]` formatting, parsing, path, and protocol helpers.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::Event;
use pronto_cli::proto::{
    self, concat, decimal, handle_from, right, CHOWN, CLOSE_FILE, COMMIT_TEMP, DIR, FILE, LINK,
    MKDIR, MKFIFO, OPEN_READ, READ_FILE, READ_STDIN, RENAME, SET_META, SYMLINK, SYMLINK_KIND,
    TEMP_CREATE, TRUNCATE,
};

pub fn decimal_i64(n: i64) -> String {
    if n >= 0 { return decimal(n as u64) }
    let mag = n.unsigned_abs();
    concat(&["-", &decimal(mag)])
}

pub fn decimal_i128(n: i128) -> String {
    if n == 0 { return String::from("0") }
    let neg = n < 0;
    let mut mag = n.unsigned_abs();
    let mut digits = [0u8; 40];
    let mut at = digits.len();
    while mag > 0 {
        at -= 1;
        digits[at] = b'0' + (mag % 10) as u8;
        mag /= 10;
    }
    if neg {
        at -= 1;
        digits[at] = b'-';
    }
    String::from_utf8_lossy(&digits[at..]).into_owned()
}

pub fn octal_u32(mut n: u32) -> String {
    let mut digits = [0u8; 12];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b'0' + (n & 7) as u8;
        n >>= 3;
        if n == 0 { break }
    }
    String::from_utf8_lossy(&digits[at..]).into_owned()
}

pub fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(char::from(HEX[(b >> 4) as usize]));
        out.push(char::from(HEX[(b & 0xf) as usize]));
    }
    out
}

pub fn pad_zero(s: &str, width: usize) -> String {
    if s.len() >= width { return String::from(s) }
    let mut out = String::with_capacity(width);
    for _ in s.len()..width { out.push('0') }
    out.push_str(s);
    out
}

pub fn parse_u64(s: &str) -> Option<u64> {
    if s.is_empty() { return None }
    let mut n: u64 = 0;
    for &b in s.as_bytes() {
        if !b.is_ascii_digit() { return None }
        n = n.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(n)
}

pub fn parse_usize(s: &str) -> Option<usize> {
    parse_u64(s).and_then(|v| usize::try_from(v).ok())
}

pub fn parse_octal_u32(s: &str) -> Option<u32> {
    if s.is_empty() { return None }
    let mut n: u32 = 0;
    for &b in s.as_bytes() {
        if !(b'0'..=b'7').contains(&b) { return None }
        n = n.checked_mul(8)?.checked_add((b - b'0') as u32)?;
    }
    Some(n)
}

pub fn parse_size_suffix(s: &str) -> Option<usize> {
    if s.is_empty() { return None }
    let bytes = s.as_bytes();
    let last = bytes[bytes.len() - 1];
    let (num_str, mult): (&str, u64) = match last {
        b'b' | b'B' => (&s[..s.len() - 1], 512),
        b'k' | b'K' => (&s[..s.len() - 1], 1024),
        b'm' | b'M' => (&s[..s.len() - 1], 1024 * 1024),
        b'g' | b'G' => (&s[..s.len() - 1], 1024 * 1024 * 1024),
        _ if last.is_ascii_digit() => (s, 1),
        _ => return None,
    };
    let val = parse_u64(num_str)?;
    val.checked_mul(mult).and_then(|v| usize::try_from(v).ok())
}

pub fn parent_dir(path: &str) -> &str {
    let trimmed = trim_trailing_slashes(path);
    match trimmed.rfind('/') {
        Some(i) => if i == 0 { "." } else { &trimmed[..i] },
        None => ".",
    }
}

pub fn base_name(path: &str) -> &str {
    let trimmed = trim_trailing_slashes(path);
    match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

pub fn trim_trailing_slashes(path: &str) -> &str {
    if path.len() > 1 { path.trim_end_matches('/') } else { path }
}

pub fn join_path(dir: &str, name: &str) -> String {
    let d = trim_trailing_slashes(dir);
    if d == "." { String::from(name) } else { concat(&[d, "/", name]) }
}

pub fn file_type_name(kind: u8) -> &'static str {
    match kind {
        FILE => "regular file",
        DIR => "directory",
        SYMLINK_KIND => "symbolic link",
        _ => "special file",
    }
}

pub fn format_mode(kind: u8, mode: u32) -> String {
    let mut s = String::with_capacity(10);
    s.push(match kind {
        DIR => 'd',
        SYMLINK_KIND => 'l',
        FILE => '-',
        _ => '?',
    });
    let bits = [
        (0o400, 'r'), (0o200, 'w'), (0o100, 'x'),
        (0o040, 'r'), (0o020, 'w'), (0o010, 'x'),
        (0o004, 'r'), (0o002, 'w'), (0o001, 'x'),
    ];
    for (i, &(mask, ch)) in bits.iter().enumerate() {
        let has = (mode & mask) != 0;
        let special = match i {
            2 => (mode & 0o4000) != 0,
            5 => (mode & 0o2000) != 0,
            8 => (mode & 0o1000) != 0,
            _ => false,
        };
        let c = if special {
            if i == 8 {
                if has { 't' } else { 'T' }
            } else if has {
                's'
            } else {
                'S'
            }
        } else if has {
            ch
        } else {
            '-'
        };
        s.push(c);
    }
    s
}

/// Civil `(year, month 1..12, day 1..31, hour 0..23, min 0..59, sec 0..59, weekday_sun0 0..6)`.
pub fn civil_from_epoch_secs(secs: i64) -> (i64, u64, u64, u64, u64, u64, u64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400) as u64;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let weekday = (days + 4).rem_euclid(7) as u64; // 1970-01-01 was Thursday (4)

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d, hour, min, sec, weekday)
}

/// Howard Hinnant's civil-from-days algorithm in UTC: pure integer math.
pub fn format_utc_timestamp(ns: u64) -> String {
    let (year, m, d, hour, min, sec, _) = civil_from_epoch_secs((ns / 1_000_000_000) as i64);

    concat(&[
        &pad_zero(&decimal_i64(year), 4),
        "-",
        &pad_zero(&decimal(m), 2),
        "-",
        &pad_zero(&decimal(d), 2),
        " ",
        &pad_zero(&decimal(hour), 2),
        ":",
        &pad_zero(&decimal(min), 2),
        ":",
        &pad_zero(&decimal(sec), 2),
    ])
}

/// Parses `[[CC]YY]MMDDhhmm[.ss]` into nanoseconds since Unix epoch (UTC).
pub fn parse_touch_timestamp(s: &str) -> Option<u64> {
    let (main_part, sec) = match s.find('.') {
        Some(dot) => {
            let ss = parse_u64(&s[dot + 1..])?;
            if s[dot + 1..].len() != 2 || ss > 60 { return None }
            (&s[..dot], ss)
        }
        None => (s, 0),
    };
    if !main_part.bytes().all(|b| b.is_ascii_digit()) { return None }
    let (year, rest): (i64, &str) = match main_part.len() {
        8 => (1970, main_part),
        10 => {
            let yy = parse_u64(&main_part[..2])? as i64;
            (if yy >= 69 { 1900 + yy } else { 2000 + yy }, &main_part[2..])
        }
        12 => (parse_u64(&main_part[..4])? as i64, &main_part[4..]),
        _ => return None,
    };
    let month = parse_u64(&rest[0..2])?;
    let day = parse_u64(&rest[2..4])?;
    let hour = parse_u64(&rest[4..6])?;
    let min = parse_u64(&rest[6..8])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 { return None }
    let days = days_from_civil(year, month, day)?;
    if days < 0 { return None }
    let total_secs = (days as u64) * 86_400 + hour * 3600 + min * 60 + sec;
    Some(total_secs * 1_000_000_000)
}

pub fn days_from_civil_ymd(y: i64, m: u64, d: u64) -> Option<i64> {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + (doe as i64) - 719_468)
}

fn days_from_civil(y: i64, m: u64, d: u64) -> Option<i64> {
    days_from_civil_ymd(y, m, d)
}

pub fn emit_u32(out: &mut proto::Out<'_>, op: u8, val: u32) {
    out.emit(op, &val.to_le_bytes());
}

pub fn emit_temp_create(out: &mut proto::Out<'_>, mode: u32, dir: &str) {
    let mut buf = Vec::with_capacity(4 + dir.len());
    buf.extend_from_slice(&mode.to_le_bytes());
    buf.extend_from_slice(dir.as_bytes());
    out.emit(TEMP_CREATE, &buf);
}

pub fn emit_write_file(out: &mut proto::Out<'_>, handle: u32, bytes: &[u8]) {
    let mut buf = Vec::with_capacity(4 + bytes.len());
    buf.extend_from_slice(&handle.to_le_bytes());
    buf.extend_from_slice(bytes);
    out.emit(proto::WRITE_FILE, &buf);
}

pub fn emit_commit_temp(
    out: &mut proto::Out<'_>,
    handle: u32,
    src_pre: u8,
    src_kind: u8,
    src_size: u64,
    src_mtime: u64,
    dst: &str,
    src: &str,
) {
    let mut buf = Vec::with_capacity(24 + dst.len() + src.len());
    buf.extend_from_slice(&handle.to_le_bytes());
    buf.push(src_pre);
    buf.push(src_kind);
    buf.extend_from_slice(&src_size.to_le_bytes());
    buf.extend_from_slice(&src_mtime.to_le_bytes());
    buf.extend_from_slice(&(dst.len() as u16).to_le_bytes());
    buf.extend_from_slice(dst.as_bytes());
    buf.extend_from_slice(src.as_bytes());
    out.emit(COMMIT_TEMP, &buf);
}

pub fn emit_mkdir(out: &mut proto::Out<'_>, mode: u32, path: &str) {
    let mut buf = Vec::with_capacity(4 + path.len());
    buf.extend_from_slice(&mode.to_le_bytes());
    buf.extend_from_slice(path.as_bytes());
    out.emit(MKDIR, &buf);
}

pub fn emit_rename(
    out: &mut proto::Out<'_>,
    has_pre: bool,
    kind: u8,
    size: u64,
    mtime: u64,
    src: &str,
    dst: &str,
) {
    emit_rename_flags(out, has_pre as u8, kind, size, mtime, src, dst);
}

pub fn emit_rename_flags(
    out: &mut proto::Out<'_>,
    flags: u8,
    kind: u8,
    size: u64,
    mtime: u64,
    src: &str,
    dst: &str,
) {
    let mut buf = Vec::with_capacity(20 + src.len() + dst.len());
    buf.push(flags);
    buf.push(kind);
    buf.extend_from_slice(&size.to_le_bytes());
    buf.extend_from_slice(&mtime.to_le_bytes());
    buf.extend_from_slice(&(src.len() as u16).to_le_bytes());
    buf.extend_from_slice(src.as_bytes());
    buf.extend_from_slice(dst.as_bytes());
    out.emit(RENAME, &buf);
}

pub fn emit_set_meta(out: &mut proto::Out<'_>, flags: u8, mode: u32, atime: u64, mtime: u64, path: &str) {
    let mut buf = Vec::with_capacity(21 + path.len());
    buf.push(flags);
    buf.extend_from_slice(&mode.to_le_bytes());
    buf.extend_from_slice(&atime.to_le_bytes());
    buf.extend_from_slice(&mtime.to_le_bytes());
    buf.extend_from_slice(path.as_bytes());
    out.emit(SET_META, &buf);
}

pub fn emit_two_paths(out: &mut proto::Out<'_>, op: u8, a: &str, b: &str) {
    let mut buf = Vec::with_capacity(2 + a.len() + b.len());
    buf.extend_from_slice(&(a.len() as u16).to_le_bytes());
    buf.extend_from_slice(a.as_bytes());
    buf.extend_from_slice(b.as_bytes());
    out.emit(op, &buf);
}

pub fn emit_symlink(out: &mut proto::Out<'_>, target: &str, link_path: &str) {
    emit_two_paths(out, SYMLINK, target, link_path);
}

pub fn emit_link(out: &mut proto::Out<'_>, src: &str, dst: &str) {
    emit_two_paths(out, LINK, src, dst);
}

pub fn emit_unlink(out: &mut proto::Out<'_>, kind: u8, size: u64, mtime: u64, path: &str) {
    let mut buf = Vec::with_capacity(17 + path.len());
    buf.push(kind);
    buf.extend_from_slice(&size.to_le_bytes());
    buf.extend_from_slice(&mtime.to_le_bytes());
    buf.extend_from_slice(path.as_bytes());
    out.emit(proto::UNLINK, &buf);
}

pub fn emit_chown(out: &mut proto::Out<'_>, flags: u8, uid: i32, gid: i32, path: &str) {
    let mut buf = Vec::with_capacity(9 + path.len());
    buf.push(flags);
    buf.extend_from_slice(&uid.to_le_bytes());
    buf.extend_from_slice(&gid.to_le_bytes());
    buf.extend_from_slice(path.as_bytes());
    out.emit(CHOWN, &buf);
}

pub fn emit_mkfifo(out: &mut proto::Out<'_>, mode: u32, path: &str) {
    let mut buf = Vec::with_capacity(4 + path.len());
    buf.extend_from_slice(&mode.to_le_bytes());
    buf.extend_from_slice(path.as_bytes());
    out.emit(MKFIFO, &buf);
}

pub fn emit_truncate(out: &mut proto::Out<'_>, create: bool, size: u64, path: &str) {
    let mut buf = Vec::with_capacity(9 + path.len());
    buf.push(create as u8);
    buf.extend_from_slice(&size.to_le_bytes());
    buf.extend_from_slice(path.as_bytes());
    out.emit(TRUNCATE, &buf);
}

/// Shared `_streamFilter` state helper: drives `OPEN_READ`/`READ_FILE`/`CLOSE_FILE` and `READ_STDIN`.
#[derive(Default)]
pub struct StreamState {
    pub inputs: VecDeque<String>,
    pub current: String,
    pub handle: Option<u32>,
    pub at_eof: bool,
    pub failed: bool,
    pub had_non_stdin_args: bool,
}

pub const STREAM_NAMES: &[&str] = &[
    "to_open",
    "to_stdin",
    "at_eof",
    "read_args",
    "request_open",
    "request_stdin",
    "finish",
    "open_and_read",
    "fail_open",
    "process",
    "request_close",
    "request_read",
    "next_input",
];

impl StreamState {
    pub fn guard(&self, name: &str) -> bool {
        match name {
            "to_open" => !self.inputs.is_empty() && !self.is_stdin(),
            "to_stdin" => self.is_stdin(),
            "at_eof" => self.at_eof,
            _ => unreachable!(),
        }
    }

    pub fn is_stdin(&self) -> bool {
        self.inputs.front().map(|s| s == "-").unwrap_or(false)
    }

    pub fn set_inputs(&mut self, files: Vec<String>) {
        if files.is_empty() {
            self.inputs.push_back(String::from("-"));
        } else {
            self.had_non_stdin_args = true;
            for f in files {
                self.inputs.push_back(f);
            }
        }
    }

    /// Handles mechanical `_streamFilter` lifecycle transitions; returns `Some` when
    /// utility-specific work (`read_args`, `process`, `fail_open`, `finish`, `end_input`) is needed.
    pub fn handle_mechanical(&mut self, name: &str, event: &Event, rows: &mut Vec<u8>) -> bool {
        match name {
            "request_open" => {
                if let Some(p) = self.inputs.pop_front() {
                    self.current = p.clone();
                    OutVec(rows).text(OPEN_READ, &p);
                }
                true
            }
            "request_stdin" => {
                if self.inputs.front().map(|s| s == "-").unwrap_or(false) {
                    self.current = self.inputs.pop_front().unwrap();
                }
                OutVec(rows).emit(READ_STDIN, &[]);
                true
            }
            "open_and_read" => {
                self.handle = handle_from(event.data);
                if let Some(h) = self.handle {
                    self.at_eof = false;
                    OutVec(rows).emit(READ_FILE, &h.to_le_bytes());
                } else {
                    self.failed = true;
                }
                true
            }
            "request_close" => {
                if let Some(h) = self.handle.take() {
                    OutVec(rows).emit(CLOSE_FILE, &h.to_le_bytes());
                }
                true
            }
            "request_read" => {
                if let Some(h) = self.handle {
                    OutVec(rows).emit(READ_FILE, &h.to_le_bytes());
                }
                true
            }
            "next_input" => {
                self.at_eof = false;
                true
            }
            _ => false,
        }
    }
}

struct OutVec<'a>(&'a mut Vec<u8>);
impl OutVec<'_> {
    fn emit(&mut self, op: u8, data: &[u8]) { proto::Out(self.0).emit(op, data); }
    fn text(&mut self, op: u8, s: &str) { proto::Out(self.0).text(op, s); }
}

pub fn pad_left_space(s: &str, width: usize) -> String {
    right(s, width)
}

pub fn err_msg(data: &[u8], skip: usize) -> String {
    String::from_utf8_lossy(&data[skip.min(data.len())..]).into_owned()
}

/// Parses one backslash escape after `\` at `bytes[*i]`, advancing `*i`.
/// Returns `true` if `\c` (stop output) was seen when `allow_stop_c` is set.
pub fn push_c_escape(
    bytes: &[u8],
    i: &mut usize,
    out: &mut Vec<u8>,
    allow_stop_c: bool,
    octal_needs_zero: bool,
    escape_dquote: bool,
) -> bool {
    if *i >= bytes.len() {
        out.push(b'\\');
        return false;
    }
    let esc = bytes[*i];
    *i += 1;
    match esc {
        b'a' => out.push(0x07),
        b'b' => out.push(0x08),
        b'c' if allow_stop_c => return true,
        b'e' | b'E' => out.push(0x1b),
        b'f' => out.push(0x0c),
        b'n' => out.push(b'\n'),
        b'r' => out.push(b'\r'),
        b't' => out.push(b'\t'),
        b'v' => out.push(0x0b),
        b'\\' => out.push(b'\\'),
        b'"' if escape_dquote => out.push(b'"'),
        b'x' => {
            let mut val: u8 = 0;
            let mut count = 0;
            while count < 2 && *i < bytes.len() {
                let d = match bytes[*i] {
                    b'0'..=b'9' => bytes[*i] - b'0',
                    b'a'..=b'f' => bytes[*i] - b'a' + 10,
                    b'A'..=b'F' => bytes[*i] - b'A' + 10,
                    _ => break,
                };
                val = (val << 4) | d;
                *i += 1;
                count += 1;
            }
            if count == 0 {
                out.extend_from_slice(b"\\x");
            } else {
                out.push(val);
            }
        }
        b'0' if octal_needs_zero => {
            let mut val: u8 = 0;
            let mut count = 0;
            while count < 3 && *i < bytes.len() && (b'0'..=b'7').contains(&bytes[*i]) {
                val = val.wrapping_mul(8).wrapping_add(bytes[*i] - b'0');
                *i += 1;
                count += 1;
            }
            out.push(val);
        }
        b'0'..=b'7' if !octal_needs_zero => {
            let mut val = esc - b'0';
            let mut count = 1;
            while count < 3 && *i < bytes.len() && (b'0'..=b'7').contains(&bytes[*i]) {
                val = val.wrapping_mul(8).wrapping_add(bytes[*i] - b'0');
                *i += 1;
                count += 1;
            }
            out.push(val);
        }
        other => {
            out.push(b'\\');
            out.push(other);
        }
    }
    false
}

/// Formats a byte count using 1024-based (`B, K, M, G, T, P`) or SI 1000-based (`B, k, M, G, T, P`) units.
pub fn format_human_size(bytes: u64, si: bool) -> String {
    let base = if si { 1000.0 } else { 1024.0 };
    let units: [&str; 6] = if si {
        ["B", "k", "M", "G", "T", "P"]
    } else {
        ["B", "K", "M", "G", "T", "P"]
    };
    let mut val = bytes as f64;
    let mut u = 0;
    while val >= base && u + 1 < units.len() {
        val /= base;
        u += 1;
    }
    if u == 0 {
        decimal(bytes)
    } else {
        let tenths = (val * 10.0 + 0.5) as u64;
        if tenths >= 100 {
            concat(&[&decimal((tenths + 5) / 10), units[u]])
        } else {
            let whole = tenths / 10;
            let frac = tenths % 10;
            concat(&[&decimal(whole), ".", &decimal(frac), units[u]])
        }
    }
}

#[derive(Clone, Copy)]
enum SymOp {
    Add,
    Sub,
    Set,
}

#[derive(Clone)]
pub struct SymClause {
    who_mask: u32,
    explicit_who: bool,
    op: SymOp,
    perms: u32,
    copy_from: Option<char>,
    conditional_x: bool,
    special_bits: u32,
}

#[derive(Clone)]
pub enum ModeSpec {
    Absolute(u32),
    Symbolic(Vec<SymClause>),
}

impl ModeSpec {
    pub fn parse(s: &str) -> Option<Self> {
        if !s.is_empty() && s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
            let v = parse_octal_u32(s)?;
            return if v <= 0o7777 { Some(Self::Absolute(v)) } else { None };
        }
        let mut clauses = Vec::new();
        for part in s.split(',') {
            if part.is_empty() { return None }
            let bytes = part.as_bytes();
            let mut idx = 0;
            let mut who = 0u32;
            let mut explicit_who = false;
            while idx < bytes.len() {
                match bytes[idx] {
                    b'u' => { who |= 0o4700; explicit_who = true; idx += 1; }
                    b'g' => { who |= 0o2070; explicit_who = true; idx += 1; }
                    b'o' => { who |= 0o1007; explicit_who = true; idx += 1; }
                    b'a' => { who |= 0o7777; explicit_who = true; idx += 1; }
                    _ => break,
                }
            }
            if !explicit_who { who = 0o7777; }
            if idx >= bytes.len() { return None }
            while idx < bytes.len() {
                let op = match bytes[idx] {
                    b'+' => SymOp::Add,
                    b'-' => SymOp::Sub,
                    b'=' => SymOp::Set,
                    _ => return None,
                };
                idx += 1;
                let mut perms = 0u32;
                let mut conditional_x = false;
                let mut special_bits = 0u32;
                let mut copy_from = None;
                if idx < bytes.len() && matches!(bytes[idx], b'u' | b'g' | b'o') {
                    copy_from = Some(char::from(bytes[idx]));
                    idx += 1;
                } else {
                    while idx < bytes.len() && !matches!(bytes[idx], b'+' | b'-' | b'=') {
                        match bytes[idx] {
                            b'r' => perms |= 0o444,
                            b'w' => perms |= 0o222,
                            b'x' => perms |= 0o111,
                            b'X' => conditional_x = true,
                            b's' => {
                                if (who & 0o0700) != 0 { special_bits |= 0o4000; }
                                if (who & 0o0070) != 0 { special_bits |= 0o2000; }
                            }
                            b't' => special_bits |= 0o1000,
                            _ => return None,
                        }
                        idx += 1;
                    }
                }
                let effective_who = if explicit_who { who } else { 0o0777 | special_bits };
                clauses.push(SymClause {
                    who_mask: effective_who,
                    explicit_who,
                    op,
                    perms,
                    copy_from,
                    conditional_x,
                    special_bits,
                });
            }
        }
        if clauses.is_empty() { None } else { Some(Self::Symbolic(clauses)) }
    }

    pub fn apply(&self, cur_mode: u32, is_dir: bool) -> u32 {
        match self {
            Self::Absolute(v) => *v,
            Self::Symbolic(clauses) => {
                let mut mode = cur_mode & 0o7777;
                for c in clauses {
                    let base_bits = if let Some(src) = c.copy_from {
                        let tri = match src {
                            'u' => (mode >> 6) & 7,
                            'g' => (mode >> 3) & 7,
                            _ => mode & 7,
                        };
                        (tri << 6) | (tri << 3) | tri
                    } else {
                        let mut p = c.perms;
                        if c.conditional_x && (is_dir || (mode & 0o111) != 0) {
                            p |= 0o111;
                        }
                        p | c.special_bits
                    };
                    let clear_mask = if c.explicit_who { c.who_mask } else { 0o0777 | c.special_bits };
                    let bits = base_bits & c.who_mask;
                    match c.op {
                        SymOp::Add => mode |= bits,
                        SymOp::Sub => mode &= !bits,
                        SymOp::Set => mode = (mode & !clear_mask) | bits,
                    }
                }
                mode & 0o7777
            }
        }
    }
}

pub fn parse_signed_i64(s: &str) -> Option<i64> {
    if let Some(rest) = s.strip_prefix('-') {
        let mag = parse_u64(rest)?;
        i64::try_from(mag).ok().map(|v| -v)
    } else {
        let mag = parse_u64(s.strip_prefix('+').unwrap_or(s))?;
        i64::try_from(mag).ok()
    }
}

/// Parses `@EPOCH[.NS]`, `YYYY-MM-DD[T| ]HH:MM[:SS][Z]`, or `YYYY-MM-DD`.
pub fn parse_date_input(raw: &str) -> Option<i64> {
    if let Some(rest) = raw.strip_prefix('@') {
        let (sec_s, ns) = match rest.find('.') {
            Some(dot) => {
                let mut ns_val: i64 = 0;
                let mut mul: i64 = 100_000_000;
                for b in rest[dot + 1..].bytes().take(9) {
                    if !b.is_ascii_digit() { return None }
                    ns_val += ((b - b'0') as i64) * mul;
                    mul /= 10;
                }
                (&rest[..dot], ns_val)
            }
            None => (rest, 0),
        };
        let sec = parse_signed_i64(sec_s)?;
        return Some(sec.saturating_mul(1_000_000_000).saturating_add(ns));
    }
    let trimmed = raw.strip_suffix('Z').unwrap_or(raw);
    let (dpart, tpart) = match trimmed.find('T').or_else(|| trimmed.find(' ')) {
        Some(i) => (&trimmed[..i], Some(&trimmed[i + 1..])),
        None => (trimmed, None),
    };
    let dp: Vec<&str> = dpart.split('-').collect();
    if dp.len() != 3 { return None }
    let year = parse_signed_i64(dp[0])?;
    let month = parse_u64(dp[1])?;
    let day = parse_u64(dp[2])?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) { return None }
    let days = days_from_civil_ymd(year, month, day)?;
    let (h, m, s) = match tpart {
        Some(ts) => {
            let tp: Vec<&str> = ts.split(':').collect();
            if tp.len() < 2 || tp.len() > 3 { return None }
            let h = parse_u64(tp[0])?;
            let m = parse_u64(tp[1])?;
            let s = if tp.len() == 3 { parse_u64(tp[2])? } else { 0 };
            if h > 23 || m > 59 || s > 60 { return None }
            (h, m, s)
        }
        None => (0, 0, 0),
    };
    let secs = days * 86_400 + (h * 3600 + m * 60 + s) as i64;
    Some(secs.saturating_mul(1_000_000_000))
}
