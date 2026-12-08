//! df [-hHkmPi] [-B SIZE] [PATH...]: report filesystem disk space usage.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use crate::common::{format_human_size, pad_left_space, parse_size_suffix};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, decode_statfs, Out, STATFS, STDERR, STDOUT};

const NAMES: &[&str] = &["to_req", "read_args", "request", "on_done", "on_err", "finish"];

#[derive(Default)]
pub struct Df {
    human: bool,
    si: bool,
    block_size: Option<u64>,
    inodes: bool,
    posix: bool,
    queue: VecDeque<String>,
    current: String,
    lines: Vec<String>,
    header_emitted: bool,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Df {
    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.exit_code = 1;
        self.queue.clear();
    }

    fn set_block_size(&mut self, raw: &str) -> bool {
        match parse_size_suffix(raw) {
            Some(v) if v > 0 => {
                self.human = false;
                self.block_size = Some(v as u64);
                true
            }
            _ => {
                self.syntax_err(&help::invalid_arg("df", "block size", raw));
                false
            }
        }
    }
}

impl Rules for Df {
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
                let mut opts_done = false;
                let mut paths = Vec::new();
                let mut i = 0;
                while i < argv.len() {
                    let a = &argv[i];
                    if !opts_done && a == "--" {
                        opts_done = true;
                        i += 1;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("df") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.queue.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a == "--human-readable" {
                            self.human = true;
                            self.si = false;
                        } else if a == "--si" {
                            self.human = true;
                            self.si = true;
                        } else if a == "--kilobytes" {
                            self.human = false;
                            self.block_size = Some(1024);
                        } else if a == "--megabytes" {
                            self.human = false;
                            self.block_size = Some(1048576);
                        } else if a == "--inodes" {
                            self.inodes = true;
                        } else if a == "--portability" {
                            self.posix = true;
                        } else if let Some(val) = a.strip_prefix("--block-size=") {
                            if !self.set_block_size(val) { return; }
                        } else if a == "--block-size" {
                            i += 1;
                            let Some(val) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("df", "--block-size"));
                                return;
                            };
                            if !self.set_block_size(val) { return; }
                        } else {
                            self.syntax_err(&help::invalid_opt("df", a));
                            return;
                        }
                        i += 1;
                        continue;
                    }
                    if !opts_done && a.starts_with('-') && a.len() > 1 {
                        let mut pos = 1;
                        while pos < a.len() {
                            let Some(ch) = a[pos..].chars().next() else { break };
                            pos += ch.len_utf8();
                            match ch {
                                'h' => { self.human = true; self.si = false; }
                                'H' => { self.human = true; self.si = true; }
                                'k' => { self.human = false; self.block_size = Some(1024); }
                                'm' => { self.human = false; self.block_size = Some(1048576); }
                                'P' => self.posix = true,
                                'i' => self.inodes = true,
                                'B' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.syntax_err(&help::missing_arg("df", "-B"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    if !self.set_block_size(&val) { return; }
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("df", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        paths.push(a.clone());
                    }
                    i += 1;
                }
                if paths.is_empty() {
                    self.queue.push_back(String::from("."));
                } else {
                    for p in paths {
                        self.queue.push_back(p);
                    }
                }
            }
            "request" => {
                if let Some(p) = self.queue.pop_front() {
                    Out(&mut self.rows).text(STATFS, &p);
                    self.current = p;
                }
            }
            "on_done" => {
                let Some(sf) = decode_statfs(event.data) else {
                    Out(&mut self.rows).text(STDERR, "df: failed to decode filesystem stats\n");
                    self.exit_code = 1;
                    return;
                };
                if !self.header_emitted {
                    self.header_emitted = true;
                    let hdr = if self.inodes {
                        String::from("Filesystem       Inodes    IUsed    IFree IUse% Mounted on\n")
                    } else if self.human {
                        String::from("Filesystem      Size  Used Avail Use% Mounted on\n")
                    } else if self.posix {
                        String::from("Filesystem     1024-blocks      Used Available Capacity Mounted on\n")
                    } else if let Some(1048576) = self.block_size {
                        String::from("Filesystem     1M-blocks      Used Available Use% Mounted on\n")
                    } else {
                        String::from("Filesystem     1K-blocks      Used Available Use% Mounted on\n")
                    };
                    self.lines.push(hdr);
                }
                let line = if self.inodes {
                    let used = sf.files.saturating_sub(sf.ffree);
                    let denom = used.saturating_add(sf.favail);
                    let pct = if denom == 0 { 0 } else { (used.saturating_mul(100).saturating_add(denom - 1)) / denom };
                    concat(&[
                        "prontobox   ",
                        &pad_left_space(&decimal(sf.files), 10), " ",
                        &pad_left_space(&decimal(used), 8), " ",
                        &pad_left_space(&decimal(sf.ffree), 8), " ",
                        &pad_left_space(&concat(&[&decimal(pct), "%"]), 4), " ",
                        &self.current, "\n",
                    ])
                } else {
                    let fr = sf.frsize.max(1);
                    let total_b = sf.blocks.saturating_mul(fr);
                    let free_b = sf.bfree.saturating_mul(fr);
                    let avail_b = sf.bavail.saturating_mul(fr);
                    let used_b = total_b.saturating_sub(free_b);
                    let denom_b = used_b.saturating_add(avail_b);
                    let pct = if denom_b == 0 { 0 } else { (used_b.saturating_mul(100).saturating_add(denom_b - 1)) / denom_b };
                    if self.human {
                        concat(&[
                            "prontobox   ",
                            &pad_left_space(&format_human_size(total_b, self.si), 8), " ",
                            &pad_left_space(&format_human_size(used_b, self.si), 5), " ",
                            &pad_left_space(&format_human_size(avail_b, self.si), 5), " ",
                            &pad_left_space(&concat(&[&decimal(pct), "%"]), 4), " ",
                            &self.current, "\n",
                        ])
                    } else {
                        let unit = self.block_size.unwrap_or(1024);
                        concat(&[
                            "prontobox   ",
                            &pad_left_space(&decimal(total_b / unit), 12), " ",
                            &pad_left_space(&decimal(used_b / unit), 9), " ",
                            &pad_left_space(&decimal(avail_b / unit), 9), " ",
                            &pad_left_space(&concat(&[&decimal(pct), "%"]), 4), " ",
                            &self.current, "\n",
                        ])
                    }
                };
                self.lines.push(line);
            }
            "on_err" => {
                self.exit_code = 1;
                let msg = concat(&["df: ", &self.current, ": ", &String::from_utf8_lossy(event.data), "\n"]);
                Out(&mut self.rows).text(STDERR, &msg);
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                for l in &self.lines {
                    out.text(STDOUT, l);
                }
                out.exit(self.exit_code);
            }
            _ => unreachable!(),
        }
    }
}
