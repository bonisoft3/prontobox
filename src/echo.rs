//! echo [-n] [-e] [-E] [STRING...]: write arguments to standard output.
use crate::common::push_c_escape;
use alloc::vec::Vec;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, Out, STDOUT};

#[derive(Default)]
pub struct Echo {
    rows: Vec<u8>,
}

impl Rules for Echo {
    fn implements(&self, name: &str) -> bool { name == "run" }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }

    fn reduce(&mut self, name: &str, event: &Event) {
        if name != "run" { unreachable!() }
        let args = proto::args(event.data);
        let mut newline = true;
        let mut escapes = false;
        let mut idx = 0;
        while idx < args.len() {
            let a = &args[idx];
            if !a.starts_with('-') || a.len() == 1 {
                break;
            }
            let valid = a[1..].bytes().all(|b| matches!(b, b'n' | b'e' | b'E'));
            if !valid {
                break;
            }
            for b in a[1..].bytes() {
                match b {
                    b'n' => newline = false,
                    b'e' => escapes = true,
                    b'E' => escapes = false,
                    _ => {}
                }
            }
            idx += 1;
        }

        let mut out = Vec::new();
        let mut stopped = false;
        for (pos, arg) in args[idx..].iter().enumerate() {
            if pos > 0 {
                out.push(b' ');
            }
            if !escapes {
                out.extend_from_slice(arg.as_bytes());
                continue;
            }
            let bytes = arg.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 1;
                    if push_c_escape(bytes, &mut i, &mut out, true, true, false) {
                        stopped = true;
                        break;
                    }
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            if stopped {
                break;
            }
        }
        if newline && !stopped {
            out.push(b'\n');
        }
        let mut w = Out(&mut self.rows);
        if !out.is_empty() {
            w.emit(STDOUT, &out);
        }
        w.exit(0);
    }
}
