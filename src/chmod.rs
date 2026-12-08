//! chmod [-R] [-f] [-v] [-c] MODE FILE...: change file permission bits.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use crate::common::{emit_set_meta, join_path, ModeSpec};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    args, concat, entries, Out, DIR, LIST, META_MODE, STAT, STAT_FOLLOW, STDERR, STDOUT,
    SYMLINK_KIND,
};

const NAMES: &[&str] = &[
    "to_stat",
    "to_list",
    "to_apply",
    "read_args",
    "request_stat",
    "request_list",
    "request_apply",
    "finish",
    "observe_stat",
    "observe_list",
    "fail_op",
    "apply_ok",
];

enum Task {
    Stat(String),
    List(String),
    Apply { path: String, old_mode: u32, mode: u32 },
}

#[derive(Default)]
pub struct Chmod {
    recursive: bool,
    force: bool,
    verbose: bool,
    changes: bool,
    spec: Option<ModeSpec>,
    queue: VecDeque<Task>,
    current: Option<Task>,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Chmod {
    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.exit_code = 1;
        self.queue.clear();
    }

    fn parse_short_flags(&mut self, a: &str) -> bool {
        for ch in a[1..].chars() {
            match ch {
                'R' => self.recursive = true,
                'f' => self.force = true,
                'v' => self.verbose = true,
                'c' => self.changes = true,
                other => {
                    self.syntax_err(&help::invalid_short("chmod", other));
                    return false;
                }
            }
        }
        true
    }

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
                if let Some(txt) = help::full_help("chmod") {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.queue.clear();
                self.exit_code = 0;
                return;
            }
            if !opts_done && a.starts_with("--") {
                match a.as_str() {
                    "--recursive" => self.recursive = true,
                    "--silent" | "--quiet" => self.force = true,
                    "--verbose" => self.verbose = true,
                    "--changes" => self.changes = true,
                    _ => {
                        self.syntax_err(&help::invalid_opt("chmod", a));
                        return;
                    }
                }
                i += 1;
                continue;
            }
            if !opts_done && a.starts_with('-') && a.len() > 1 {
                let all_flags = a[1..].bytes().all(|b| matches!(b, b'R' | b'f' | b'v' | b'c'));
                if all_flags {
                    for b in a[1..].bytes() {
                        match b {
                            b'R' => self.recursive = true,
                            b'f' => self.force = true,
                            b'v' => self.verbose = true,
                            b'c' => self.changes = true,
                            _ => {}
                        }
                    }
                    i += 1;
                    continue;
                }
                if self.spec.is_none() {
                    if let Some(m) = ModeSpec::parse(a) {
                        self.spec = Some(m);
                        i += 1;
                        continue;
                    }
                }
                if !self.parse_short_flags(a) {
                    return;
                }
            }
            if self.spec.is_none() {
                match ModeSpec::parse(a) {
                    Some(m) => self.spec = Some(m),
                    None => {
                        self.syntax_err(&help::invalid_arg("chmod", "mode", a));
                        return;
                    }
                }
            } else {
                self.queue.push_back(Task::Stat(a.clone()));
            }
            i += 1;
        }
        if self.spec.is_none() || self.queue.is_empty() {
            self.syntax_err(&help::missing_operand("chmod"));
        }
    }

    fn report_err(&mut self, data: &[u8]) {
        self.exit_code = 1;
        if !self.force {
            let path = match &self.current {
                Some(Task::Stat(p)) | Some(Task::List(p)) | Some(Task::Apply { path: p, .. }) => p.as_str(),
                None => "",
            };
            let msg = concat(&["chmod: ", path, ": ", &String::from_utf8_lossy(data), "\n"]);
            Out(&mut self.rows).text(STDERR, &msg);
        }
        self.current = None;
    }
}

impl Rules for Chmod {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => matches!(self.queue.front(), Some(Task::Stat(_))),
            "to_list" => matches!(self.queue.front(), Some(Task::List(_))),
            "to_apply" => matches!(self.queue.front(), Some(Task::Apply { .. })),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => self.parse_args(&args(event.data)),
            "request_stat" => {
                if let Some(Task::Stat(p)) = self.queue.pop_front() {
                    Out(&mut self.rows).text(STAT_FOLLOW, &p);
                    self.current = Some(Task::Stat(p));
                }
            }
            "request_list" => {
                if let Some(Task::List(p)) = self.queue.pop_front() {
                    Out(&mut self.rows).text(LIST, &p);
                    self.current = Some(Task::List(p));
                }
            }
            "request_apply" => {
                if let Some(Task::Apply { path, old_mode, mode }) = self.queue.pop_front() {
                    emit_set_meta(&mut Out(&mut self.rows), META_MODE, mode, 0, 0, &path);
                    self.current = Some(Task::Apply { path, old_mode, mode });
                }
            }
            "observe_stat" => {
                let Some(Task::Stat(p)) = self.current.take() else { return };
                let Some(ent) = entries(event.data).into_iter().next() else { return };
                if let Some(spec) = &self.spec {
                    let old_mode = ent.mode & 0o7777;
                    let new_mode = spec.apply(ent.mode, ent.kind == DIR);
                    if self.recursive && ent.kind == DIR {
                        self.queue.push_front(Task::List(p.clone()));
                    }
                    self.queue.push_front(Task::Apply { path: p, old_mode, mode: new_mode });
                }
            }
            "observe_list" => {
                let Some(Task::List(dir)) = self.current.take() else { return };
                let Some(spec) = self.spec.clone() else { return };
                let mut kids = entries(event.data);
                kids.sort_by(|a, b| a.name.cmp(&b.name));
                for ent in kids.into_iter().rev() {
                    if ent.kind == SYMLINK_KIND {
                        continue;
                    }
                    let cp = join_path(&dir, &ent.name);
                    let old_mode = ent.mode & 0o7777;
                    let new_mode = spec.apply(ent.mode, ent.kind == DIR);
                    if self.recursive && ent.kind == DIR {
                        self.queue.push_front(Task::List(cp.clone()));
                    }
                    self.queue.push_front(Task::Apply { path: cp, old_mode, mode: new_mode });
                }
                let _ = STAT;
            }
            "apply_ok" => {
                if let Some(Task::Apply { path, old_mode, mode }) = &self.current {
                    if *mode != *old_mode && (self.verbose || self.changes) {
                        let msg = concat(&["mode of '", path, "' changed\n"]);
                        Out(&mut self.rows).text(STDOUT, &msg);
                    } else if self.verbose && !self.changes {
                        let msg = concat(&["mode of '", path, "' retained\n"]);
                        Out(&mut self.rows).text(STDOUT, &msg);
                    }
                }
                self.current = None;
            }
            "fail_op" => self.report_err(event.data),
            "finish" => Out(&mut self.rows).exit(self.exit_code),
            _ => unreachable!(),
        }
    }
}
