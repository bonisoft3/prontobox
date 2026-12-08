//! seq [-s SEP] [-w] [-f FMT] [FIRST [INC]] LAST: print numeric sequence with exact decimal scaling.
use crate::common::{decimal_i128, parse_usize};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Out, STDERR, STDOUT};

pub struct Seq {
    sep: String,
    equal_width: bool,
    format: Option<String>,
    rows: Vec<u8>,
}

impl Default for Seq {
    fn default() -> Self {
        Self { sep: String::from("\n"), equal_width: false, format: None, rows: Vec::new() }
    }
}

const NAMES: &[&str] = &["run"];

struct Dec {
    neg: bool,
    digits: String,
    scale: u32,
}

fn parse_dec(s: &str) -> Option<Dec> {
    let (neg, rest) = if let Some(r) = s.strip_prefix('-') {
        (true, r)
    } else if let Some(r) = s.strip_prefix('+') {
        (false, r)
    } else {
        (false, s)
    };
    if rest.is_empty() { return None }
    let (int_p, frac_p) = match rest.find('.') {
        Some(dot) => (&rest[..dot], &rest[dot + 1..]),
        None => (rest, ""),
    };
    if int_p.is_empty() && frac_p.is_empty() { return None }
    if !int_p.bytes().all(|b| b.is_ascii_digit()) || !frac_p.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = concat(&[if int_p.is_empty() { "0" } else { int_p }, frac_p]);
    Some(Dec { neg, digits, scale: frac_p.len() as u32 })
}

fn scale_up(d: &Dec, target_scale: u32) -> Option<i128> {
    let mut mag: i128 = 0;
    for &b in d.digits.as_bytes() {
        mag = mag.checked_mul(10)?.checked_add((b - b'0') as i128)?;
    }
    for _ in d.scale..target_scale {
        mag = mag.checked_mul(10)?;
    }
    Some(if d.neg { -mag } else { mag })
}

fn format_scaled(val: i128, scale: u32, width: usize) -> String {
    let neg = val < 0;
    let abs_str = decimal_i128(val.abs());
    let unpadded = if scale == 0 {
        concat(&[if neg { "-" } else { "" }, &abs_str])
    } else {
        let sc = scale as usize;
        let full = if abs_str.len() <= sc {
            let mut z = String::new();
            for _ in abs_str.len()..=sc { z.push('0') }
            concat(&[&z, &abs_str])
        } else {
            abs_str
        };
        let split = full.len() - sc;
        concat(&[if neg { "-" } else { "" }, &full[..split], ".", &full[split..]])
    };
    if unpadded.len() >= width { return unpadded }
    let pad = width - unpadded.len();
    let mut out = String::with_capacity(width);
    if let Some(rest) = unpadded.strip_prefix('-') {
        out.push('-');
        for _ in 0..pad { out.push('0') }
        out.push_str(rest);
    } else {
        for _ in 0..pad { out.push('0') }
        out.push_str(&unpadded);
    }
    out
}

fn round_dec_digits(int_digits: &str, frac_digits: &str, keep_frac: usize) -> (String, String) {
    let mut digits: Vec<u8> = Vec::with_capacity(int_digits.len() + keep_frac);
    digits.extend_from_slice(int_digits.as_bytes());
    let mut idx = 0usize;
    while idx < keep_frac {
        let ch = frac_digits.as_bytes().get(idx).copied().unwrap_or(b'0');
        digits.push(ch);
        idx += 1;
    }
    let next = frac_digits.as_bytes().get(keep_frac).copied().unwrap_or(b'0');
    if next >= b'5' {
        let mut pos = digits.len();
        let mut carry = true;
        while carry && pos > 0 {
            pos -= 1;
            if digits[pos] < b'9' {
                digits[pos] += 1;
                carry = false;
            } else {
                digits[pos] = b'0';
            }
        }
        if carry {
            digits.insert(0, b'1');
        }
    }
    let split = digits.len() - keep_frac;
    let ip = String::from_utf8_lossy(&digits[..split]).into_owned();
    let fp = String::from_utf8_lossy(&digits[split..]).into_owned();
    (ip, fp)
}

fn trim_frac_zeros(fp: &str) -> &str {
    fp.trim_end_matches('0')
}

fn dec_parts(val: i128, scale: u32) -> (bool, String, String) {
    let s = format_scaled(val.abs(), scale, 0);
    let (ip, fp) = s.split_once('.').unwrap_or((&s, ""));
    (val < 0, String::from(ip), String::from(fp))
}

fn format_dec_fixed(val: i128, scale: u32, prec: usize) -> String {
    let (neg, ip, fp) = dec_parts(val, scale);
    let (rip, rfp) = round_dec_digits(&ip, &fp, prec);
    let sign = if neg && (rip != "0" || rfp.bytes().any(|b| b != b'0')) { "-" } else { "" };
    if prec == 0 {
        concat(&[sign, &rip])
    } else {
        concat(&[sign, &rip, ".", &rfp])
    }
}

fn format_dec_general(val: i128, scale: u32, sig: usize, upper: bool) -> String {
    if val == 0 { return String::from("0"); }
    let (neg, ip, fp) = dec_parts(val, scale);
    let (mut all, dec_pos): (Vec<u8>, i32) = if ip != "0" {
        let mut v = ip.into_bytes();
        let dp = v.len() as i32;
        v.extend_from_slice(fp.as_bytes());
        (v, dp)
    } else {
        let lead_zeros = fp.bytes().take_while(|&b| b == b'0').count();
        let rem = &fp.as_bytes()[lead_zeros..];
        if rem.is_empty() { return String::from("0"); }
        (rem.to_vec(), -(lead_zeros as i32))
    };
    let mut exp = dec_pos - 1;
    if all.len() > sig {
        let round_up = all[sig] >= b'5';
        all.truncate(sig);
        if round_up {
            let mut pos = all.len();
            let mut carry = true;
            while carry && pos > 0 {
                pos -= 1;
                if all[pos] < b'9' {
                    all[pos] += 1;
                    carry = false;
                } else {
                    all[pos] = b'0';
                }
            }
            if carry {
                all.insert(0, b'1');
                all.pop();
                exp += 1;
            }
        }
    }
    let sign = if neg { "-" } else { "" };
    if exp < -4 || exp >= sig as i32 {
        let first = char::from(all[0]);
        let frac = String::from_utf8_lossy(&all[1..]).into_owned();
        let trimmed = trim_frac_zeros(&frac);
        let e_ch = if upper { "E" } else { "e" };
        let e_sign = if exp >= 0 { "+" } else { "-" };
        let abs_e = exp.unsigned_abs() as u64;
        let e_str = if abs_e < 10 {
            concat(&["0", &proto::decimal(abs_e)])
        } else {
            proto::decimal(abs_e)
        };
        if trimmed.is_empty() {
            concat(&[sign, &String::from(first), e_ch, e_sign, &e_str])
        } else {
            concat(&[sign, &String::from(first), ".", trimmed, e_ch, e_sign, &e_str])
        }
    } else {
        let frac_keep = ((sig as i32) - 1 - exp).max(0) as usize;
        let (_dummy_i, _dummy_f) = ((), ());
        let raw_fixed = format_dec_fixed(val, scale, frac_keep);
        if let Some((lip, lfp)) = raw_fixed.split_once('.') {
            let t = trim_frac_zeros(lfp);
            if t.is_empty() { String::from(lip) } else { concat(&[lip, ".", t]) }
        } else {
            raw_fixed
        }
    }
}

fn apply_seq_format(fmt: &str, val: i128, scale: u32) -> Option<String> {
    let mut out = String::new();
    let bytes = fmt.as_bytes();
    let mut i = 0;
    let mut used = false;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'%' {
                out.push('%');
                i += 2;
                continue;
            }
            if used { return None; }
            used = true;
            i += 1;
            let mut zero_pad = false;
            if i < bytes.len() && bytes[i] == b'0' { zero_pad = true; i += 1; }
            let w_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() { i += 1; }
            let width = if i > w_start { parse_usize(&fmt[w_start..i])? } else { 0 };
            let prec = if i < bytes.len() && bytes[i] == b'.' {
                i += 1;
                let p_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() { i += 1; }
                Some(if i > p_start { parse_usize(&fmt[p_start..i])? } else { 0 })
            } else {
                None
            };
            let spec = bytes[i];
            i += 1;
            let raw = match spec {
                b'f' | b'F' => format_dec_fixed(val, scale, prec.unwrap_or(6)),
                b'g' | b'G' => format_dec_general(val, scale, prec.unwrap_or(6).max(1), spec == b'G'),
                _ => return None,
            };
            if raw.len() < width {
                let pad_ch = if zero_pad { '0' } else { ' ' };
                if zero_pad && raw.starts_with('-') {
                    out.push('-');
                    for _ in raw.len()..width { out.push('0'); }
                    out.push_str(&raw[1..]);
                } else {
                    for _ in raw.len()..width { out.push(pad_ch); }
                    out.push_str(&raw);
                }
            } else {
                out.push_str(&raw);
            }
        } else if let Some(ch) = fmt[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    if used { Some(out) } else { None }
}

impl Seq {
    fn fail_exit(&mut self, msg: &str) {
        let mut o = Out(&mut self.rows);
        o.text(STDERR, msg);
        o.exit(1);
    }
}

impl Rules for Seq {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }

    fn reduce(&mut self, name: &str, event: &Event) {
        if name != "run" { unreachable!() }
        let args = proto::args(event.data);
        let mut nums = Vec::new();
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
                let mut o = Out(&mut self.rows);
                if let Some(txt) = help::full_help("seq") {
                    o.text(STDOUT, &txt);
                }
                o.exit(0);
                return;
            }
            if !literal && a.starts_with("--") {
                if a == "--equal-width" {
                    self.equal_width = true;
                } else if let Some(v) = a.strip_prefix("--separator=") {
                    self.sep = String::from(v);
                } else if a == "--separator" {
                    i += 1;
                    let Some(v) = args.get(i) else { self.fail_exit(&help::missing_arg("seq", "--separator")); return; };
                    self.sep = v.clone();
                } else if let Some(v) = a.strip_prefix("--format=") {
                    self.format = Some(String::from(v));
                } else if a == "--format" {
                    i += 1;
                    let Some(v) = args.get(i) else { self.fail_exit(&help::missing_arg("seq", "--format")); return; };
                    self.format = Some(v.clone());
                } else {
                    self.fail_exit(&help::invalid_opt("seq", a));
                    return;
                }
                i += 1;
                continue;
            }
            if !literal && a.starts_with('-') && a.len() > 1 && !(a.as_bytes()[1].is_ascii_digit() || a.as_bytes()[1] == b'.') {
                let mut pos = 1;
                while pos < a.len() {
                    let Some(ch) = a[pos..].chars().next() else { break };
                    pos += ch.len_utf8();
                    match ch {
                        'w' => self.equal_width = true,
                        's' => {
                            let rest = &a[pos..];
                            if !rest.is_empty() {
                                self.sep = String::from(rest);
                            } else {
                                i += 1;
                                let Some(v) = args.get(i) else { self.fail_exit(&help::missing_arg("seq", "-s")); return; };
                                self.sep = v.clone();
                            }
                            break;
                        }
                        'f' => {
                            let rest = &a[pos..];
                            if !rest.is_empty() {
                                self.format = Some(String::from(rest));
                            } else {
                                i += 1;
                                let Some(v) = args.get(i) else { self.fail_exit(&help::missing_arg("seq", "-f")); return; };
                                self.format = Some(v.clone());
                            }
                            break;
                        }
                        other => {
                            self.fail_exit(&help::invalid_short("seq", other));
                            return;
                        }
                    }
                }
            } else {
                nums.push(a.clone());
            }
            i += 1;
        }
        if nums.is_empty() || nums.len() > 3 {
            let msg = if nums.is_empty() { help::missing_operand("seq") } else { help::try_help("seq", &concat(&["extra operand '", &nums[3], "'"])) };
            self.fail_exit(&msg);
            return;
        }
        let (f_str, inc_str, l_str) = match nums.len() {
            1 => ("1", "1", nums[0].as_str()),
            2 => (nums[0].as_str(), "1", nums[1].as_str()),
            _ => (nums[0].as_str(), nums[1].as_str(), nums[2].as_str()),
        };
        let (Some(fd), Some(id), Some(ld)) = (parse_dec(f_str), parse_dec(inc_str), parse_dec(l_str)) else {
            self.fail_exit(&help::try_help("seq", "invalid floating point argument"));
            return;
        };
        let scale = fd.scale.max(id.scale).max(ld.scale);
        let (Some(first), Some(inc), Some(last)) = (scale_up(&fd, scale), scale_up(&id, scale), scale_up(&ld, scale)) else {
            self.fail_exit(&help::try_help("seq", "number out of range"));
            return;
        };
        if inc == 0 {
            self.fail_exit(&help::try_help("seq", "invalid Zero increment value: '0'"));
            return;
        }
        if let Some(ref fmt) = self.format {
            if apply_seq_format(fmt, 0, 0).is_none() {
                self.fail_exit(&help::invalid_arg("seq", "format", fmt));
                return;
            }
        }
        let mut width = 0usize;
        if self.equal_width && self.format.is_none() {
            let w1 = format_scaled(first, scale, 0).len();
            let final_v = if (inc > 0 && first <= last) || (inc < 0 && first >= last) {
                let steps = (last - first) / inc;
                first + steps * inc
            } else {
                first
            };
            width = w1.max(format_scaled(final_v, scale, 0).len());
        }
        let mut out = String::new();
        let mut cur = first;
        let mut any = false;
        while (inc > 0 && cur <= last) || (inc < 0 && cur >= last) {
            if any { out.push_str(&self.sep) }
            if let Some(ref fmt) = self.format {
                out.push_str(&apply_seq_format(fmt, cur, scale).unwrap_or_default());
            } else {
                out.push_str(&format_scaled(cur, scale, width));
            }
            any = true;
            match cur.checked_add(inc) {
                Some(next) => cur = next,
                None => break,
            }
        }
        if any { out.push('\n') }
        let mut o = Out(&mut self.rows);
        if !out.is_empty() { o.text(STDOUT, &out) }
        o.exit(0);
    }
}
