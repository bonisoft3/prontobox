//! rm's rules: what they observe, as `context` records the machine's declared
//! `record` keeps; the plan, as the `plan` duckstream hands it back; and what
//! removing it answered.
use crate::common::err_msg;
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Delta, Out, Value, CONTEXT, DIR, LIST, STAT, STDERR, STDOUT, UNLINK};

struct Removal {
    kind: u8,
    size: u64,
    mtime: u64,
    path: String,
}

#[derive(Default)]
pub struct Rm {
    recursive: bool,
    force: bool,
    rm_dir: bool,
    verbose: bool,
    dry_run: bool,
    failed: bool,
    planned: bool,
    conflict: Option<String>,
    to_stat: VecDeque<String>,
    to_list: VecDeque<String>,
    observed: i64,
    plan: Vec<Removal>,
    removed: usize,
    current: String,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_list", "unplanned", "dry_run", "to_remove", "conflicted",
    "read_args", "request_stat", "request_list", "take_plan", "print_plan", "request_unlink", "finish",
    "observe_path", "observe_listing", "fail_path", "record_removal", "refuse",
];

fn is_dot_operand(path: &str) -> bool {
    let trimmed = path.trim_end_matches(|c| c == '/' || c == '\\');
    let base = trimmed.rsplit(|c| c == '/' || c == '\\').next().unwrap_or(trimmed);
    base.is_empty() || base == "." || base == ".."
}

impl Rm {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }

    fn fail(&mut self, message: &str) {
        self.out().text(STDERR, &concat(&["rm: ", message, "\n"]));
        self.failed = true;
    }

    fn fail_cli(&mut self, full_msg: String) {
        self.out().text(STDERR, &full_msg);
        self.failed = true;
        self.planned = true;
        self.dry_run = false;
        self.to_stat.clear();
    }

    fn observe(&mut self, e: &proto::Entry, path: String) {
        let dir = e.kind == DIR;
        if dir && self.recursive {
            self.to_list.push_back(path.clone());
        }
        let row = proto::record(&[
            ("seq", Value::Int(self.observed)),
            ("path", Value::Text(path)),
            ("kind", Value::Int(e.kind.into())),
            ("size", Value::Int(if dir { 0 } else { e.size as i64 })),
            ("mtime", Value::Int(if dir { 0 } else { e.mtime as i64 })),
        ]);
        self.observed += 1;
        self.out().emit(CONTEXT, &row);
    }
}

impl Rules for Rm {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => !self.to_stat.is_empty(),
            "to_list" => !self.to_list.is_empty(),
            "unplanned" => !self.planned,
            "dry_run" => self.dry_run,
            "to_remove" => self.removed < self.plan.len(),
            "conflicted" => self.conflict.is_some(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let mut opts_done = false;
                let mut operands = Vec::new();
                for a in proto::args(event.data) {
                    if !opts_done && a == "--" {
                        opts_done = true;
                    } else if !opts_done && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("rm").unwrap_or_default());
                        self.planned = true;
                        return;
                    } else if !opts_done && a == "--recursive" {
                        self.recursive = true;
                    } else if !opts_done && a == "--force" {
                        self.force = true;
                    } else if !opts_done && a == "--dir" {
                        self.rm_dir = true;
                    } else if !opts_done && a == "--verbose" {
                        self.verbose = true;
                    } else if !opts_done && a == "--dry-run" {
                        self.dry_run = true;
                    } else if !opts_done && a.starts_with("--") {
                        self.fail_cli(help::invalid_opt("rm", &a));
                        return;
                    } else if !opts_done && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                'r' | 'R' => self.recursive = true,
                                'f' => self.force = true,
                                'd' => self.rm_dir = true,
                                'v' => self.verbose = true,
                                'n' => self.dry_run = true,
                                _ => {
                                    self.fail_cli(help::invalid_short("rm", c));
                                    return;
                                }
                            }
                        }
                    } else {
                        operands.push(a);
                    }
                }
                if operands.is_empty() {
                    if self.force {
                        self.planned = true;
                    } else {
                        self.fail_cli(help::missing_operand("rm"));
                    }
                    return;
                }
                for op in operands {
                    if is_dot_operand(&op) {
                        self.fail(&concat(&["refusing to remove '.' or '..' directory: skipping '", &op, "'"]));
                    } else {
                        self.to_stat.push_back(op);
                    }
                }
            }
            "request_stat" => {
                self.current = self.to_stat.pop_front().unwrap_or_default();
                let p = self.current.clone();
                self.out().text(STAT, &p);
            }
            "request_list" => {
                self.current = self.to_list.pop_front().unwrap_or_default();
                let p = self.current.clone();
                self.out().text(LIST, &p);
            }
            "take_plan" => {
                for Delta { row, .. } in proto::deltas(event.data).into_iter().filter(|d| !d.gone) {
                    let (Some(path), Some(kind), Some(size), Some(mtime)) = (row[1].text(), row[2].int(), row[3].int(), row[4].int()) else { continue };
                    self.plan.push(Removal { kind: kind as u8, size: size as u64, mtime: mtime as u64, path: String::from(path) });
                }
                self.planned = true;
            }
            "print_plan" => {
                let lines: Vec<String> = self
                    .plan
                    .iter()
                    .map(|r| concat(&[if r.kind == DIR { "rmdir " } else { "unlink " }, &r.path, "\n"]))
                    .collect();
                for line in lines {
                    self.out().text(STDOUT, &line);
                }
                let code = self.failed as u8;
                self.out().exit(code);
            }
            "request_unlink" => {
                let r = &self.plan[self.removed];
                let mut row = Vec::with_capacity(17 + r.path.len());
                row.push(r.kind);
                row.extend_from_slice(&r.size.to_le_bytes());
                row.extend_from_slice(&r.mtime.to_le_bytes());
                row.extend_from_slice(r.path.as_bytes());
                self.current = r.path.clone();
                self.out().emit(UNLINK, &row);
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            "observe_path" => {
                let entry = &proto::entries(event.data)[0];
                let path = self.current.clone();
                if entry.kind == DIR && !self.recursive && !self.rm_dir {
                    self.fail(&concat(&["cannot remove '", &path, "': Is a directory"]));
                } else {
                    self.observe(entry, path);
                }
            }
            "observe_listing" => {
                for entry in proto::entries(event.data) {
                    let path = concat(&[&self.current, "/", &entry.name]);
                    self.observe(&entry, path);
                }
            }
            "fail_path" => {
                let path = self.current.clone();
                let why = err_msg(event.data, 0);
                if !(self.force && why.contains("no such file or directory")) {
                    self.fail(&concat(&["cannot remove '", &path, "': ", &why]));
                }
            }
            // The host answers 0 removed, 1 refused by the precondition, 2 failed.
            "record_removal" => {
                match event.data.first() {
                    Some(0) => {
                        if self.verbose {
                            let is_dir = self.plan.get(self.removed).map(|r| r.kind == DIR).unwrap_or(false);
                            let line = if is_dir {
                                concat(&["removed directory '", &self.current, "'\n"])
                            } else {
                                concat(&["removed '", &self.current, "'\n"])
                            };
                            self.out().text(STDOUT, &line);
                        }
                    }
                    Some(1) => self.conflict = Some(err_msg(event.data, 1)),
                    Some(2) => {
                        let path = self.current.clone();
                        let why = err_msg(event.data, 1);
                        if !(self.force && why.contains("no such file or directory")) {
                            self.fail(&concat(&["cannot remove '", &path, "': ", &why]));
                        }
                    }
                    _ => {}
                }
                self.removed += 1;
            }
            "refuse" => {
                let path = self.current.clone();
                let why = self.conflict.clone().unwrap_or_default();
                self.fail(&concat(&["refusing to remove '", &path, "': ", &why]));
                self.out().exit(1);
            }
            _ => unreachable!(),
        }
    }
}
