//! yes [STRING...]: output a line repeatedly until broken pipe or deadline.
use alloc::vec::Vec;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, Out, STDOUT, YIELD};

#[derive(Default)]
pub struct Yes {
    chunk: Vec<u8>,
    rows: Vec<u8>,
}

impl Rules for Yes {
    fn implements(&self, name: &str) -> bool { name == "emit_chunk" }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }
    fn reduce(&mut self, name: &str, event: &Event) {
        if name != "emit_chunk" { unreachable!() }
        if self.chunk.is_empty() {
            let argv = args(event.data);
            let line = if argv.is_empty() {
                alloc::string::String::from("y\n")
            } else {
                let mut s = argv.join(" ");
                s.push('\n');
                s
            };
            while self.chunk.len() < 4096 {
                self.chunk.extend_from_slice(line.as_bytes());
                if self.chunk.len() >= 4096 {
                    break;
                }
            }
        }
        let mut out = Out(&mut self.rows);
        out.emit(STDOUT, &self.chunk);
        out.emit(YIELD, &[]);
    }
}
