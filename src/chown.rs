//! chown and chgrp: change numeric owner/group using `_permWalk`.
use alloc::{collections::VecDeque, string::String, vec::Vec};
use crate::common::{emit_chown, join_path, parse_u64};
use crate::help;
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    args, concat, entries, Out, DIR, LIST, STAT, STAT_FOLLOW, STDERR, STDOUT,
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
    Apply { path: String, changed: bool },
}

#[derive(Default)]
pub struct ChownCmd {
    chgrp_only: bool,
    recursive: bool,
    nofollow: bool,
    force: bool,
    verbose: bool,
    changes: bool,
    uid: i32,
    gid: i32,
    queue: VecDeque<Task>,
    current: Option<Task>,
    exit_code: u8,
    rows: Vec<u8>,
}

fn parse_id(s: &str) -> Option<i32> {
    parse_u64(s).and_then(|v| i32::try_from(v).ok())
}

impl ChownCmd {
    pub fn chown() -> Self {
        Self { uid: -1, gid: -1, ..Self::default() }
    }
    pub fn chgrp() -> Self {
        Self { chgrp_only: true, uid: -1, gid: -1, ..Self::default() }
    }

    fn tool(&self) -> &'static str {
        if self.chgrp_only { "chgrp" } else { "chown" }
    }

    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.exit_code = 1;
        self.queue.clear();
    }

    fn parse_spec(&mut self, spec: &str) -> bool {
        if self.chgrp_only {
            match parse_id(spec) {
                Some(g) => { self.gid = g; true }
                None => false,
            }
        } else if let Some((u, g)) = spec.split_once(':').or_else(|| spec.split_once('.')) {
            if !u.is_empty() {
                let Some(uid) = parse_id(u) else { return false };
                self.uid = uid;
            }
            if !g.is_empty() {
                let Some(gid) = parse_id(g) else { return false };
                self.gid = gid;
            }
            !u.is_empty() || !g.is_empty()
        } else {
            match parse_id(spec) {
                Some(u) => { self.uid = u; true }
                None => false,
            }
        }
    }

    fn would_change(&self, ent: &pronto_cli::proto::Entry) -> bool {
        (self.uid >= 0 && ent.uid as i32 != self.uid)
            || (self.gid >= 0 && ent.gid as i32 != self.gid)
    }

    fn parse_args(&mut self, argv: &[String]) {
        let who = self.tool();
        let mut opts_done = false;
        let mut spec_done = false;
        for a in argv {
            if !opts_done && a == "--" {
                opts_done = true;
                continue;
            }
            if !opts_done && a == "--help" {
                if let Some(txt) = help::full_help(who) {
                    Out(&mut self.rows).text(STDOUT, &txt);
                }
                self.queue.clear();
                self.exit_code = 0;
                return;
            }
            if !opts_done && a.starts_with("--") {
                match a.as_str() {
                    "--recursive" => self.recursive = true,
                    "--no-dereference" => self.nofollow = true,
                    "--silent" | "--quiet" => self.force = true,
                    "--verbose" => self.verbose = true,
                    "--changes" => self.changes = true,
                    _ => {
                        self.syntax_err(&help::invalid_opt(who, a));
                        return;
                    }
                }
                continue;
            }
            if !opts_done && a.starts_with('-') && a.len() > 1 {
                for ch in a[1..].chars() {
                    match ch {
                        'R' => self.recursive = true,
                        'h' => self.nofollow = true,
                        'f' => self.force = true,
                        'v' => self.verbose = true,
                        'c' => self.changes = true,
                        other => {
                            self.syntax_err(&help::invalid_short(who, other));
                            return;
                        }
                    }
                }
                continue;
            }
            if !spec_done {
                if !self.parse_spec(a) {
                    let what = if self.chgrp_only { "group" } else { "spec" };
                    self.syntax_err(&help::invalid_arg(who, what, a));
                    return;
                }
                spec_done = true;
            } else {
                self.queue.push_back(Task::Stat(a.clone()));
            }
        }
        if !spec_done || self.queue.is_empty() {
            self.syntax_err(&help::missing_operand(who));
        }
    }

    fn report_err(&mut self, data: &[u8]) {
        self.exit_code = 1;
        if !self.force {
            let who = self.tool();
            let path = match &self.current {
                Some(Task::Stat(p)) | Some(Task::List(p)) | Some(Task::Apply { path: p, .. }) => p.as_str(),
                None => "",
            };
            let msg = concat(&[who, ": ", path, ": ", &String::from_utf8_lossy(data), "\n"]);
            Out(&mut self.rows).text(STDERR, &msg);
        }
        self.current = None;
    }
}

impl Rules for ChownCmd {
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
                    let op = if self.nofollow { STAT } else { STAT_FOLLOW };
                    Out(&mut self.rows).text(op, &p);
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
                if let Some(Task::Apply { path, changed }) = self.queue.pop_front() {
                    emit_chown(&mut Out(&mut self.rows), self.nofollow as u8, self.uid, self.gid, &path);
                    self.current = Some(Task::Apply { path, changed });
                }
            }
            "observe_stat" => {
                let Some(Task::Stat(p)) = self.current.take() else { return };
                let Some(ent) = entries(event.data).into_iter().next() else { return };
                let changed = self.would_change(&ent);
                if self.recursive && ent.kind == DIR {
                    self.queue.push_front(Task::List(p.clone()));
                }
                self.queue.push_front(Task::Apply { path: p, changed });
            }
            "observe_list" => {
                let Some(Task::List(dir)) = self.current.take() else { return };
                let mut kids = entries(event.data);
                kids.sort_by(|a, b| a.name.cmp(&b.name));
                for ent in kids.into_iter().rev() {
                    let cp = join_path(&dir, &ent.name);
                    let changed = self.would_change(&ent);
                    if self.recursive && ent.kind == DIR {
                        self.queue.push_front(Task::List(cp.clone()));
                    }
                    self.queue.push_front(Task::Apply { path: cp, changed });
                }
            }
            "apply_ok" => {
                if let Some(Task::Apply { path, changed }) = &self.current {
                    if *changed && (self.verbose || self.changes) {
                        let msg = concat(&["ownership of '", path, "' changed\n"]);
                        Out(&mut self.rows).text(STDOUT, &msg);
                    } else if self.verbose && !self.changes {
                        let msg = concat(&["ownership of '", path, "' retained\n"]);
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
