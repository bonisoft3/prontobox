//! sync [-d] [-f] [FILE...]: synchronize cached writes to persistent storage.
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, Out, STDERR, STDOUT, SYNC};

const NAMES: &[&str] = &["to_req", "read_args", "request", "on_done", "on_err", "finish"];

#[derive(Default)]
pub struct SyncCmd {
    queue: VecDeque<String>,
    current: String,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Rules for SyncCmd {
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
                let mut opts_done = false;
                let mut paths = Vec::new();
                for a in args(event.data) {
                    if !opts_done && a == "--" {
                        opts_done = true;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("sync") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.queue.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a != "--data" && a != "--file-system" {
                            Out(&mut self.rows).text(STDERR, &help::invalid_opt("sync", &a));
                            self.exit_code = 1;
                            self.queue.clear();
                            return;
                        }
                        continue;
                    }
                    if !opts_done && a.starts_with('-') && a.len() > 1 {
                        for ch in a[1..].chars() {
                            if ch != 'd' && ch != 'f' {
                                Out(&mut self.rows).text(STDERR, &help::invalid_short("sync", ch));
                                self.exit_code = 1;
                                self.queue.clear();
                                return;
                            }
                        }
                    } else {
                        paths.push(a);
                    }
                }
                if paths.is_empty() {
                    self.queue.push_back(String::new());
                } else {
                    for p in paths {
                        self.queue.push_back(p);
                    }
                }
            }
            "request" => {
                if let Some(p) = self.queue.pop_front() {
                    Out(&mut self.rows).text(SYNC, &p);
                    self.current = p;
                }
            }
            "on_done" => {}
            "on_err" => {
                self.exit_code = 1;
                let msg = concat(&["sync: ", &self.current, ": ", &String::from_utf8_lossy(event.data), "\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            "finish" => Out(&mut self.rows).exit(self.exit_code),
            _ => unreachable!(),
        }
    }
}
