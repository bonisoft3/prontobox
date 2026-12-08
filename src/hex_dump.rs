//! od, hexdump, and xxd: `#![no_std]` hex/octal/binary dump & reverse utilities.
use crate::common::{err_msg, hex_lower, pad_zero, parse_usize, StreamState, STREAM_NAMES};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, Out, STDERR, STDOUT};

#[derive(Clone, Copy)]
pub enum HexKind {
    Od,
    Hexdump,
    Xxd,
}

pub struct HexDump {
    kind: HexKind,
    help_shown: bool,
    data: Vec<u8>,
    out: Vec<u8>,
    stream: StreamState,
    skip: usize,
    limit: Option<usize>,
    od_addr: char,
    od_fmt: &'static str,
    hd_canonical: bool,
    xxd_plain: bool,
    xxd_reverse: bool,
    xxd_cols: usize,
    xxd_group: usize,
    xxd_upper: bool,
    rows: Vec<u8>,
}

impl HexDump {
    pub fn new(kind: HexKind) -> Self {
        Self {
            kind,
            help_shown: false,
            data: Vec::new(),
            out: Vec::new(),
            stream: StreamState::default(),
            skip: 0,
            limit: None,
            od_addr: 'o',
            od_fmt: "o2",
            hd_canonical: false,
            xxd_plain: false,
            xxd_reverse: false,
            xxd_cols: 16,
            xxd_group: 2,
            xxd_upper: false,
            rows: Vec::new(),
        }
    }

    fn who(&self) -> &'static str {
        match self.kind {
            HexKind::Od => "od",
            HexKind::Hexdump => "hexdump",
            HexKind::Xxd => "xxd",
        }
    }

    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.stream.failed = true;
        self.stream.inputs.clear();
    }

    fn hex_u64(val: u64, width: usize, upper: bool) -> String {
        let bytes = val.to_be_bytes();
        let raw = hex_lower(&bytes);
        let mut s = String::from(&raw[raw.len() - width.min(16)..]);
        if upper {
            s.make_ascii_uppercase();
        }
        s
    }

    fn oct_u64(mut val: u64, width: usize) -> String {
        let mut d = [b'0'; 22];
        let mut at = d.len();
        loop {
            at -= 1;
            d[at] = b'0' + (val & 7) as u8;
            val >>= 3;
            if val == 0 { break }
        }
        let s = core::str::from_utf8(&d[at..]).unwrap_or("0");
        pad_zero(s, width)
    }

    fn finish_dump(&mut self) {
        let data = core::mem::take(&mut self.data);
        let start = self.skip.min(data.len());
        let end = match self.limit {
            Some(l) => start.saturating_add(l).min(data.len()),
            None => data.len(),
        };
        let slice = &data[start..end];
        match self.kind {
            HexKind::Od => self.render_od(slice, start),
            HexKind::Hexdump => self.render_hexdump(slice, start),
            HexKind::Xxd => self.render_xxd(slice, start),
        }
    }

    fn render_od(&mut self, slice: &[u8], base_off: usize) {
        let fmt_addr = |off: usize| -> String {
            match self.od_addr {
                'x' => Self::hex_u64(off as u64, 7, false),
                'd' => pad_zero(&decimal(off as u64), 7),
                'n' => String::new(),
                _ => Self::oct_u64(off as u64, 7),
            }
        };
        for (idx, chunk) in slice.chunks(16).enumerate() {
            let off = base_off + idx * 16;
            let addr = fmt_addr(off);
            let mut line = String::new();
            if !addr.is_empty() {
                line.push_str(&addr);
            }
            match self.od_fmt {
                "x1" => {
                    for &b in chunk {
                        line.push(' ');
                        line.push_str(&Self::hex_u64(b as u64, 2, false));
                    }
                }
                "x2" => {
                    for p in chunk.chunks(2) {
                        let v = if p.len() == 2 { u16::from_le_bytes([p[0], p[1]]) } else { p[0] as u16 };
                        line.push(' ');
                        line.push_str(&Self::hex_u64(v as u64, 4, false));
                    }
                }
                "o1" => {
                    for &b in chunk {
                        line.push(' ');
                        line.push_str(&Self::oct_u64(b as u64, 3));
                    }
                }
                "c" => {
                    for &b in chunk {
                        line.push(' ');
                        match b {
                            b'\n' => line.push_str(" \\n"),
                            b'\t' => line.push_str(" \\t"),
                            b'\r' => line.push_str(" \\r"),
                            0 => line.push_str(" \\0"),
                            0x20..=0x7e => { line.push_str("  "); line.push(char::from(b)); }
                            _ => line.push_str(&Self::oct_u64(b as u64, 3)),
                        }
                    }
                }
                _ => {
                    for p in chunk.chunks(2) {
                        let v = if p.len() == 2 { u16::from_le_bytes([p[0], p[1]]) } else { p[0] as u16 };
                        line.push(' ');
                        line.push_str(&Self::oct_u64(v as u64, 6));
                    }
                }
            }
            line.push('\n');
            self.out.extend_from_slice(line.as_bytes());
        }
        let end_addr = fmt_addr(base_off + slice.len());
        if !end_addr.is_empty() {
            self.out.extend_from_slice(end_addr.as_bytes());
            self.out.push(b'\n');
        }
    }

    fn render_hexdump(&mut self, slice: &[u8], base_off: usize) {
        if slice.is_empty() {
            return;
        }
        for (idx, chunk) in slice.chunks(16).enumerate() {
            let off = base_off + idx * 16;
            let mut line = String::new();
            line.push_str(&Self::hex_u64(off as u64, if self.hd_canonical { 8 } else { 7 }, false));
            if self.hd_canonical {
                line.push_str("  ");
                for j in 0..16 {
                    if j == 8 { line.push(' '); }
                    if j < chunk.len() {
                        line.push_str(&Self::hex_u64(chunk[j] as u64, 2, false));
                        line.push(' ');
                    } else {
                        line.push_str("   ");
                    }
                }
                line.push_str(" |");
                for &b in chunk {
                    line.push(if (0x20..=0x7e).contains(&b) { char::from(b) } else { '.' });
                }
                line.push('|');
            } else {
                for p in chunk.chunks(2) {
                    let v = if p.len() == 2 { u16::from_le_bytes([p[0], p[1]]) } else { p[0] as u16 };
                    line.push(' ');
                    line.push_str(&Self::hex_u64(v as u64, 4, false));
                }
            }
            line.push('\n');
            self.out.extend_from_slice(line.as_bytes());
        }
        let mut end_line = Self::hex_u64((base_off + slice.len()) as u64, if self.hd_canonical { 8 } else { 7 }, false);
        end_line.push('\n');
        self.out.extend_from_slice(end_line.as_bytes());
    }

    fn render_xxd(&mut self, slice: &[u8], base_off: usize) {
        if self.xxd_reverse {
            let mut hex_nibbles = Vec::new();
            let text = String::from_utf8_lossy(slice);
            for line in text.lines() {
                if self.xxd_plain {
                    for &b in line.as_bytes() {
                        if b.is_ascii_hexdigit() { hex_nibbles.push(b); }
                    }
                } else {
                    let body = match line.find(": ") {
                        Some(pos) => &line[pos + 2..],
                        None => line,
                    };
                    let hex_part = match body.find("  ") {
                        Some(pos) => &body[..pos],
                        None => body,
                    };
                    for &b in hex_part.as_bytes() {
                        if b.is_ascii_hexdigit() { hex_nibbles.push(b); }
                    }
                }
            }
            for pair in hex_nibbles.chunks_exact(2) {
                let hi = hex_val(pair[0]).unwrap_or(0);
                let lo = hex_val(pair[1]).unwrap_or(0);
                self.out.push((hi << 4) | lo);
            }
            return;
        }
        if self.xxd_plain {
            let s = hex_lower(slice);
            let s = if self.xxd_upper { s.to_ascii_uppercase() } else { s };
            for chunk in s.as_bytes().chunks(60) {
                self.out.extend_from_slice(chunk);
                self.out.push(b'\n');
            }
            return;
        }
        let cols = self.xxd_cols.max(1);
        let grp = self.xxd_group.max(1);
        for (idx, chunk) in slice.chunks(cols).enumerate() {
            let off = base_off + idx * cols;
            let mut line = String::new();
            line.push_str(&Self::hex_u64(off as u64, 8, false));
            line.push_str(": ");
            for j in 0..cols {
                if j < chunk.len() {
                    line.push_str(&Self::hex_u64(chunk[j] as u64, 2, self.xxd_upper));
                } else {
                    line.push_str("  ");
                }
                if (j + 1) % grp == 0 {
                    line.push(' ');
                }
            }
            if cols % grp != 0 {
                line.push(' ');
            }
            line.push(' ');
            for &b in chunk {
                line.push(if (0x20..=0x7e).contains(&b) { char::from(b) } else { '.' });
            }
            line.push('\n');
            self.out.extend_from_slice(line.as_bytes());
        }
    }

    fn take_arg(argv: &[String], i: &mut usize, a: &str, flag: &str) -> Result<Option<String>, ()> {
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

    fn parse_od_addr(&mut self, v: &str) -> bool {
        match v {
            "o" => self.od_addr = 'o',
            "x" => self.od_addr = 'x',
            "d" => self.od_addr = 'd',
            "n" => self.od_addr = 'n',
            _ => { self.syntax_err(&help::invalid_arg("od", "radix", v)); return false; }
        }
        true
    }

    fn parse_od_fmt(&mut self, v: &str) -> bool {
        match v {
            "c" => self.od_fmt = "c",
            "o1" => self.od_fmt = "o1",
            "o2" | "o" => self.od_fmt = "o2",
            "x1" => self.od_fmt = "x1",
            "x2" | "x" => self.od_fmt = "x2",
            _ => { self.syntax_err(&help::invalid_arg("od", "type", v)); return false; }
        }
        true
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
            if !opts_done && (a == "--help" || (matches!(self.kind, HexKind::Xxd) && a == "-h")) {
                if let Some(txt) = help::full_help(who) {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.help_shown = true;
                self.stream.inputs.clear();
                return;
            }
            if !opts_done && a.starts_with('-') && a.len() > 1 {
                match self.kind {
                    HexKind::Od => {
                        if let Some(v) = a.strip_prefix("--address-radix=") {
                            if !self.parse_od_addr(v) { return; }
                        } else if a == "--address-radix" {
                            i += 1;
                            let Some(v) = argv.get(i).cloned() else { self.syntax_err(&help::missing_arg("od", "--address-radix")); return; };
                            if !self.parse_od_addr(&v) { return; }
                        } else if let Some(v) = a.strip_prefix("--format=") {
                            if !self.parse_od_fmt(v) { return; }
                        } else if a == "--format" {
                            i += 1;
                            let Some(v) = argv.get(i).cloned() else { self.syntax_err(&help::missing_arg("od", "--format")); return; };
                            if !self.parse_od_fmt(&v) { return; }
                        } else if let Some(v) = a.strip_prefix("--read-bytes=") {
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("od", "read bytes", v)); return; };
                            self.limit = Some(n);
                        } else if a == "--read-bytes" {
                            i += 1;
                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("od", "--read-bytes")); return; };
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("od", "read bytes", v)); return; };
                            self.limit = Some(n);
                        } else if let Some(v) = a.strip_prefix("--skip-bytes=") {
                            let Some(s) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("od", "skip bytes", v)); return; };
                            self.skip = s;
                        } else if a == "--skip-bytes" {
                            i += 1;
                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("od", "--skip-bytes")); return; };
                            let Some(s) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("od", "skip bytes", v)); return; };
                            self.skip = s;
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("od", a));
                            return;
                        } else {
                            match Self::take_arg(argv, &mut i, a, "-A") {
                                Ok(Some(v)) => if !self.parse_od_addr(&v) { return; },
                                Err(()) => { self.syntax_err(&help::missing_arg("od", "-A")); return; }
                                Ok(None) => match Self::take_arg(argv, &mut i, a, "-t") {
                                    Ok(Some(v)) => if !self.parse_od_fmt(&v) { return; },
                                    Err(()) => { self.syntax_err(&help::missing_arg("od", "-t")); return; }
                                    Ok(None) => match Self::take_arg(argv, &mut i, a, "-N") {
                                        Ok(Some(v)) => {
                                            let Some(n) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("od", "read bytes", &v)); return; };
                                            self.limit = Some(n);
                                        }
                                        Err(()) => { self.syntax_err(&help::missing_arg("od", "-N")); return; }
                                        Ok(None) => match Self::take_arg(argv, &mut i, a, "-j") {
                                            Ok(Some(v)) => {
                                                let Some(s) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("od", "skip bytes", &v)); return; };
                                                self.skip = s;
                                            }
                                            Err(()) => { self.syntax_err(&help::missing_arg("od", "-j")); return; }
                                            Ok(None) => {
                                                for ch in a[1..].chars() {
                                                    match ch {
                                                        'x' => self.od_fmt = "x2",
                                                        'c' => self.od_fmt = "c",
                                                        'b' => self.od_fmt = "o1",
                                                        other => { self.syntax_err(&help::invalid_short("od", other)); return; }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    HexKind::Hexdump => {
                        if a == "--canonical" {
                            self.hd_canonical = true;
                        } else if a == "--two-bytes-hex" {
                            self.hd_canonical = false;
                        } else if let Some(v) = a.strip_prefix("--length=") {
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("hexdump", "length", v)); return; };
                            self.limit = Some(n);
                        } else if a == "--length" {
                            i += 1;
                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("hexdump", "--length")); return; };
                            let Some(n) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("hexdump", "length", v)); return; };
                            self.limit = Some(n);
                        } else if let Some(v) = a.strip_prefix("--skip=") {
                            let Some(s) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("hexdump", "skip", v)); return; };
                            self.skip = s;
                        } else if a == "--skip" {
                            i += 1;
                            let Some(v) = argv.get(i) else { self.syntax_err(&help::missing_arg("hexdump", "--skip")); return; };
                            let Some(s) = parse_usize(v) else { self.syntax_err(&help::invalid_arg("hexdump", "skip", v)); return; };
                            self.skip = s;
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("hexdump", a));
                            return;
                        } else {
                            match Self::take_arg(argv, &mut i, a, "-n") {
                                Ok(Some(v)) => {
                                    let Some(n) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("hexdump", "length", &v)); return; };
                                    self.limit = Some(n);
                                }
                                Err(()) => { self.syntax_err(&help::missing_arg("hexdump", "-n")); return; }
                                Ok(None) => match Self::take_arg(argv, &mut i, a, "-s") {
                                    Ok(Some(v)) => {
                                        let Some(s) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("hexdump", "skip", &v)); return; };
                                        self.skip = s;
                                    }
                                    Err(()) => { self.syntax_err(&help::missing_arg("hexdump", "-s")); return; }
                                    Ok(None) => {
                                        for ch in a[1..].chars() {
                                            match ch {
                                                'C' => self.hd_canonical = true,
                                                'x' => self.hd_canonical = false,
                                                other => { self.syntax_err(&help::invalid_short("hexdump", other)); return; }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    HexKind::Xxd => {
                        if matches!(a.as_str(), "-p" | "-ps" | "-postscript" | "--plain") {
                            self.xxd_plain = true;
                        } else if matches!(a.as_str(), "-r" | "-revert" | "--revert") {
                            self.xxd_reverse = true;
                        } else if a == "--uppercase" {
                            self.xxd_upper = true;
                        } else if a.starts_with("--") {
                            self.syntax_err(&help::invalid_opt("xxd", a));
                            return;
                        } else {
                            match Self::take_arg(argv, &mut i, a, "-c") {
                                Ok(Some(v)) => {
                                    let Some(c) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("xxd", "columns", &v)); return; };
                                    self.xxd_cols = c;
                                }
                                Err(()) => { self.syntax_err(&help::missing_arg("xxd", "-c")); return; }
                                Ok(None) => match Self::take_arg(argv, &mut i, a, "-g") {
                                    Ok(Some(v)) => {
                                        let Some(g) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("xxd", "groupsize", &v)); return; };
                                        self.xxd_group = g;
                                    }
                                    Err(()) => { self.syntax_err(&help::missing_arg("xxd", "-g")); return; }
                                    Ok(None) => match Self::take_arg(argv, &mut i, a, "-l") {
                                        Ok(Some(v)) => {
                                            let Some(n) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("xxd", "length", &v)); return; };
                                            self.limit = Some(n);
                                        }
                                        Err(()) => { self.syntax_err(&help::missing_arg("xxd", "-l")); return; }
                                        Ok(None) => match Self::take_arg(argv, &mut i, a, "-s") {
                                            Ok(Some(v)) => {
                                                let Some(s) = parse_usize(&v) else { self.syntax_err(&help::invalid_arg("xxd", "seek", &v)); return; };
                                                self.skip = s;
                                            }
                                            Err(()) => { self.syntax_err(&help::missing_arg("xxd", "-s")); return; }
                                            Ok(None) => {
                                                for ch in a[1..].chars() {
                                                    match ch {
                                                        'u' => self.xxd_upper = true,
                                                        'p' => self.xxd_plain = true,
                                                        'r' => self.xxd_reverse = true,
                                                        other => { self.syntax_err(&help::invalid_short("xxd", other)); return; }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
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
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl Rules for HexDump {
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
                } else {
                    self.data.extend_from_slice(event.data);
                }
            }
            "finish" => {
                if !self.help_shown && (!self.stream.failed || !self.data.is_empty()) {
                    self.finish_dump();
                }
                let mut out = Out(&mut self.rows);
                if !self.out.is_empty() {
                    out.emit(STDOUT, &self.out);
                }
                out.exit(if self.stream.failed { 1 } else { 0 });
            }
            _ => unreachable!(),
        }
    }
}
