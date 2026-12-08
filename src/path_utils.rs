//! basename and dirname: strip directory and suffix or filename components.
use crate::common::trim_trailing_slashes;
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Out, STDERR, STDOUT};

pub struct PathUtil {
    is_dirname: bool,
    rows: Vec<u8>,
}

impl PathUtil {
    pub fn basename() -> Self { Self { is_dirname: false, rows: Vec::new() } }
    pub fn dirname() -> Self { Self { is_dirname: true, rows: Vec::new() } }
}

fn do_basename(path: &str, suffix: Option<&str>) -> String {
    if path.is_empty() { return String::new() }
    if path.bytes().all(|b| b == b'/') { return String::from("/") }
    let trimmed = trim_trailing_slashes(path);
    let base = match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    };
    if let Some(suf) = suffix {
        if !suf.is_empty() && base.len() > suf.len() && base.ends_with(suf) {
            return String::from(&base[..base.len() - suf.len()]);
        }
    }
    String::from(base)
}

fn do_dirname(path: &str) -> &str {
    if path.is_empty() { return "." }
    if path.bytes().all(|b| b == b'/') { return "/" }
    let trimmed = trim_trailing_slashes(path);
    match trimmed.rfind('/') {
        Some(0) => "/",
        Some(i) => {
            let prefix = &trimmed[..i];
            if prefix.bytes().all(|b| b == b'/') { "/" } else { trim_trailing_slashes(prefix) }
        }
        None => ".",
    }
}

impl Rules for PathUtil {
    fn implements(&self, name: &str) -> bool { name == "run" }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, _: &str, _: &Event) -> bool { unreachable!() }

    fn reduce(&mut self, name: &str, event: &Event) {
        if name != "run" { unreachable!() }
        let args = proto::args(event.data);
        if self.is_dirname {
            let mut idx = 0;
            let mut literal = false;
            let mut nul = false;
            let mut paths = Vec::new();
            while idx < args.len() {
                let a = &args[idx];
                if !literal && a == "--" {
                    literal = true;
                } else if !literal && a == "--help" {
                    let mut w = Out(&mut self.rows);
                    if let Some(txt) = help::full_help("dirname") {
                        w.text(STDOUT, &txt);
                    }
                    w.exit(0);
                    return;
                } else if !literal && a.starts_with("--") {
                    if a == "--zero" {
                        nul = true;
                    } else {
                        let mut w = Out(&mut self.rows);
                        w.text(STDERR, &help::invalid_opt("dirname", a));
                        w.exit(1);
                        return;
                    }
                } else if !literal && a.starts_with('-') && a.len() > 1 {
                    for ch in a[1..].chars() {
                        if ch == 'z' {
                            nul = true;
                        } else {
                            let mut w = Out(&mut self.rows);
                            w.text(STDERR, &help::invalid_short("dirname", ch));
                            w.exit(1);
                            return;
                        }
                    }
                } else {
                    paths.push(a.as_str());
                }
                idx += 1;
            }
            if paths.is_empty() {
                let mut w = Out(&mut self.rows);
                w.text(STDERR, &help::missing_operand("dirname"));
                w.exit(1);
                return;
            }
            let sep = if nul { 0 } else { b'\n' };
            let mut out = Vec::new();
            for p in paths {
                out.extend_from_slice(do_dirname(p).as_bytes());
                out.push(sep);
            }
            let mut w = Out(&mut self.rows);
            w.emit(STDOUT, &out);
            w.exit(0);
            return;
        }

        let mut multiple = false;
        let mut nul = false;
        let mut suffix: Option<String> = None;
        let mut paths = Vec::new();
        let mut i = 0;
        let mut literal = false;
        while i < args.len() {
            let a = &args[i];
            if !literal && a == "--" {
                literal = true;
            } else if !literal && a == "--help" {
                let mut w = Out(&mut self.rows);
                if let Some(txt) = help::full_help("basename") {
                    w.text(STDOUT, &txt);
                }
                w.exit(0);
                return;
            } else if !literal && a.starts_with("--") {
                if a == "--multiple" {
                    multiple = true;
                } else if a == "--zero" {
                    nul = true;
                } else if let Some(s) = a.strip_prefix("--suffix=") {
                    suffix = Some(String::from(s));
                    multiple = true;
                } else if a == "--suffix" {
                    i += 1;
                    let Some(v) = args.get(i) else {
                        let mut w = Out(&mut self.rows);
                        w.text(STDERR, &help::missing_arg("basename", "--suffix"));
                        w.exit(1);
                        return;
                    };
                    suffix = Some(v.clone());
                    multiple = true;
                } else {
                    let mut w = Out(&mut self.rows);
                    w.text(STDERR, &help::invalid_opt("basename", a));
                    w.exit(1);
                    return;
                }
            } else if !literal && a.starts_with('-') && a.len() > 1 {
                let mut pos = 1;
                while pos < a.len() {
                    let Some(ch) = a[pos..].chars().next() else { break };
                    pos += ch.len_utf8();
                    match ch {
                        'a' => multiple = true,
                        'z' => nul = true,
                        's' => {
                            let rest = &a[pos..];
                            if !rest.is_empty() {
                                suffix = Some(String::from(rest));
                            } else {
                                i += 1;
                                let Some(v) = args.get(i) else {
                                    let mut w = Out(&mut self.rows);
                                    w.text(STDERR, &help::missing_arg("basename", "-s"));
                                    w.exit(1);
                                    return;
                                };
                                suffix = Some(v.clone());
                            }
                            multiple = true;
                            break;
                        }
                        other => {
                            let mut w = Out(&mut self.rows);
                            w.text(STDERR, &help::invalid_short("basename", other));
                            w.exit(1);
                            return;
                        }
                    }
                }
            } else {
                paths.push(a.as_str());
            }
            i += 1;
        }
        if paths.is_empty() {
            let mut w = Out(&mut self.rows);
            w.text(STDERR, &help::missing_operand("basename"));
            w.exit(1);
            return;
        }
        let sep = if nul { 0 } else { b'\n' };
        let mut out = Vec::new();
        if multiple {
            for p in paths {
                out.extend_from_slice(do_basename(p, suffix.as_deref()).as_bytes());
                out.push(sep);
            }
        } else if paths.len() <= 2 {
            let suf = paths.get(1).copied();
            out.extend_from_slice(do_basename(paths[0], suf).as_bytes());
            out.push(sep);
        } else {
            let mut w = Out(&mut self.rows);
            w.text(STDERR, &help::try_help("basename", &concat(&["extra operand '", paths[2], "'"])));
            w.exit(1);
            return;
        }
        let mut w = Out(&mut self.rows);
        w.emit(STDOUT, &out);
        w.exit(0);
    }
}
