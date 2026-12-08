//! printenv [-0] [NAME...]: print recorded host environment variables.
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, Out, GET_ENV, STDERR, STDOUT};

const NAMES: &[&str] = &["failed", "parse", "deliver", "finish"];

#[derive(Default)]
pub struct Printenv {
    nul: bool,
    help_shown: bool,
    names: Vec<String>,
    err: Option<String>,
    rows: Vec<u8>,
}

impl Rules for Printenv {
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
                        if let Some(txt) = help::full_help("printenv") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.help_shown = true;
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a == "--null" {
                            self.nul = true;
                        } else {
                            self.err = Some(help::invalid_opt("printenv", &a));
                            return;
                        }
                    } else if !opts_done && a.starts_with('-') && a.len() > 1 {
                        for ch in a[1..].chars() {
                            if ch == '0' {
                                self.nul = true;
                            } else {
                                self.err = Some(help::invalid_short("printenv", ch));
                                return;
                            }
                        }
                    } else {
                        self.names.push(a);
                    }
                }
                Out(&mut self.rows).emit(GET_ENV, &[]);
            }
            "deliver" => {
                let raw = if event.data.len() > 1 { &event.data[1..] } else { &[] };
                let sep = if self.nul { 0u8 } else { b'\n' };
                let entries: Vec<&str> = raw
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| core::str::from_utf8(s).ok())
                    .collect();
                let mut out_bytes = Vec::new();
                let mut code = 0u8;
                if self.names.is_empty() {
                    for e in &entries {
                        out_bytes.extend_from_slice(e.as_bytes());
                        out_bytes.push(sep);
                    }
                } else {
                    for name in &self.names {
                        let mut found = None;
                        for e in &entries {
                            if let Some((k, v)) = e.split_once('=') {
                                if k == name {
                                    found = Some(v);
                                }
                            }
                        }
                        if let Some(v) = found {
                            out_bytes.extend_from_slice(v.as_bytes());
                            out_bytes.push(sep);
                        } else {
                            code = 1;
                        }
                    }
                }
                let mut out = Out(&mut self.rows);
                if !out_bytes.is_empty() {
                    out.emit(STDOUT, &out_bytes);
                }
                out.exit(code);
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                if self.help_shown {
                    out.exit(0);
                } else if let Some(msg) = &self.err {
                    out.text(STDERR, msg);
                    out.exit(2);
                } else {
                    out.exit(0);
                }
            }
            _ => unreachable!(),
        }
    }
}
