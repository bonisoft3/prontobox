//! Generic chart rules bridging a machine's chart to an in-process Wasm guest.
use alloc::{boxed::Box, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::machine::GuestStep;
use pronto_cli::proto::{event_op, Out, ARM_TIMER, CANCEL_TIMERS, EXIT, STDERR, STDOUT, CONTEXT, EFFECT};

const NAMES: &[&str] = &["needs_host", "start", "emit_request", "deliver", "finish"];

pub struct GuestRules {
    guest: Box<dyn GuestStep>,
    buffered_out: Vec<u8>,
    pending: Option<(u8, Vec<u8>)>,
    exit_code: Option<u8>,
    rows: Vec<u8>,
}

impl GuestRules {
    pub fn new(guest: Box<dyn GuestStep>) -> Self {
        Self {
            guest,
            buffered_out: Vec::new(),
            pending: None,
            exit_code: None,
            rows: Vec::new(),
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

impl Rules for GuestRules {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "needs_host" => self.pending.is_some(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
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
                Out(&mut self.rows).exit(self.exit_code.unwrap_or(125));
            }
            _ => unreachable!(),
        }
    }
}
