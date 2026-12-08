//! touch [-c] [-a] [-m] [-h] [-t STAMP] [-d DATE] [--time=WORD] FILE...: update timestamps or create files.
use crate::common::{
    emit_commit_temp, emit_set_meta, emit_temp_create, err_msg, parent_dir, parse_date_input,
    parse_touch_timestamp,
};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, COMMIT_NO_REPLACE, DONE_EXISTS, META_ATIME, META_ATIME_NOW, META_MTIME,
    META_MTIME_NOW, META_NOFOLLOW, STAT, STAT_FOLLOW, STDERR, STDOUT,
};

#[derive(Default)]
pub struct Touch {
    no_create: bool,
    no_deref: bool,
    only_atime: bool,
    only_mtime: bool,
    stamp: Option<u64>,
    stat_queue: VecDeque<String>,
    create_queue: VecDeque<String>,
    meta_queue: VecDeque<String>,
    current: String,
    failed: bool,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_stat", "to_create", "to_set_meta",
    "read_args", "request_stat", "request_temp", "request_set_meta", "finish",
    "observe_exists", "observe_missing", "request_commit", "fail_op", "commit_ok", "meta_ok",
];

impl Touch {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["touch: ", msg, "\n"]));
        self.failed = true;
    }

    fn meta_flags_and_times(&self) -> (u8, u64, u64) {
        let do_a = self.only_atime || !self.only_mtime;
        let do_m = self.only_mtime || !self.only_atime;
        let mut flags = 0u8;
        let t = self.stamp.unwrap_or(0);
        if do_a {
            flags |= if self.stamp.is_some() { META_ATIME } else { META_ATIME_NOW };
        }
        if do_m {
            flags |= if self.stamp.is_some() { META_MTIME } else { META_MTIME_NOW };
        }
        if self.no_deref {
            flags |= META_NOFOLLOW;
        }
        (flags, t, t)
    }
}

impl Rules for Touch {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_stat" => !self.stat_queue.is_empty(),
            "to_create" => !self.create_queue.is_empty(),
            "to_set_meta" => !self.meta_queue.is_empty(),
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
                    } else if !literal && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("touch").unwrap_or_default());
                        self.stat_queue.clear();
                        return;
                    } else if !literal && a == "--no-create" {
                        self.no_create = true;
                    } else if !literal && a == "--no-dereference" {
                        self.no_deref = true;
                    } else if !literal && (a == "--date" || a.starts_with("--date=")) {
                        let val = if let Some(rest) = a.strip_prefix("--date=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.out().text(STDERR, &help::missing_arg("touch", "--date"));
                            self.failed = true;
                            self.stat_queue.clear();
                            return;
                        };
                        match parse_date_input(val) {
                            Some(ns) if ns >= 0 => self.stamp = Some(ns as u64),
                            _ => {
                                self.out().text(STDERR, &help::invalid_arg("touch", "date format", val));
                                self.failed = true;
                                self.stat_queue.clear();
                                return;
                            }
                        }
                    } else if !literal && (a == "--time" || a.starts_with("--time=")) {
                        let val = if let Some(rest) = a.strip_prefix("--time=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.out().text(STDERR, &help::missing_arg("touch", "--time"));
                            self.failed = true;
                            self.stat_queue.clear();
                            return;
                        };
                        match val {
                            "atime" | "access" | "use" => self.only_atime = true,
                            "mtime" | "modify" => self.only_mtime = true,
                            _ => {
                                self.out().text(STDERR, &help::invalid_arg("touch", "time argument", val));
                                self.failed = true;
                                self.stat_queue.clear();
                                return;
                            }
                        }
                    } else if !literal && a.starts_with("--") {
                        self.out().text(STDERR, &help::invalid_opt("touch", a));
                        self.failed = true;
                        self.stat_queue.clear();
                        return;
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        let chars: Vec<char> = a[1..].chars().collect();
                        let mut k = 0;
                        while k < chars.len() {
                            match chars[k] {
                                'c' => self.no_create = true,
                                'a' => self.only_atime = true,
                                'm' => self.only_mtime = true,
                                'h' => self.no_deref = true,
                                't' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.out().text(STDERR, &help::missing_arg("touch", "-t"));
                                        self.failed = true;
                                        self.stat_queue.clear();
                                        return;
                                    };
                                    match parse_touch_timestamp(&val) {
                                        Some(ts) => self.stamp = Some(ts),
                                        None => {
                                            self.out().text(STDERR, &help::invalid_arg("touch", "date format", &val));
                                            self.failed = true;
                                            self.stat_queue.clear();
                                            return;
                                        }
                                    }
                                    break;
                                }
                                'd' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.out().text(STDERR, &help::missing_arg("touch", "-d"));
                                        self.failed = true;
                                        self.stat_queue.clear();
                                        return;
                                    };
                                    match parse_date_input(&val) {
                                        Some(ns) if ns >= 0 => self.stamp = Some(ns as u64),
                                        _ => {
                                            self.out().text(STDERR, &help::invalid_arg("touch", "date format", &val));
                                            self.failed = true;
                                            self.stat_queue.clear();
                                            return;
                                        }
                                    }
                                    break;
                                }
                                c => {
                                    self.out().text(STDERR, &help::invalid_short("touch", c));
                                    self.failed = true;
                                    self.stat_queue.clear();
                                    return;
                                }
                            }
                            k += 1;
                        }
                    } else {
                        self.stat_queue.push_back(a.clone());
                    }
                    i += 1;
                }
                if self.stat_queue.is_empty() {
                    self.out().text(STDERR, &help::missing_operand("touch"));
                    self.failed = true;
                }
            }
            "request_stat" => {
                self.current = self.stat_queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let op = if self.no_deref { STAT } else { STAT_FOLLOW };
                self.out().text(op, &p);
            }
            "observe_exists" => {
                self.meta_queue.push_back(self.current.clone());
            }
            "observe_missing" => {
                let msg = err_msg(event.data, 0);
                if msg == "outside the working directory" {
                    let cur = self.current.clone();
                    self.fail(&concat(&["cannot touch '", &cur, "': ", &msg]));
                } else if !self.no_create {
                    self.create_queue.push_back(self.current.clone());
                }
            }
            "request_temp" => {
                self.current = self.create_queue.pop_front().unwrap_or_default();
                let parent = String::from(parent_dir(&self.current));
                emit_temp_create(&mut self.out(), 0o666, &parent);
            }
            "request_commit" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                let dst = self.current.clone();
                emit_commit_temp(&mut self.out(), h, COMMIT_NO_REPLACE, 0, 0, 0, &dst, "");
            }
            "commit_ok" => {
                match event.data.first().copied() {
                    Some(0) => {
                        if self.stamp.is_some() || self.only_atime || self.only_mtime {
                            self.meta_queue.push_back(self.current.clone());
                        }
                    }
                    Some(DONE_EXISTS) => {
                        self.meta_queue.push_back(self.current.clone());
                    }
                    _ => {
                        let cur = self.current.clone();
                        self.fail(&concat(&["cannot touch '", &cur, "': ", &err_msg(event.data, 1)]));
                    }
                }
            }
            "request_set_meta" => {
                self.current = self.meta_queue.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let (flags, at, mt) = self.meta_flags_and_times();
                emit_set_meta(&mut self.out(), flags, 0, at, mt, &p);
            }
            "meta_ok" => {}
            "fail_op" => {
                let cur = self.current.clone();
                self.fail(&concat(&["cannot touch '", &cur, "': ", &err_msg(event.data, 0)]));
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            _ => unreachable!(),
        }
    }
}
