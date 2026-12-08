//! nl, fold, expand, unexpand, rev, tac, strings: `#![no_std]` `_streamFilter` utilities.
use crate::common::{err_msg, pad_left_space, pad_zero, parse_u64, parse_usize, StreamState, STREAM_NAMES};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, Out, STDERR, STDOUT};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FilterKind {
    Nl,
    Fold,
    Expand,
    Unexpand,
    Rev,
    Tac,
    Strings,
}

pub struct TextFilter {
    kind: FilterKind,
    buf: Vec<u8>,
    out_buf: Vec<u8>,
    stream: StreamState,
    nl_body: u8,
    nl_fmt: u8,
    nl_width: usize,
    nl_sep: String,
    nl_line: u64,
    nl_incr: u64,
    fold_width: usize,
    fold_spaces: bool,
    fold_bytes: bool,
    tab_stops: Vec<usize>,
    expand_initial_only: bool,
    unexpand_all: bool,
    unexpand_first_only: bool,
    tac_sep: Vec<u8>,
    strings_min: usize,
    strings_radix: Option<char>,
    strings_print_file: bool,
    rows: Vec<u8>,
}

impl TextFilter {
    pub fn new(kind: FilterKind) -> Self {
        Self {
            kind,
            buf: Vec::new(),
            out_buf: Vec::new(),
            stream: StreamState::default(),
            nl_body: b't',
            nl_fmt: b'r',
            nl_width: 6,
            nl_sep: String::from("\t"),
            nl_line: 1,
            nl_incr: 1,
            fold_width: 80,
            fold_spaces: false,
            fold_bytes: false,
            tab_stops: Vec::from([8]),
            expand_initial_only: false,
            unexpand_all: false,
            unexpand_first_only: false,
            tac_sep: Vec::from(b"\n"),
            strings_min: 4,
            strings_radix: None,
            strings_print_file: false,
            rows: Vec::new(),
        }
    }

    fn who(&self) -> &'static str {
        match self.kind {
            FilterKind::Nl => "nl",
            FilterKind::Fold => "fold",
            FilterKind::Expand => "expand",
            FilterKind::Unexpand => "unexpand",
            FilterKind::Rev => "rev",
            FilterKind::Tac => "tac",
            FilterKind::Strings => "strings",
        }
    }

    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.stream.failed = true;
        self.stream.inputs.clear();
    }

    fn next_tab_stop(&self, col: usize) -> usize {
        if self.tab_stops.len() <= 1 {
            let w = self.tab_stops.first().copied().unwrap_or(8).max(1);
            w - (col % w)
        } else {
            for &stop in &self.tab_stops {
                if stop > col {
                    return stop - col;
                }
            }
            1
        }
    }

    fn parse_tab_stops(&mut self, spec: &str) -> bool {
        let who = self.who();
        let mut stops = Vec::new();
        for part in spec.split([',', ' ']) {
            if part.is_empty() { continue; }
            let Some(v) = parse_usize(part).filter(|&n| n > 0) else {
                self.syntax_err(&help::invalid_arg(who, "tab size", spec));
                return false;
            };
            stops.push(v);
        }
        if stops.is_empty() {
            self.syntax_err(&help::invalid_arg(who, "tab size", spec));
            return false;
        }
        self.tab_stops = stops;
        true
    }

    fn process_input_end(&mut self) {
        let data = core::mem::take(&mut self.buf);
        match self.kind {
            FilterKind::Nl => self.run_nl(&data),
            FilterKind::Fold => self.run_fold(&data),
            FilterKind::Expand => self.run_expand(&data),
            FilterKind::Unexpand => self.run_unexpand(&data),
            FilterKind::Rev => self.run_rev(&data),
            FilterKind::Tac => self.run_tac(&data),
            FilterKind::Strings => self.run_strings(&data),
        }
    }

    fn run_nl(&mut self, data: &[u8]) {
        for raw_line in split_lines_keep_nl(data) {
            let (content, nl) = if raw_line.ends_with(b"\n") {
                (&raw_line[..raw_line.len() - 1], true)
            } else {
                (raw_line, false)
            };
            let number_it = match self.nl_body {
                b'a' => true,
                b't' => !content.is_empty(),
                _ => false,
            };
            if number_it {
                let d = decimal(self.nl_line);
                let num = match self.nl_fmt {
                    b'z' => pad_zero(&d, self.nl_width),
                    b'l' => {
                        let mut s = d;
                        while s.len() < self.nl_width { s.push(' '); }
                        s
                    }
                    _ => pad_left_space(&d, self.nl_width),
                };
                self.out_buf.extend_from_slice(num.as_bytes());
                self.out_buf.extend_from_slice(self.nl_sep.as_bytes());
                self.nl_line = self.nl_line.saturating_add(self.nl_incr);
            } else {
                for _ in 0..(self.nl_width + self.nl_sep.len()) {
                    self.out_buf.push(b' ');
                }
            }
            self.out_buf.extend_from_slice(content);
            if nl { self.out_buf.push(b'\n'); }
        }
    }

    fn run_fold(&mut self, data: &[u8]) {
        let max_w = self.fold_width.max(1);
        for raw_line in split_lines_keep_nl(data) {
            let (line, has_nl) = if raw_line.ends_with(b"\n") {
                (&raw_line[..raw_line.len() - 1], true)
            } else {
                (raw_line, false)
            };
            if self.fold_bytes || line.is_ascii() {
                let mut cur = line;
                while cur.len() > max_w {
                    let split_at = if self.fold_spaces {
                        cur[..max_w].iter().rposition(|&b| b == b' ' || b == b'\t').map(|p| p + 1).filter(|&p| p > 0).unwrap_or(max_w)
                    } else {
                        max_w
                    };
                    self.out_buf.extend_from_slice(&cur[..split_at]);
                    self.out_buf.push(b'\n');
                    cur = &cur[split_at..];
                }
                self.out_buf.extend_from_slice(cur);
                if has_nl { self.out_buf.push(b'\n'); }
            } else {
                let text = String::from_utf8_lossy(line);
                let mut col = 0usize;
                let mut seg = String::new();
                for ch in text.chars() {
                    if col + 1 > max_w && !seg.is_empty() {
                        if self.fold_spaces {
                            if let Some(sp) = seg.rfind(|c: char| c == ' ' || c == '\t') {
                                let idx = sp + 1;
                                self.out_buf.extend_from_slice(seg[..idx].as_bytes());
                                self.out_buf.push(b'\n');
                                seg = String::from(&seg[idx..]);
                                col = seg.chars().count();
                                seg.push(ch);
                                col += 1;
                                continue;
                            }
                        }
                        self.out_buf.extend_from_slice(seg.as_bytes());
                        self.out_buf.push(b'\n');
                        seg.clear();
                        col = 0;
                    }
                    seg.push(ch);
                    col += 1;
                }
                self.out_buf.extend_from_slice(seg.as_bytes());
                if has_nl { self.out_buf.push(b'\n'); }
            }
        }
    }

    fn run_expand(&mut self, data: &[u8]) {
        for raw_line in split_lines_keep_nl(data) {
            let mut col = 0usize;
            let mut leading = true;
            for &b in raw_line {
                if b == b'\t' && (!self.expand_initial_only || leading) {
                    let n = self.next_tab_stop(col);
                    for _ in 0..n { self.out_buf.push(b' '); }
                    col += n;
                } else {
                    if b != b' ' && b != b'\t' { leading = false; }
                    if b == b'\n' { col = 0; leading = true; } else { col += 1; }
                    self.out_buf.push(b);
                }
            }
        }
    }

    fn run_unexpand(&mut self, data: &[u8]) {
        let do_all = self.unexpand_all && !self.unexpand_first_only;
        let stops = self.tab_stops.clone();
        let next_stop = |col: usize| -> usize {
            if stops.len() <= 1 {
                let w = stops.first().copied().unwrap_or(8).max(1);
                w - (col % w)
            } else {
                for &stop in &stops {
                    if stop > col { return stop - col; }
                }
                1
            }
        };
        for raw_line in split_lines_keep_nl(data) {
            let mut col = 0usize;
            let mut blank_start_col = 0usize;
            let mut pending_spaces = 0usize;
            let mut in_leading = true;
            let flush_blanks = |out: &mut Vec<u8>, start_col: usize, count: usize| {
                if count == 0 { return }
                let end_col = start_col + count;
                let mut c = start_col;
                while c < end_col {
                    let to_stop = next_stop(c);
                    if count > 1 && c + to_stop <= end_col && to_stop >= 1 {
                        out.push(b'\t');
                        c += to_stop;
                    } else {
                        out.push(b' ');
                        c += 1;
                    }
                }
            };
            for &b in raw_line {
                let active = do_all || in_leading;
                if active && b == b' ' {
                    if pending_spaces == 0 { blank_start_col = col; }
                    pending_spaces += 1;
                    col += 1;
                } else if active && b == b'\t' {
                    let step = next_stop(col);
                    if pending_spaces == 0 { blank_start_col = col; }
                    pending_spaces += step;
                    col += step;
                } else {
                    flush_blanks(&mut self.out_buf, blank_start_col, pending_spaces);
                    pending_spaces = 0;
                    if b != b' ' && b != b'\t' { in_leading = false; }
                    if b == b'\n' { col = 0; in_leading = true; } else { col += 1; }
                    self.out_buf.push(b);
                }
            }
            flush_blanks(&mut self.out_buf, blank_start_col, pending_spaces);
        }
    }

    fn run_rev(&mut self, data: &[u8]) {
        for raw_line in split_lines_keep_nl(data) {
            let (line, has_nl) = if raw_line.ends_with(b"\n") {
                (&raw_line[..raw_line.len() - 1], true)
            } else {
                (raw_line, false)
            };
            let s = String::from_utf8_lossy(line);
            let mut tmp = [0u8; 4];
            for ch in s.chars().rev() {
                self.out_buf.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
            }
            if has_nl { self.out_buf.push(b'\n'); }
        }
    }

    fn run_tac(&mut self, data: &[u8]) {
        if data.is_empty() { return }
        let sep = &self.tac_sep;
        if sep.is_empty() {
            self.out_buf.extend_from_slice(data);
            return;
        }
        let mut records: Vec<&[u8]> = Vec::new();
        let mut start = 0usize;
        let mut i = 0usize;
        while i + sep.len() <= data.len() {
            if &data[i..i + sep.len()] == sep.as_slice() {
                records.push(&data[start..i + sep.len()]);
                start = i + sep.len();
                i = start;
            } else {
                i += 1;
            }
        }
        if start < data.len() {
            records.push(&data[start..]);
        }
        for rec in records.into_iter().rev() {
            self.out_buf.extend_from_slice(rec);
        }
    }

    fn run_strings(&mut self, data: &[u8]) {
        let min_len = self.strings_min.max(1);
        let is_print = |b: u8| (0x20..=0x7e).contains(&b) || b == b'\t';
        let mut run_start = 0usize;
        let mut in_run = false;
        let mut emit_run = |off: usize, slice: &[u8]| {
            if slice.len() >= min_len {
                if self.strings_print_file {
                    self.out_buf.extend_from_slice(self.stream.current.as_bytes());
                    self.out_buf.extend_from_slice(b": ");
                }
                if let Some(r) = self.strings_radix {
                    let s = match r {
                        'o' => crate::common::octal_u32(off as u32),
                        'x' => {
                            let bytes = (off as u64).to_be_bytes();
                            let trimmed = crate::common::hex_lower(&bytes);
                            let s = trimmed.trim_start_matches('0');
                            String::from(if s.is_empty() { "0" } else { s })
                        }
                        _ => decimal(off as u64),
                    };
                    self.out_buf.extend_from_slice(pad_left_space(&s, 7).as_bytes());
                    self.out_buf.push(b' ');
                }
                self.out_buf.extend_from_slice(slice);
                self.out_buf.push(b'\n');
            }
        };
        for (i, &b) in data.iter().enumerate() {
            if is_print(b) {
                if !in_run {
                    run_start = i;
                    in_run = true;
                }
            } else if in_run {
                emit_run(run_start, &data[run_start..i]);
                in_run = false;
            }
        }
        if in_run {
            emit_run(run_start, &data[run_start..]);
        }
    }

    fn take_val(argv: &[String], i: &mut usize, a: &str, flag: &str) -> Result<Option<String>, ()> {
        if let Some(rest) = a.strip_prefix(flag) {
            if !rest.is_empty() {
                return Ok(Some(String::from(rest)));
            }
            *i += 1;
            return match argv.get(*i) {
                Some(v) => Ok(Some(v.clone())),
                None => Err(()),
            };
        }
        Ok(None)
    }

    fn parse_cli(&mut self, argv: &[String]) {
        let who = self.who();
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
                if let Some(txt) = help::full_help(who) {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.stream.inputs.clear();
                return;
            }
            if !opts_done && a.starts_with('-') && a.len() > 1 {
                match self.kind {
                    FilterKind::Nl => {
                        let (body, fmt, width, sep, start_v, incr) = (
                            Self::take_val(argv, &mut i, a, "-b"),
                            Self::take_val(argv, &mut i, a, "-n"),
                            Self::take_val(argv, &mut i, a, "-w"),
                            Self::take_val(argv, &mut i, a, "-s"),
                            Self::take_val(argv, &mut i, a, "-v"),
                            Self::take_val(argv, &mut i, a, "-i"),
                        );
                        if let Ok(Some(v)) = body {
                            match v.as_str() {
                                "a" => self.nl_body = b'a',
                                "t" => self.nl_body = b't',
                                "n" => self.nl_body = b'n',
                                _ => { self.syntax_err(&help::invalid_arg("nl", "body style", &v)); return; }
                            }
                        } else if let Err(()) = body { self.syntax_err(&help::missing_arg("nl", "-b")); return; }
                        else if let Ok(Some(v)) = fmt {
                            match v.as_str() {
                                "ln" => self.nl_fmt = b'l',
                                "rn" => self.nl_fmt = b'r',
                                "rz" => self.nl_fmt = b'z',
                                _ => { self.syntax_err(&help::invalid_arg("nl", "number format", &v)); return; }
                            }
                        } else if let Err(()) = fmt { self.syntax_err(&help::missing_arg("nl", "-n")); return; }
                        else if let Ok(Some(v)) = width {
                            let Some(w) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("nl", "width", &v)); return; };
                            self.nl_width = w;
                        } else if let Err(()) = width { self.syntax_err(&help::missing_arg("nl", "-w")); return; }
                        else if let Ok(Some(v)) = sep {
                            self.nl_sep = v;
                        } else if let Err(()) = sep { self.syntax_err(&help::missing_arg("nl", "-s")); return; }
                        else if let Ok(Some(v)) = start_v {
                            let Some(n) = parse_u64(&v) else { self.syntax_err(&help::invalid_arg("nl", "starting line", &v)); return; };
                            self.nl_line = n;
                        } else if let Err(()) = start_v { self.syntax_err(&help::missing_arg("nl", "-v")); return; }
                        else if let Ok(Some(v)) = incr {
                            let Some(n) = parse_u64(&v) else { self.syntax_err(&help::invalid_arg("nl", "line increment", &v)); return; };
                            self.nl_incr = n;
                        } else if let Err(()) = incr { self.syntax_err(&help::missing_arg("nl", "-i")); return; }
                        else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("nl", a));
                            return;
                        } else if let Some(ch) = a[1..].chars().next() {
                            self.syntax_err(&help::invalid_short("nl", ch));
                            return;
                        }
                    }
                    FilterKind::Fold => {
                        if a == "--spaces" {
                            self.fold_spaces = true;
                        } else if a == "--bytes" {
                            self.fold_bytes = true;
                        } else if let Some(v) = a.strip_prefix("--width=") {
                            let Some(w) = parse_usize(v).filter(|&n| n > 0) else { self.syntax_err(&help::invalid_arg("fold", "width", v)); return; };
                            self.fold_width = w;
                        } else if a == "--width" {
                            i += 1;
                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("fold", "--width")); return; };
                            let Some(w) = parse_usize(v).filter(|&n| n > 0) else { self.syntax_err(&help::invalid_arg("fold", "width", v)); return; };
                            self.fold_width = w;
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("fold", a));
                            return;
                        } else {
                            let mut pos = 1;
                            while pos < a.len() {
                                let Some(ch) = a[pos..].chars().next() else { break };
                                pos += ch.len_utf8();
                                match ch {
                                    's' => self.fold_spaces = true,
                                    'b' => self.fold_bytes = true,
                                    'w' => {
                                        let rest = &a[pos..];
                                        let val = if !rest.is_empty() {
                                            String::from(rest)
                                        } else {
                                            i += 1;
                                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("fold", "-w")); return; };
                                            v.clone()
                                        };
                                        let Some(w) = parse_usize(&val).filter(|&n| n > 0) else {
                                            self.syntax_err(&help::invalid_arg("fold", "width", &val));
                                            return;
                                        };
                                        self.fold_width = w;
                                        break;
                                    }
                                    other => {
                                        self.syntax_err(&help::invalid_short("fold", other));
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    FilterKind::Expand => {
                        if a == "--initial" {
                            self.expand_initial_only = true;
                        } else if let Some(spec) = a.strip_prefix("--tabs=") {
                            if !self.parse_tab_stops(spec) { return; }
                        } else if a == "--tabs" {
                            i += 1;
                            let Some(spec) = argv.get(i).cloned() else { self.syntax_err(&help::missing_arg("expand", "--tabs")); return; };
                            if !self.parse_tab_stops(&spec) { return; }
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("expand", a));
                            return;
                        } else {
                            let mut pos = 1;
                            while pos < a.len() {
                                let Some(ch) = a[pos..].chars().next() else { break };
                                pos += ch.len_utf8();
                                match ch {
                                    'i' => self.expand_initial_only = true,
                                    't' => {
                                        let rest = &a[pos..];
                                        let spec = if !rest.is_empty() {
                                            String::from(rest)
                                        } else {
                                            i += 1;
                                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("expand", "-t")); return; };
                                            v.clone()
                                        };
                                        if !self.parse_tab_stops(&spec) { return; }
                                        break;
                                    }
                                    other => {
                                        self.syntax_err(&help::invalid_short("expand", other));
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    FilterKind::Unexpand => {
                        if a == "--all" {
                            self.unexpand_all = true;
                        } else if a == "--first-only" {
                            self.unexpand_first_only = true;
                        } else if let Some(spec) = a.strip_prefix("--tabs=") {
                            if !self.parse_tab_stops(spec) { return; }
                            self.unexpand_all = true;
                        } else if a == "--tabs" {
                            i += 1;
                            let Some(spec) = argv.get(i).cloned() else { self.syntax_err(&help::missing_arg("unexpand", "--tabs")); return; };
                            if !self.parse_tab_stops(&spec) { return; }
                            self.unexpand_all = true;
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("unexpand", a));
                            return;
                        } else {
                            let mut pos = 1;
                            while pos < a.len() {
                                let Some(ch) = a[pos..].chars().next() else { break };
                                pos += ch.len_utf8();
                                match ch {
                                    'a' => self.unexpand_all = true,
                                    't' => {
                                        let rest = &a[pos..];
                                        let spec = if !rest.is_empty() {
                                            String::from(rest)
                                        } else {
                                            i += 1;
                                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("unexpand", "-t")); return; };
                                            v.clone()
                                        };
                                        if !self.parse_tab_stops(&spec) { return; }
                                        self.unexpand_all = true;
                                        break;
                                    }
                                    other => {
                                        self.syntax_err(&help::invalid_short("unexpand", other));
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    FilterKind::Tac => {
                        if let Some(sep) = a.strip_prefix("--separator=") {
                            self.tac_sep = sep.as_bytes().to_vec();
                        } else if a == "--separator" || a == "-s" {
                            let opt = a.as_str();
                            i += 1;
                            let Some(sep) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("tac", opt));
                                return;
                            };
                            self.tac_sep = sep.as_bytes().to_vec();
                        } else if let Some(sep) = a.strip_prefix("-s") {
                            self.tac_sep = sep.as_bytes().to_vec();
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("tac", a));
                            return;
                        } else if let Some(ch) = a[1..].chars().next() {
                            self.syntax_err(&help::invalid_short("tac", ch));
                            return;
                        }
                    }
                    FilterKind::Strings => {
                        if a == "-n" || a == "--bytes" {
                            let opt = a.as_str();
                            i += 1;
                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("strings", opt)); return; };
                            let Some(n) = parse_usize(v).filter(|&x| x > 0) else {
                                self.syntax_err(&help::invalid_arg("strings", "minimum length", v));
                                return;
                            };
                            self.strings_min = n;
                        } else if let Some(v) = a.strip_prefix("--bytes=").or_else(|| a.strip_prefix("-n")) {
                            let Some(n) = parse_usize(v).filter(|&x| x > 0) else {
                                self.syntax_err(&help::invalid_arg("strings", "minimum length", v));
                                return;
                            };
                            self.strings_min = n;
                        } else if let Some(rest) = a.strip_prefix('-').filter(|s| s.bytes().all(|b| b.is_ascii_digit())) {
                            self.strings_min = parse_usize(rest).unwrap_or(4).max(1);
                        } else if a == "-t" || a == "--radix" {
                            let opt = a.as_str();
                            i += 1;
                            let Some(r) = argv.get(i) else { self.syntax_err(&help::missing_arg("strings", opt)); return; };
                            match r.as_str() {
                                "d" => self.strings_radix = Some('d'),
                                "o" => self.strings_radix = Some('o'),
                                "x" => self.strings_radix = Some('x'),
                                _ => { self.syntax_err(&help::invalid_arg("strings", "radix", r)); return; }
                            }
                        } else if let Some(r) = a.strip_prefix("--radix=").or_else(|| a.strip_prefix("-t")) {
                            match r {
                                "d" => self.strings_radix = Some('d'),
                                "o" => self.strings_radix = Some('o'),
                                "x" => self.strings_radix = Some('x'),
                                _ => { self.syntax_err(&help::invalid_arg("strings", "radix", r)); return; }
                            }
                        } else if a == "-f" || a == "--print-file-name" {
                            self.strings_print_file = true;
                        } else if a == "-a" || a == "--all" {
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("strings", a));
                            return;
                        } else if let Some(ch) = a[1..].chars().next() {
                            self.syntax_err(&help::invalid_short("strings", ch));
                            return;
                        }
                    }
                    FilterKind::Rev => {
                        if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("rev", a));
                        } else if let Some(ch) = a[1..].chars().next() {
                            self.syntax_err(&help::invalid_short("rev", ch));
                        }
                        return;
                    }
                }
            } else {
                files.push(a.clone());
            }
            i += 1;
        }
        self.stream.set_inputs(files);
    }
}

fn split_lines_keep_nl(data: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, &b) in data.iter().enumerate() {
        if b == b'\n' {
            lines.push(&data[start..=i]);
            start = i + 1;
        }
    }
    if start < data.len() {
        lines.push(&data[start..]);
    }
    lines
}

impl Rules for TextFilter {
    fn implements(&self, name: &str) -> bool { STREAM_NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, name: &str, _: &Event) -> bool { self.stream.guard(name) }

    fn reduce(&mut self, name: &str, event: &Event) {
        if self.stream.handle_mechanical(name, event, &mut self.rows) {
            return;
        }
        match name {
            "read_args" => self.parse_cli(&args(event.data)),
            "fail_open" => {
                self.stream.failed = true;
                let msg = concat(&[self.who(), ": ", &self.stream.current, ": ", &err_msg(event.data, 0), "\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            "process" => {
                if event.data.is_empty() {
                    self.stream.at_eof = true;
                    self.process_input_end();
                } else {
                    self.buf.extend_from_slice(event.data);
                }
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                if !self.out_buf.is_empty() {
                    out.emit(STDOUT, &self.out_buf);
                }
                out.exit(if self.stream.failed { 1 } else { 0 });
            }
            _ => unreachable!(),
        }
    }
}
