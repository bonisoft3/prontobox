//! timeout rules: parses the deadline duration into the chart's `after` timer
//! while delegating command execution to the isolated Wasm guest.
use alloc::{boxed::Box, string::String, vec::Vec};
use crate::help;
use crate::sleep::parse_duration_ms;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::machine::GuestStep;
use pronto_cli::proto::{
    args, concat, event_op, Out, ARM_TIMER, CANCEL_TIMERS, EXIT, STDERR, STDOUT, CONTEXT, EFFECT,
};

const NAMES: &[&str] = &[
    "failed",
    "needs_host",
    "parse",
    "start",
    "emit_request",
    "deliver",
    "finish",
    "on_timeout",
];

pub struct TimeoutRules {
    guest: Box<dyn GuestStep>,
    deadline_ms: u64,
    preserve_status: bool,
    help_shown: bool,
    err: Option<(u8, String)>,
    buffered_out: Vec<u8>,
    pending: Option<(u8, Vec<u8>)>,
    exit_code: Option<u8>,
    rows: Vec<u8>,
}

pub fn valid_signal_spec(s: &str) -> bool {
    if s.is_empty() { return false; }
    if let Ok(n) = s.parse::<u32>() {
        return n <= 64;
    }
    let upper = s.to_ascii_uppercase();
    let trimmed = upper.strip_prefix("SIG").unwrap_or(&upper);
    matches!(
        trimmed,
        "HUP" | "INT" | "QUIT" | "ILL" | "TRAP" | "ABRT" | "IOT" | "BUS" | "FPE"
            | "KILL" | "USR1" | "SEGV" | "USR2" | "PIPE" | "ALRM" | "TERM" | "STKFLT"
            | "CHLD" | "CONT" | "STOP" | "TSTP" | "TTIN" | "TTOU" | "URG" | "XCPU"
            | "XFSZ" | "VTALRM" | "PROF" | "WINCH" | "IO" | "POLL" | "PWR" | "SYS"
    )
}

impl TimeoutRules {
    pub fn new(guest: Box<dyn GuestStep>) -> Self {
        Self {
            guest,
            deadline_ms: 0,
            preserve_status: false,
            help_shown: false,
            err: None,
            buffered_out: Vec::new(),
            pending: None,
            exit_code: None,
            rows: Vec::new(),
        }
    }

    fn parse_cli(&mut self, argv: &[String]) {
        let mut i = 0;
        while i < argv.len() {
            let a = &argv[i];
            if a == "--" {
                i += 1;
                break;
            }
            if a == "--help" {
                if let Some(txt) = help::full_help("timeout") {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.help_shown = true;
                return;
            }
            if a.starts_with("--") {
                if a == "--preserve-status" {
                    self.preserve_status = true;
                } else if a == "--verbose" || a == "--foreground" {
                } else if let Some(sig) = a.strip_prefix("--signal=") {
                    if !valid_signal_spec(sig) {
                        self.err = Some((125, help::invalid_arg("timeout", "signal", sig)));
                        return;
                    }
                } else if a == "--signal" {
                    i += 1;
                    let Some(sig) = argv.get(i) else {
                        self.err = Some((125, help::missing_arg("timeout", "--signal")));
                        return;
                    };
                    if !valid_signal_spec(sig) {
                        self.err = Some((125, help::invalid_arg("timeout", "signal", sig)));
                        return;
                    }
                } else if let Some(kd) = a.strip_prefix("--kill-after=") {
                    if parse_duration_ms(kd).is_none() {
                        self.err = Some((125, help::invalid_arg("timeout", "time interval", kd)));
                        return;
                    }
                } else if a == "--kill-after" {
                    i += 1;
                    let Some(kd) = argv.get(i) else {
                        self.err = Some((125, help::missing_arg("timeout", "--kill-after")));
                        return;
                    };
                    if parse_duration_ms(kd).is_none() {
                        self.err = Some((125, help::invalid_arg("timeout", "time interval", kd)));
                        return;
                    }
                } else {
                    self.err = Some((125, help::invalid_opt("timeout", a)));
                    return;
                }
                i += 1;
                continue;
            }
            if a.starts_with('-') && a.len() > 1 {
                let mut pos = 1;
                while pos < a.len() {
                    let Some(ch) = a[pos..].chars().next() else { break };
                    pos += ch.len_utf8();
                    match ch {
                        'v' => {}
                        's' => {
                            let rest = &a[pos..];
                            let sig = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.err = Some((125, help::missing_arg("timeout", "-s")));
                                    return;
                                };
                                v.clone()
                            };
                            if !valid_signal_spec(&sig) {
                                self.err = Some((125, help::invalid_arg("timeout", "signal", &sig)));
                                return;
                            }
                            break;
                        }
                        'k' => {
                            let rest = &a[pos..];
                            let kd = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.err = Some((125, help::missing_arg("timeout", "-k")));
                                    return;
                                };
                                v.clone()
                            };
                            if parse_duration_ms(&kd).is_none() {
                                self.err = Some((125, help::invalid_arg("timeout", "time interval", &kd)));
                                return;
                            }
                            break;
                        }
                        other => {
                            self.err = Some((125, help::invalid_short("timeout", other)));
                            return;
                        }
                    }
                }
                i += 1;
                continue;
            }
            break;
        }
        let Some(dur_arg) = argv.get(i) else {
            self.err = Some((125, help::missing_operand("timeout")));
            return;
        };
        if argv.get(i + 1).is_none() {
            self.err = Some((125, help::try_help("timeout", "missing command")));
            return;
        }
        match parse_duration_ms(dur_arg) {
            Some(0) => self.deadline_ms = u64::MAX / 8,
            Some(ms) => self.deadline_ms = ms,
            None => self.err = Some((125, help::invalid_arg("timeout", "time interval", dur_arg))),
        }
    }

    fn step_guest(&mut self, op: u8, data: &[u8]) {
        self.pending = None;
        let produced = self.guest.step(op, data).to_vec();
        let mut p = 0;
        while p + 5 <= produced.len() {
            let row_op = produced[p];
            let n = u32::from_le_bytes([produced[p + 1], produced[p + 2], produced[p + 3], produced[p + 4]]) as usize;
            if p + 5 + n > produced.len() {
                break;
            }
            let payload = &produced[p + 5..p + 5 + n];
            match row_op {
                STDOUT | STDERR | ARM_TIMER | CANCEL_TIMERS | CONTEXT | EFFECT => Out(&mut self.buffered_out).emit(row_op, payload),
                EXIT => self.exit_code = Some(*payload.first().unwrap_or(&0)),
                req => self.pending = Some((req, payload.to_vec())),
            }
            p += 5 + n;
        }
    }

    fn flush_out(&mut self) {
        if !self.buffered_out.is_empty() {
            self.rows.extend_from_slice(&self.buffered_out);
            self.buffered_out.clear();
        }
    }
}

impl Rules for TimeoutRules {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn delay_ms(&mut self, field: &str) -> u64 {
        if field == "deadline_ms" { self.deadline_ms } else { 0 }
    }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "failed" => self.err.is_some() || self.help_shown,
            "needs_host" => self.pending.is_some(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        let _ = concat(&[]);
        match name {
            "parse" => {
                let argv = args(event.data);
                self.parse_cli(&argv);
            }
            "start" | "deliver" => {
                if let Some(op) = event_op(event.name) {
                    self.step_guest(op, event.data);
                }
            }
            "emit_request" => {
                self.flush_out();
                if let Some((op, data)) = self.pending.take() {
                    Out(&mut self.rows).emit(op, &data);
                }
            }
            "finish" => {
                self.flush_out();
                if self.help_shown {
                    Out(&mut self.rows).exit(0);
                } else if let Some((code, msg)) = &self.err {
                    let mut out = Out(&mut self.rows);
                    out.text(STDERR, msg);
                    out.exit(*code);
                } else {
                    let mut out = Out(&mut self.rows);
                    out.emit(CANCEL_TIMERS, &[1]);
                    out.exit(self.exit_code.unwrap_or(125));
                }
            }
            "on_timeout" => {
                self.flush_out();
                let mut out = Out(&mut self.rows);
                out.emit(CANCEL_TIMERS, &[1]);
                out.exit(if self.preserve_status { 128 + 15 } else { 124 });
            }
            _ => unreachable!(),
        }
    }
}
