//! mktemp [-d] [-p DIR] [-u] [-q] [-t] [--suffix=SUFF] [TEMPLATE]: create temporary file or directory safely.
use alloc::{string::String, vec::Vec};
use crate::common::{emit_commit_temp, emit_mkdir, emit_temp_create, err_msg, parent_dir};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, handle_from, Out, COMMIT_NO_REPLACE, DONE_EXISTS, ENTROPY, FILE, STDERR, STDOUT};

const NAMES: &[&str] = &[
    "failed",
    "dry_run",
    "make_dir",
    "should_retry",
    "read_args",
    "on_entropy",
    "on_dir_err",
    "temp_ok",
    "temp_err",
    "on_commit",
    "finish",
];

const MAX_RETRIES: u8 = 16;

#[derive(Default)]
pub struct Mktemp {
    dir_mode: bool,
    dry: bool,
    quiet: bool,
    help_shown: bool,
    tmpdir: Option<String>,
    template: Option<String>,
    suffix: Option<String>,
    target_path: String,
    temp_handle: u32,
    retries: u8,
    retry: bool,
    syntax_err: Option<String>,
    err: Option<String>,
    rows: Vec<u8>,
}

const ALPHANUM: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

fn build_name(tmpl: &str, suffix: Option<&str>, dir: Option<&str>, rand: &[u8]) -> Option<String> {
    let last_xxx = tmpl.rfind("XXX")?;
    let bytes = tmpl.as_bytes();
    let mut x_start = last_xxx;
    while x_start > 0 && bytes[x_start - 1] == b'X' {
        x_start -= 1;
    }
    let mut x_end = last_xxx + 3;
    while x_end < bytes.len() && bytes[x_end] == b'X' {
        x_end += 1;
    }
    if let Some(suf) = suffix {
        if suf.contains('/') || x_end != tmpl.len() {
            return None;
        }
    }
    let mut generated = String::with_capacity(tmpl.len() + suffix.map_or(0, str::len));
    generated.push_str(&tmpl[..x_start]);
    for i in 0..(x_end - x_start) {
        let b = rand[i % rand.len()];
        generated.push(char::from(ALPHANUM[(b as usize) % ALPHANUM.len()]));
    }
    generated.push_str(&tmpl[x_end..]);
    if let Some(suf) = suffix {
        generated.push_str(suf);
    }
    if let Some(d) = dir {
        let trimmed = if d.len() > 1 { d.trim_end_matches('/') } else { d };
        if trimmed == "." || trimmed.is_empty() {
            Some(generated)
        } else {
            Some(concat(&[trimmed, "/", &generated]))
        }
    } else {
        Some(generated)
    }
}

impl Mktemp {
    fn parse_args(&mut self, argv: &[String]) {
        let mut i = 0;
        let mut opts_done = false;
        while i < argv.len() {
            let a = &argv[i];
            if !opts_done && a == "--" {
                opts_done = true;
                i += 1;
                continue;
            }
            if !opts_done && a == "--help" {
                if let Some(txt) = help::full_help("mktemp") {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.help_shown = true;
                return;
            }
            if !opts_done && a.starts_with("--") {
                if a == "--directory" {
                    self.dir_mode = true;
                } else if a == "--dry-run" {
                    self.dry = true;
                } else if a == "--quiet" {
                    self.quiet = true;
                } else if a == "--tmpdir" {
                    self.tmpdir.get_or_insert_with(|| String::from("."));
                } else if let Some(v) = a.strip_prefix("--tmpdir=") {
                    self.tmpdir = Some(String::from(v));
                } else if let Some(v) = a.strip_prefix("--suffix=") {
                    self.suffix = Some(String::from(v));
                } else if a == "--suffix" {
                    i += 1;
                    let Some(v) = argv.get(i) else {
                        self.syntax_err = Some(help::missing_arg("mktemp", "--suffix"));
                        return;
                    };
                    self.suffix = Some(v.clone());
                } else {
                    self.syntax_err = Some(help::invalid_opt("mktemp", a));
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
                        'd' => self.dir_mode = true,
                        'u' => self.dry = true,
                        'q' => self.quiet = true,
                        't' => { self.tmpdir.get_or_insert_with(|| String::from(".")); }
                        'p' => {
                            let rest = &a[pos..];
                            if !rest.is_empty() {
                                self.tmpdir = Some(String::from(rest));
                            } else {
                                i += 1;
                                let Some(v) = argv.get(i) else {
                                    self.syntax_err = Some(help::missing_arg("mktemp", "-p"));
                                    return;
                                };
                                self.tmpdir = Some(v.clone());
                            }
                            break;
                        }
                        other => {
                            self.syntax_err = Some(help::invalid_short("mktemp", other));
                            return;
                        }
                    }
                }
            } else if self.template.is_none() {
                self.template = Some(a.clone());
            } else {
                self.syntax_err = Some(help::try_help("mktemp", "too many templates"));
                return;
            }
            i += 1;
        }
    }
}

impl Rules for Mktemp {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "failed" => self.syntax_err.is_some() || self.err.is_some() || self.help_shown,
            "dry_run" => self.dry,
            "make_dir" => self.dir_mode,
            "should_retry" => self.retry,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                self.parse_args(&args(event.data));
                if self.help_shown || self.syntax_err.is_some() || self.err.is_some() {
                    return;
                }
                let tmpl = self.template.as_deref().unwrap_or("tmp.XXXXXXXXXX");
                if !tmpl.contains("XXX") {
                    self.syntax_err = Some(help::try_help(
                        "mktemp",
                        &concat(&["too few X's in template '", tmpl, "'"]),
                    ));
                    return;
                }
                if let Some(suf) = &self.suffix {
                    if suf.contains('/') {
                        self.syntax_err = Some(help::try_help("mktemp", "invalid suffix containing '/'"));
                        return;
                    }
                }
                Out(&mut self.rows).emit(ENTROPY, &16u32.to_le_bytes());
            }
            "on_entropy" => {
                self.retry = false;
                let rand = if event.data.len() > 1 { &event.data[1..] } else { b"0123456789abcdef" };
                let tmpl = self.template.as_deref().unwrap_or("tmp.XXXXXXXXXX");
                let Some(path) = build_name(tmpl, self.suffix.as_deref(), self.tmpdir.as_deref(), rand) else {
                    self.syntax_err = Some(help::try_help(
                        "mktemp",
                        &concat(&["with --suffix, template '", tmpl, "' must end in X"]),
                    ));
                    return;
                };
                self.target_path = path;
                if self.dry {
                    return;
                }
                if self.dir_mode {
                    emit_mkdir(&mut Out(&mut self.rows), 0o700, &self.target_path);
                } else {
                    let parent = parent_dir(&self.target_path);
                    emit_temp_create(&mut Out(&mut self.rows), 0o600, parent);
                }
            }
            "on_dir_err" => {
                self.retry = false;
                let msg = String::from_utf8_lossy(event.data).into_owned();
                if msg.contains("file already exists") && self.retries < MAX_RETRIES {
                    self.retries += 1;
                    self.retry = true;
                    Out(&mut self.rows).emit(ENTROPY, &16u32.to_le_bytes());
                } else {
                    self.err = Some(concat(&["mktemp: failed to create '", &self.target_path, "': ", &msg, "\n"]));
                }
            }
            "temp_err" => {
                let msg = concat(&[
                    "mktemp: failed to create '",
                    &self.target_path,
                    "': ",
                    &String::from_utf8_lossy(event.data),
                    "\n",
                ]);
                let mut out = Out(&mut self.rows);
                if !self.quiet {
                    out.text(STDERR, &msg);
                }
                out.exit(1);
            }
            "temp_ok" => {
                self.temp_handle = handle_from(event.data).unwrap_or(0);
                emit_commit_temp(&mut Out(&mut self.rows), self.temp_handle, COMMIT_NO_REPLACE, FILE, 0, 0, &self.target_path, "");
            }
            "on_commit" => {
                self.retry = false;
                match event.data.first().copied() {
                    Some(0) => {}
                    Some(DONE_EXISTS) if self.retries < MAX_RETRIES => {
                        self.retries += 1;
                        self.retry = true;
                        Out(&mut self.rows).emit(ENTROPY, &16u32.to_le_bytes());
                    }
                    _ => {
                        let why = err_msg(event.data, 1);
                        self.err = Some(concat(&["mktemp: failed to create '", &self.target_path, "': ", &why, "\n"]));
                    }
                }
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                if self.help_shown {
                    out.exit(0);
                } else if let Some(msg) = &self.syntax_err {
                    out.text(STDERR, msg);
                    out.exit(1);
                } else if let Some(msg) = &self.err {
                    if !self.quiet {
                        out.text(STDERR, msg);
                    }
                    out.exit(1);
                } else {
                    let line = concat(&[&self.target_path, "\n"]);
                    out.text(STDOUT, &line);
                    out.exit(0);
                }
            }
            _ => unreachable!(),
        }
    }
}
