//! tee [-a] [-i] [FILE...]: copy stdin to stdout and owned temporary files, committed at EOF.
use crate::common::{emit_commit_temp, emit_temp_create, emit_u32, emit_write_file, err_msg, parent_dir};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, Out, CLOSE_FILE, FILE, OPEN_READ, READ_FILE, READ_STDIN, STDERR, STDOUT,
};

struct Target {
    path: String,
    handle: u32,
}

pub struct Tee {
    append: bool,
    create_queue: VecDeque<String>,
    append_queue: VecDeque<usize>,
    commit_queue: VecDeque<Target>,
    targets: Vec<Target>,
    cur_path: String,
    cur_target: Option<usize>,
    read_handle: Option<u32>,
    append_buf: Vec<u8>,
    append_eof: bool,
    write_queue: VecDeque<(u32, Vec<u8>)>,
    stdin_eof: bool,
    reading_done: bool,
    failed: bool,
    rows: Vec<u8>,
}

impl Default for Tee {
    fn default() -> Self {
        Self {
            append: false,
            create_queue: VecDeque::new(),
            append_queue: VecDeque::new(),
            commit_queue: VecDeque::new(),
            targets: Vec::new(),
            cur_path: String::new(),
            cur_target: None,
            read_handle: None,
            append_buf: Vec::new(),
            append_eof: false,
            write_queue: VecDeque::new(),
            stdin_eof: false,
            reading_done: false,
            failed: false,
            rows: Vec::new(),
        }
    }
}

const NAMES: &[&str] = &[
    "to_create", "to_open_append", "to_read", "to_commit", "append_eof", "has_write", "stdin_eof",
    "read_args", "request_temp", "request_open_append", "request_stdin", "request_commit", "finish",
    "temp_created", "fail_op", "open_and_read_append", "skip_append_open", "ingest_append",
    "request_close_append", "request_write_append", "request_read_append", "append_done",
    "ingest_stdin", "write_next", "mark_commit", "commit_done",
];

impl Tee {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }
    fn fail(&mut self, msg: &str) {
        self.out().text(STDERR, &concat(&["tee: ", msg, "\n"]));
        self.failed = true;
    }
    fn syntax_err(&mut self, msg: &str) {
        self.out().text(STDERR, msg);
        self.failed = true;
        self.create_queue.clear();
        self.reading_done = true;
    }
}

impl Rules for Tee {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_create" => !self.create_queue.is_empty(),
            "to_open_append" => !self.append_queue.is_empty(),
            "to_read" => !self.reading_done,
            "to_commit" => !self.commit_queue.is_empty(),
            "append_eof" => self.append_eof,
            "has_write" => !self.write_queue.is_empty(),
            "stdin_eof" => self.stdin_eof,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => {
                let mut literal = false;
                for a in proto::args(event.data) {
                    if !literal && a == "--" {
                        literal = true;
                    } else if !literal && a == "--help" {
                        if let Some(txt) = help::full_help("tee") {
                            self.out().text(STDOUT, &txt);
                        }
                        self.create_queue.clear();
                        self.reading_done = true;
                        return;
                    } else if !literal && a.starts_with("--") {
                        if a == "--append" {
                            self.append = true;
                        } else if a == "--ignore-interrupts" {
                        } else {
                            self.syntax_err(&help::invalid_opt("tee", &a));
                            return;
                        }
                    } else if !literal && a.starts_with('-') && a.len() > 1 {
                        for c in a[1..].chars() {
                            match c {
                                'a' => self.append = true,
                                'i' => {}
                                other => {
                                    self.syntax_err(&help::invalid_short("tee", other));
                                    return;
                                }
                            }
                        }
                    } else if a != "-" {
                        self.create_queue.push_back(a);
                    }
                }
            }
            "request_temp" => {
                self.cur_path = self.create_queue.pop_front().unwrap_or_default();
                let dir = String::from(parent_dir(&self.cur_path));
                let mut w = self.out();
                emit_temp_create(&mut w, 0o644, &dir);
            }
            "temp_created" => {
                let handle = proto::handle_from(event.data).unwrap_or(0);
                let idx = self.targets.len();
                self.targets.push(Target { path: core::mem::take(&mut self.cur_path), handle });
                if self.append {
                    self.append_queue.push_back(idx);
                }
            }
            "fail_op" => {
                let msg = concat(&[&self.cur_path, ": ", &err_msg(event.data, 0)]);
                self.fail(&msg);
            }
            "request_open_append" => {
                let idx = self.append_queue.pop_front();
                self.cur_target = idx;
                if let Some(i) = idx {
                    let p = self.targets[i].path.clone();
                    self.out().text(OPEN_READ, &p);
                }
            }
            "open_and_read_append" => {
                let h = proto::handle_from(event.data).unwrap_or(0);
                self.read_handle = Some(h);
                self.append_eof = false;
                emit_u32(&mut self.out(), READ_FILE, h);
            }
            "skip_append_open" => {
                self.cur_target = None;
            }
            "ingest_append" => {
                if event.data.is_empty() {
                    self.append_eof = true;
                } else {
                    self.append_buf = event.data.to_vec();
                }
            }
            "request_close_append" => {
                if let Some(h) = self.read_handle.take() {
                    emit_u32(&mut self.out(), CLOSE_FILE, h);
                }
            }
            "request_write_append" => {
                if let Some(i) = self.cur_target {
                    let h = self.targets[i].handle;
                    let data = core::mem::take(&mut self.append_buf);
                    let mut w = self.out();
                    emit_write_file(&mut w, h, &data);
                }
            }
            "request_read_append" => {
                if let Some(h) = self.read_handle {
                    emit_u32(&mut self.out(), READ_FILE, h);
                }
            }
            "append_done" => {
                self.cur_target = None;
            }
            "request_stdin" => {
                self.stdin_eof = false;
                self.out().emit(READ_STDIN, &[]);
            }
            "ingest_stdin" => {
                self.write_queue.clear();
                if event.data.is_empty() {
                    self.stdin_eof = true;
                } else {
                    self.out().emit(STDOUT, event.data);
                    for t in &self.targets {
                        self.write_queue.push_back((t.handle, event.data.to_vec()));
                    }
                }
            }
            "write_next" => {
                if let Some((h, bytes)) = self.write_queue.pop_front() {
                    let mut w = self.out();
                    emit_write_file(&mut w, h, &bytes);
                }
            }
            "mark_commit" => {
                self.reading_done = true;
                for t in core::mem::take(&mut self.targets) {
                    self.commit_queue.push_back(t);
                }
            }
            "request_commit" => {
                if let Some(t) = self.commit_queue.pop_front() {
                    self.cur_path = t.path.clone();
                    let mut w = self.out();
                    emit_commit_temp(&mut w, t.handle, 0, FILE, 0, 0, &t.path, "");
                }
            }
            "commit_done" => {
                if event.data.first().copied().unwrap_or(0) != 0 {
                    let why = err_msg(event.data, 1);
                    let p = core::mem::take(&mut self.cur_path);
                    self.fail(&concat(&[&p, ": ", &why]));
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
