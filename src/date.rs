//! date: formats recorded Newtonian host clock or `-d` timestamps.
use alloc::{string::String, vec::Vec};
use crate::common::{
    civil_from_epoch_secs, days_from_civil_ymd, decimal_i64, pad_zero, parse_date_input, parse_u64,
};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, decode_clock, Out, CLOCK, STDERR, STDOUT};

const NAMES: &[&str] = &["failed", "read_clock", "format_clock", "finish"];

#[derive(Clone, Copy)]
enum IsoKind {
    Date,
    Hours,
    Minutes,
    Seconds,
    Ns,
}

#[derive(Default)]
pub struct DateCmd {
    utc: bool,
    rfc2822: bool,
    rfc3339: Option<IsoKind>,
    iso: Option<IsoKind>,
    format: Option<String>,
    input_fmt: Option<String>,
    explicit_ns: Option<i64>,
    help_shown: bool,
    err: Option<String>,
    realtime_ns: i64,
    tz_offset_sec: i32,
    rows: Vec<u8>,
}

const SHORT_DAY: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const LONG_DAY: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const SHORT_MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const LONG_MON: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn day_of_year(year: i64, month: u64, day: u64) -> u64 {
    let d1 = days_from_civil_ymd(year, month, day).unwrap_or(0);
    let d0 = days_from_civil_ymd(year, 1, 1).unwrap_or(0);
    (d1 - d0 + 1).max(1) as u64
}

fn format_tz_numeric(offset_sec: i32, colon: bool) -> String {
    let sign = if offset_sec < 0 { "-" } else { "+" };
    let abs = offset_sec.unsigned_abs();
    let h = abs / 3600;
    let m = (abs % 3600) / 60;
    if colon {
        concat(&[sign, &pad_zero(&decimal(h as u64), 2), ":", &pad_zero(&decimal(m as u64), 2)])
    } else {
        concat(&[sign, &pad_zero(&decimal(h as u64), 2), &pad_zero(&decimal(m as u64), 2)])
    }
}

fn parse_with_input_fmt(fmt: &str, raw: &str) -> Option<i64> {
    let f = fmt.as_bytes();
    let r = raw.as_bytes();
    let mut fi = 0;
    let mut ri = 0;
    let (mut year, mut mon, mut day, mut hour, mut min, mut sec) = (1970i64, 1u64, 1u64, 0u64, 0u64, 0u64);
    let take_digits = |ri: &mut usize, max_len: usize| -> Option<u64> {
        let start = *ri;
        let mut val = 0u64;
        let mut cnt = 0;
        while *ri < r.len() && cnt < max_len && r[*ri].is_ascii_digit() {
            val = val * 10 + (r[*ri] - b'0') as u64;
            *ri += 1;
            cnt += 1;
        }
        if *ri == start { None } else { Some(val) }
    };
    while fi < f.len() {
        if f[fi] == b'%' && fi + 1 < f.len() {
            fi += 1;
            match f[fi] {
                b'Y' => year = take_digits(&mut ri, 4)? as i64,
                b'y' => {
                    let y = take_digits(&mut ri, 2)? as i64;
                    year = if y >= 69 { 1900 + y } else { 2000 + y };
                }
                b'm' => mon = take_digits(&mut ri, 2)?,
                b'd' => day = take_digits(&mut ri, 2)?,
                b'H' => hour = take_digits(&mut ri, 2)?,
                b'M' => min = take_digits(&mut ri, 2)?,
                b'S' => sec = take_digits(&mut ri, 2)?,
                b'%' => {
                    if ri >= r.len() || r[ri] != b'%' { return None; }
                    ri += 1;
                }
                _ => return None,
            }
            fi += 1;
        } else {
            if ri >= r.len() || r[ri] != f[fi] { return None; }
            fi += 1;
            ri += 1;
        }
    }
    if ri != r.len() || !(1..=12).contains(&mon) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let days = days_from_civil_ymd(year, mon, day)?;
    let secs = days * 86_400 + (hour * 3600 + min * 60 + sec) as i64;
    Some(secs.saturating_mul(1_000_000_000))
}

fn format_spec(fmt: &str, rt_ns: i64, tz_offset_sec: i32, utc: bool) -> String {
    let eff_tz = if utc { 0 } else { tz_offset_sec };
    let unix_secs = rt_ns.div_euclid(1_000_000_000);
    let sub_ns = rt_ns.rem_euclid(1_000_000_000) as u64;
    let local_secs = unix_secs + eff_tz as i64;
    let (year, mon, day, hour, min, sec, wday) = civil_from_epoch_secs(local_secs);
    let hour12 = match hour % 12 { 0 => 12, h => h };
    let mut out = String::new();
    let bytes = fmt.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'%' => out.push('%'),
                b'n' => out.push('\n'),
                b't' => out.push('\t'),
                b'Y' => out.push_str(&pad_zero(&decimal_i64(year), 4)),
                b'y' => out.push_str(&pad_zero(&decimal(year.rem_euclid(100) as u64), 2)),
                b'C' => out.push_str(&pad_zero(&decimal_i64(year.div_euclid(100)), 2)),
                b'm' => out.push_str(&pad_zero(&decimal(mon), 2)),
                b'd' => out.push_str(&pad_zero(&decimal(day), 2)),
                b'e' => {
                    let s = decimal(day);
                    if s.len() < 2 { out.push(' '); }
                    out.push_str(&s);
                }
                b'H' => out.push_str(&pad_zero(&decimal(hour), 2)),
                b'k' => {
                    let s = decimal(hour);
                    if s.len() < 2 { out.push(' '); }
                    out.push_str(&s);
                }
                b'I' => out.push_str(&pad_zero(&decimal(hour12), 2)),
                b'l' => {
                    let s = decimal(hour12);
                    if s.len() < 2 { out.push(' '); }
                    out.push_str(&s);
                }
                b'p' => out.push_str(if hour < 12 { "AM" } else { "PM" }),
                b'P' => out.push_str(if hour < 12 { "am" } else { "pm" }),
                b'M' => out.push_str(&pad_zero(&decimal(min), 2)),
                b'S' => out.push_str(&pad_zero(&decimal(sec), 2)),
                b's' => out.push_str(&decimal_i64(unix_secs)),
                b'N' => out.push_str(&pad_zero(&decimal(sub_ns), 9)),
                b'j' => out.push_str(&pad_zero(&decimal(day_of_year(year, mon, day)), 3)),
                b'w' => out.push_str(&decimal(wday)),
                b'u' => out.push_str(&decimal(if wday == 0 { 7 } else { wday })),
                b'a' => out.push_str(SHORT_DAY[wday as usize]),
                b'A' => out.push_str(LONG_DAY[wday as usize]),
                b'b' | b'h' => out.push_str(SHORT_MON[(mon - 1) as usize]),
                b'B' => out.push_str(LONG_MON[(mon - 1) as usize]),
                b'Z' => out.push_str(if utc || eff_tz == 0 { "UTC" } else { "LOCAL" }),
                b'z' => out.push_str(&format_tz_numeric(eff_tz, false)),
                b'F' => out.push_str(&format_spec("%Y-%m-%d", rt_ns, tz_offset_sec, utc)),
                b'T' | b'X' => out.push_str(&format_spec("%H:%M:%S", rt_ns, tz_offset_sec, utc)),
                b'R' => out.push_str(&format_spec("%H:%M", rt_ns, tz_offset_sec, utc)),
                b'D' | b'x' => out.push_str(&format_spec("%m/%d/%y", rt_ns, tz_offset_sec, utc)),
                b'r' => out.push_str(&format_spec("%I:%M:%S %p", rt_ns, tz_offset_sec, utc)),
                b'c' => out.push_str(&format_spec("%a %b %e %H:%M:%S %Y", rt_ns, tz_offset_sec, utc)),
                other => {
                    out.push('%');
                    out.push(char::from(other));
                }
            }
            i += 1;
        } else {
            let s = core::str::from_utf8(&bytes[i..]).unwrap_or("");
            if let Some(ch) = s.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                i += 1;
            }
        }
    }
    out
}

fn parse_iso_kind(spec: &str, opt: &str) -> Result<IsoKind, String> {
    match spec {
        "" | "date" => Ok(IsoKind::Date),
        "hours" => Ok(IsoKind::Hours),
        "minutes" => Ok(IsoKind::Minutes),
        "seconds" => Ok(IsoKind::Seconds),
        "ns" => Ok(IsoKind::Ns),
        _ => Err(help::invalid_arg("date", opt, spec)),
    }
}

impl DateCmd {
    fn apply_date_str(&mut self, val: &str) -> bool {
        let parsed = self
            .input_fmt
            .as_deref()
            .and_then(|f| parse_with_input_fmt(f, val))
            .or_else(|| parse_date_input(val));
        match parsed {
            Some(ns) => {
                self.explicit_ns = Some(ns);
                true
            }
            None => {
                self.err = Some(help::invalid_arg("date", "date", val));
                false
            }
        }
    }

    fn parse_args(&mut self, argv: &[String]) {
        let mut i = 0;
        let mut opts_done = false;
        while i < argv.len() {
            let a = &argv[i];
            if !opts_done && a == "--" {
                opts_done = true;
                i += 1;
                continue;
            }
            if !opts_done && a == "--help" {
                if let Some(txt) = help::full_help("date") {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.help_shown = true;
                return;
            }
            if let Some(fmt) = a.strip_prefix('+') {
                if self.format.is_some() {
                    self.err = Some(help::try_help("date", &concat(&["extra operand '", a, "'"])));
                    return;
                }
                self.format = Some(String::from(fmt));
                i += 1;
                continue;
            }
            if !opts_done && a.starts_with("--") {
                if a == "--utc" || a == "--universal" {
                    self.utc = true;
                } else if a == "--rfc-email" || a == "--rfc-2822" {
                    self.rfc2822 = true;
                } else if a == "--iso-8601" {
                    self.iso = Some(IsoKind::Date);
                } else if let Some(spec) = a.strip_prefix("--iso-8601=") {
                    match parse_iso_kind(spec, "--iso-8601") {
                        Ok(k) => self.iso = Some(k),
                        Err(e) => { self.err = Some(e); return; }
                    }
                } else if let Some(spec) = a.strip_prefix("--rfc-3339=") {
                    match spec {
                        "date" => self.rfc3339 = Some(IsoKind::Date),
                        "seconds" => self.rfc3339 = Some(IsoKind::Seconds),
                        "ns" => self.rfc3339 = Some(IsoKind::Ns),
                        _ => { self.err = Some(help::invalid_arg("date", "--rfc-3339", spec)); return; }
                    }
                } else if a == "--rfc-3339" {
                    i += 1;
                    let Some(spec) = argv.get(i) else {
                        self.err = Some(help::missing_arg("date", "--rfc-3339"));
                        return;
                    };
                    match spec.as_str() {
                        "date" => self.rfc3339 = Some(IsoKind::Date),
                        "seconds" => self.rfc3339 = Some(IsoKind::Seconds),
                        "ns" => self.rfc3339 = Some(IsoKind::Ns),
                        _ => { self.err = Some(help::invalid_arg("date", "--rfc-3339", spec)); return; }
                    }
                } else if a == "--date" {
                    i += 1;
                    let Some(val) = argv.get(i) else {
                        self.err = Some(help::missing_arg("date", "--date"));
                        return;
                    };
                    if !self.apply_date_str(val) { return; }
                } else if let Some(val) = a.strip_prefix("--date=") {
                    if !self.apply_date_str(val) { return; }
                } else {
                    self.err = Some(help::invalid_opt("date", a));
                    return;
                }
                i += 1;
                continue;
            }
            if !opts_done && a.starts_with('-') && a.len() > 1 {
                let mut pos = 1;
                while pos < a.len() {
                    let Some(ch) = a[pos..].chars().next() else { break };
                    pos += ch.len_utf8();
                    match ch {
                        'u' => self.utc = true,
                        'R' => self.rfc2822 = true,
                        'I' => {
                            let spec = &a[pos..];
                            match parse_iso_kind(spec, "--iso-8601") {
                                Ok(k) => self.iso = Some(k),
                                Err(e) => { self.err = Some(e); return; }
                            }
                            break;
                        }
                        'D' => {
                            let rest = &a[pos..];
                            if !rest.is_empty() {
                                self.input_fmt = Some(String::from(rest));
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.err = Some(help::missing_arg("date", "-D"));
                                    return;
                                };
                                self.input_fmt = Some(v.clone());
                            }
                            break;
                        }
                        'd' => {
                            let rest = &a[pos..];
                            let val = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.err = Some(help::missing_arg("date", "-d"));
                                    return;
                                };
                                v.clone()
                            };
                            if !self.apply_date_str(&val) { return; }
                            break;
                        }
                        other => {
                            self.err = Some(help::invalid_short("date", other));
                            return;
                        }
                    }
                }
            } else {
                self.err = Some(help::try_help("date", &concat(&["invalid date '", a, "'"])));
                return;
            }
            i += 1;
        }
        let _ = parse_u64("0");
    }

    fn render(&self) -> String {
        let rt_ns = self.explicit_ns.unwrap_or(self.realtime_ns);
        let eff_tz = if self.utc { 0 } else { self.tz_offset_sec };
        if let Some(fmt) = &self.format {
            return format_spec(fmt, rt_ns, eff_tz, self.utc);
        }
        if self.rfc2822 {
            let body = format_spec("%a, %d %b %Y %H:%M:%S ", rt_ns, eff_tz, self.utc);
            return concat(&[&body, &format_tz_numeric(eff_tz, false)]);
        }
        if let Some(rfc3339) = self.rfc3339 {
            let tz_s = if self.utc || eff_tz == 0 { String::from("+00:00") } else { format_tz_numeric(eff_tz, true) };
            return match rfc3339 {
                IsoKind::Date => format_spec("%Y-%m-%d", rt_ns, eff_tz, self.utc),
                IsoKind::Seconds => concat(&[&format_spec("%Y-%m-%d %H:%M:%S", rt_ns, eff_tz, self.utc), &tz_s]),
                _ => concat(&[&format_spec("%Y-%m-%d %H:%M:%S.%N", rt_ns, eff_tz, self.utc), &tz_s]),
            };
        }
        if let Some(iso) = self.iso {
            let tz_s = if self.utc || eff_tz == 0 { String::from("+00:00") } else { format_tz_numeric(eff_tz, true) };
            return match iso {
                IsoKind::Date => format_spec("%Y-%m-%d", rt_ns, eff_tz, self.utc),
                IsoKind::Hours => concat(&[&format_spec("%Y-%m-%dT%H", rt_ns, eff_tz, self.utc), &tz_s]),
                IsoKind::Minutes => concat(&[&format_spec("%Y-%m-%dT%H:%M", rt_ns, eff_tz, self.utc), &tz_s]),
                IsoKind::Seconds => concat(&[&format_spec("%Y-%m-%dT%H:%M:%S", rt_ns, eff_tz, self.utc), &tz_s]),
                IsoKind::Ns => concat(&[&format_spec("%Y-%m-%dT%H:%M:%S,%N", rt_ns, eff_tz, self.utc), &tz_s]),
            };
        }
        format_spec("%a %b %e %H:%M:%S %Z %Y", rt_ns, eff_tz, self.utc)
    }
}

impl Rules for DateCmd {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "failed" => self.err.is_some() || self.help_shown,
            _ => unreachable!(),
        }
    }
    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_clock" => {
                self.parse_args(&args(event.data));
                if self.err.is_none() && !self.help_shown {
                    Out(&mut self.rows).emit(CLOCK, &[]);
                }
            }
            "format_clock" => {
                if let Some((rt, _mono, tz)) = decode_clock(event.data) {
                    self.realtime_ns = rt;
                    self.tz_offset_sec = tz;
                    let line = concat(&[&self.render(), "\n"]);
                    let mut out = Out(&mut self.rows);
                    out.text(STDOUT, &line);
                    out.exit(0);
                } else {
                    let mut out = Out(&mut self.rows);
                    out.text(STDERR, "date: invalid clock response\n");
                    out.exit(1);
                }
            }
            "finish" => {
                if self.help_shown {
                    Out(&mut self.rows).exit(0);
                } else if let Some(msg) = self.err.clone() {
                    let mut out = Out(&mut self.rows);
                    out.text(STDERR, &msg);
                    out.exit(1);
                } else {
                    let line = concat(&[&self.render(), "\n"]);
                    let mut out = Out(&mut self.rows);
                    out.text(STDOUT, &line);
                    out.exit(0);
                }
            }
            _ => unreachable!(),
        }
    }
}
