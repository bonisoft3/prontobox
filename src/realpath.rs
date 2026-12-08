//! realpath [-e|-m] [-L|-P|-s] [-q] [-z] [--relative-to=DIR] FILE...: resolve canonical or lexical paths inside cwd.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, Out, REALPATH, STDERR, STDOUT};

const NAMES: &[&str] = &["to_req", "read_args", "request", "on_done", "on_err", "finish"];

fn normalize_lexical(raw: &str) -> Option<String> {
    if raw.starts_with('/') || raw.starts_with('\\') {
        return None;
    }
    let mut stack: Vec<&str> = Vec::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop()?;
        } else {
            stack.push(seg);
        }
    }
    Some(if stack.is_empty() { String::from(".") } else { stack.join("/") })
}

fn rel_path(base: &str, target: &str) -> String {
    let base_segs: Vec<&str> = if base == "." || base.is_empty() {
        Vec::new()
    } else {
        base.split('/').filter(|s| !s.is_empty() && *s != ".").collect()
    };
    let tgt_segs: Vec<&str> = if target == "." || target.is_empty() {
        Vec::new()
    } else {
        target.split('/').filter(|s| !s.is_empty() && *s != ".").collect()
    };
    let mut common = 0;
    while common < base_segs.len() && common < tgt_segs.len() && base_segs[common] == tgt_segs[common] {
        common += 1;
    }
    let mut parts: Vec<&str> = Vec::new();
    for _ in common..base_segs.len() {
        parts.push("..");
    }
    parts.extend_from_slice(&tgt_segs[common..]);
    if parts.is_empty() {
        String::from(".")
    } else {
        parts.join("/")
    }
}

enum Req {
    Base(String),
    Target(String),
}

#[derive(Default)]
pub struct Realpath {
    missing_ok: bool,
    no_symlinks: bool,
    quiet: bool,
    nul: bool,
    relative_to: Option<String>,
    resolved_base: Option<String>,
    resolved_paths: Vec<String>,
    queue: VecDeque<Req>,
    current: Option<Req>,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Realpath {
    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.exit_code = 1;
        self.queue.clear();
        self.resolved_paths.clear();
    }
}

impl Rules for Realpath {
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
                        if let Some(txt) = help::full_help("realpath") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.queue.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a == "--canonicalize-existing" {
                            self.missing_ok = false;
                        } else if a == "--canonicalize-missing" {
                            self.missing_ok = true;
                        } else if a == "--no-symlinks" || a == "--strip" || a == "--logical" {
                            self.no_symlinks = true;
                        } else if a == "--physical" {
                            self.no_symlinks = false;
                        } else if a == "--quiet" {
                            self.quiet = true;
                        } else if a == "--zero" {
                            self.nul = true;
                        } else if let Some(d) = a.strip_prefix("--relative-to=") {
                            self.relative_to = Some(String::from(d));
                        } else if a == "--relative-to" {
                            i += 1;
                            let Some(d) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("realpath", "--relative-to"));
                                return;
                            };
                            self.relative_to = Some(d.clone());
                        } else {
                            self.syntax_err(&help::invalid_opt("realpath", a));
                            return;
                        }
                        i += 1;
                        continue;
                    }
                    if !opts_done && a.starts_with('-') && a.len() > 1 {
                        for ch in a[1..].chars() {
                            match ch {
                                'e' => self.missing_ok = false,
                                'm' => self.missing_ok = true,
                                's' | 'L' => self.no_symlinks = true,
                                'P' => self.no_symlinks = false,
                                'q' => self.quiet = true,
                                'z' => self.nul = true,
                                other => {
                                    self.syntax_err(&help::invalid_short("realpath", other));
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
                    self.syntax_err(&help::missing_operand("realpath"));
                    return;
                }
                if let Some(base) = self.relative_to.clone() {
                    if self.no_symlinks {
                        if let Some(norm) = normalize_lexical(&base) {
                            self.resolved_base = Some(norm);
                        } else {
                            self.exit_code = 1;
                            if !self.quiet {
                                let msg = concat(&["realpath: ", &base, ": outside the working directory\n"]);
                                Out(&mut self.rows).text(STDERR, &msg);
                            }
                            return;
                        }
                    } else {
                        self.queue.push_back(Req::Base(base));
                    }
                }
                for p in paths {
                    if self.no_symlinks {
                        if let Some(norm) = normalize_lexical(&p) {
                            self.resolved_paths.push(norm);
                        } else {
                            self.exit_code = 1;
                            if !self.quiet {
                                let msg = concat(&["realpath: ", &p, ": outside the working directory\n"]);
                                Out(&mut self.rows).text(STDERR, &msg);
                            }
                        }
                    } else {
                        self.queue.push_back(Req::Target(p));
                    }
                }
            }
            "request" => {
                if let Some(req) = self.queue.pop_front() {
                    let path = match &req {
                        Req::Base(p) | Req::Target(p) => p.clone(),
                    };
                    self.current = Some(req);
                    Out(&mut self.rows).text(REALPATH, &path);
                }
            }
            "on_done" => {
                let resolved = if event.data.len() > 1 {
                    String::from_utf8_lossy(&event.data[1..]).into_owned()
                } else {
                    String::from(".")
                };
                match self.current.take() {
                    Some(Req::Base(_)) => self.resolved_base = Some(resolved),
                    Some(Req::Target(_)) => self.resolved_paths.push(resolved),
                    None => {}
                }
            }
            "on_err" => {
                let err_s = String::from_utf8_lossy(event.data);
                match self.current.take() {
                    Some(Req::Base(b)) => {
                        if self.missing_ok && !err_s.contains("outside") {
                            if let Some(norm) = normalize_lexical(&b) {
                                self.resolved_base = Some(norm);
                                return;
                            }
                        }
                        self.exit_code = 1;
                        self.queue.clear();
                        if !self.quiet {
                            let msg = concat(&["realpath: ", &b, ": ", &err_s, "\n"]);
                            Out(&mut self.rows).text(STDERR, &msg);
                        }
                    }
                    Some(Req::Target(t)) => {
                        if self.missing_ok && !err_s.contains("outside") {
                            if let Some(norm) = normalize_lexical(&t) {
                                self.resolved_paths.push(norm);
                                return;
                            }
                        }
                        self.exit_code = 1;
                        if !self.quiet {
                            let msg = concat(&["realpath: ", &t, ": ", &err_s, "\n"]);
                            Out(&mut self.rows).text(STDERR, &msg);
                        }
                    }
                    None => {}
                }
            }
            "finish" => {
                let mut out_buf = Vec::new();
                for p in &self.resolved_paths {
                    let rendered = if let Some(base) = &self.resolved_base {
                        rel_path(base, p)
                    } else {
                        p.clone()
                    };
                    out_buf.extend_from_slice(rendered.as_bytes());
                    out_buf.push(if self.nul { 0 } else { b'\n' });
                }
                let mut out = Out(&mut self.rows);
                if !out_buf.is_empty() {
                    out.emit(STDOUT, &out_buf);
                }
                out.exit(self.exit_code);
            }
            _ => unreachable!(),
        }
    }
}
