//! sleep and usleep: ticker-driven statechart delays (`after: wait`).
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, Out, STDERR, STDOUT};

const NAMES: &[&str] = &["failed", "parse", "finish"];

/// Parses `<num>[.<frac>][s|m|h|d]` or `inf`/`infinity` into milliseconds.
pub fn parse_duration_ms(raw: &str) -> Option<u64> {
    if raw.is_empty() || raw.starts_with('-') {
        return None;
    }
    if raw.eq_ignore_ascii_case("inf") || raw.eq_ignore_ascii_case("infinity") {
        return Some(u64::MAX / 8);
    }
    let bytes = raw.as_bytes();
    let (num_str, mult_ms): (&str, u128) = match bytes[bytes.len() - 1] {
        b's' => (&raw[..raw.len() - 1], 1_000),
        b'm' => (&raw[..raw.len() - 1], 60_000),
        b'h' => (&raw[..raw.len() - 1], 3_600_000),
        b'd' => (&raw[..raw.len() - 1], 86_400_000),
        c if c.is_ascii_digit() || c == b'.' => (raw, 1_000),
        _ => return None,
    };
    if num_str.is_empty() || num_str == "." {
        return None;
    }
    let (whole_s, frac_s) = match num_str.find('.') {
        Some(dot) => (&num_str[..dot], &num_str[dot + 1..]),
        None => (num_str, ""),
    };
    if !whole_s.bytes().all(|b| b.is_ascii_digit()) || !frac_s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut whole: u128 = 0;
    for b in whole_s.bytes() {
        whole = whole.checked_mul(10)?.checked_add((b - b'0') as u128)?;
    }
    let mut frac_scaled: u128 = 0;
    let mut scale: u128 = 1;
    for b in frac_s.bytes().take(9) {
        frac_scaled = frac_scaled * 10 + (b - b'0') as u128;
        scale *= 10;
    }
    let has_tail_nonzero = frac_s.bytes().skip(9).any(|b| b != b'0');
    let whole_ms = whole.checked_mul(mult_ms)?;
    let num = frac_scaled.checked_mul(mult_ms)?;
    let mut frac_ms = num / scale;
    if (num % scale != 0) || has_tail_nonzero {
        frac_ms += 1;
    }
    let total = whole_ms.checked_add(frac_ms)?;
    Some(u64::try_from(total).unwrap_or(u64::MAX / 8))
}

#[derive(Default)]
pub struct SleepCmd {
    microseconds: bool,
    help_shown: bool,
    delay_ms: u64,
    err: Option<String>,
    rows: Vec<u8>,
}

impl SleepCmd {
    pub fn sleep() -> Self {
        Self { microseconds: false, ..Self::default() }
    }
    pub fn usleep() -> Self {
        Self { microseconds: true, ..Self::default() }
    }
}

impl Rules for SleepCmd {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn delay_ms(&mut self, field: &str) -> u64 {
        if field == "delay_ms" { self.delay_ms } else { 0 }
    }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "failed" => self.err.is_some() || self.help_shown,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "parse" => {
                let raw_args = args(event.data);
                let who = if self.microseconds { "usleep" } else { "sleep" };
                let mut opts_done = false;
                let mut operands = Vec::new();
                for a in raw_args {
                    if !opts_done && a == "--" {
                        opts_done = true;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help(who) {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.help_shown = true;
                        return;
                    }
                    if !opts_done && a.starts_with('-') && a.len() > 1 {
                        self.err = Some(help::invalid_opt(who, &a));
                        return;
                    }
                    operands.push(a);
                }
                if operands.is_empty() {
                    self.err = Some(help::missing_operand(who));
                    return;
                }
                if self.microseconds {
                    if operands.len() > 1 {
                        self.err = Some(help::try_help("usleep", "extra operand"));
                        return;
                    }
                    match crate::common::parse_u64(&operands[0]) {
                        Some(0) => self.delay_ms = 0,
                        Some(us) => self.delay_ms = us.saturating_add(999) / 1000,
                        None => {
                            self.err = Some(help::invalid_arg("usleep", "time interval", &operands[0]));
                        }
                    }
                } else {
                    let mut total: u64 = 0;
                    for a in &operands {
                        match parse_duration_ms(a) {
                            Some(ms) => total = total.saturating_add(ms),
                            None => {
                                self.err = Some(help::invalid_arg("sleep", "time interval", a));
                                return;
                            }
                        }
                    }
                    self.delay_ms = total;
                }
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                if self.help_shown {
                    out.exit(0);
                } else if let Some(msg) = &self.err {
                    out.text(STDERR, msg);
                    out.exit(1);
                } else {
                    out.exit(0);
                }
            }
            _ => unreachable!(),
        }
    }
}
