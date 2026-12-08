use crate::dispatch::ExecIo;
use std::collections::HashMap;

// Simple arbitrary-precision fixed/scaled base-10 decimal engine using base-10 digits string/i128/Vec<u8>
// represented as (neg: bool, digits: String of '0'..'9', scale: usize) where value = (-1)^neg * digits / 10^scale.
#[derive(Clone, Debug)]
struct BigDec {
    neg: bool,
    digits: Vec<u8>, // base-10 digits 0..9, most-significant first
    scale: usize,
}

impl BigDec {
    fn zero() -> Self {
        Self { neg: false, digits: vec![0], scale: 0 }
    }
    fn from_i64(n: i64) -> Self {
        if n == 0 { return Self::zero(); }
        let neg = n < 0;
        let mag = n.unsigned_abs();
        let digits = mag.to_string().into_bytes().into_iter().map(|b| b - b'0').collect();
        Self { neg, digits, scale: 0 }
    }
    fn parse_str(s: &str, ibase: u32) -> Option<Self> {
        let s = s.trim();
        if s.is_empty() { return None; }
        let (neg, rest) = if let Some(r) = s.strip_prefix('-') { (true, r) } else if let Some(r) = s.strip_prefix('+') { (false, r) } else { (false, s) };
        if rest.is_empty() { return None; }
        let (int_s, frac_s) = rest.split_once('.').unwrap_or((rest, ""));
        if int_s.is_empty() && frac_s.is_empty() { return None; }
        if ibase == 10 {
            let mut digits = Vec::new();
            for b in int_s.bytes() {
                if !b.is_ascii_digit() { return None; }
                digits.push(b - b'0');
            }
            for b in frac_s.bytes() {
                if !b.is_ascii_digit() { return None; }
                digits.push(b - b'0');
            }
            let mut d = Self { neg, digits, scale: frac_s.len() };
            d.normalize();
            Some(d)
        } else {
            // Convert integer part + fractional part in arbitrary base 2..16
            let parse_digit = |b: u8| -> Option<u32> {
                match b {
                    b'0'..=b'9' => Some((b - b'0') as u32),
                    b'A'..=b'F' => Some((b - b'A' + 10) as u32),
                    b'a'..=b'f' => Some((b - b'a' + 10) as u32),
                    _ => None,
                }
            };
            let mut acc = Self::zero();
            let base = Self::from_i64(ibase as i64);
            for b in int_s.bytes() {
                let d = parse_digit(b)?;
                acc = acc.mul(&base).add(&Self::from_i64(d as i64));
            }
            if !frac_s.is_empty() {
                let scale = frac_s.len().max(10);
                let mut fnum = Self::zero();
                let mut fden = Self::from_i64(1);
                for b in frac_s.bytes() {
                    let d = parse_digit(b)?;
                    fnum = fnum.mul(&base).add(&Self::from_i64(d as i64));
                    fden = fden.mul(&base);
                }
                let frac = fnum.div(&fden, scale).unwrap_or_else(|_| Self::zero());
                acc = acc.add(&frac);
            }
            if neg && !acc.is_zero() { acc.neg = true; }
            acc.normalize();
            Some(acc)
        }
    }

    fn is_zero(&self) -> bool {
        self.digits.iter().all(|&d| d == 0)
    }

    fn normalize(&mut self) {
        while self.digits.len() < self.scale + 1 {
            self.digits.insert(0, 0);
        }
        while self.digits.len() > self.scale + 1 && self.digits[0] == 0 {
            self.digits.remove(0);
        }
        if self.is_zero() {
            self.neg = false;
        }
    }

    fn rescale(&self, target_scale: usize) -> Self {
        let mut c = self.clone();
        if target_scale > c.scale {
            c.digits.resize(c.digits.len() + (target_scale - c.scale), 0);
            c.scale = target_scale;
        } else if target_scale < c.scale {
            let cut = c.scale - target_scale;
            let new_len = c.digits.len().saturating_sub(cut);
            c.digits.truncate(new_len);
            c.scale = target_scale;
        }
        c.normalize();
        c
    }

    fn cmp_mag(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
        let a_trim = &a[a.iter().position(|&x| x != 0).unwrap_or(a.len().saturating_sub(1))..];
        let b_trim = &b[b.iter().position(|&x| x != 0).unwrap_or(b.len().saturating_sub(1))..];
        a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim))
    }

    fn add_mag(a: &[u8], b: &[u8]) -> Vec<u8> {
        let max_len = a.len().max(b.len());
        let mut out = vec![0u8; max_len + 1];
        let mut carry = 0u8;
        let out_len = out.len();
        for i in 0..max_len {
            let da = if i < a.len() { a[a.len() - 1 - i] } else { 0 };
            let db = if i < b.len() { b[b.len() - 1 - i] } else { 0 };
            let s = da + db + carry;
            out[out_len - 1 - i] = s % 10;
            carry = s / 10;
        }
        out[0] = carry;
        out
    }

    fn sub_mag(a: &[u8], b: &[u8]) -> Vec<u8> {
        // assumes |a| >= |b|
        let mut out = vec![0u8; a.len()];
        let mut borrow = 0i8;
        let out_len = out.len();
        for i in 0..a.len() {
            let da = a[a.len() - 1 - i] as i8 - borrow;
            let db = if i < b.len() { b[b.len() - 1 - i] as i8 } else { 0 };
            let mut diff = da - db;
            if diff < 0 {
                diff += 10;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out[out_len - 1 - i] = diff as u8;
        }
        out
    }

    fn mul_mag(a: &[u8], b: &[u8]) -> Vec<u8> {
        let mut out = vec![0u32; a.len() + b.len()];
        for (ia, &da) in a.iter().rev().enumerate() {
            for (ib, &db) in b.iter().rev().enumerate() {
                let idx = out.len() - 1 - (ia + ib);
                out[idx] += (da as u32) * (db as u32);
            }
        }
        let mut carry = 0u32;
        for d in out.iter_mut().rev() {
            let v = *d + carry;
            *d = v % 10;
            carry = v / 10;
        }
        out.into_iter().map(|d| d as u8).collect()
    }

    fn add(&self, other: &Self) -> Self {
        let sc = self.scale.max(other.scale);
        let a = self.rescale(sc);
        let b = other.rescale(sc);
        let mut res = if a.neg == b.neg {
            Self { neg: a.neg, digits: Self::add_mag(&a.digits, &b.digits), scale: sc }
        } else {
            match Self::cmp_mag(&a.digits, &b.digits) {
                std::cmp::Ordering::Greater => Self { neg: a.neg, digits: Self::sub_mag(&a.digits, &b.digits), scale: sc },
                std::cmp::Ordering::Less => Self { neg: b.neg, digits: Self::sub_mag(&b.digits, &a.digits), scale: sc },
                std::cmp::Ordering::Equal => Self::zero().rescale(sc),
            }
        };
        res.normalize();
        res
    }

    fn sub(&self, other: &Self) -> Self {
        let mut neg_other = other.clone();
        if !neg_other.is_zero() {
            neg_other.neg = !neg_other.neg;
        }
        self.add(&neg_other)
    }

    fn mul(&self, other: &Self) -> Self {
        let mut res = Self {
            neg: self.neg ^ other.neg,
            digits: Self::mul_mag(&self.digits, &other.digits),
            scale: self.scale + other.scale,
        };
        res.normalize();
        res
    }

    fn cmp_val(&self, other: &Self) -> std::cmp::Ordering {
        let d = self.sub(other);
        if d.is_zero() { std::cmp::Ordering::Equal }
        else if d.neg { std::cmp::Ordering::Less }
        else { std::cmp::Ordering::Greater }
    }

    fn div(&self, other: &Self, target_scale: usize) -> Result<Self, &'static str> {
        if other.is_zero() { return Err("divide by zero"); }
        // Normalize integer division: scale dividend by 10^(target_scale + other.scale - self.scale)
        let mut a = self.digits.clone();
        let mut b = other.digits.clone();
        if target_scale + other.scale >= self.scale {
            a.resize(a.len() + (target_scale + other.scale - self.scale), 0);
        } else {
            b.resize(b.len() + (self.scale - (target_scale + other.scale)), 0);
        }
        // Long division
        let mut q = Vec::with_capacity(a.len());
        let mut rem: Vec<u8> = vec![0];
        for &d in &a {
            rem.push(d);
            while rem.len() > 1 && rem[0] == 0 { rem.remove(0); }
            let mut qd = 0u8;
            while Self::cmp_mag(&rem, &b) != std::cmp::Ordering::Less {
                rem = Self::sub_mag(&rem, &b);
                qd += 1;
            }
            q.push(qd);
        }
        let mut res = Self { neg: self.neg ^ other.neg, digits: q, scale: target_scale };
        res.normalize();
        Ok(res)
    }

    fn rem(&self, other: &Self, scale: usize) -> Result<Self, &'static str> {
        if other.is_zero() { return Err("divide by zero"); }
        let q = self.div(other, scale)?;
        Ok(self.sub(&q.mul(other)))
    }

    fn pow_int(&self, exp: &Self, scale: usize) -> Result<Self, &'static str> {
        let ei = exp.as_i64().ok_or("exponent too large")?;
        if ei == 0 { return Ok(Self::from_i64(1)); }
        let neg_e = ei < 0;
        let mut e = ei.unsigned_abs();
        let mut base = self.clone();
        let mut acc = Self::from_i64(1);
        while e > 0 {
            if (e & 1) == 1 {
                acc = acc.mul(&base);
            }
            e >>= 1;
            if e > 0 { base = base.mul(&base); }
        }
        if neg_e {
            Self::from_i64(1).div(&acc, scale)
        } else {
            Ok(acc)
        }
    }

    fn sqrt(&self, scale: usize) -> Result<Self, &'static str> {
        if self.neg && !self.is_zero() { return Err("square root of negative number"); }
        if self.is_zero() { return Ok(Self::zero().rescale(scale)); }
        let half = Self::parse_str("0.5", 10).unwrap();
        let extra_scale = scale.max(self.scale) + 4;
        let mut x = self.clone();
        if x.cmp_val(&Self::from_i64(1)) == std::cmp::Ordering::Less { x = Self::from_i64(1); }
        for _ in 0..80 {
            let next = x.add(&self.div(&x, extra_scale)?).mul(&half).rescale(extra_scale);
            if next.sub(&x).digits.iter().all(|&d| d == 0) {
                x = next;
                break;
            }
            x = next;
        }
        Ok(x.rescale(scale))
    }

    fn as_i64(&self) -> Option<i64> {
        let int_digits = self.digits.len().saturating_sub(self.scale);
        let mut v: i128 = 0;
        for &d in &self.digits[..int_digits] {
            v = v.checked_mul(10)?.checked_add(d as i128)?;
        }
        if self.neg { v = -v; }
        i64::try_from(v).ok()
    }

    fn format_base(&self, obase: u32) -> String {
        if obase == 10 {
            let int_len = self.digits.len() - self.scale;
            let mut s = String::new();
            if self.neg && !self.is_zero() { s.push('-'); }
            for &d in &self.digits[..int_len] { s.push(char::from(b'0' + d)); }
            if self.scale > 0 {
                s.push('.');
                for &d in &self.digits[int_len..] { s.push(char::from(b'0' + d)); }
            }
            s
        } else {
            // Convert integer magnitude to base obase
            let int_len = self.digits.len() - self.scale;
            let mut mag = Self { neg: false, digits: self.digits[..int_len].to_vec(), scale: 0 };
            mag.normalize();
            let base = Self::from_i64(obase as i64);
            let mut chunks = Vec::new();
            while !mag.is_zero() {
                let q = mag.div(&base, 0).unwrap();
                let r = mag.sub(&q.mul(&base)).as_i64().unwrap_or(0);
                chunks.push(r as u32);
                mag = q;
            }
            if chunks.is_empty() { chunks.push(0); }
            let mut s = String::new();
            if self.neg && !self.is_zero() { s.push('-'); }
            if obase <= 16 {
                for &c in chunks.iter().rev() {
                    s.push(char::from(b"0123456789ABCDEF"[c as usize]));
                }
            } else {
                for (idx, &c) in chunks.iter().rev().enumerate() {
                    if idx > 0 { s.push(' '); }
                    s.push_str(&format!("{c:02}"));
                }
            }
            s
        }
    }
}

// ---------------- dc (RPN calculator) ----------------
enum DcItem {
    Num(BigDec),
    Str(String),
}

struct DcState {
    stack: Vec<DcItem>,
    regs: HashMap<String, Vec<DcItem>>,
    scale: usize,
    ibase: u32,
    obase: u32,
    out: String,
    err: String,
    quit_levels: usize,
}

impl DcState {
    fn pop_num(&mut self) -> Option<BigDec> {
        match self.stack.pop() {
            Some(DcItem::Num(n)) => Some(n),
            Some(_) => { self.err.push_str("dc: non-numeric value\n"); None }
            None => { self.err.push_str("dc: stack empty\n"); None }
        }
    }

    fn exec(&mut self, src: &str, depth: usize) {
        if depth > 64 { self.err.push_str("dc: recursion limit\n"); return; }
        let b = src.as_bytes();
        let mut i = 0;
        while i < b.len() && self.quit_levels == 0 {
            let c = b[i];
            if c.is_ascii_whitespace() { i += 1; continue; }
            if c == b'#' { while i < b.len() && b[i] != b'\n' { i += 1; } continue; }
            if c == b'[' {
                i += 1;
                let mut nest = 1usize;
                let mut s = String::new();
                while i < b.len() && nest > 0 {
                    if b[i] == b'[' { nest += 1; }
                    else if b[i] == b']' {
                        nest -= 1;
                        if nest == 0 { i += 1; break; }
                    }
                    s.push(char::from(b[i]));
                    i += 1;
                }
                self.stack.push(DcItem::Str(s));
                continue;
            }
            if c == b'_' || c.is_ascii_digit() || c == b'.' || (self.ibase > 10 && matches!(c, b'A'..=b'F')) {
                let mut num_s = String::new();
                if c == b'_' { num_s.push('-'); i += 1; }
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.' || matches!(b[i], b'A'..=b'F')) {
                    num_s.push(char::from(b[i]));
                    i += 1;
                }
                if let Some(v) = BigDec::parse_str(&num_s, self.ibase) {
                    self.stack.push(DcItem::Num(v));
                }
                continue;
            }
            i += 1;
            match c {
                b'+' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) { self.stack.push(DcItem::Num(lhs.add(&rhs))); }
                b'-' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) { self.stack.push(DcItem::Num(lhs.sub(&rhs))); }
                b'*' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) {
                    let prod = lhs.mul(&rhs);
                    let sc = lhs.scale.max(rhs.scale).max(self.scale);
                    self.stack.push(DcItem::Num(prod.rescale(sc.min(prod.scale))));
                }
                b'/' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) {
                    match lhs.div(&rhs, self.scale) {
                        Ok(q) => self.stack.push(DcItem::Num(q)),
                        Err(e) => { self.err.push_str(&format!("dc: {e}\n")); }
                    }
                }
                b'%' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) {
                    match lhs.rem(&rhs, self.scale) {
                        Ok(r) => self.stack.push(DcItem::Num(r)),
                        Err(e) => { self.err.push_str(&format!("dc: {e}\n")); }
                    }
                }
                b'^' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) {
                    match lhs.pow_int(&rhs, self.scale) {
                        Ok(p) => self.stack.push(DcItem::Num(p)),
                        Err(e) => { self.err.push_str(&format!("dc: {e}\n")); }
                    }
                }
                b'~' => if let (Some(rhs), Some(lhs)) = (self.pop_num(), self.pop_num()) {
                    if let (Ok(q), Ok(r)) = (lhs.div(&rhs, self.scale), lhs.rem(&rhs, self.scale)) {
                        self.stack.push(DcItem::Num(q));
                        self.stack.push(DcItem::Num(r));
                    }
                }
                b'v' => if let Some(x) = self.pop_num() {
                    match x.sqrt(self.scale) {
                        Ok(r) => self.stack.push(DcItem::Num(r)),
                        Err(e) => { self.err.push_str(&format!("dc: {e}\n")); }
                    }
                }
                b'p' => if let Some(top) = self.stack.last() {
                    match top {
                        DcItem::Num(n) => { self.out.push_str(&n.format_base(self.obase)); self.out.push('\n'); }
                        DcItem::Str(s) => { self.out.push_str(s); self.out.push('\n'); }
                    }
                }
                b'n' => if let Some(top) = self.stack.pop() {
                    match top {
                        DcItem::Num(n) => self.out.push_str(&n.format_base(self.obase)),
                        DcItem::Str(s) => self.out.push_str(&s),
                    }
                }
                b'P' => if let Some(top) = self.stack.pop() {
                    match top {
                        DcItem::Num(n) => if let Some(v) = n.as_i64() { self.out.push((v as u8) as char); }
                        DcItem::Str(s) => self.out.push_str(&s),
                    }
                }
                b'f' => {
                    for item in self.stack.iter().rev() {
                        match item {
                            DcItem::Num(n) => { self.out.push_str(&n.format_base(self.obase)); self.out.push('\n'); }
                            DcItem::Str(s) => { self.out.push_str(s); self.out.push('\n'); }
                        }
                    }
                }
                b'c' => self.stack.clear(),
                b'd' => if let Some(top) = self.stack.last() {
                    let dup = match top { DcItem::Num(n) => DcItem::Num(n.clone()), DcItem::Str(s) => DcItem::Str(s.clone()) };
                    self.stack.push(dup);
                }
                b'r' => {
                    let len = self.stack.len();
                    if len >= 2 { self.stack.swap(len - 1, len - 2); }
                }
                b'z' => self.stack.push(DcItem::Num(BigDec::from_i64(self.stack.len() as i64))),
                b'Z' => if let Some(top) = self.stack.pop() {
                    let len = match top { DcItem::Num(n) => n.digits.len(), DcItem::Str(s) => s.len() };
                    self.stack.push(DcItem::Num(BigDec::from_i64(len as i64)));
                }
                b'k' => if let Some(n) = self.pop_num() {
                    self.scale = n.as_i64().unwrap_or(0).max(0) as usize;
                }
                b'K' => self.stack.push(DcItem::Num(BigDec::from_i64(self.scale as i64))),
                b'i' => if let Some(n) = self.pop_num() {
                    let v = n.as_i64().unwrap_or(10);
                    if (2..=16).contains(&v) { self.ibase = v as u32; }
                }
                b'I' => self.stack.push(DcItem::Num(BigDec::from_i64(self.ibase as i64))),
                b'o' => if let Some(n) = self.pop_num() {
                    let v = n.as_i64().unwrap_or(10);
                    if v >= 2 { self.obase = v as u32; }
                }
                b'O' => self.stack.push(DcItem::Num(BigDec::from_i64(self.obase as i64))),
                b's' | b'S' if i < b.len() => {
                    let r = String::from(char::from(b[i])); i += 1;
                    if let Some(v) = self.stack.pop() {
                        let st = self.regs.entry(r).or_default();
                        if c == b's' { st.pop(); }
                        st.push(v);
                    }
                }
                b'l' | b'L' if i < b.len() => {
                    let r = String::from(char::from(b[i])); i += 1;
                    let item = if c == b'L' {
                        self.regs.get_mut(&r).and_then(|st| st.pop())
                    } else {
                        self.regs.get(&r).and_then(|st| st.last()).map(|x| match x {
                            DcItem::Num(n) => DcItem::Num(n.clone()),
                            DcItem::Str(s) => DcItem::Str(s.clone()),
                        })
                    };
                    if let Some(it) = item { self.stack.push(it); } else { self.stack.push(DcItem::Num(BigDec::zero())); }
                }
                b'x' => if let Some(top) = self.stack.pop() {
                    match top {
                        DcItem::Str(mac) => self.exec(&mac, depth + 1),
                        other => self.stack.push(other),
                    }
                }
                b'>' | b'<' | b'=' if i < b.len() => {
                    let r = String::from(char::from(b[i])); i += 1;
                    if let (Some(a), Some(bv)) = (self.pop_num(), self.pop_num()) {
                        let cmp = a.cmp_val(&bv);
                        let cond = match c {
                            b'>' => cmp == std::cmp::Ordering::Greater,
                            b'<' => cmp == std::cmp::Ordering::Less,
                            _ => cmp == std::cmp::Ordering::Equal,
                        };
                        if cond {
                            if let Some(DcItem::Str(mac)) = self.regs.get(&r).and_then(|st| st.last()).cloned() {
                                self.exec(&mac, depth + 1);
                            }
                        }
                    }
                }
                b'q' => { self.quit_levels = 2; }
                b'Q' => if let Some(n) = self.pop_num() {
                    self.quit_levels = n.as_i64().unwrap_or(1).max(1) as usize;
                }
                _ => {}
            }
        }
        if self.quit_levels > 0 && depth > 0 {
            self.quit_levels -= 1;
        }
    }
}

// Required for DcItem clone when cloned in `b'>'`
impl Clone for DcItem {
    fn clone(&self) -> Self {
        match self {
            DcItem::Num(n) => DcItem::Num(n.clone()),
            DcItem::Str(s) => DcItem::Str(s.clone()),
        }
    }
}

enum DcSrc {
    Expr(String),
    File(String),
}

pub async fn run_dc(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut srcs: Vec<DcSrc> = Vec::new();
    let mut i = 0;
    let mut opts_done = false;
    while i < args.len() {
        let a = &args[i];
        if !opts_done && a == "--" { opts_done = true; i += 1; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("dc").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            if a == "--expression" {
                i += 1;
                let Some(e) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("dc", "--expression").as_bytes()).await;
                    return 1;
                };
                srcs.push(DcSrc::Expr(e.clone()));
            } else if let Some(e) = a.strip_prefix("--expression=") {
                srcs.push(DcSrc::Expr(String::from(e)));
            } else if a == "--file" {
                i += 1;
                let Some(f) = args.get(i) else {
                    let _ = ctx.write_stderr(prontobox::help::missing_arg("dc", "--file").as_bytes()).await;
                    return 1;
                };
                srcs.push(DcSrc::File(f.clone()));
            } else if let Some(f) = a.strip_prefix("--file=") {
                srcs.push(DcSrc::File(String::from(f)));
            } else {
                let _ = ctx.write_stderr(prontobox::help::invalid_opt("dc", a).as_bytes()).await;
                return 1;
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            let mut chars = a[1..].chars();
            while let Some(c) = chars.next() {
                match c {
                    'e' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(e) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("dc", "-e").as_bytes()).await;
                                return 1;
                            };
                            e.clone()
                        };
                        srcs.push(DcSrc::Expr(val));
                        break;
                    }
                    'f' => {
                        let rest: String = chars.collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            let Some(f) = args.get(i) else {
                                let _ = ctx.write_stderr(prontobox::help::missing_arg("dc", "-f").as_bytes()).await;
                                return 1;
                            };
                            f.clone()
                        };
                        srcs.push(DcSrc::File(val));
                        break;
                    }
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("dc", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            srcs.push(DcSrc::File(a.clone()));
        }
        i += 1;
    }

    let mut st = DcState {
        stack: Vec::new(), regs: HashMap::new(), scale: 0, ibase: 10, obase: 10,
        out: String::new(), err: String::new(), quit_levels: 0,
    };
    if srcs.is_empty() {
        match ctx.read_stdin_all().await {
            Ok(b) => st.exec(&String::from_utf8_lossy(&b), 0),
            Err(e) => st.err.push_str(&format!("dc: {e}\n")),
        }
    } else {
        for src in srcs {
            if st.quit_levels > 0 || !st.err.is_empty() { break; }
            match src {
                DcSrc::Expr(e) => st.exec(&e, 0),
                DcSrc::File(f) => {
                    let res = if f == "-" { ctx.read_stdin_all().await } else { ctx.read_file(&f).await };
                    match res {
                        Ok(b) => st.exec(&String::from_utf8_lossy(&b), 0),
                        Err(e) => { st.err.push_str(&format!("dc: {f}: {e}\n")); }
                    }
                }
            }
        }
    }
    if !st.err.is_empty() { let _ = ctx.write_stderr(st.err.as_bytes()).await; return 1; }
    if !st.out.is_empty() { let _ = ctx.write_stdout(st.out.as_bytes()).await; }
    0
}

// ---------------- bc (arbitrary-precision calculator language) ----------------
#[derive(Clone, Debug)]
enum BcTok {
    Num(String), Str(String), Ident(String),
    Plus, Minus, Star, Slash, Percent, Caret,
    PlusPlus, MinusMinus, Assign, PlusEq, MinusEq, StarEq, SlashEq, PctEq,
    Eq, Ne, Lt, Le, Gt, Ge, And, Or, Bang,
    LParen, RParen, LBrace, RBrace, LBrack, RBrack, Comma, Semi, Newline,
    KwIf, KwElse, KwWhile, KwFor, KwBreak, KwContinue, KwDefine, KwReturn, KwPrint, KwQuit, KwAuto,
    Eof,
}

fn lex_bc(src: &str) -> Result<Vec<BcTok>, String> {
    let cs: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < cs.len() {
        let c = cs[i];
        if matches!(c, ' ' | '\t' | '\r') { i += 1; continue; }
        if c == '\\' && i + 1 < cs.len() && cs[i + 1] == '\n' { i += 2; continue; }
        if c == '/' && i + 1 < cs.len() && cs[i + 1] == '*' {
            i += 2;
            while i + 1 < cs.len() && !(cs[i] == '*' && cs[i + 1] == '/') { i += 1; }
            if i + 1 < cs.len() { i += 2; }
            continue;
        }
        if c == '#' { while i < cs.len() && cs[i] != '\n' { i += 1; } continue; }
        if c == '\n' { out.push(BcTok::Newline); i += 1; continue; }
        if c == '"' {
            i += 1;
            let mut s = String::new();
            while i < cs.len() && cs[i] != '"' { s.push(cs[i]); i += 1; }
            if i < cs.len() { i += 1; }
            out.push(BcTok::Str(s));
            continue;
        }
        if c.is_ascii_digit() || c == '.' || c.is_ascii_uppercase() {
            // Note: uppercase A..F could be hex digits in bc!
            if c.is_ascii_uppercase() && !(i + 1 < cs.len() && (cs[i + 1].is_ascii_alphanumeric() || cs[i + 1] == '_' || cs[i + 1] == '(')) {
                let mut s = String::new();
                while i < cs.len() && (cs[i].is_ascii_digit() || matches!(cs[i], 'A'..='F' | '.')) {
                    s.push(cs[i]); i += 1;
                }
                out.push(BcTok::Num(s));
                continue;
            }
            if c.is_ascii_digit() || c == '.' {
                let mut s = String::new();
                while i < cs.len() && (cs[i].is_ascii_digit() || matches!(cs[i], 'A'..='F' | '.')) {
                    s.push(cs[i]); i += 1;
                }
                out.push(BcTok::Num(s));
                continue;
            }
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut w = String::new();
            while i < cs.len() && (cs[i].is_ascii_lowercase() || cs[i].is_ascii_digit() || cs[i] == '_') {
                w.push(cs[i]); i += 1;
            }
            let t = match w.as_str() {
                "if" => BcTok::KwIf, "else" => BcTok::KwElse, "while" => BcTok::KwWhile,
                "for" => BcTok::KwFor, "break" => BcTok::KwBreak, "continue" => BcTok::KwContinue,
                "define" => BcTok::KwDefine, "return" => BcTok::KwReturn, "print" => BcTok::KwPrint,
                "quit" => BcTok::KwQuit, "auto" => BcTok::KwAuto,
                _ => BcTok::Ident(w),
            };
            out.push(t);
            continue;
        }
        let two = if i + 1 < cs.len() { Some((c, cs[i + 1])) } else { None };
        let m2 = match two {
            Some(('+', '+')) => Some(BcTok::PlusPlus), Some(('-', '-')) => Some(BcTok::MinusMinus),
            Some(('=', '=')) => Some(BcTok::Eq), Some(('!', '=')) => Some(BcTok::Ne),
            Some(('<', '=')) => Some(BcTok::Le), Some(('>', '=')) => Some(BcTok::Ge),
            Some(('+', '=')) => Some(BcTok::PlusEq), Some(('-', '=')) => Some(BcTok::MinusEq),
            Some(('*', '=')) => Some(BcTok::StarEq), Some(('/', '=')) => Some(BcTok::SlashEq),
            Some(('%', '=')) => Some(BcTok::PctEq), Some(('&', '&')) => Some(BcTok::And),
            Some(('|', '|')) => Some(BcTok::Or),
            _ => None,
        };
        if let Some(t) = m2 { out.push(t); i += 2; continue; }
        let t = match c {
            '+' => BcTok::Plus, '-' => BcTok::Minus, '*' => BcTok::Star, '/' => BcTok::Slash,
            '%' => BcTok::Percent, '^' => BcTok::Caret, '=' => BcTok::Assign, '<' => BcTok::Lt,
            '>' => BcTok::Gt, '!' => BcTok::Bang, '(' => BcTok::LParen, ')' => BcTok::RParen,
            '{' => BcTok::LBrace, '}' => BcTok::RBrace, '[' => BcTok::LBrack, ']' => BcTok::RBrack,
            ',' => BcTok::Comma, ';' => BcTok::Semi,
            o => return Err(format!("bc: unexpected char '{o}'")),
        };
        out.push(t);
        i += 1;
    }
    out.push(BcTok::Eof);
    Ok(out)
}

#[derive(Clone)]
enum BcExpr {
    Num(String),
    Var(String),
    Arr(String, Box<BcExpr>),
    Assign(String, Option<Box<BcExpr>>, &'static str, Box<BcExpr>),
    IncDec(String, bool, bool),
    UnaryMinus(Box<BcExpr>),
    Not(Box<BcExpr>),
    Bin(&'static str, Box<BcExpr>, Box<BcExpr>),
    Call(String, Vec<BcExpr>),
}

#[derive(Clone)]
enum BcStmt {
    Block(Vec<BcStmt>),
    Expr { e: BcExpr, top_level: bool },
    Str(String),
    Print(Vec<BcExpr>),
    If(BcExpr, Box<BcStmt>, Option<Box<BcStmt>>),
    While(BcExpr, Box<BcStmt>),
    For(Option<BcExpr>, Option<BcExpr>, Option<BcExpr>, Box<BcStmt>),
    Define(String, Vec<String>, Vec<String>, Box<BcStmt>),
    Return(Option<BcExpr>),
    Break,
    Continue,
    Quit,
}

struct BcParser { toks: Vec<BcTok>, pos: usize }
impl BcParser {
    fn peek(&self) -> &BcTok { &self.toks[self.pos] }
    fn next(&mut self) -> BcTok {
        let t = self.toks[self.pos].clone();
        if self.pos + 1 < self.toks.len() { self.pos += 1; }
        t
    }
    fn skip_nl(&mut self) { while matches!(self.peek(), BcTok::Newline) { self.next(); } }
    fn skip_sep(&mut self) { while matches!(self.peek(), BcTok::Newline | BcTok::Semi) { self.next(); } }

    fn parse_program(&mut self) -> Result<Vec<BcStmt>, String> {
        let mut out = Vec::new();
        loop {
            self.skip_sep();
            if matches!(self.peek(), BcTok::Eof) { break; }
            out.push(self.parse_stmt(true)?);
        }
        Ok(out)
    }

    fn parse_stmt(&mut self, top: bool) -> Result<BcStmt, String> {
        self.skip_nl();
        match self.peek().clone() {
            BcTok::LBrace => {
                self.next();
                let mut v = Vec::new();
                loop {
                    self.skip_sep();
                    if matches!(self.peek(), BcTok::RBrace) { self.next(); break; }
                    if matches!(self.peek(), BcTok::Eof) { return Err(String::from("bc: unclosed '{'")); }
                    v.push(self.parse_stmt(false)?);
                }
                Ok(BcStmt::Block(v))
            }
            BcTok::Str(s) => { self.next(); Ok(BcStmt::Str(s)) }
            BcTok::KwQuit => { self.next(); Ok(BcStmt::Quit) }
            BcTok::KwBreak => { self.next(); Ok(BcStmt::Break) }
            BcTok::KwContinue => { self.next(); Ok(BcStmt::Continue) }
            BcTok::KwReturn => {
                self.next();
                let e = if matches!(self.peek(), BcTok::Newline | BcTok::Semi | BcTok::RBrace | BcTok::Eof) { None }
                        else { Some(self.parse_expr()?) };
                Ok(BcStmt::Return(e))
            }
            BcTok::KwPrint => {
                self.next();
                let mut v = Vec::new();
                loop {
                    v.push(self.parse_expr()?);
                    if matches!(self.peek(), BcTok::Comma) { self.next(); } else { break; }
                }
                Ok(BcStmt::Print(v))
            }
            BcTok::KwIf => {
                self.next(); self.next(); // '('
                let cond = self.parse_expr()?;
                self.next(); // ')'
                self.skip_nl();
                let tb = Box::new(self.parse_stmt(false)?);
                let sav = self.pos;
                self.skip_sep();
                let eb = if matches!(self.peek(), BcTok::KwElse) {
                    self.next(); self.skip_nl();
                    Some(Box::new(self.parse_stmt(false)?))
                } else { self.pos = sav; None };
                Ok(BcStmt::If(cond, tb, eb))
            }
            BcTok::KwWhile => {
                self.next(); self.next();
                let cond = self.parse_expr()?;
                self.next(); self.skip_nl();
                Ok(BcStmt::While(cond, Box::new(self.parse_stmt(false)?)))
            }
            BcTok::KwFor => {
                self.next(); self.next();
                let init = if matches!(self.peek(), BcTok::Semi) { None } else { Some(self.parse_expr()?) };
                self.next();
                let cond = if matches!(self.peek(), BcTok::Semi) { None } else { Some(self.parse_expr()?) };
                self.next();
                let step = if matches!(self.peek(), BcTok::RParen) { None } else { Some(self.parse_expr()?) };
                self.next(); self.skip_nl();
                Ok(BcStmt::For(init, cond, step, Box::new(self.parse_stmt(false)?)))
            }
            BcTok::KwDefine => {
                self.next();
                let BcTok::Ident(name) = self.next() else { return Err(String::from("bc: fn name")); };
                self.next(); // '('
                let mut params = Vec::new();
                while !matches!(self.peek(), BcTok::RParen) {
                    if let BcTok::Ident(p) = self.next() { params.push(p); }
                    if matches!(self.peek(), BcTok::Comma) { self.next(); } else { break; }
                }
                self.next(); // ')'
                self.skip_nl();
                self.next(); // '{'
                self.skip_sep();
                let mut autos = Vec::new();
                if matches!(self.peek(), BcTok::KwAuto) {
                    self.next();
                    while let BcTok::Ident(a) = self.peek().clone() {
                        self.next();
                        autos.push(a);
                        if matches!(self.peek(), BcTok::Comma) { self.next(); } else { break; }
                    }
                    self.skip_sep();
                }
                let mut stmts = Vec::new();
                while !matches!(self.peek(), BcTok::RBrace | BcTok::Eof) {
                    stmts.push(self.parse_stmt(false)?);
                    self.skip_sep();
                }
                if matches!(self.peek(), BcTok::RBrace) { self.next(); }
                Ok(BcStmt::Define(name, params, autos, Box::new(BcStmt::Block(stmts))))
            }
            _ => Ok(BcStmt::Expr { e: self.parse_expr()?, top_level: top }),
        }
    }

    fn parse_expr(&mut self) -> Result<BcExpr, String> {
        let lhs = self.parse_or()?;
        let op = match self.peek() {
            BcTok::Assign => Some("="), BcTok::PlusEq => Some("+="), BcTok::MinusEq => Some("-="),
            BcTok::StarEq => Some("*="), BcTok::SlashEq => Some("/="), BcTok::PctEq => Some("%="),
            _ => None,
        };
        if let Some(op) = op {
            self.next();
            let rhs = self.parse_expr()?;
            match lhs {
                BcExpr::Var(n) => return Ok(BcExpr::Assign(n, None, op, Box::new(rhs))),
                BcExpr::Arr(n, idx) => return Ok(BcExpr::Assign(n, Some(idx), op, Box::new(rhs))),
                _ => return Err(String::from("bc: invalid assignment target")),
            }
        }
        Ok(lhs)
    }

    fn parse_or(&mut self) -> Result<BcExpr, String> {
        let mut e = self.parse_and()?;
        while matches!(self.peek(), BcTok::Or) { self.next(); e = BcExpr::Bin("||", Box::new(e), Box::new(self.parse_and()?)); }
        Ok(e)
    }
    fn parse_and(&mut self) -> Result<BcExpr, String> {
        let mut e = self.parse_cmp()?;
        while matches!(self.peek(), BcTok::And) { self.next(); e = BcExpr::Bin("&&", Box::new(e), Box::new(self.parse_cmp()?)); }
        Ok(e)
    }
    fn parse_cmp(&mut self) -> Result<BcExpr, String> {
        let mut e = self.parse_add()?;
        while let Some(op) = match self.peek() {
            BcTok::Eq => Some("=="), BcTok::Ne => Some("!="), BcTok::Lt => Some("<"),
            BcTok::Le => Some("<="), BcTok::Gt => Some(">"), BcTok::Ge => Some(">="), _ => None
        } {
            self.next();
            e = BcExpr::Bin(op, Box::new(e), Box::new(self.parse_add()?));
        }
        Ok(e)
    }
    fn parse_add(&mut self) -> Result<BcExpr, String> {
        let mut e = self.parse_mul()?;
        while let Some(op) = match self.peek() { BcTok::Plus => Some("+"), BcTok::Minus => Some("-"), _ => None } {
            self.next();
            e = BcExpr::Bin(op, Box::new(e), Box::new(self.parse_mul()?));
        }
        Ok(e)
    }
    fn parse_mul(&mut self) -> Result<BcExpr, String> {
        let mut e = self.parse_pow()?;
        while let Some(op) = match self.peek() { BcTok::Star => Some("*"), BcTok::Slash => Some("/"), BcTok::Percent => Some("%"), _ => None } {
            self.next();
            e = BcExpr::Bin(op, Box::new(e), Box::new(self.parse_pow()?));
        }
        Ok(e)
    }
    fn parse_pow(&mut self) -> Result<BcExpr, String> {
        let e = self.parse_unary()?;
        if matches!(self.peek(), BcTok::Caret) { self.next(); return Ok(BcExpr::Bin("^", Box::new(e), Box::new(self.parse_pow()?))); }
        Ok(e)
    }
    fn parse_unary(&mut self) -> Result<BcExpr, String> {
        match self.peek().clone() {
            BcTok::Minus => { self.next(); Ok(BcExpr::UnaryMinus(Box::new(self.parse_unary()?))) }
            BcTok::Bang => { self.next(); Ok(BcExpr::Not(Box::new(self.parse_unary()?))) }
            BcTok::PlusPlus => {
                self.next();
                if let BcTok::Ident(n) = self.next() { Ok(BcExpr::IncDec(n, true, true)) } else { Err(String::from("bc: bad ++")) }
            }
            BcTok::MinusMinus => {
                self.next();
                if let BcTok::Ident(n) = self.next() { Ok(BcExpr::IncDec(n, false, true)) } else { Err(String::from("bc: bad --")) }
            }
            _ => self.parse_primary(),
        }
    }
    fn parse_primary(&mut self) -> Result<BcExpr, String> {
        match self.next() {
            BcTok::Num(s) => Ok(BcExpr::Num(s)),
            BcTok::LParen => { let e = self.parse_expr()?; self.next(); Ok(e) }
            BcTok::Ident(n) => {
                if matches!(self.peek(), BcTok::LParen) {
                    self.next();
                    let mut args = Vec::new();
                    while !matches!(self.peek(), BcTok::RParen | BcTok::Eof) {
                        args.push(self.parse_expr()?);
                        if matches!(self.peek(), BcTok::Comma) { self.next(); } else { break; }
                    }
                    if matches!(self.peek(), BcTok::RParen) { self.next(); }
                    Ok(BcExpr::Call(n, args))
                } else if matches!(self.peek(), BcTok::LBrack) {
                    self.next();
                    let idx = self.parse_expr()?;
                    if matches!(self.peek(), BcTok::RBrack) { self.next(); }
                    Ok(BcExpr::Arr(n, Box::new(idx)))
                } else if matches!(self.peek(), BcTok::PlusPlus) {
                    self.next();
                    Ok(BcExpr::IncDec(n, true, false))
                } else if matches!(self.peek(), BcTok::MinusMinus) {
                    self.next();
                    Ok(BcExpr::IncDec(n, false, false))
                } else {
                    Ok(BcExpr::Var(n))
                }
            }
            o => Err(format!("bc: unexpected {o:?}")),
        }
    }
}

struct BcVm {
    vars: HashMap<String, BigDec>,
    arrays: HashMap<String, HashMap<i64, BigDec>>,
    funcs: HashMap<String, (Vec<String>, Vec<String>, BcStmt)>,
    scale: usize,
    ibase: u32,
    obase: u32,
    last: BigDec,
    out: String,
}

enum BcFlow { None, Break, Continue, Return(BigDec), Quit }

impl BcVm {
    fn get_var(&self, n: &str) -> BigDec {
        match n {
            "scale" => BigDec::from_i64(self.scale as i64),
            "ibase" => BigDec::from_i64(self.ibase as i64),
            "obase" => BigDec::from_i64(self.obase as i64),
            "last" | "." => self.last.clone(),
            _ => self.vars.get(n).cloned().unwrap_or_else(BigDec::zero),
        }
    }
    fn set_var(&mut self, n: &str, v: BigDec) {
        match n {
            "scale" => self.scale = v.as_i64().unwrap_or(0).max(0) as usize,
            "ibase" => { let b = v.as_i64().unwrap_or(10); if (2..=16).contains(&b) { self.ibase = b as u32; } }
            "obase" => { let b = v.as_i64().unwrap_or(10); if b >= 2 { self.obase = b as u32; } }
            _ => { self.vars.insert(String::from(n), v); }
        }
    }

    fn eval(&mut self, e: &BcExpr) -> Result<BigDec, String> {
        match e {
            BcExpr::Num(s) => BigDec::parse_str(s, self.ibase).ok_or_else(|| format!("bc: bad num {s}")),
            BcExpr::Var(n) => Ok(self.get_var(n)),
            BcExpr::Arr(n, ie) => {
                let idx = self.eval(ie)?.as_i64().unwrap_or(0);
                Ok(self.arrays.get(n).and_then(|m| m.get(&idx)).cloned().unwrap_or_else(BigDec::zero))
            }
            BcExpr::UnaryMinus(x) => Ok(BigDec::zero().sub(&self.eval(x)?)),
            BcExpr::Not(x) => Ok(BigDec::from_i64(if self.eval(x)?.is_zero() { 1 } else { 0 })),
            BcExpr::IncDec(n, inc, pre) => {
                let old = self.get_var(n);
                let new = if *inc { old.add(&BigDec::from_i64(1)) } else { old.sub(&BigDec::from_i64(1)) };
                self.set_var(n, new.clone());
                Ok(if *pre { new } else { old })
            }
            BcExpr::Assign(n, opt_idx, op, rhs) => {
                let rv = self.eval(rhs)?;
                let cur = match opt_idx {
                    Some(ie) => {
                        let i = self.eval(ie)?.as_i64().unwrap_or(0);
                        self.arrays.get(n).and_then(|m| m.get(&i)).cloned().unwrap_or_else(BigDec::zero)
                    }
                    None => self.get_var(n),
                };
                let val = match *op {
                    "=" => rv,
                    "+=" => cur.add(&rv),
                    "-=" => cur.sub(&rv),
                    "*=" => cur.mul(&rv),
                    "/=" => cur.div(&rv, self.scale).map_err(String::from)?,
                    "%=" => cur.rem(&rv, self.scale).map_err(String::from)?,
                    _ => unreachable!(),
                };
                if let Some(ie) = opt_idx {
                    let i = self.eval(ie)?.as_i64().unwrap_or(0);
                    self.arrays.entry(n.clone()).or_default().insert(i, val.clone());
                } else {
                    self.set_var(n, val.clone());
                }
                Ok(val)
            }
            BcExpr::Bin(op, l, r) => {
                let a = self.eval(l)?;
                let b = self.eval(r)?;
                match *op {
                    "+" => Ok(a.add(&b)),
                    "-" => Ok(a.sub(&b)),
                    "*" => {
                        let p = a.mul(&b);
                        let sc = a.scale.max(b.scale).max(self.scale);
                        Ok(p.rescale(sc.min(p.scale)))
                    }
                    "/" => a.div(&b, self.scale).map_err(String::from),
                    "%" => a.rem(&b, self.scale).map_err(String::from),
                    "^" => a.pow_int(&b, self.scale).map_err(String::from),
                    "==" => Ok(BigDec::from_i64(if a.cmp_val(&b) == std::cmp::Ordering::Equal { 1 } else { 0 })),
                    "!=" => Ok(BigDec::from_i64(if a.cmp_val(&b) != std::cmp::Ordering::Equal { 1 } else { 0 })),
                    "<" => Ok(BigDec::from_i64(if a.cmp_val(&b) == std::cmp::Ordering::Less { 1 } else { 0 })),
                    "<=" => Ok(BigDec::from_i64(if a.cmp_val(&b) != std::cmp::Ordering::Greater { 1 } else { 0 })),
                    ">" => Ok(BigDec::from_i64(if a.cmp_val(&b) == std::cmp::Ordering::Greater { 1 } else { 0 })),
                    ">=" => Ok(BigDec::from_i64(if a.cmp_val(&b) != std::cmp::Ordering::Less { 1 } else { 0 })),
                    "&&" => Ok(BigDec::from_i64(if !a.is_zero() && !b.is_zero() { 1 } else { 0 })),
                    "||" => Ok(BigDec::from_i64(if !a.is_zero() || !b.is_zero() { 1 } else { 0 })),
                    _ => unreachable!(),
                }
            }
            BcExpr::Call(n, args) => {
                match n.as_str() {
                    "sqrt" => self.eval(&args[0])?.sqrt(self.scale).map_err(String::from),
                    "length" => {
                        let v = self.eval(&args[0])?;
                        Ok(BigDec::from_i64(v.digits.len() as i64))
                    }
                    "scale" => Ok(BigDec::from_i64(self.eval(&args[0])?.scale as i64)),
                    "s" | "c" | "l" | "e" | "a" => {
                        let x = self.eval(&args[0])?.format_base(10).parse::<f64>().unwrap_or(0.0);
                        let res = match n.as_str() { "s" => x.sin(), "c" => x.cos(), "l" => x.ln(), "e" => x.exp(), _ => x.atan() };
                        Ok(BigDec::parse_str(&format!("{val:.prec$}", val = res, prec = self.scale), 10).unwrap_or_else(BigDec::zero))
                    }
                    _ => {
                        let Some((params, autos, body)) = self.funcs.get(n).cloned() else {
                            return Err(format!("bc: undefined function {n}"));
                        };
                        let mut vals = Vec::new();
                        for a in args { vals.push(self.eval(a)?); }
                        let mut saved = HashMap::new();
                        for k in params.iter().chain(autos.iter()) {
                            saved.insert(k.clone(), self.vars.get(k).cloned());
                        }
                        for (idx, p) in params.iter().enumerate() {
                            self.vars.insert(p.clone(), vals.get(idx).cloned().unwrap_or_else(BigDec::zero));
                        }
                        for a in &autos { self.vars.insert(a.clone(), BigDec::zero()); }
                        let flow = self.exec_stmt(&body)?;
                        for (k, old) in saved {
                            if let Some(ov) = old { self.vars.insert(k, ov); } else { self.vars.remove(&k); }
                        }
                        match flow { BcFlow::Return(v) => Ok(v), _ => Ok(BigDec::zero()) }
                    }
                }
            }
        }
    }

    fn exec_stmt(&mut self, s: &BcStmt) -> Result<BcFlow, String> {
        match s {
            BcStmt::Block(list) => {
                for st in list {
                    let f = self.exec_stmt(st)?;
                    if !matches!(f, BcFlow::None) { return Ok(f); }
                }
                Ok(BcFlow::None)
            }
            BcStmt::Expr { e, top_level } => {
                let is_assign = matches!(e, BcExpr::Assign(_, _, _, _) | BcExpr::IncDec(_, _, _));
                let v = self.eval(e)?;
                self.last = v.clone();
                if *top_level && !is_assign {
                    self.out.push_str(&v.format_base(self.obase));
                    self.out.push('\n');
                }
                Ok(BcFlow::None)
            }
            BcStmt::Str(t) => { self.out.push_str(t); Ok(BcFlow::None) }
            BcStmt::Print(list) => {
                for x in list {
                    let v = self.eval(x)?;
                    self.out.push_str(&v.format_base(self.obase));
                }
                Ok(BcFlow::None)
            }
            BcStmt::Quit => Ok(BcFlow::Quit),
            BcStmt::Break => Ok(BcFlow::Break),
            BcStmt::Continue => Ok(BcFlow::Continue),
            BcStmt::Return(opt) => {
                let v = match opt { Some(e) => self.eval(e)?, None => BigDec::zero() };
                Ok(BcFlow::Return(v))
            }
            BcStmt::Define(n, p, a, body) => { self.funcs.insert(n.clone(), (p.clone(), a.clone(), (**body).clone())); Ok(BcFlow::None) }
            BcStmt::If(c, tb, eb) => {
                if !self.eval(c)?.is_zero() { self.exec_stmt(tb) }
                else if let Some(b) = eb { self.exec_stmt(b) }
                else { Ok(BcFlow::None) }
            }
            BcStmt::While(c, body) => {
                while !self.eval(c)?.is_zero() {
                    match self.exec_stmt(body)? {
                        BcFlow::Break => break,
                        BcFlow::Continue | BcFlow::None => {}
                        other => return Ok(other),
                    }
                }
                Ok(BcFlow::None)
            }
            BcStmt::For(init, cond, step, body) => {
                if let Some(ie) = init { let _ = self.eval(ie)?; }
                loop {
                    if let Some(ce) = cond { if self.eval(ce)?.is_zero() { break; } }
                    match self.exec_stmt(body)? {
                        BcFlow::Break => break,
                        BcFlow::Continue | BcFlow::None => {}
                        other => return Ok(other),
                    }
                    if let Some(se) = step { let _ = self.eval(se)?; }
                }
                Ok(BcFlow::None)
            }
        }
    }
}

pub async fn run_bc(ctx: &dyn ExecIo, args: &[String]) -> u8 {
    let mut mathlib = false;
    let mut files = Vec::new();
    let mut opts_done = false;
    for a in args {
        if !opts_done && a == "--" { opts_done = true; continue; }
        if !opts_done && a == "--help" {
            let _ = ctx.write_stdout(prontobox::help::full_help("bc").unwrap_or_default().as_bytes()).await;
            return 0;
        }
        if !opts_done && a.starts_with("--") {
            match a.as_str() {
                "--mathlib" => mathlib = true,
                "--quiet" | "--standard" | "--warn" => {}
                _ => {
                    let _ = ctx.write_stderr(prontobox::help::invalid_opt("bc", a).as_bytes()).await;
                    return 1;
                }
            }
        } else if !opts_done && a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'l' => mathlib = true,
                    'q' | 's' | 'w' => {}
                    _ => {
                        let _ = ctx.write_stderr(prontobox::help::invalid_short("bc", c).as_bytes()).await;
                        return 1;
                    }
                }
            }
        } else {
            files.push(a.clone());
        }
    }

    let mut src = String::new();
    if files.is_empty() {
        match ctx.read_stdin_all().await {
            Ok(b) => src.push_str(&String::from_utf8_lossy(&b)),
            Err(e) => { let _ = ctx.write_stderr(format!("bc: {e}\n").as_bytes()).await; return 1; }
        }
    } else {
        for f in files {
            let res = if f == "-" { ctx.read_stdin_all().await } else { ctx.read_file(&f).await };
            match res {
                Ok(b) => { src.push_str(&String::from_utf8_lossy(&b)); src.push('\n'); }
                Err(e) => { let _ = ctx.write_stderr(format!("bc: {f}: {e}\n").as_bytes()).await; return 1; }
            }
        }
    }

    let toks = match lex_bc(&src) {
        Ok(t) => t,
        Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 1; }
    };
    let mut parser = BcParser { toks, pos: 0 };
    let stmts = match parser.parse_program() {
        Ok(s) => s,
        Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 1; }
    };
    let mut vm = BcVm {
        vars: HashMap::new(), arrays: HashMap::new(), funcs: HashMap::new(),
        scale: if mathlib { 20 } else { 0 }, ibase: 10, obase: 10,
        last: BigDec::zero(), out: String::new(),
    };
    for st in &stmts {
        match vm.exec_stmt(st) {
            Ok(BcFlow::Quit) => break,
            Ok(_) => {}
            Err(e) => { let _ = ctx.write_stderr(format!("{e}\n").as_bytes()).await; return 1; }
        }
    }
    if !vm.out.is_empty() {
        let _ = ctx.write_stdout(vm.out.as_bytes()).await;
    }
    0
}
