//! mkdir [-p] [-v] [-m MODE] DIR...: create directories.
use crate::common::{emit_mkdir, emit_set_meta, err_msg, trim_trailing_slashes, ModeSpec};
use crate::help;
use alloc::{collections::{BTreeSet, VecDeque}, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{self, concat, Out, DIR, META_MODE, STAT, STDERR, STDOUT};

#[derive(Default)]
pub struct Mkdir {
    parents: bool,
    verbose: bool,
    mode: Option<u32>,
    stat_roots: VecDeque<VecDeque<String>>,
    leaf_dirs: BTreeSet<String>,
    stat_queue: VecDeque<String>,
    make_queue: VecDeque<String>,
    chmod_queue: VecDeque<String>,
    current: String,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_make", "to_chmod",
    "read_args", "request_stat", "request_mkdir", "request_chmod", "finish",
    "observe_existing", "observe_missing", "made_ok", "fail_mkdir", "chmod_ok",
];

impl Mkdir {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["mkdir: ", msg, "\n"]));
        self.failed = true;
    }

    fn ancestors_for(path: &str) -> VecDeque<String> {
        let p = trim_trailing_slashes(path);
        let mut q = VecDeque::new();
        let mut prefix = String::new();
        for part in p.split('/').filter(|s| !s.is_empty()) {
            if !prefix.is_empty() { prefix.push('/'); }
            prefix.push_str(part);
            q.push_back(prefix.clone());
        }
        q
    }

    fn load_next_root(&mut self) {
        while self.stat_queue.is_empty() {
            if let Some(q) = self.stat_roots.pop_front() {
                for p in q {
                    if !self.stat_queue.contains(&p) && !self.make_queue.contains(&p) {
                        self.stat_queue.push_back(p);
                    }
                }
            } else {
                break;
            }
        }
    }

    fn parse_mode(&mut self, s: &str) -> bool {
        match ModeSpec::parse(s) {
            Some(spec) => {
                self.mode = Some(spec.apply(0o777, true));
                true
            }
            None => {
                self.out().text(STDERR, &help::invalid_arg("mkdir", "mode", s));
                self.failed = true;
                false
            }
        }
    }
}

impl Rules for Mkdir {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => !self.stat_queue.is_empty(),
            "to_make" => !self.make_queue.is_empty(),
            "to_chmod" => !self.chmod_queue.is_empty(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let args = proto::args(event.data);
                let mut dirs = Vec::new();
                let mut i = 0;
                let mut literal = false;
                while i < args.len() {
                    let a = &args[i];
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("mkdir").unwrap_or_default());
                        return;
                    } else if !literal && a == "--parents" {
                        self.parents = true;
                    } else if !literal && a == "--verbose" {
                        self.verbose = true;
                    } else if !literal && (a == "--mode" || a.starts_with("--mode=")) {
                        let val = if let Some(rest) = a.strip_prefix("--mode=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.out().text(STDERR, &help::missing_arg("mkdir", "--mode"));
                            self.failed = true;
                            return;
                        };
                        if !self.parse_mode(val) { return; }
                    } else if !literal && a.starts_with("--") {
                        self.out().text(STDERR, &help::invalid_opt("mkdir", a));
                        self.failed = true;
                        return;
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        let chars: Vec<char> = a[1..].chars().collect();
                        let mut k = 0;
                        while k < chars.len() {
                            match chars[k] {
                                'p' => self.parents = true,
                                'v' => self.verbose = true,
                                'm' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.out().text(STDERR, &help::missing_arg("mkdir", "-m"));
                                        self.failed = true;
                                        return;
                                    };
                                    if !self.parse_mode(&val) { return; }
                                    break;
                                }
                                c => {
                                    self.out().text(STDERR, &help::invalid_short("mkdir", c));
                                    self.failed = true;
                                    return;
                                }
                            }
                            k += 1;
                        }
                    } else {
                        dirs.push(a.clone());
                    }
                    i += 1;
                }
                if dirs.is_empty() {
                    self.out().text(STDERR, &help::missing_operand("mkdir"));
                    self.failed = true;
                    return;
                }
                for d in dirs {
                    let clean = String::from(trim_trailing_slashes(&d));
                    self.leaf_dirs.insert(clean.clone());
                    if self.parents {
                        self.stat_roots.push_back(Self::ancestors_for(&clean));
                    } else {
                        self.make_queue.push_back(clean);
                    }
                }
                self.load_next_root();
            }
            "request_stat" => {
                self.current = self.stat_queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                self.out().text(STAT, &p);
            }
            "observe_existing" => {
                let e = &proto::entries(event.data)[0];
                if e.kind != DIR {
                    let cur = self.current.clone();
                    self.fail(&concat(&["cannot create directory '", &cur, "': File exists"]));
                    self.stat_queue.clear();
                }
                if self.stat_queue.is_empty() {
                    self.load_next_root();
                }
            }
            "observe_missing" => {
                let msg = err_msg(event.data, 0);
                if msg == "outside the working directory" {
                    let cur = self.current.clone();
                    self.fail(&concat(&["cannot create directory '", &cur, "': ", &msg]));
                    self.stat_queue.clear();
                } else {
                    self.make_queue.push_back(self.current.clone());
                }
                if self.stat_queue.is_empty() {
                    self.load_next_root();
                }
            }
            "request_mkdir" => {
                self.current = self.make_queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let is_leaf = !self.parents || self.leaf_dirs.contains(&p);
                let mode = if is_leaf { self.mode.unwrap_or(0o777) } else { 0o777 };
                emit_mkdir(&mut self.out(), mode, &p);
            }
            "made_ok" => {
                if self.verbose {
                    let msg = concat(&["mkdir: created directory '", &self.current, "'\n"]);
                    self.out().text(STDOUT, &msg);
                }
                let is_leaf = !self.parents || self.leaf_dirs.contains(&self.current);
                if is_leaf && self.mode.is_some() {
                    self.chmod_queue.push_back(self.current.clone());
                }
            }
            "fail_mkdir" => {
                let cur = self.current.clone();
                self.fail(&concat(&["cannot create directory '", &cur, "': ", &err_msg(event.data, 0)]));
            }
            "request_chmod" => {
                let p = self.chmod_queue.pop_front().unwrap_or_default();
                let mode = self.mode.unwrap_or(0o755);
                emit_set_meta(&mut self.out(), META_MODE, mode, 0, 0, &p);
            }
            "chmod_ok" => {}
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
