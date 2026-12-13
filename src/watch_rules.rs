//! watch rules: runs a guest command repeatedly via the chart's `after: interval` timer.
use alloc::{boxed::Box, string::String, vec::Vec};
use crate::common::parse_u64;
use crate::help;
use crate::sleep::parse_duration_ms;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::machine::GuestStep;
use pronto_cli::proto::{
    args, decode_tick, event_op, Out, ARM_TIMER, CANCEL_TIMERS, DONE, EXIT, STDERR, STDOUT,
    YIELD, CONTEXT, EFFECT,
};

const NAMES: &[&str] = &[
    "failed",
    "needs_host",
    "should_wait",
    "parse",
    "start",
    "emit_request",
    "deliver",
    "schedule_next",
    "resume_next",
    "finish",
];

pub struct WatchRules {
    guest: Box<dyn GuestStep>,
    interval_ms: u64,
    help_shown: bool,
    err: Option<String>,
    buffered_out: Vec<u8>,
    pending: Option<(u8, Vec<u8>)>,
    wait_next_tick: bool,
    exit_code: Option<u8>,
    rows: Vec<u8>,
}

impl WatchRules {
    pub fn new(guest: Box<dyn GuestStep>) -> Self {
        Self {
            guest,
            interval_ms: 2000,
            help_shown: false,
            err: None,
            buffered_out: Vec::new(),
            pending: None,
            wait_next_tick: false,
            exit_code: None,
            rows: Vec::new(),
        }
    }

    fn set_interval(&mut self, val: &str) -> bool {
        match parse_duration_ms(val) {
            Some(ms) => { self.interval_ms = ms; true }
            None => {
                self.err = Some(help::invalid_arg("watch", "interval", val));
                false
            }
        }
    }

    fn set_count(&mut self, val: &str) -> bool {
        match parse_u64(val) {
            Some(n) if n > 0 => true,
            _ => {
                self.err = Some(help::invalid_arg("watch", "count", val));
                false
            }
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
                if let Some(txt) = help::full_help("watch") {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.help_shown = true;
                return;
            }
            if a.starts_with("--") {
                if a == "--no-title" || a == "--errexit" || a == "--chgexit" || a == "--differences" {
                } else if let Some(val) = a.strip_prefix("--interval=") {
                    if !self.set_interval(val) { return; }
                } else if a == "--interval" {
                    i += 1;
                    let Some(val) = argv.get(i).cloned() else {
                        self.err = Some(help::missing_arg("watch", "--interval"));
                        return;
                    };
                    if !self.set_interval(&val) { return; }
                } else if let Some(val) = a.strip_prefix("--count=") {
                    if !self.set_count(val) { return; }
                } else if a == "--count" {
                    i += 1;
                    let Some(val) = argv.get(i).cloned() else {
                        self.err = Some(help::missing_arg("watch", "--count"));
                        return;
                    };
                    if !self.set_count(&val) { return; }
                } else {
                    self.err = Some(help::invalid_opt("watch", a));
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
                        't' | 'e' | 'g' | 'd' => {}
                        'n' => {
                            let rest = &a[pos..];
                            let val = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.err = Some(help::missing_arg("watch", "-n"));
                                    return;
                                };
                                v.clone()
                            };
                            if !self.set_interval(&val) { return; }
                            break;
                        }
                        'c' => {
                            let rest = &a[pos..];
                            let val = if !rest.is_empty() {
                                String::from(rest)
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.err = Some(help::missing_arg("watch", "-c"));
                                    return;
                                };
                                v.clone()
                            };
                            if !self.set_count(&val) { return; }
                            break;
                        }
                        other => {
                            self.err = Some(help::invalid_short("watch", other));
                            return;
                        }
                    }
                }
                i += 1;
                continue;
            }
            break;
        }
        if i >= argv.len() {
            self.err = Some(help::missing_operand("watch"));
        }
    }

    fn step_guest(&mut self, op: u8, data: &[u8]) {
        self.pending = None;
        self.wait_next_tick = false;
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
                YIELD if payload == b"W" => self.wait_next_tick = true,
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

impl Rules for WatchRules {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn delay_ms(&mut self, field: &str) -> u64 {
        if field == "interval_ms" { self.interval_ms } else { 0 }
    }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "failed" => self.err.is_some() || self.help_shown,
            "needs_host" => self.pending.is_some(),
            "should_wait" => self.wait_next_tick,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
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
            "schedule_next" => {
                self.wait_next_tick = false;
                self.flush_out();
            }
            "resume_next" => {
                let tick_ms = decode_tick(event.data).map(|(ms, _, _)| ms).unwrap_or(0);
                let mut payload = Vec::with_capacity(9);
                payload.push(0);
                payload.extend_from_slice(&tick_ms.to_le_bytes());
                self.step_guest(DONE, &payload);
            }
            "finish" => {
                self.flush_out();
                if self.help_shown {
                    Out(&mut self.rows).exit(0);
                } else if let Some(msg) = &self.err {
                    let mut out = Out(&mut self.rows);
                    out.text(STDERR, msg);
                    out.exit(1);
                } else {
                    Out(&mut self.rows).exit(self.exit_code.unwrap_or(0));
                }
            }
            _ => unreachable!(),
        }
    }
}
