//! tr [-c|-C] [-d] [-s] SET1 [SET2]: translate, squeeze, or delete stdin bytes.
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Out, READ_STDIN, STDERR, STDOUT};

pub struct Tr {
    complement: bool,
    delete: bool,
    squeeze: bool,
    in_set1: [bool; 256],
    in_set2: [bool; 256],
    map: [u8; 256],
    last_out: Option<u8>,
    at_end: bool,
    failed: bool,
    rows: Vec<u8>,
}

impl Default for Tr {
    fn default() -> Self {
        let mut map = [0u8; 256];
        for (i, slot) in map.iter_mut().enumerate() { *slot = i as u8 }
        Self {
            complement: false,
            delete: false,
            squeeze: false,
            in_set1: [false; 256],
            in_set2: [false; 256],
            map,
            last_out: None,
            at_end: false,
            failed: false,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &["at_end", "read_args", "finish", "request_stdin", "transform"];

fn parse_escape(b: &[u8], i: &mut usize) -> u8 {
    *i += 1;
    if *i >= b.len() { return b'\\' }
    let c = b[*i];
    *i += 1;
    match c {
        b'a' => 7,
        b'b' => 8,
        b'f' => 12,
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'v' => 11,
        b'\\' => b'\\',
        b'0'..=b'7' => {
            let mut v = c - b'0';
            for _ in 0..2 {
                if *i < b.len() && (b'0'..=b'7').contains(&b[*i]) {
                    v = v.wrapping_mul(8).wrapping_add(b[*i] - b'0');
                    *i += 1;
                } else {
                    break;
                }
            }
            v
        }
        other => other,
    }
}

fn push_class(class_name: &[u8], out: &mut Vec<u8>) -> bool {
    match class_name {
        b"lower" => out.extend(b'a'..=b'z'),
        b"upper" => out.extend(b'A'..=b'Z'),
        b"digit" => out.extend(b'0'..=b'9'),
        b"alpha" => { out.extend(b'A'..=b'Z'); out.extend(b'a'..=b'z'); }
        b"alnum" => { out.extend(b'0'..=b'9'); out.extend(b'A'..=b'Z'); out.extend(b'a'..=b'z'); }
        b"space" => out.extend_from_slice(&[9, 10, 11, 12, 13, 32]),
        b"blank" => out.extend_from_slice(b"\t "),
        b"xdigit" => { out.extend(b'0'..=b'9'); out.extend(b'A'..=b'F'); out.extend(b'a'..=b'f'); }
        b"cntrl" => { out.extend(0..=31u8); out.push(127); }
        b"graph" => out.extend(33..=126u8),
        b"print" => out.extend(32..=126u8),
        b"punct" => {
            for c in 33..=126u8 {
                if !c.is_ascii_alphanumeric() { out.push(c) }
            }
        }
        _ => return false,
    }
    true
}

fn expand_set(spec: &str, set1_len: Option<usize>) -> Result<Vec<u8>, String> {
    let b = spec.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut star_at: Option<(usize, u8)> = None;
    while i < b.len() {
        if b[i] == b'[' && i + 2 < b.len() && b[i + 1] == b':' {
            if let Some(end) = b[i + 2..].windows(2).position(|w| w == b":]") {
                let name = &b[i + 2..i + 2 + end];
                if !push_class(name, &mut out) {
                    return Err(concat(&["invalid character class '", &String::from_utf8_lossy(name), "'"]));
                }
                i = i + 2 + end + 2;
                continue;
            }
        }
        if b[i] == b'[' && i + 3 < b.len() && b[i + 2] == b'*' {
            if let Some(end) = b[i + 3..].iter().position(|&c| c == b']') {
                let ch = b[i + 1];
                let count_str = core::str::from_utf8(&b[i + 3..i + 3 + end]).unwrap_or("");
                if count_str.is_empty() {
                    star_at = Some((out.len(), ch));
                } else {
                    let count = if count_str.starts_with('0') {
                        usize::from_str_radix(count_str, 8).map_err(|_| String::from("invalid repeat count"))?
                    } else {
                        count_str.parse::<usize>().map_err(|_| String::from("invalid repeat count"))?
                    };
                    for _ in 0..count { out.push(ch) }
                }
                i = i + 3 + end + 1;
                continue;
            }
        }
        let ch = if b[i] == b'\\' { parse_escape(b, &mut i) } else { let c = b[i]; i += 1; c };
        if i + 1 < b.len() && b[i] == b'-' {
            i += 1;
            let end_ch = if b[i] == b'\\' { parse_escape(b, &mut i) } else { let c = b[i]; i += 1; c };
            if end_ch < ch { return Err(String::from("range-endpoints are in reverse collating sequence order")) }
            for c in ch..=end_ch { out.push(c) }
        } else {
            out.push(ch);
        }
    }
    if let (Some((at, ch)), Some(target)) = (star_at, set1_len) {
        if target > out.len() {
            let fill = target - out.len();
            out.splice(at..at, core::iter::repeat(ch).take(fill));
        }
    }
    Ok(out)
}

impl Tr {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["tr: ", msg, "\n"]));
        self.failed = true;
        self.at_end = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.at_end = true;
    }
}

impl Rules for Tr {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "at_end" => self.at_end,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let mut sets: Vec<String> = Vec::new();
                let mut literal = false;
                for a in proto::args(event.data) {
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("tr") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.at_end = true;
                        return;
                    } else if !literal && a.starts_with("--") {
                        match a.as_str() {
                            "--complement" => self.complement = true,
                            "--delete" => self.delete = true,
                            "--squeeze-repeats" => self.squeeze = true,
                            _ => {
                                self.syntax_err(&help::invalid_opt("tr", &a));
                                return;
                            }
                        }
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                'c' | 'C' => self.complement = true,
                                'd' => self.delete = true,
                                's' => self.squeeze = true,
                                other => {
                                    self.syntax_err(&help::invalid_short("tr", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        sets.push(a);
                    }
                }
                if sets.is_empty() {
                    self.syntax_err(&help::missing_operand("tr"));
                    return;
                }
                let need_set2 = !self.delete || self.squeeze;
                if !self.delete && !self.squeeze && sets.len() < 2 {
                    self.syntax_err(&help::try_help("tr", &concat(&["missing operand after '", &sets[0], "'"])));
                    return;
                }
                if self.delete && self.squeeze && sets.len() < 2 {
                    self.syntax_err(&help::try_help("tr", &concat(&["missing operand after '", &sets[0], "'"])));
                    return;
                }
                if (!need_set2 && sets.len() > 1) || sets.len() > 2 {
                    self.syntax_err(&help::try_help("tr", "extra operand"));
                    return;
                }
                let mut s1 = match expand_set(&sets[0], None) {
                    Ok(v) => v,
                    Err(e) => { self.fail(&e); return }
                };
                for &b in &s1 { self.in_set1[b as usize] = true }
                if self.complement {
                    let mut comp = Vec::new();
                    for b in 0..=255u8 {
                        if !self.in_set1[b as usize] { comp.push(b) }
                    }
                    self.in_set1.fill(false);
                    for &b in &comp { self.in_set1[b as usize] = true }
                    s1 = comp;
                }
                if sets.len() == 2 {
                    let s2 = match expand_set(&sets[1], Some(s1.len())) {
                        Ok(v) => v,
                        Err(e) => { self.fail(&e); return }
                    };
                    if !self.delete && !s1.is_empty() && s2.is_empty() {
                        self.fail("when not truncating set1, string2 must be non-empty");
                        return;
                    }
                    for &b in &s2 { self.in_set2[b as usize] = true }
                    if !self.delete && !s2.is_empty() {
                        let last = *s2.last().unwrap();
                        for (idx, &src) in s1.iter().enumerate() {
                            let dst = *s2.get(idx).unwrap_or(&last);
                            self.map[src as usize] = dst;
                        }
                    }
                } else {
                    self.in_set2 = self.in_set1;
                }
            }
            "request_stdin" => self.out().emit(READ_STDIN, &[]),
            "transform" if event.data.is_empty() => self.at_end = true,
            "transform" => {
                let mut out = Vec::with_capacity(event.data.len());
                for &b in event.data {
                    if self.delete && self.in_set1[b as usize] { continue }
                    let mapped = if !self.delete { self.map[b as usize] } else { b };
                    if self.squeeze && self.in_set2[mapped as usize] && self.last_out == Some(mapped) {
                        continue;
                    }
                    out.push(mapped);
                    self.last_out = Some(mapped);
                }
                if !out.is_empty() { self.out().emit(STDOUT, &out) }
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
