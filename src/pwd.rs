//! pwd [-L] [-P]: print recorded working directory.
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, Out, GET_CWD, STDERR, STDOUT};

const NAMES: &[&str] = &["failed", "parse", "deliver", "finish"];

#[derive(Default)]
pub struct Pwd {
    help_shown: bool,
    err: Option<String>,
    rows: Vec<u8>,
}

impl Rules for Pwd {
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
            "parse" => {
                let mut opts_done = false;
                for a in args(event.data) {
                    if !opts_done && a == "--" {
                        opts_done = true;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("pwd") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.help_shown = true;
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a != "--logical" && a != "--physical" {
                            self.err = Some(help::invalid_opt("pwd", &a));
                            return;
                        }
                        continue;
                    }
                    if !opts_done && a.starts_with('-') && a.len() > 1 {
                        for ch in a[1..].chars() {
                            if ch != 'L' && ch != 'P' {
                                self.err = Some(help::invalid_short("pwd", ch));
                                return;
                            }
                        }
                    }
                }
                Out(&mut self.rows).emit(GET_CWD, &[]);
            }
            "deliver" => {
                let cwd = if event.data.len() > 1 {
                    String::from_utf8_lossy(&event.data[1..]).into_owned()
                } else {
                    String::from(".")
                };
                let line = concat(&[&cwd, "\n"]);
                let mut out = Out(&mut self.rows);
                out.text(STDOUT, &line);
                out.exit(0);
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
