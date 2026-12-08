//! rmdir [-p] [-v] [--ignore-fail-on-non-empty] DIR...: remove empty directories.
use crate::common::{emit_unlink, err_msg, parent_dir, trim_trailing_slashes};
use crate::help;
use alloc::{collections::VecDeque, string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, Out, DIR, STDERR, STDOUT};

const NAMES: &[&str] = &["to_remove", "read_args", "request_unlink", "done_unlink", "finish"];

struct RemoveItem {
    path: String,
    from_parents: bool,
}

#[derive(Default)]
pub struct Rmdir {
    parents: bool,
    ignore_non_empty: bool,
    verbose: bool,
    queue: VecDeque<RemoveItem>,
    current: Option<RemoveItem>,
    exit_code: u8,
    rows: Vec<u8>,
}

impl Rmdir {
    fn parse_args(&mut self, argv: &[String]) {
        let mut opts_done = false;
        let mut paths = Vec::new();
        for a in argv {
            if !opts_done && a == "--" {
                opts_done = true;
                continue;
            }
            if !opts_done && a == "--help" {
                Out(&mut self.rows).text(STDOUT, &help::full_help("rmdir").unwrap_or_default());
                return;
            }
            if !opts_done && a.starts_with("--") {
                if a == "--ignore-fail-on-non-empty" {
                    self.ignore_non_empty = true;
                } else if a == "--parents" {
                    self.parents = true;
                } else if a == "--verbose" {
                    self.verbose = true;
                } else {
                    Out(&mut self.rows).text(STDERR, &help::invalid_opt("rmdir", a));
                    self.exit_code = 1;
                    return;
                }
            } else if !opts_done && a.starts_with('-') && a.len() > 1 {
                for c in a[1..].chars() {
                    match c {
                        'p' => self.parents = true,
                        'v' => self.verbose = true,
                        _ => {
                            Out(&mut self.rows).text(STDERR, &help::invalid_short("rmdir", c));
                            self.exit_code = 1;
                            return;
                        }
                    }
                }
            } else {
                paths.push(a.clone());
            }
        }
        if paths.is_empty() {
            Out(&mut self.rows).text(STDERR, &help::missing_operand("rmdir"));
            self.exit_code = 1;
            return;
        }
        for p in paths {
            self.queue.push_back(RemoveItem { path: p, from_parents: false });
        }
    }
}

impl Rules for Rmdir {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_remove" => !self.queue.is_empty(),
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        match name {
            "read_args" => self.parse_args(&args(event.data)),
            "request_unlink" => {
                if let Some(item) = self.queue.pop_front() {
                    emit_unlink(&mut Out(&mut self.rows), DIR, 0, 0, &item.path);
                    self.current = Some(item);
                }
            }
            "done_unlink" => {
                let Some(item) = self.current.take() else { return };
                let status = event.data.first().copied().unwrap_or(2);
                if status == 0 {
                    if self.verbose {
                        let line = concat(&["rmdir: removing directory, '", &item.path, "'\n"]);
                        Out(&mut self.rows).text(STDOUT, &line);
                    }
                    if self.parents {
                        let parent = parent_dir(trim_trailing_slashes(&item.path));
                        if parent != "." && parent != "/" && !parent.is_empty() {
                            self.queue.push_front(RemoveItem {
                                path: String::from(parent),
                                from_parents: true,
                            });
                        }
                    }
                } else if status == 1 && (self.ignore_non_empty || item.from_parents && self.ignore_non_empty) {
                    // ignore non-empty when requested
                } else {
                    self.exit_code = 1;
                    let msg = concat(&["rmdir: failed to remove '", &item.path, "': ", &err_msg(event.data, 1), "\n"]);
                    Out(&mut self.rows).text(STDERR, &msg);
                }
            }
            "finish" => Out(&mut self.rows).exit(self.exit_code),
            _ => unreachable!(),
        }
    }
}
