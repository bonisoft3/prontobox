//! ln [-s] [-f] [-n] [-v] [-r] [-T] [-t DIR] TARGET [LINK_NAME] | TARGET... DIR.
use crate::common::{
    base_name, emit_link, emit_symlink, emit_unlink, err_msg, join_path, parent_dir,
    trim_trailing_slashes,
};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Out, DIR, STAT, STAT_FOLLOW, STDERR, STDOUT};

#[derive(Clone)]
struct LinkOp {
    target: String,
    link_path: String,
}

fn make_relative_target(target: &str, link_path: &str) -> String {
    if target.starts_with('/') {
        return String::from(target);
    }
    fn norm(p: &str) -> Vec<&str> {
        let mut st = Vec::new();
        for c in p.split('/') {
            if c.is_empty() || c == "." {
                continue;
            }
            if c == ".." && !st.is_empty() && *st.last().unwrap() != ".." {
                st.pop();
            } else {
                st.push(c);
            }
        }
        st
    }
    let from_dir = norm(parent_dir(link_path));
    let to_path = norm(target);
    let mut common = 0;
    while common < from_dir.len() && common < to_path.len() && from_dir[common] == to_path[common] {
        common += 1;
    }
    let mut parts = Vec::new();
    for _ in common..from_dir.len() {
        parts.push("..");
    }
    for p in &to_path[common..] {
        parts.push(*p);
    }
    if parts.is_empty() {
        String::from(".")
    } else {
        parts.join("/")
    }
}

#[derive(Default)]
pub struct Ln {
    symbolic: bool,
    force: bool,
    no_deref: bool,
    no_target_dir: bool,
    relative: bool,
    verbose: bool,
    target_dir: Option<String>,
    targets: Vec<String>,
    dst_arg: Option<String>,
    checking_dst: bool,
    checking_existing: bool,
    to_unlink: VecDeque<(String, proto::Entry)>,
    pending_op: Option<LinkOp>,
    active_op: Option<LinkOp>,
    ops: VecDeque<LinkOp>,
    ready_ops: VecDeque<LinkOp>,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_unlink", "to_symlink", "to_link",
    "read_args", "request_stat", "request_unlink", "request_symlink", "request_link", "finish",
    "observe_dst", "observe_dst_missing", "unlink_ok", "link_ok", "fail_link",
];

impl Ln {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["ln: ", msg, "\n"]));
        self.failed = true;
    }

    fn push_op(&mut self, target: String, link_path: String) {
        let tgt = if self.symbolic && self.relative {
            make_relative_target(&target, &link_path)
        } else {
            target
        };
        self.ops.push_back(LinkOp { target: tgt, link_path });
    }
}

impl Rules for Ln {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => self.checking_dst || (!self.failed && !self.ops.is_empty()),
            "to_unlink" => !self.to_unlink.is_empty(),
            "to_symlink" => self.symbolic && !self.failed && self.ops.is_empty() && !self.ready_ops.is_empty(),
            "to_link" => !self.symbolic && !self.failed && self.ops.is_empty() && !self.ready_ops.is_empty(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let args = proto::args(event.data);
                let mut operands = Vec::new();
                let mut literal = false;
                let mut i = 0;
                while i < args.len() {
                    let a = &args[i];
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("ln").unwrap_or_default());
                        return;
                    } else if !literal && a == "--symbolic" {
                        self.symbolic = true;
                    } else if !literal && a == "--force" {
                        self.force = true;
                    } else if !literal && a == "--no-dereference" {
                        self.no_deref = true;
                    } else if !literal && a == "--no-target-directory" {
                        self.no_target_dir = true;
                    } else if !literal && a == "--relative" {
                        self.relative = true;
                    } else if !literal && a == "--verbose" {
                        self.verbose = true;
                    } else if !literal && (a == "--target-directory" || a.starts_with("--target-directory=")) {
                        let v = if let Some(rest) = a.strip_prefix("--target-directory=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.out().text(STDERR, &help::missing_arg("ln", "--target-directory"));
                            self.failed = true;
                            return;
                        };
                        self.target_dir = Some(String::from(trim_trailing_slashes(v)));
                    } else if !literal && a.starts_with("--") {
                        self.out().text(STDERR, &help::invalid_opt("ln", a));
                        self.failed = true;
                        return;
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        let chars: Vec<char> = a[1..].chars().collect();
                        let mut k = 0;
                        while k < chars.len() {
                            match chars[k] {
                                's' => self.symbolic = true,
                                'f' => self.force = true,
                                'n' => self.no_deref = true,
                                'T' => self.no_target_dir = true,
                                'r' => self.relative = true,
                                'v' => self.verbose = true,
                                't' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.out().text(STDERR, &help::missing_arg("ln", "-t"));
                                        self.failed = true;
                                        return;
                                    };
                                    self.target_dir = Some(String::from(trim_trailing_slashes(&val)));
                                    break;
                                }
                                c => {
                                    self.out().text(STDERR, &help::invalid_short("ln", c));
                                    self.failed = true;
                                    return;
                                }
                            }
                            k += 1;
                        }
                    } else {
                        operands.push(a.clone());
                    }
                    i += 1;
                }
                if operands.is_empty() {
                    self.out().text(STDERR, &help::missing_operand("ln"));
                    self.failed = true;
                    return;
                }
                if let Some(td) = &self.target_dir {
                    if self.no_target_dir {
                        self.out().text(STDERR, &help::try_help("ln", "cannot combine --target-directory and --no-target-directory"));
                        self.failed = true;
                        return;
                    }
                    self.dst_arg = Some(td.clone());
                    self.targets = operands;
                    self.checking_dst = true;
                } else if operands.len() == 1 {
                    let t = operands.pop().unwrap();
                    let link_path = String::from(base_name(&t));
                    self.push_op(t, link_path);
                } else {
                    if self.no_target_dir && operands.len() > 2 {
                        self.out().text(STDERR, &help::try_help("ln", "extra operand with -T"));
                        self.failed = true;
                        return;
                    }
                    self.dst_arg = Some(String::from(trim_trailing_slashes(&operands.pop().unwrap())));
                    self.targets = operands;
                    self.checking_dst = true;
                }
            }
            "request_stat" => {
                if self.checking_dst {
                    let p = self.dst_arg.clone().unwrap_or_default();
                    let op = if self.no_deref || self.no_target_dir { STAT } else { STAT_FOLLOW };
                    self.out().text(op, &p);
                } else {
                    let op = self.ops.pop_front().unwrap();
                    let p = op.link_path.clone();
                    self.pending_op = Some(op);
                    self.checking_existing = true;
                    self.out().text(STAT, &p);
                }
            }
            "observe_dst" => {
                let e = proto::entries(event.data).into_iter().next().unwrap();
                if self.checking_dst {
                    self.checking_dst = false;
                    let dst = self.dst_arg.clone().unwrap();
                    let targets = core::mem::take(&mut self.targets);
                    if (self.target_dir.is_some() || targets.len() > 1) && e.kind != DIR {
                        self.fail(&concat(&["target '", &dst, "' is not a directory"]));
                        return;
                    }
                    if e.kind == DIR && !self.no_target_dir {
                        for t in targets {
                            let lp = join_path(&dst, base_name(&t));
                            self.push_op(t, lp);
                        }
                    } else {
                        let t = targets.into_iter().next().unwrap();
                        self.push_op(t, dst);
                    }
                } else if self.checking_existing {
                    self.checking_existing = false;
                    let op = self.pending_op.take().unwrap();
                    if self.force && e.kind != DIR {
                        self.to_unlink.push_back((op.link_path.clone(), e));
                    }
                    self.ready_ops.push_back(op);
                }
            }
            "observe_dst_missing" => {
                if self.checking_dst {
                    self.checking_dst = false;
                    let dst = self.dst_arg.clone().unwrap();
                    let targets = core::mem::take(&mut self.targets);
                    if self.target_dir.is_some() || targets.len() > 1 {
                        self.fail(&concat(&["target '", &dst, "' is not a directory"]));
                        return;
                    }
                    let t = targets.into_iter().next().unwrap();
                    self.push_op(t, dst);
                } else if self.checking_existing {
                    self.checking_existing = false;
                    if let Some(op) = self.pending_op.take() {
                        self.ready_ops.push_back(op);
                    }
                }
            }
            "request_unlink" => {
                let (lp, e) = self.to_unlink.pop_front().unwrap();
                emit_unlink(&mut self.out(), e.kind, e.size, e.mtime, &lp);
            }
            "unlink_ok" => {}
            "request_symlink" => {
                let op = self.ready_ops.pop_front().unwrap();
                let (t, lp) = (op.target.clone(), op.link_path.clone());
                self.active_op = Some(op);
                emit_symlink(&mut self.out(), &t, &lp);
            }
            "request_link" => {
                let op = self.ready_ops.pop_front().unwrap();
                let (t, lp) = (op.target.clone(), op.link_path.clone());
                self.active_op = Some(op);
                emit_link(&mut self.out(), &t, &lp);
            }
            "link_ok" => {
                if let Some(op) = self.active_op.take() {
                    if self.verbose {
                        let sep = if self.symbolic { "' -> '" } else { "' => '" };
                        let line = concat(&["'", &op.link_path, sep, &op.target, "'\n"]);
                        self.out().text(STDOUT, &line);
                    }
                }
            }
            "fail_link" => {
                let why = err_msg(event.data, 0);
                if let Some(op) = self.active_op.take() {
                    self.fail(&concat(&["failed to create link '", &op.link_path, "': ", &why]));
                } else {
                    self.fail(&why);
                }
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
