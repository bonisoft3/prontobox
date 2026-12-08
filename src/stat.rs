//! stat [-L] [-t] [-c FORMAT] [--printf=FORMAT] FILE...: display file or symlink status.
use crate::common::{err_msg, file_type_name, format_mode, format_utc_timestamp, octal_u32};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, Out, READLINK, STAT, STAT_FOLLOW, STDERR, STDOUT, SYMLINK_KIND,
};

struct Observed {
    path: String,
    entry: proto::Entry,
    link_target: Option<String>,
}

#[derive(Default)]
pub struct Stat {
    follow: bool,
    terse: bool,
    format: Option<String>,
    printf_mode: bool,
    queue: VecDeque<String>,
    observed: Vec<Observed>,
    pending_link: Option<usize>,
    current: String,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_readlink",
    "read_args", "request_stat", "request_readlink", "finish",
    "observe_stat", "fail_stat", "record_link",
];

fn hex_u64(mut v: u64) -> String {
    if v == 0 {
        return String::from("0");
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut buf = [0u8; 16];
    let mut i = buf.len();
    while v > 0 {
        i -= 1;
        buf[i] = HEX[(v & 0xf) as usize];
        v >>= 4;
    }
    String::from(core::str::from_utf8(&buf[i..]).unwrap_or("0"))
}

impl Stat {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["stat: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.queue.clear();
    }

    fn format_custom(&self, fmt: &str, obs: &Observed) -> String {
        let e = &obs.entry;
        let mut out = String::new();
        let bytes = fmt.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                match bytes[i] {
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'\\' => out.push('\\'),
                    b'\'' => out.push('\''),
                    b'"' => out.push('"'),
                    other => { out.push('\\'); out.push(char::from(other)); }
                }
                i += 1;
                continue;
            }
            if bytes[i] == b'%' && i + 1 < bytes.len() {
                i += 1;
                match bytes[i] {
                    b'n' => out.push_str(&obs.path),
                    b'N' => {
                        out.push('\'');
                        out.push_str(&obs.path);
                        out.push('\'');
                        if let Some(t) = &obs.link_target {
                            out.push_str(" -> '");
                            out.push_str(t);
                            out.push('\'');
                        }
                    }
                    b's' => out.push_str(&decimal(e.size)),
                    b'b' => out.push_str(&decimal((e.size + 511) / 512)),
                    b'B' => out.push_str("512"),
                    b'F' => out.push_str(file_type_name(e.kind)),
                    b'a' => out.push_str(&octal_u32(e.mode)),
                    b'A' => out.push_str(&format_mode(e.kind, e.mode)),
                    b'f' => out.push_str(&hex_u64(e.mode as u64)),
                    b'u' => out.push_str(&decimal(e.uid as u64)),
                    b'g' => out.push_str(&decimal(e.gid as u64)),
                    b'h' => out.push_str(&decimal(e.nlink)),
                    b'i' => out.push_str(&decimal(e.ino)),
                    b'd' => out.push_str(&decimal(e.dev)),
                    b'D' => out.push_str(&hex_u64(e.dev)),
                    b'm' => out.push('.'),
                    b'x' => out.push_str(&format_utc_timestamp(e.atime)),
                    b'y' => out.push_str(&format_utc_timestamp(e.mtime)),
                    b'z' => out.push_str(&format_utc_timestamp(e.ctime)),
                    b'X' => out.push_str(&decimal(e.atime / 1_000_000_000)),
                    b'Y' => out.push_str(&decimal(e.mtime / 1_000_000_000)),
                    b'Z' => out.push_str(&decimal(e.ctime / 1_000_000_000)),
                    b'%' => out.push('%'),
                    other => { out.push('%'); out.push(char::from(other)); }
                }
                i += 1;
                continue;
            }
            if let Some(ch) = fmt[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if !self.printf_mode {
            out.push('\n');
        }
        out
    }

    fn format_terse(&self, obs: &Observed) -> String {
        let e = &obs.entry;
        let blocks = (e.size + 511) / 512;
        concat(&[
            &obs.path, " ", &decimal(e.size), " ", &decimal(blocks), " ",
            &hex_u64(e.mode as u64), " ", &decimal(e.uid as u64), " ",
            &decimal(e.gid as u64), " ", &hex_u64(e.dev), " ",
            &decimal(e.ino), " ", &decimal(e.nlink), " 0 0 ",
            &decimal(e.atime / 1_000_000_000), " ",
            &decimal(e.mtime / 1_000_000_000), " ",
            &decimal(e.ctime / 1_000_000_000), " 4096\n",
        ])
    }

    fn format_default(&self, obs: &Observed) -> String {
        let e = &obs.entry;
        let name_part = match &obs.link_target {
            Some(t) => concat(&["'", &obs.path, "' -> '", t, "'"]),
            None => concat(&["'", &obs.path, "'"]),
        };
        concat(&[
            "  File: ", &name_part, "\n",
            "  Size: ", &decimal(e.size), "\tType: ", file_type_name(e.kind), "\n",
            "Device: ", &decimal(e.dev), "\tInode: ", &decimal(e.ino), "\tLinks: ", &decimal(e.nlink), "\n",
            "Access: (", &octal_u32(e.mode), "/", &format_mode(e.kind, e.mode), ")\tUid: ", &decimal(e.uid as u64), "\tGid: ", &decimal(e.gid as u64), "\n",
            "Access: ", &format_utc_timestamp(e.atime), "\n",
            "Modify: ", &format_utc_timestamp(e.mtime), "\n",
            "Change: ", &format_utc_timestamp(e.ctime), "\n",
        ])
    }
}

impl Rules for Stat {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => !self.queue.is_empty(),
            "to_readlink" => self.pending_link.is_some(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let args = proto::args(event.data);
                let mut i = 0;
                let mut literal = false;
                while i < args.len() {
                    let a = &args[i];
                    if !literal && a == "--" {
                        literal = true;
                        i += 1;
                        continue;
                    }
                    if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("stat") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.queue.clear();
                        return;
                    }
                    if !literal && a.starts_with("--") {
                        if a == "--dereference" {
                            self.follow = true;
                        } else if a == "--terse" {
                            self.terse = true;
                        } else if let Some(f) = a.strip_prefix("--format=") {
                            self.format = Some(String::from(f));
                            self.printf_mode = false;
                        } else if a == "--format" {
                            i += 1;
                            let Some(f) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("stat", "--format"));
                                return;
                            };
                            self.format = Some(f.clone());
                            self.printf_mode = false;
                        } else if let Some(f) = a.strip_prefix("--printf=") {
                            self.format = Some(String::from(f));
                            self.printf_mode = true;
                        } else if a == "--printf" {
                            i += 1;
                            let Some(f) = args.get(i) else {
                                self.syntax_err(&help::missing_arg("stat", "--printf"));
                                return;
                            };
                            self.format = Some(f.clone());
                            self.printf_mode = true;
                        } else {
                            self.syntax_err(&help::invalid_opt("stat", a));
                            return;
                        }
                        i += 1;
                        continue;
                    }
                    if !literal && a.starts_with('-') && a.len() > 1 {
                        let mut pos = 1;
                        while pos < a.len() {
                            let Some(ch) = a[pos..].chars().next() else { break };
                            pos += ch.len_utf8();
                            match ch {
                                'L' => self.follow = true,
                                't' => self.terse = true,
                                'c' => {
                                    let rest = &a[pos..];
                                    if !rest.is_empty() {
                                        self.format = Some(String::from(rest));
                                    } else {
                                        i += 1;
                                        let Some(f) = args.get(i) else {
                                            self.syntax_err(&help::missing_arg("stat", "-c"));
                                            return;
                                        };
                                        self.format = Some(f.clone());
                                    }
                                    self.printf_mode = false;
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("stat", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        self.queue.push_back(a.clone());
                    }
                    i += 1;
                }
                if self.queue.is_empty() {
                    self.syntax_err(&help::missing_operand("stat"));
                }
            }
            "request_stat" => {
                self.current = self.queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let op = if self.follow { STAT_FOLLOW } else { STAT };
                self.out().text(op, &p);
            }
            "observe_stat" => {
                let e = proto::entries(event.data).into_iter().next().unwrap();
                let is_link = e.kind == SYMLINK_KIND;
                self.observed.push(Observed { path: self.current.clone(), entry: e, link_target: None });
                if is_link { self.pending_link = Some(self.observed.len() - 1) }
            }
            "fail_stat" => {
                let cur = self.current.clone();
                self.fail(&concat(&["cannot stat '", &cur, "': ", &err_msg(event.data, 0)]));
            }
            "request_readlink" => {
                let idx = self.pending_link.unwrap();
                let p = self.observed[idx].path.clone();
                self.out().text(READLINK, &p);
            }
            "record_link" => {
                let idx = self.pending_link.take().unwrap();
                let target = if event.data.len() > 1 {
                    String::from_utf8_lossy(&event.data[1..]).into_owned()
                } else {
                    String::new()
                };
                self.observed[idx].link_target = Some(target);
            }
            "finish" => {
                let mut out = String::new();
                for obs in &self.observed {
                    if let Some(f) = &self.format {
                        out.push_str(&self.format_custom(f, obs));
                    } else if self.terse {
                        out.push_str(&self.format_terse(obs));
                    } else {
                        out.push_str(&self.format_default(obs));
                    }
                }
                if !out.is_empty() { self.out().text(STDOUT, &out) }
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
