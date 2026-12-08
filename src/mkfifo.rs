//! mkfifo and mknod: create confined FIFOs (`mkfifo`, `mknod NAME p`).
use alloc::{collections::VecDeque, string::String, vec::Vec};
use crate::common::{emit_mkfifo, ModeSpec};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, Out, STDERR, STDOUT};

const NAMES: &[&str] = &["to_req", "read_args", "request", "on_done", "on_err", "finish"];

#[derive(Default)]
pub struct Mkfifo {
    mknod_mode: bool,
    mode: u32,
    queue: VecDeque<String>,
    current: String,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Mkfifo {
    pub fn mkfifo() -> Self {
        Self { mknod_mode: false, mode: 0o666, ..Self::default() }
    }
    pub fn mknod() -> Self {
        Self { mknod_mode: true, mode: 0o666, ..Self::default() }
    }

    fn tool(&self) -> &'static str {
        if self.mknod_mode { "mknod" } else { "mkfifo" }
    }

    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.exit_code = 1;
        self.queue.clear();
    }

    fn parse_mode(&mut self, v: &str) -> bool {
        let who = self.tool();
        match ModeSpec::parse(v) {
            Some(spec) => {
                self.mode = spec.apply(0o666, false);
                true
            }
            None => {
                self.syntax_err(&help::invalid_arg(who, "mode", v));
                false
            }
        }
    }
}

impl Rules for Mkfifo {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_req" => !self.queue.is_empty(),
            _ => unreachable!(),
        }
    }
    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let argv = args(event.data);
                let who = self.tool();
                let mut i = 0;
                let mut operands = Vec::new();
                let mut opts_done = false;
                while i < argv.len() {
                    let a = &argv[i];
                    if !opts_done && a == "--" {
                        opts_done = true;
                        i += 1;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help(who) {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.queue.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if let Some(v) = a.strip_prefix("--mode=") {
                            if !self.parse_mode(v) { return; }
                        } else if a == "--mode" {
                            i += 1;
                            let Some(v) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg(who, "--mode"));
                                return;
                            };
                            if !self.parse_mode(v) { return; }
                        } else {
                            self.syntax_err(&help::invalid_opt(who, a));
                            return;
                        }
                    } else if !opts_done && a.starts_with('-') && a.len() > 1 {
                        let mut pos = 1;
                        while pos < a.len() {
                            let Some(ch) = a[pos..].chars().next() else { break };
                            pos += ch.len_utf8();
                            match ch {
                                'm' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.syntax_err(&help::missing_arg(who, "-m"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    if !self.parse_mode(&val) { return; }
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short(who, other));
                                    return;
                                }
                            }
                        }
                    } else {
                        operands.push(a.clone());
                    }
                    i += 1;
                }
                if self.mknod_mode {
                    if operands.len() < 2 {
                        self.syntax_err(&help::missing_operand("mknod"));
                        return;
                    }
                    if operands[1] != "p" {
                        Out(&mut self.rows).text(STDERR, "mknod: only FIFO ('p') nodes are supported in confined workspace: operation not permitted\n");
                        self.exit_code = 1;
                        return;
                    }
                    if operands.len() > 2 {
                        let msg = concat(&["extra operand '", &operands[2], "'"]);
                        self.syntax_err(&help::try_help("mknod", &msg));
                        return;
                    }
                    self.queue.push_back(operands[0].clone());
                } else {
                    if operands.is_empty() {
                        self.syntax_err(&help::missing_operand("mkfifo"));
                        return;
                    }
                    for p in operands {
                        self.queue.push_back(p);
                    }
                }
            }
            "request" => {
                if let Some(p) = self.queue.pop_front() {
                    emit_mkfifo(&mut Out(&mut self.rows), self.mode, &p);
                    self.current = p;
                }
            }
            "on_done" => {}
            "on_err" => {
                self.exit_code = 1;
                let who = self.tool();
                let msg = concat(&[who, ": cannot create fifo '", &self.current, "': ", &String::from_utf8_lossy(event.data), "\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            "finish" => Out(&mut self.rows).exit(self.exit_code),
            _ => unreachable!(),
        }
    }
}
