//! true and false: exit 0 or 1.
use alloc::vec::Vec;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::Out;

#[derive(Default)]
pub struct ExitConst {
    code: u8,
    rows: Vec<u8>,
}

impl ExitConst {
    pub fn with_code(code: u8) -> Self {
        Self { code, rows: Vec::new() }
    }
}

impl Rules for ExitConst {
    fn implements(&self, name: &str) -> bool { name == "run" }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }
    fn reduce(&mut self, name: &str, _: &Event) {
        if name == "run" {
            Out(&mut self.rows).exit(self.code);
        } else {
            unreachable!()
        }
    }
}
