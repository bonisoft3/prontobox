//! du's rules: the observed tree and the totals kept over it, the view.
//! Defaults to apparent bytes (`-b`) for prontobox determinism and supports
//! standard BusyBox flags (`-s`, `-a`, `-c`, `-h`, `-k`, `-m`, `-d`, `-L`, `-x`, `-l`, `-0`, `--watch`).
use crate::common::{format_human_size, parse_usize};
use crate::help;
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    string::String,
    vec::Vec,
};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{
    self, concat, decimal, Out, DIR, LIST, NEXT, STAT, STAT_FOLLOW, STDERR, STDOUT, WATCH,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum DuScale {
    Bytes,
    Kilo,
    Mega,
    Human,
}

impl Default for DuScale {
    fn default() -> Self { Self::Bytes }
}

#[derive(Default)]
pub struct Du {
    watch: bool,
    all_files: bool,
    grand_total: bool,
    max_depth: Option<usize>,
    scale: DuScale,
    dereference: bool,
    one_fs: bool,
    count_links: bool,
    null_delim: bool,
    failed: bool,
    reported: bool,
    roots: Vec<String>,
    root_devs: BTreeMap<String, u64>,
    seen_inodes: BTreeSet<(u64, u64)>,
    to_watch: VecDeque<String>,
    to_stat: VecDeque<String>,
    to_list: VecDeque<String>,
    current: String,
    seen: BTreeMap<String, (u8, u64)>,
    totals: BTreeMap<String, u64>,
    printed: BTreeMap<String, u64>,
    dirty: BTreeSet<String>,
    rows: Vec<u8>,
}

const NAMES: &[&str] = &[
    "to_watch", "to_stat", "to_list", "unreported", "watch_mode",
    "read_args", "request_watch", "request_stat", "request_list", "report", "print_changes", "finish",
    "observe_path", "lose_path", "reconcile", "lose_listing", "queue_changes",
];

impl Du {
    fn out(&mut self) -> Out<'_> { Out(&mut self.rows) }

    fn fail(&mut self, message: &str) {
        self.out().text(STDERR, &concat(&["du: ", message, "\n"]));
        self.failed = true;
    }

    fn root_for<'a>(&'a self, path: &str) -> Option<&'a str> {
        self.roots
            .iter()
            .filter(|r| path == r.as_str() || (path.starts_with(r.as_str()) && path.as_bytes().get(r.len()) == Some(&b'/')))
            .max_by_key(|r| r.len())
            .map(|r| r.as_str())
    }

    fn root_len(&self, path: &str) -> Option<usize> {
        self.root_for(path).map(|r| r.len())
    }

    fn rel_depth(&self, path: &str) -> usize {
        let Some(root) = self.root_for(path) else { return 0 };
        if path == root {
            return 0;
        }
        let rest = &path[root.len()..];
        rest.bytes().filter(|&b| b == b'/').count()
    }

    fn within_depth(&self, path: &str) -> bool {
        match self.max_depth {
            Some(max_d) => self.rel_depth(path) <= max_d,
            None => true,
        }
    }

    fn spread(&mut self, path: &str, delta: i64) {
        let Some(root) = self.root_len(path) else { return };
        let mut at = path.len();
        loop {
            let p = &path[..at];
            if let Some(t) = self.totals.get_mut(p) {
                *t = (*t as i64 + delta) as u64;
            }
            self.dirty.insert(String::from(p));
            if at <= root { break }
            match p.rfind('/') {
                Some(i) if i >= root => at = i,
                _ => break,
            }
        }
    }

    fn add(&mut self, path: String, kind: u8, size: u64) {
        if kind == DIR {
            self.totals.insert(path.clone(), 0);
            if self.watch { self.to_watch.push_back(path.clone()); }
            self.to_list.push_back(path.clone());
        }
        self.spread(&path, size as i64);
        self.seen.insert(path, (kind, size));
    }

    fn remove(&mut self, path: &str) {
        let Some(&(kind, size)) = self.seen.get(path) else { return };
        let total = if kind == DIR { self.totals[path] } else { size };
        self.spread(path, -(total as i64));
        let below = concat(&[path, "/"]);
        let gone: Vec<String> = self
            .seen
            .range(String::from(path)..)
            .take_while(|(p, _)| p.starts_with(path))
            .filter(|(p, _)| p.as_str() == path || p.starts_with(&below))
            .map(|(p, _)| p.clone())
            .collect();
        for p in gone {
            self.seen.remove(&p);
            self.totals.remove(&p);
            self.dirty.insert(p);
        }
    }

    fn observe_entry(&mut self, path: String, e: &proto::Entry, is_root: bool) {
        if is_root {
            self.root_devs.insert(path.clone(), e.dev);
        } else if self.one_fs && e.kind == DIR {
            if let Some(root) = self.root_for(&path) {
                if let Some(&rdev) = self.root_devs.get(root) {
                    if e.dev != rdev {
                        return;
                    }
                }
            }
        }
        let mut size = if e.kind == DIR { 0 } else { e.size };
        if e.kind != DIR && !self.watch && !self.count_links && e.ino != 0 && e.nlink > 1 {
            if !self.seen_inodes.insert((e.dev, e.ino)) {
                size = 0;
            }
        }
        match self.seen.get(&path).copied() {
            None => self.add(path, e.kind, size),
            Some((k, _)) if k != e.kind => {
                self.remove(&path);
                self.add(path, e.kind, size);
            }
            Some((_, old)) => {
                self.spread(&path, size as i64 - old as i64);
                self.seen.insert(path, (e.kind, size));
            }
        }
    }

    fn children(&self, dir: &str) -> Vec<String> {
        let below = concat(&[dir, "/"]);
        self.seen
            .range(below.clone()..)
            .take_while(|(p, _)| p.starts_with(&below))
            .filter(|(p, _)| !p[below.len()..].contains('/'))
            .map(|(p, _)| p.clone())
            .collect()
    }

    fn view(&self, path: &str) -> Option<u64> {
        self.totals.get(path).copied().or_else(|| {
            if self.roots.iter().any(|r| r == path) || self.all_files {
                self.seen.get(path).map(|s| s.1)
            } else {
                None
            }
        })
    }

    fn format_size(&self, bytes: u64) -> String {
        match self.scale {
            DuScale::Bytes => decimal(bytes),
            DuScale::Kilo => decimal(bytes.div_ceil(1024)),
            DuScale::Mega => decimal(bytes.div_ceil(1024 * 1024)),
            DuScale::Human => format_human_size(bytes, false),
        }
    }

    fn row(&mut self, path: &str, size: Option<u64>) {
        let size = match size {
            Some(n) => self.format_size(n),
            None => String::from("-"),
        };
        let end = if self.null_delim { "\0" } else { "\n" };
        self.out().text(STDOUT, &concat(&[&size, "\t", path, end]));
    }

    fn finish_early_err(&mut self, msg: String) {
        self.out().text(STDERR, &msg);
        self.failed = true;
        self.reported = true;
        self.watch = false;
        self.to_stat.clear();
        self.roots.clear();
    }
}

impl Rules for Du {
    fn implements(&self, name: &str) -> bool { NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }

    fn guard(&mut self, name: &str, _: &Event) -> bool {
        match name {
            "to_watch" => !self.to_watch.is_empty(),
            "to_stat" => !self.to_stat.is_empty(),
            "to_list" => !self.to_list.is_empty(),
            "unreported" => !self.reported,
            "watch_mode" => self.watch,
            _ => unreachable!(),
        }
    }

    fn reduce(&mut self, name: &str, event: &Event) {
        let e = event.data;
        match name {
            "read_args" => {
                let args = proto::args(e);
                let mut i = 0;
                let mut opts_done = false;
                while i < args.len() {
                    let a = &args[i];
                    if !opts_done && a == "--" {
                        opts_done = true;
                    } else if !opts_done && a == "--help" {
                        self.out().text(STDOUT, &help::full_help("du").unwrap_or_default());
                        self.reported = true;
                        self.watch = false;
                        return;
                    } else if !opts_done && a == "--watch" {
                        self.watch = true;
                    } else if !opts_done && a == "--all" {
                        self.all_files = true;
                    } else if !opts_done && a == "--summarize" {
                        self.max_depth = Some(0);
                    } else if !opts_done && a == "--total" {
                        self.grand_total = true;
                    } else if !opts_done && a == "--bytes" {
                        self.scale = DuScale::Bytes;
                    } else if !opts_done && a == "--human-readable" {
                        self.scale = DuScale::Human;
                    } else if !opts_done && a == "--dereference" {
                        self.dereference = true;
                    } else if !opts_done && a == "--one-file-system" {
                        self.one_fs = true;
                    } else if !opts_done && a == "--count-links" {
                        self.count_links = true;
                    } else if !opts_done && a == "--null" {
                        self.null_delim = true;
                    } else if !opts_done && (a == "--max-depth" || a.starts_with("--max-depth=")) {
                        let val = if let Some(rest) = a.strip_prefix("--max-depth=") {
                            rest
                        } else if i + 1 < args.len() {
                            i += 1;
                            args[i].as_str()
                        } else {
                            self.finish_early_err(help::missing_arg("du", "--max-depth"));
                            return;
                        };
                        match parse_usize(val) {
                            Some(d) => self.max_depth = Some(d),
                            None => {
                                self.finish_early_err(help::invalid_arg("du", "maximum depth", val));
                                return;
                            }
                        }
                    } else if !opts_done && a.starts_with("--") {
                        self.finish_early_err(help::invalid_opt("du", a));
                        return;
                    } else if !opts_done && a.starts_with('-') && a.len() > 1 {
                        let chars: Vec<char> = a[1..].chars().collect();
                        let mut k = 0;
                        while k < chars.len() {
                            match chars[k] {
                                'b' => self.scale = DuScale::Bytes,
                                'k' => self.scale = DuScale::Kilo,
                                'm' => self.scale = DuScale::Mega,
                                'h' => self.scale = DuScale::Human,
                                's' => self.max_depth = Some(0),
                                'a' => self.all_files = true,
                                'c' => self.grand_total = true,
                                'L' => self.dereference = true,
                                'x' => self.one_fs = true,
                                'l' => self.count_links = true,
                                '0' => self.null_delim = true,
                                'd' => {
                                    let rest: String = chars[k + 1..].iter().collect();
                                    let val = if !rest.is_empty() {
                                        rest
                                    } else if i + 1 < args.len() {
                                        i += 1;
                                        args[i].clone()
                                    } else {
                                        self.finish_early_err(help::missing_arg("du", "-d"));
                                        return;
                                    };
                                    match parse_usize(&val) {
                                        Some(d) => self.max_depth = Some(d),
                                        None => {
                                            self.finish_early_err(help::invalid_arg("du", "maximum depth", &val));
                                            return;
                                        }
                                    }
                                    break;
                                }
                                other => {
                                    self.finish_early_err(help::invalid_short("du", other));
                                    return;
                                }
                            }
                            k += 1;
                        }
                    } else {
                        let trimmed = if a.len() > 1 { a.trim_end_matches('/') } else { a.as_str() };
                        self.roots.push(String::from(trimmed));
                    }
                    i += 1;
                }
                if self.roots.is_empty() {
                    self.roots.push(String::from("."));
                }
                self.to_stat = self.roots.iter().cloned().collect();
            }
            "request_watch" => {
                let p = self.to_watch.pop_front().unwrap_or_default();
                self.out().text(WATCH, &p);
            }
            "request_stat" => {
                self.current = self.to_stat.pop_front().unwrap_or_default();
                let p = self.current.clone();
                let op = if self.dereference { STAT_FOLLOW } else { STAT };
                self.out().text(op, &p);
            }
            "request_list" => {
                self.current = self.to_list.pop_front().unwrap_or_default();
                let p = self.current.clone();
                self.out().text(LIST, &p);
            }
            "report" => {
                let paths: Vec<String> = self
                    .seen
                    .keys()
                    .filter(|p| {
                        let is_dir = self.totals.contains_key(*p);
                        let is_root = self.roots.iter().any(|r| r == *p);
                        (is_dir || is_root || self.all_files) && self.within_depth(p)
                    })
                    .cloned()
                    .collect();
                for p in paths {
                    let size = self.view(&p);
                    self.row(&p, size);
                    if let Some(n) = size {
                        self.printed.insert(p, n);
                    }
                }
                if self.grand_total {
                    let sum: u64 = self.roots.iter().filter_map(|r| self.view(r)).sum();
                    self.row("total", Some(sum));
                }
                self.dirty.clear();
                self.reported = true;
            }
            "print_changes" => {
                let dirty: Vec<String> = core::mem::take(&mut self.dirty).into_iter().collect();
                for p in dirty {
                    if !self.within_depth(&p) {
                        continue;
                    }
                    let now = self.view(&p);
                    if now == self.printed.get(&p).copied() {
                        continue;
                    }
                    self.row(&p, now);
                    match now {
                        Some(n) => { self.printed.insert(p, n); }
                        None => { self.printed.remove(&p); }
                    }
                }
                self.out().emit(NEXT, &[]);
            }
            "finish" => {
                let code = self.failed as u8;
                self.out().exit(code);
            }
            "observe_path" => {
                let entry = &proto::entries(e)[0];
                let path = self.current.clone();
                let known = self.seen.contains_key(&path);
                let is_root = self.roots.iter().any(|r| r == &path);
                self.observe_entry(path.clone(), entry, is_root);
                if known && entry.kind == DIR {
                    self.to_list.push_back(path);
                }
            }
            "lose_path" => {
                let path = self.current.clone();
                if !self.reported {
                    self.fail(&concat(&["cannot access '", &path, "': ", &String::from_utf8_lossy(e)]));
                }
                self.remove(&path);
            }
            "reconcile" => {
                let dir = self.current.clone();
                if !self.seen.contains_key(&dir) {
                    return;
                }
                let listed = proto::entries(e);
                let names: BTreeSet<String> = listed.iter().map(|x| concat(&[&dir, "/", &x.name])).collect();
                for gone in self.children(&dir).into_iter().filter(|p| !names.contains(p)) {
                    self.remove(&gone);
                }
                for x in listed {
                    self.observe_entry(concat(&[&dir, "/", &x.name]), &x, false);
                }
            }
            "lose_listing" => {
                let dir = self.current.clone();
                if !self.reported {
                    self.fail(&concat(&["cannot read directory '", &dir, "': ", &String::from_utf8_lossy(e)]));
                }
                self.remove(&dir);
            }
            "queue_changes" => {
                for p in e.split(|&b| b == 0).filter(|p| !p.is_empty()) {
                    let p = String::from_utf8_lossy(p).into_owned();
                    if self.seen.contains_key(&p) && !self.to_stat.contains(&p) {
                        self.to_stat.push_back(p);
                    }
                }
            }
            _ => unreachable!(),
        }
    }
}
