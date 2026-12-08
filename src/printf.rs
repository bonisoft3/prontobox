//! printf FORMAT [ARGUMENT...]: format and print data without core::fmt.
use crate::common::{decimal_i64, hex_lower, parse_u64, push_c_escape};
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, decimal, Out, STDERR, STDOUT};

#[derive(Default)]
pub struct Printf {
    rows: Vec<u8>,
}

fn parse_int_arg(s: &str, has_arg: bool) -> (i64, Option<String>) {
    if !has_arg {
        return (0, None);
    }
    if s.is_empty() {
        return (0, Some(concat(&["printf: '", s, "': expected a numeric value\n"])));
    }
    if s.starts_with('\'') || s.starts_with('"') {
        return (s.as_bytes().get(1).copied().unwrap_or(0) as i64, None);
    }
    let bytes = s.as_bytes();
    let (neg, rest) = if bytes[0] == b'-' {
        (true, &s[1..])
    } else if bytes[0] == b'+' {
        (false, &s[1..])
    } else {
        (false, s)
    };
    let parsed = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        (!hex.is_empty()).then(|| u64::from_str_radix(hex, 16).ok()).flatten()
    } else if let Some(oct) = rest.strip_prefix('0') {
        if oct.is_empty() { Some(0) } else { u64::from_str_radix(oct, 8).ok() }
    } else {
        parse_u64(rest)
    };
    match parsed {
        Some(val) => {
            let signed = if neg { (val as i64).wrapping_neg() } else { val as i64 };
            (signed, None)
        }
        None => (0, Some(concat(&["printf: '", s, "': expected a numeric value\n"]))),
    }
}

fn parse_uint_arg(s: &str, has_arg: bool) -> (u64, Option<String>) {
    if !has_arg {
        return (0, None);
    }
    if s.is_empty() {
        return (0, Some(concat(&["printf: '", s, "': expected a numeric value\n"])));
    }
    if s.starts_with('\'') || s.starts_with('"') {
        return (s.as_bytes().get(1).copied().unwrap_or(0) as u64, None);
    }
    let rest = s.strip_prefix('+').unwrap_or(s);
    if let Some(neg) = rest.strip_prefix('-') {
        return match parse_u64(neg) {
            Some(v) => ((v as i64).wrapping_neg() as u64, None),
            None => (0, Some(concat(&["printf: '", s, "': expected a numeric value\n"]))),
        };
    }
    let parsed = if let Some(hex) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        (!hex.is_empty()).then(|| u64::from_str_radix(hex, 16).ok()).flatten()
    } else if let Some(oct) = rest.strip_prefix('0') {
        if oct.is_empty() { Some(0) } else { u64::from_str_radix(oct, 8).ok() }
    } else {
        parse_u64(rest)
    };
    match parsed {
        Some(v) => (v, None),
        None => (0, Some(concat(&["printf: '", s, "': expected a numeric value\n"]))),
    }
}

fn radix_u64(mut n: u64, base: u64, upper: bool) -> String {
    if n == 0 { return String::from("0") }
    let alpha = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let mut digits = [0u8; 64];
    let mut at = digits.len();
    while n > 0 {
        at -= 1;
        digits[at] = alpha[(n % base) as usize];
        n /= base;
    }
    String::from_utf8_lossy(&digits[at..]).into_owned()
}

fn format_padded(out: &mut Vec<u8>, prefix: &[u8], body: &[u8], left: bool, zero: bool, width: usize) {
    let total = prefix.len() + body.len();
    let pad = width.saturating_sub(total);
    if left {
        out.extend_from_slice(prefix);
        out.extend_from_slice(body);
        for _ in 0..pad { out.push(b' '); }
    } else if zero {
        out.extend_from_slice(prefix);
        for _ in 0..pad { out.push(b'0'); }
        out.extend_from_slice(body);
    } else {
        for _ in 0..pad { out.push(b' '); }
        out.extend_from_slice(prefix);
        out.extend_from_slice(body);
    }
}

fn pad_precision_digits(digits: &str, prec: Option<usize>, val_zero: bool) -> String {
    match prec {
        None => String::from(digits),
        Some(0) if val_zero => String::new(),
        Some(p) => {
            if digits.len() >= p { return String::from(digits) }
            let mut s = String::with_capacity(p);
            for _ in digits.len()..p { s.push('0'); }
            s.push_str(digits);
            s
        }
    }
}

impl Rules for Printf {
    fn implements(&self, name: &str) -> bool { name == "run" }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }

    fn reduce(&mut self, name: &str, event: &Event) {
        if name != "run" { unreachable!() }
        let raw_args = proto::args(event.data);
        let mut idx = 0;
        if raw_args.get(idx).map(|s| s.as_str()) == Some("--") {
            idx += 1;
        }
        if idx >= raw_args.len() {
            let mut w = Out(&mut self.rows);
            w.text(STDERR, "printf: missing operand\n");
            w.exit(1);
            return;
        }
        let fmt = raw_args[idx].as_bytes();
        let args = &raw_args[idx + 1..];
        let mut arg_idx = 0usize;
        let mut out = Vec::new();
        let mut errs = String::new();
        let mut exit_code: u8 = 0;
        let mut stopped = false;
        let _ = &hex_lower;

        loop {
            let start_arg = arg_idx;
            let mut i = 0usize;
            while i < fmt.len() && !stopped {
                if fmt[i] == b'\\' {
                    i += 1;
                    if push_c_escape(fmt, &mut i, &mut out, true, false, true) {
                        stopped = true;
                        break;
                    }
                    continue;
                }
                if fmt[i] != b'%' {
                    out.push(fmt[i]);
                    i += 1;
                    continue;
                }
                i += 1;
                if i < fmt.len() && fmt[i] == b'%' {
                    out.push(b'%');
                    i += 1;
                    continue;
                }
                let mut left = false;
                let mut plus = false;
                let mut space = false;
                let mut zero = false;
                let mut alt = false;
                while i < fmt.len() {
                    match fmt[i] {
                        b'-' => left = true,
                        b'+' => plus = true,
                        b' ' => space = true,
                        b'0' => zero = true,
                        b'#' => alt = true,
                        _ => break,
                    }
                    i += 1;
                }
                let width: usize = if i < fmt.len() && fmt[i] == b'*' {
                    i += 1;
                    let (has_arg, s) = match args.get(arg_idx) {
                        Some(v) => (true, v.as_str()),
                        None => (false, ""),
                    };
                    let (w, e) = parse_int_arg(s, has_arg);
                    if let Some(msg) = e { errs.push_str(&msg); exit_code = 1; }
                    arg_idx += 1;
                    if w < 0 { left = true; w.unsigned_abs() as usize } else { w as usize }
                } else {
                    let start = i;
                    while i < fmt.len() && fmt[i].is_ascii_digit() { i += 1; }
                    if i > start {
                        parse_u64(core::str::from_utf8(&fmt[start..i]).unwrap_or("0")).unwrap_or(0) as usize
                    } else { 0 }
                };
                let prec: Option<usize> = if i < fmt.len() && fmt[i] == b'.' {
                    i += 1;
                    if i < fmt.len() && fmt[i] == b'*' {
                        i += 1;
                        let (has_arg, s) = match args.get(arg_idx) {
                            Some(v) => (true, v.as_str()),
                            None => (false, ""),
                        };
                        let (p, e) = parse_int_arg(s, has_arg);
                        if let Some(msg) = e { errs.push_str(&msg); exit_code = 1; }
                        arg_idx += 1;
                        if p < 0 { None } else { Some(p as usize) }
                    } else {
                        let start = i;
                        while i < fmt.len() && fmt[i].is_ascii_digit() { i += 1; }
                        Some(if i > start {
                            parse_u64(core::str::from_utf8(&fmt[start..i]).unwrap_or("0")).unwrap_or(0) as usize
                        } else { 0 })
                    }
                } else { None };
                if i >= fmt.len() { break }
                let conv = fmt[i];
                i += 1;
                let (has_arg, arg) = match args.get(arg_idx) {
                    Some(v) => (true, v.as_str()),
                    None => (false, ""),
                };
                arg_idx += 1;
                let zero_pad = zero && !left && prec.is_none();
                match conv {
                    b's' => {
                        let b = arg.as_bytes();
                        let sliced = match prec { Some(p) => &b[..p.min(b.len())], None => b };
                        format_padded(&mut out, &[], sliced, left, false, width);
                    }
                    b'b' => {
                        let raw = arg.as_bytes();
                        let mut decoded = Vec::with_capacity(raw.len());
                        let mut k = 0;
                        while k < raw.len() {
                            if raw[k] == b'\\' {
                                k += 1;
                                if push_c_escape(raw, &mut k, &mut decoded, true, true, true) {
                                    stopped = true;
                                    break;
                                }
                            } else {
                                decoded.push(raw[k]);
                                k += 1;
                            }
                        }
                        let sliced = match prec { Some(p) => &decoded[..p.min(decoded.len())], None => &decoded[..] };
                        format_padded(&mut out, &[], sliced, left, false, width);
                    }
                    b'c' => {
                        let ch = arg.as_bytes().first().copied().unwrap_or(0);
                        format_padded(&mut out, &[], &[ch], left, false, width);
                    }
                    b'd' | b'i' => {
                        let (v, e) = parse_int_arg(arg, has_arg);
                        if let Some(msg) = e { errs.push_str(&msg); exit_code = 1; }
                        let neg = v < 0;
                        let mag = v.unsigned_abs();
                        let sign: &[u8] = if neg { b"-" } else if plus { b"+" } else if space { b" " } else { b"" };
                        let raw = decimal(mag);
                        let body = pad_precision_digits(&raw, prec, v == 0);
                        let _ = decimal_i64(0);
                        format_padded(&mut out, sign, body.as_bytes(), left, zero_pad, width);
                    }
                    b'u' => {
                        let (v, e) = parse_uint_arg(arg, has_arg);
                        if let Some(msg) = e { errs.push_str(&msg); exit_code = 1; }
                        let body = pad_precision_digits(&decimal(v), prec, v == 0);
                        format_padded(&mut out, &[], body.as_bytes(), left, zero_pad, width);
                    }
                    b'o' => {
                        let (v, e) = parse_uint_arg(arg, has_arg);
                        if let Some(msg) = e { errs.push_str(&msg); exit_code = 1; }
                        let mut body = pad_precision_digits(&radix_u64(v, 8, false), prec, v == 0);
                        if alt && !body.starts_with('0') { body.insert(0, '0'); }
                        format_padded(&mut out, &[], body.as_bytes(), left, zero_pad, width);
                    }
                    b'x' | b'X' => {
                        let upper = conv == b'X';
                        let (v, e) = parse_uint_arg(arg, has_arg);
                        if let Some(msg) = e { errs.push_str(&msg); exit_code = 1; }
                        let prefix: &[u8] = if alt && v != 0 {
                            if upper { b"0X" } else { b"0x" }
                        } else { b"" };
                        let body = pad_precision_digits(&radix_u64(v, 16, upper), prec, v == 0);
                        format_padded(&mut out, prefix, body.as_bytes(), left, zero_pad, width);
                    }
                    _ => {
                        let mut w = Out(&mut self.rows);
                        if !out.is_empty() { w.emit(STDOUT, &out); }
                        if !errs.is_empty() { w.text(STDERR, &errs); }
                        w.text(STDERR, "printf: unsupported format specifier\n");
                        w.exit(1);
                        return;
                    }
                }
            }
            if stopped || arg_idx >= args.len() || arg_idx == start_arg {
                break;
            }
        }

        let mut w = Out(&mut self.rows);
        if !out.is_empty() {
            w.emit(STDOUT, &out);
        }
        if !errs.is_empty() {
            w.text(STDERR, &errs);
        }
        w.exit(exit_code);
    }
}
