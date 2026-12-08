//! sort [-r] [-n] [-g] [-h] [-M] [-V] [-d] [-i] [-u] [-f] [-b] [-s] [-z] [-t SEP] [-k KEY] [-c|-C] [-S MEM] [FILE...].
//! Spills sorted runs to owned temporaries when buffered bytes exceed -S.
use crate::common::{emit_temp_create, emit_u32, emit_write_file, err_msg, parse_size_suffix, parse_usize};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use core::cmp::Ordering;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, OPEN_READ, READ_FILE, READ_STDIN, SEEK_START, STDERR, STDOUT,
};

#[derive(Clone, Default)]
struct KeyOpts {
    numeric: bool,
    general_numeric: bool,
    human_numeric: bool,
    month: bool,
    version: bool,
    dict_order: bool,
    ignore_nonprint: bool,
    reverse: bool,
    ignore_case: bool,
    ignore_blanks: bool,
}

#[derive(Clone)]
struct KeyDef {
    f1: usize,
    c1: usize,
    f2: usize,
    c2: usize,
    opts: KeyOpts,
    has_opts: bool,
}

struct SpillRun {
    handle: u32,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
    cur: Option<Vec<u8>>,
}

impl SpillRun {
    fn next_line(&mut self, delim: u8) -> bool {
        if self.cur.is_some() { return true }
        if self.pos < self.buf.len() {
            if let Some(nl) = self.buf[self.pos..].iter().position(|&b| b == delim) {
                self.cur = Some(self.buf[self.pos..self.pos + nl].to_vec());
                self.pos += nl + 1;
                if self.pos > 65536 {
                    self.buf.drain(..self.pos);
                    self.pos = 0;
                }
                return true;
            }
        }
        if self.eof && self.pos < self.buf.len() {
            self.cur = Some(self.buf[self.pos..].to_vec());
            self.pos = self.buf.len();
            return true;
        }
        false
    }
    fn needs_refill(&self) -> bool { self.cur.is_none() && !self.eof }
    fn done(&self) -> bool { self.cur.is_none() && self.eof && self.pos >= self.buf.len() }
}

pub struct Sort {
    global: KeyOpts,
    unique: bool,
    stable: bool,
    check_only: bool,
    check_quiet: bool,
    zero_term: bool,
    sep: Option<u8>,
    keys: Vec<KeyDef>,
    mem_limit: usize,
    inputs: VecDeque<String>,
    current: String,
    handle: Option<u32>,
    reading_stdin: bool,
    at_eof: bool,
    failed: bool,
    exit_code: u8,
    pending: Vec<u8>,
    lines: Vec<Vec<u8>>,
    mem_bytes: usize,
    spill_buf: Vec<u8>,
    spill_target_handle: Option<u32>,
    runs: Vec<SpillRun>,
    active_run: usize,
    last_emitted: Option<Vec<u8>>,
    rows: Vec<u8>,
}

impl Default for Sort {
    fn default() -> Self {
        Self {
            global: KeyOpts::default(),
            unique: false,
            stable: false,
            check_only: false,
            check_quiet: false,
            zero_term: false,
            sep: None,
            keys: Vec::new(),
            mem_limit: 16 * 1024 * 1024,
            inputs: VecDeque::new(),
            current: String::new(),
            handle: None,
            reading_stdin: false,
            at_eof: false,
            failed: false,
            exit_code: 0,
            pending: Vec::new(),
            lines: Vec::new(),
            mem_bytes: 0,
            spill_buf: Vec::new(),
            spill_target_handle: None,
            runs: Vec::new(),
            active_run: 0,
            last_emitted: None,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_open", "to_stdin", "to_spill", "to_merge", "at_eof", "need_spill",
    "reading_from_file", "reading_from_stdin", "spill_needs_refill", "spill_done",
    "read_args", "request_open", "request_stdin", "request_temp", "start_merge", "finish",
    "open_and_read", "fail_open", "ingest", "request_close", "request_read", "next_input",
    "write_spill", "rewind_spill", "request_spill_read", "request_spill_close", "feed_spill", "drop_spill",
];

fn apply_key_opt(opts: &mut KeyOpts, ch: char) -> bool {
    match ch {
        'n' => opts.numeric = true,
        'g' => opts.general_numeric = true,
        'h' => opts.human_numeric = true,
        'M' => opts.month = true,
        'V' => opts.version = true,
        'd' => opts.dict_order = true,
        'i' => opts.ignore_nonprint = true,
        'r' => opts.reverse = true,
        'f' => opts.ignore_case = true,
        'b' => opts.ignore_blanks = true,
        _ => return false,
    }
    true
}

fn parse_keydef(spec: &str) -> Option<KeyDef> {
    let parse_side = |s: &str, is_end: bool| -> Option<(usize, usize, KeyOpts, bool)> {
        let mut num1 = 0usize;
        let bytes = s.as_bytes();
        while num1 < bytes.len() && bytes[num1].is_ascii_digit() { num1 += 1 }
        if num1 == 0 { return None }
        let f = parse_usize(&s[..num1])?;
        if f == 0 { return None }
        let mut rest = &s[num1..];
        let mut c = if is_end { usize::MAX } else { 1 };
        if let Some(after_dot) = rest.strip_prefix('.') {
            let mut num2 = 0usize;
            while num2 < after_dot.as_bytes().len() && after_dot.as_bytes()[num2].is_ascii_digit() { num2 += 1 }
            if num2 == 0 { return None }
            c = parse_usize(&after_dot[..num2])?;
            rest = &after_dot[num2..];
        }
        let mut opts = KeyOpts::default();
        let has_opts = !rest.is_empty();
        for ch in rest.chars() {
            if !apply_key_opt(&mut opts, ch) {
                return None;
            }
        }
        Some((f, c, opts, has_opts))
    };
    let (left, right) = match spec.find(',') {
        Some(comma) => (&spec[..comma], Some(&spec[comma + 1..])),
        None => (spec, None),
    };
    let (f1, c1, mut opts, mut has_opts) = parse_side(left, false)?;
    let (f2, c2) = if let Some(r) = right {
        let (f2, c2, o2, h2) = parse_side(r, true)?;
        if h2 {
            opts.numeric |= o2.numeric;
            opts.general_numeric |= o2.general_numeric;
            opts.human_numeric |= o2.human_numeric;
            opts.month |= o2.month;
            opts.version |= o2.version;
            opts.dict_order |= o2.dict_order;
            opts.ignore_nonprint |= o2.ignore_nonprint;
            opts.reverse |= o2.reverse;
            opts.ignore_case |= o2.ignore_case;
            opts.ignore_blanks |= o2.ignore_blanks;
            has_opts = true;
        }
        (f2, c2)
    } else {
        (usize::MAX, usize::MAX)
    };
    Some(KeyDef { f1, c1, f2, c2, opts, has_opts })
}

fn field_bounds(line: &[u8], sep: Option<u8>, field_1based: usize) -> (usize, usize) {
    if field_1based == usize::MAX { return (line.len(), line.len()) }
    if let Some(delim) = sep {
        let mut idx = 1usize;
        let mut start = 0usize;
        for (i, &b) in line.iter().enumerate() {
            if b == delim {
                if idx == field_1based { return (start, i) }
                idx += 1;
                start = i + 1;
            }
        }
        if idx == field_1based { (start, line.len()) } else { (line.len(), line.len()) }
    } else {
        let blank = |b: u8| b == b' ' || b == b'\t';
        let mut p = 0usize;
        for idx in 1..=field_1based {
            let fstart = p;
            while p < line.len() && blank(line[p]) { p += 1 }
            while p < line.len() && !blank(line[p]) { p += 1 }
            if idx == field_1based { return (fstart, p) }
        }
        (line.len(), line.len())
    }
}

fn extract_key<'a>(line: &'a [u8], sep: Option<u8>, k: &KeyDef, ignore_blanks: bool) -> &'a [u8] {
    let (fs1, fe1) = field_bounds(line, sep, k.f1);
    let mut s = fs1;
    if ignore_blanks {
        while s < fe1 && (line[s] == b' ' || line[s] == b'\t') { s += 1 }
    }
    s = s.saturating_add(k.c1.saturating_sub(1)).min(line.len());

    let e = if k.f2 == usize::MAX {
        line.len()
    } else {
        let (fs2, fe2) = field_bounds(line, sep, k.f2);
        if k.c2 == usize::MAX {
            fe2
        } else {
            let mut p = fs2;
            if ignore_blanks {
                while p < fe2 && (line[p] == b' ' || line[p] == b'\t') { p += 1 }
            }
            p.saturating_add(k.c2).min(fe2)
        }
    };
    if s >= e { &[] } else { &line[s..e] }
}

fn parse_num_prefix(s: &[u8]) -> (bool, &[u8], &[u8]) {
    let mut p = 0;
    while p < s.len() && (s[p] == b' ' || s[p] == b'\t') { p += 1 }
    let neg = if p < s.len() && s[p] == b'-' { p += 1; true } else { false };
    let int_s = p;
    while p < s.len() && s[p].is_ascii_digit() { p += 1 }
    let int_raw = &s[int_s..p];
    let int_trim_start = int_raw.iter().position(|&b| b != b'0').unwrap_or(int_raw.len());
    let int_part = &int_raw[int_trim_start..];
    let frac_part = if p < s.len() && s[p] == b'.' {
        p += 1;
        let fs = p;
        while p < s.len() && s[p].is_ascii_digit() { p += 1 }
        let raw = &s[fs..p];
        let trim_end = raw.iter().rposition(|&b| b != b'0').map(|i| i + 1).unwrap_or(0);
        &raw[..trim_end]
    } else {
        &[]
    };
    (neg && (!int_part.is_empty() || !frac_part.is_empty()), int_part, frac_part)
}

fn cmp_numeric(a: &[u8], b: &[u8]) -> Ordering {
    let (na, ia, fa) = parse_num_prefix(a);
    let (nb, ib, fb) = parse_num_prefix(b);
    if na != nb { return if na { Ordering::Less } else { Ordering::Greater } }
    let mag = ia.len().cmp(&ib.len()).then_with(|| ia.cmp(ib)).then_with(|| fa.cmp(fb));
    if na { mag.reverse() } else { mag }
}

fn parse_human_key(s: &[u8]) -> (bool, u8, &[u8], &[u8]) {
    let mut p = 0;
    while p < s.len() && (s[p] == b' ' || s[p] == b'\t') { p += 1 }
    let neg = if p < s.len() && s[p] == b'-' { p += 1; true } else { false };
    let int_s = p;
    while p < s.len() && s[p].is_ascii_digit() { p += 1 }
    let int_raw = &s[int_s..p];
    let int_trim = int_raw.iter().position(|&b| b != b'0').unwrap_or(int_raw.len());
    let int_part = &int_raw[int_trim..];
    let frac_part = if p < s.len() && s[p] == b'.' {
        p += 1;
        let fs = p;
        while p < s.len() && s[p].is_ascii_digit() { p += 1 }
        let raw = &s[fs..p];
        let trim_end = raw.iter().rposition(|&b| b != b'0').map(|i| i + 1).unwrap_or(0);
        &raw[..trim_end]
    } else {
        &[]
    };
    let non_zero = !int_part.is_empty() || !frac_part.is_empty();
    let unit = if p < s.len() {
        match s[p] {
            b'K' | b'k' => 1,
            b'M' => 2,
            b'G' => 3,
            b'T' => 4,
            b'P' => 5,
            b'E' => 6,
            b'Z' => 7,
            b'Y' => 8,
            _ => 0,
        }
    } else {
        0
    };
    let eff_unit = if non_zero { unit } else { 0 };
    (neg && non_zero, eff_unit, int_part, frac_part)
}

fn cmp_human_numeric(a: &[u8], b: &[u8]) -> Ordering {
    let (na, ua, ia, fa) = parse_human_key(a);
    let (nb, ub, ib, fb) = parse_human_key(b);
    if na != nb { return if na { Ordering::Less } else { Ordering::Greater } }
    let ord = ua.cmp(&ub).then_with(|| ia.len().cmp(&ib.len())).then_with(|| ia.cmp(ib)).then_with(|| fa.cmp(fb));
    if na { ord.reverse() } else { ord }
}

fn parse_general_f64(s: &[u8]) -> f64 {
    let mut t = core::str::from_utf8(s).unwrap_or("").trim_start();
    let mut end = 0usize;
    for (i, c) in t.char_indices() {
        if c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E') {
            end = i + c.len_utf8();
        } else {
            break;
        }
    }
    t = &t[..end];
    t.parse::<f64>().unwrap_or(0.0)
}

fn month_rank(s: &[u8]) -> u8 {
    let mut p = 0;
    while p < s.len() && (s[p] == b' ' || s[p] == b'\t') { p += 1 }
    if p + 3 > s.len() { return 0 }
    let w = [
        s[p].to_ascii_uppercase(),
        s[p + 1].to_ascii_uppercase(),
        s[p + 2].to_ascii_uppercase(),
    ];
    const MONTHS: [[u8; 3]; 12] = [
        *b"JAN", *b"FEB", *b"MAR", *b"APR", *b"MAY", *b"JUN",
        *b"JUL", *b"AUG", *b"SEP", *b"OCT", *b"NOV", *b"DEC",
    ];
    for (idx, m) in MONTHS.iter().enumerate() {
        if &w == m { return (idx + 1) as u8; }
    }
    0
}

fn cmp_version(a: &[u8], b: &[u8]) -> Ordering {
    let mut ia = 0usize;
    let mut ib = 0usize;
    while ia < a.len() && ib < b.len() {
        if a[ia].is_ascii_digit() && b[ib].is_ascii_digit() {
            let sa = ia;
            let sb = ib;
            while ia < a.len() && a[ia].is_ascii_digit() { ia += 1; }
            while ib < b.len() && b[ib].is_ascii_digit() { ib += 1; }
            let za = a[sa..ia].iter().position(|&c| c != b'0').unwrap_or(ia - sa);
            let zb = b[sb..ib].iter().position(|&c| c != b'0').unwrap_or(ib - sb);
            let na = &a[sa + za..ia];
            let nb = &b[sb + zb..ib];
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb)).then_with(|| zb.cmp(&za));
            if ord != Ordering::Equal { return ord; }
        } else {
            let ord = a[ia].cmp(&b[ib]);
            if ord != Ordering::Equal { return ord; }
            ia += 1;
            ib += 1;
        }
    }
    a.len().cmp(&b.len())
}

fn cmp_bytes(a: &[u8], b: &[u8], opts: &KeyOpts) -> Ordering {
    let mut x = a;
    let mut y = b;
    if opts.ignore_blanks && !opts.numeric && !opts.human_numeric && !opts.general_numeric {
        while let Some(&c) = x.first() { if c == b' ' || c == b'\t' { x = &x[1..] } else { break } }
        while let Some(&c) = y.first() { if c == b' ' || c == b'\t' { y = &y[1..] } else { break } }
    }
    let ord = if opts.numeric {
        cmp_numeric(x, y)
    } else if opts.human_numeric {
        cmp_human_numeric(x, y)
    } else if opts.general_numeric {
        parse_general_f64(x).total_cmp(&parse_general_f64(y))
    } else if opts.month {
        month_rank(x).cmp(&month_rank(y))
    } else if opts.version {
        cmp_version(x, y)
    } else if opts.dict_order || opts.ignore_nonprint || opts.ignore_case {
        let keep = |c: u8| -> bool {
            if opts.dict_order && !(c.is_ascii_alphanumeric() || c == b' ' || c == b'\t') {
                return false;
            }
            if opts.ignore_nonprint && !(0x20..=0x7e).contains(&c) {
                return false;
            }
            true
        };
        let norm = |c: u8| if opts.ignore_case { c.to_ascii_lowercase() } else { c };
        let mut ix = x.iter().copied().filter(|&c| keep(c)).map(norm);
        let mut iy = y.iter().copied().filter(|&c| keep(c)).map(norm);
        loop {
            match (ix.next(), iy.next()) {
                (Some(cx), Some(cy)) => {
                    let c = cx.cmp(&cy);
                    if c != Ordering::Equal { break c; }
                }
                (Some(_), None) => break Ordering::Greater,
                (None, Some(_)) => break Ordering::Less,
                (None, None) => break Ordering::Equal,
            }
        }
    } else {
        x.cmp(y)
    };
    if opts.reverse { ord.reverse() } else { ord }
}

fn compare_lines(a: &[u8], b: &[u8], sep: Option<u8>, keys: &[KeyDef], global: &KeyOpts, stable: bool) -> Ordering {
    if keys.is_empty() {
        let ord = cmp_bytes(a, b, global);
        if ord != Ordering::Equal || stable { return ord }
        return if global.reverse { b.cmp(a) } else { a.cmp(b) };
    }
    for k in keys {
        let opts = if k.has_opts { &k.opts } else { global };
        let ka = extract_key(a, sep, k, opts.ignore_blanks);
        let kb = extract_key(b, sep, k, opts.ignore_blanks);
        let ord = cmp_bytes(ka, kb, opts);
        if ord != Ordering::Equal { return ord }
    }
    if stable { Ordering::Equal } else if global.reverse { b.cmp(a) } else { a.cmp(b) }
}

impl Sort {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str, code: u8) {
        self.out().text(STDERR, &concat(&["sort: ", msg, "\n"]));
        self.failed = true;
        self.exit_code = code;
        self.inputs.clear();
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.exit_code = 2;
        self.inputs.clear();
    }
    fn delim(&self) -> u8 { if self.zero_term { 0 } else { b'\n' } }
    fn next_is_stdin(&self) -> bool {
        !self.failed && self.inputs.front().map(|s| s == "-").unwrap_or(false)
    }

    fn sort_vec(&self, v: &mut Vec<Vec<u8>>) {
        let sep = self.sep;
        let keys = &self.keys;
        let global = &self.global;
        let stable = self.stable;
        v.sort_by(|a, b| compare_lines(a, b, sep, keys, global, stable));
    }

    fn cmp(&self, a: &[u8], b: &[u8]) -> Ordering {
        compare_lines(a, b, self.sep, &self.keys, &self.global, self.stable)
    }

    fn keys_equal(&self, a: &[u8], b: &[u8]) -> bool {
        if self.keys.is_empty() {
            cmp_bytes(a, b, &KeyOpts { reverse: false, ..self.global.clone() }) == Ordering::Equal
        } else {
            self.keys.iter().all(|k| {
                let opts = if k.has_opts { &k.opts } else { &self.global };
                let ka = extract_key(a, self.sep, k, opts.ignore_blanks);
                let kb = extract_key(b, self.sep, k, opts.ignore_blanks);
                cmp_bytes(ka, kb, &KeyOpts { reverse: false, ..opts.clone() }) == Ordering::Equal
            })
        }
    }

    fn prepare_spill(&mut self) {
        let d = self.delim();
        if !self.pending.is_empty() && self.inputs.is_empty() && self.handle.is_none() && !self.reading_stdin {
            self.lines.push(core::mem::take(&mut self.pending));
        }
        let mut batch = core::mem::take(&mut self.lines);
        self.mem_bytes = 0;
        self.sort_vec(&mut batch);
        let mut raw = Vec::new();
        for l in batch {
            raw.extend_from_slice(&l);
            raw.push(d);
        }
        self.spill_buf = raw;
    }

    fn pump_merge(&mut self) {
        let d = self.delim();
        let mut out = Vec::new();
        loop {
            for (idx, run) in self.runs.iter_mut().enumerate() {
                if !run.next_line(d) && run.needs_refill() {
                    self.active_run = idx;
                    if !out.is_empty() { self.out().emit(STDOUT, &out) }
                    return;
                }
                if run.done() {
                    self.active_run = idx;
                    if !out.is_empty() { self.out().emit(STDOUT, &out) }
                    return;
                }
            }
            if self.runs.is_empty() { break }
            let mut best = 0usize;
            for i in 1..self.runs.len() {
                let a = self.runs[i].cur.as_deref().unwrap();
                let b = self.runs[best].cur.as_deref().unwrap();
                if self.cmp(a, b) == Ordering::Less { best = i }
            }
            let chosen = self.runs[best].cur.take().unwrap();
            let skip = self.unique && self.last_emitted.as_ref().map(|p| self.keys_equal(p, &chosen)).unwrap_or(false);
            if !skip {
                out.extend_from_slice(&chosen);
                out.push(d);
                if self.unique { self.last_emitted = Some(chosen) }
            }
        }
        if !out.is_empty() { self.out().emit(STDOUT, &out) }
    }
}

impl Rules for Sort {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_open" => !self.failed && !self.inputs.is_empty() && !self.next_is_stdin(),
            "to_stdin" => self.next_is_stdin(),
            "to_spill" => !self.failed && !self.runs.is_empty() && (!self.lines.is_empty() || !self.pending.is_empty()),
            "to_merge" => !self.failed && !self.runs.is_empty(),
            "at_eof" => self.at_eof,
            "need_spill" => !self.check_only && self.mem_bytes >= self.mem_limit && !self.lines.is_empty(),
            "reading_from_file" => self.handle.is_some() && !self.at_eof,
            "reading_from_stdin" => self.reading_stdin && !self.at_eof,
            "spill_needs_refill" => self.runs.iter().any(|r| r.needs_refill()),
            "spill_done" => self.runs.iter().any(|r| r.done()),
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
                        if let Some(txt) = help::full_help("sort") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.inputs.clear();
                        return;
                    }
                    if !literal && a.starts_with("--") {
                        if a == "--reverse" {
                            self.global.reverse = true;
                        } else if a == "--numeric-sort" {
                            self.global.numeric = true;
                        } else if a == "--general-numeric-sort" {
                            self.global.general_numeric = true;
                        } else if a == "--human-numeric-sort" {
                            self.global.human_numeric = true;
                        } else if a == "--month-sort" {
                            self.global.month = true;
                        } else if a == "--version-sort" {
                            self.global.version = true;
                        } else if a == "--dictionary-order" {
                            self.global.dict_order = true;
                        } else if a == "--ignore-nonprinting" {
                            self.global.ignore_nonprint = true;
                        } else if a == "--unique" {
                            self.unique = true;
                        } else if a == "--ignore-case" {
                            self.global.ignore_case = true;
                        } else if a == "--ignore-leading-blanks" {
                            self.global.ignore_blanks = true;
                        } else if a == "--stable" {
                            self.stable = true;
                        } else if a == "--zero-terminated" {
                            self.zero_term = true;
                        } else if a == "--check" || a == "--check=diagnose-first" {
                            self.check_only = true;
                        } else if a == "--check=quiet" || a == "--check=silent" {
                            self.check_only = true;
                            self.check_quiet = true;
                        } else if let Some(v) = a.strip_prefix("--field-separator=") {
                            if v.len() != 1 { self.syntax_err(&help::try_help("sort", "multi-character tab")); return; }
                            self.sep = Some(v.as_bytes()[0]);
                        } else if a == "--field-separator" {
                            i += 1;
                            let Some(v) = args.get(i) else { self.syntax_err(&help::missing_arg("sort", "--field-separator")); return; };
                            if v.len() != 1 { self.syntax_err(&help::try_help("sort", "multi-character tab")); return; }
                            self.sep = Some(v.as_bytes()[0]);
                        } else if let Some(v) = a.strip_prefix("--key=") {
                            let Some(k) = parse_keydef(v) else { self.syntax_err(&help::invalid_arg("sort", "key", v)); return; };
                            self.keys.push(k);
                        } else if a == "--key" {
                            i += 1;
                            let Some(k) = args.get(i).and_then(|s| parse_keydef(s)) else { self.syntax_err(&help::try_help("sort", "invalid key specification")); return; };
                            self.keys.push(k);
                        } else if let Some(v) = a.strip_prefix("--buffer-size=") {
                            let Some(sz) = parse_size_suffix(v) else { self.syntax_err(&help::invalid_arg("sort", "buffer size", v)); return; };
                            self.mem_limit = sz.max(1);
                        } else if a == "--buffer-size" {
                            i += 1;
                            let Some(sz) = args.get(i).and_then(|s| parse_size_suffix(s)) else { self.syntax_err(&help::try_help("sort", "invalid buffer size")); return; };
                            self.mem_limit = sz.max(1);
                        } else {
                            self.syntax_err(&help::invalid_opt("sort", a));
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
                                'r' => self.global.reverse = true,
                                'n' => self.global.numeric = true,
                                'g' => self.global.general_numeric = true,
                                'h' => self.global.human_numeric = true,
                                'M' => self.global.month = true,
                                'V' => self.global.version = true,
                                'd' => self.global.dict_order = true,
                                'i' => self.global.ignore_nonprint = true,
                                'u' => self.unique = true,
                                'f' => self.global.ignore_case = true,
                                'b' => self.global.ignore_blanks = true,
                                's' => self.stable = true,
                                'z' => self.zero_term = true,
                                'c' => self.check_only = true,
                                'C' => { self.check_only = true; self.check_quiet = true; }
                                't' => {
                                    let rest = &a[pos..];
                                    let v = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(x) = args.get(i) else { self.syntax_err(&help::missing_arg("sort", "-t")); return; };
                                        x.clone()
                                    };
                                    if v.len() != 1 { self.syntax_err(&help::try_help("sort", "multi-character tab")); return; }
                                    self.sep = Some(v.as_bytes()[0]);
                                    break;
                                }
                                'k' => {
                                    let rest = &a[pos..];
                                    let v = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(x) = args.get(i) else { self.syntax_err(&help::missing_arg("sort", "-k")); return; };
                                        x.clone()
                                    };
                                    let Some(k) = parse_keydef(&v) else { self.syntax_err(&help::invalid_arg("sort", "key", &v)); return; };
                                    self.keys.push(k);
                                    break;
                                }
                                'S' => {
                                    let rest = &a[pos..];
                                    let v = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(x) = args.get(i) else { self.syntax_err(&help::missing_arg("sort", "-S")); return; };
                                        x.clone()
                                    };
                                    let Some(sz) = parse_size_suffix(&v) else { self.syntax_err(&help::invalid_arg("sort", "buffer size", &v)); return; };
                                    self.mem_limit = sz.max(1);
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("sort", other));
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
            }
            "request_open" => {
                self.current = self.inputs.pop_front().unwrap_or_default();
                self.at_eof = false;
                self.reading_stdin = false;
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
                let msg = concat(&["open failed: ", &self.current, ": ", &err_msg(event.data, 0)]);
                self.fail(&msg, 2);
            }
            "request_read" => {
                if let Some(h) = self.handle { emit_u32(&mut self.out(), READ_FILE, h) }
            }
            "request_stdin" => {
                if self.next_is_stdin() { self.current = self.inputs.pop_front().unwrap_or_default() }
                self.at_eof = false;
                self.reading_stdin = true;
                self.out().emit(READ_STDIN, &[]);
            }
            "ingest" => {
                let d = self.delim();
                if event.data.is_empty() {
                    if !self.pending.is_empty() {
                        let line = core::mem::take(&mut self.pending);
                        self.mem_bytes += line.len() + 1;
                        self.lines.push(line);
                    }
                    self.at_eof = true;
                    self.reading_stdin = false;
                    return;
                }
                self.pending.extend_from_slice(event.data);
                let mut start = 0;
                let buf = core::mem::take(&mut self.pending);
                for (i, &b) in buf.iter().enumerate() {
                    if b == d {
                        let line = buf[start..i].to_vec();
                        self.mem_bytes += line.len() + 1;
                        self.lines.push(line);
                        start = i + 1;
                    }
                }
                if start < buf.len() { self.pending.extend_from_slice(&buf[start..]) }
            }
            "request_close" => {
                if let Some(h) = self.handle.take() { emit_u32(&mut self.out(), CLOSE_FILE, h) }
            }
            "next_input" => { self.reading_stdin = false }
            "request_temp" => {
                self.prepare_spill();
                emit_temp_create(&mut self.out(), 0o600, ".");
            }
            "write_spill" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.spill_target_handle = Some(h);
                let buf = core::mem::take(&mut self.spill_buf);
                emit_write_file(&mut self.out(), h, &buf);
            }
            "rewind_spill" => {
                let h = self.spill_target_handle.take().unwrap_or(0);
                self.runs.push(SpillRun { handle: h, buf: Vec::new(), pos: 0, eof: false, cur: None });
                emit_u32(&mut self.out(), SEEK_START, h);
            }
            "start_merge" => self.pump_merge(),
            "request_spill_read" => {
                if let Some(idx) = self.runs.iter().position(|r| r.needs_refill()) {
                    self.active_run = idx;
                    let h = self.runs[idx].handle;
                    emit_u32(&mut self.out(), READ_FILE, h);
                }
            }
            "feed_spill" => {
                let idx = self.active_run;
                if event.data.is_empty() {
                    self.runs[idx].eof = true;
                } else {
                    self.runs[idx].buf.extend_from_slice(event.data);
                }
                self.pump_merge();
            }
            "request_spill_close" => {
                if let Some(idx) = self.runs.iter().position(|r| r.done()) {
                    self.active_run = idx;
                    let h = self.runs[idx].handle;
                    emit_u32(&mut self.out(), CLOSE_FILE, h);
                }
            }
            "drop_spill" => {
                self.runs.remove(self.active_run);
                self.pump_merge();
            }
            "finish" => {
                if self.failed {
                    let code = self.exit_code;
                    self.out().exit(code);
                    return;
                }
                let d = self.delim();
                if self.check_only {
                    let mut bad = false;
                    for w in self.lines.windows(2) {
                        let ord = self.cmp(&w[0], &w[1]);
                        if ord == Ordering::Greater || (self.unique && self.keys_equal(&w[0], &w[1])) {
                            if !self.check_quiet {
                                let line = String::from_utf8_lossy(&w[1]).into_owned();
                                self.fail(&concat(&["-: disorder: ", &line]), 1);
                            }
                            bad = true;
                            break;
                        }
                    }
                    self.out().exit(if bad { 1 } else { 0 });
                    return;
                }
                if !self.lines.is_empty() {
                    let mut batch = core::mem::take(&mut self.lines);
                    self.sort_vec(&mut batch);
                    let mut out = Vec::new();
                    let mut prev: Option<Vec<u8>> = None;
                    for l in batch {
                        if self.unique && prev.as_ref().map(|p| self.keys_equal(p, &l)).unwrap_or(false) {
                            continue;
                        }
                        out.extend_from_slice(&l);
                        out.push(d);
                        if self.unique { prev = Some(l) }
                    }
                    if !out.is_empty() { self.out().emit(STDOUT, &out) }
                }
                self.out().exit(0);
            }
            _ => unreachable!(),
        }
    }
}
