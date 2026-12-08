//! cmp [-l] [-s] [-b] [-n LIMIT] [-i SKIP] FILE1 [FILE2]: compare two files byte by byte.
use crate::common::{err_msg, octal_u32, parse_size_suffix, StreamState, STREAM_NAMES};
use crate::help;
use alloc::{string::String, vec::Vec};
use pronto_cli::chart::{Event, Rules};
use pronto_cli::proto::{args, concat, decimal, Out, STDERR, STDOUT};

#[derive(Default)]
pub struct Cmp {
    silent: bool,
    list_all: bool,
    show_bytes: bool,
    limit: Option<usize>,
    skip1: usize,
    skip2: usize,
    help_shown: bool,
    left: Vec<u8>,
    right: Vec<u8>,
    left_name: String,
    right_name: String,
    input_idx: usize,
    stream: StreamState,
    bad_args: bool,
    rows: Vec<u8>,
}

fn parse_skip(spec: &str) -> Option<(usize, usize)> {
    if let Some((a, b)) = spec.split_once(':') {
        Some((parse_size_suffix(a)?, parse_size_suffix(b)?))
    } else {
        let s = parse_size_suffix(spec)?;
        Some((s, s))
    }
}

fn fmt_byte_repr(b: u8) -> String {
    if b == 0x7f {
        String::from("^?")
    } else if b < 0x20 {
        let mut s = String::from("^");
        s.push(char::from(b + 64));
        s
    } else if b < 0x7f {
        let mut s = String::new();
        s.push(char::from(b));
        s
    } else {
        concat(&["M-", &fmt_byte_repr(b & 0x7f)])
    }
}

impl Cmp {
    fn syntax_err(&mut self, msg: &str) {
        Out(&mut self.rows).text(STDERR, msg);
        self.bad_args = true;
        self.stream.inputs.clear();
    }
}

impl Rules for Cmp {
    fn implements(&self, name: &str) -> bool { STREAM_NAMES.contains(&name) }
    fn rows(&mut self) -> &mut Vec<u8> { &mut self.rows }
    fn guard(&mut self, name: &str, _: &Event) -> bool { self.stream.guard(name) }

    fn reduce(&mut self, name: &str, event: &Event) {
        if self.stream.handle_mechanical(name, event, &mut self.rows) {
            return;
        }
        match name {
            "read_args" => {
                let argv = args(event.data);
                let mut i = 0;
                let mut opts_done = false;
                let mut files = Vec::new();
                while i < argv.len() {
                    let a = &argv[i];
                    if !opts_done && a == "--" {
                        opts_done = true;
                        i += 1;
                        continue;
                    }
                    if !opts_done && a == "--help" {
                        if let Some(txt) = help::full_help("cmp") {
                            Out(&mut self.rows).text(STDOUT, &txt);
                        }
                        self.help_shown = true;
                        self.stream.inputs.clear();
                        return;
                    }
                    if !opts_done && a.starts_with("--") {
                        if a == "--silent" || a == "--quiet" {
                            self.silent = true;
                        } else if a == "--verbose" {
                            self.list_all = true;
                        } else if a == "--print-bytes" {
                            self.show_bytes = true;
                        } else if let Some(v) = a.strip_prefix("--bytes=") {
                            let Some(n) = parse_size_suffix(v) else {
                                self.syntax_err(&help::invalid_arg("cmp", "--bytes", v));
                                return;
                            };
                            self.limit = Some(n);
                        } else if a == "--bytes" {
                            i += 1;
                            let Some(v) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("cmp", "--bytes"));
                                return;
                            };
                            let Some(n) = parse_size_suffix(v) else {
                                self.syntax_err(&help::invalid_arg("cmp", "--bytes", v));
                                return;
                            };
                            self.limit = Some(n);
                        } else if let Some(v) = a.strip_prefix("--ignore-initial=") {
                            let Some((s1, s2)) = parse_skip(v) else {
                                self.syntax_err(&help::invalid_arg("cmp", "--ignore-initial", v));
                                return;
                            };
                            self.skip1 = s1;
                            self.skip2 = s2;
                        } else if a == "--ignore-initial" {
                            i += 1;
                            let Some(v) = argv.get(i) else {
                                self.syntax_err(&help::missing_arg("cmp", "--ignore-initial"));
                                return;
                            };
                            let Some((s1, s2)) = parse_skip(v) else {
                                self.syntax_err(&help::invalid_arg("cmp", "--ignore-initial", v));
                                return;
                            };
                            self.skip1 = s1;
                            self.skip2 = s2;
                        } else {
                            self.syntax_err(&help::invalid_opt("cmp", a));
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
                                's' => self.silent = true,
                                'l' => self.list_all = true,
                                'b' => self.show_bytes = true,
                                'n' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.syntax_err(&help::missing_arg("cmp", "-n"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    let Some(n) = parse_size_suffix(&val) else {
                                        self.syntax_err(&help::invalid_arg("cmp", "byte limit", &val));
                                        return;
                                    };
                                    self.limit = Some(n);
                                    break;
                                }
                                'i' => {
                                    let rest = &a[pos..];
                                    let val = if !rest.is_empty() {
                                        String::from(rest)
                                    } else {
                                        i += 1;
                                        let Some(v) = argv.get(i) else {
                                            self.syntax_err(&help::missing_arg("cmp", "-i"));
                                            return;
                                        };
                                        v.clone()
                                    };
                                    let Some((s1, s2)) = parse_skip(&val) else {
                                        self.syntax_err(&help::invalid_arg("cmp", "ignore-initial", &val));
                                        return;
                                    };
                                    self.skip1 = s1;
                                    self.skip2 = s2;
                                    break;
                                }
                                other => {
                                    self.syntax_err(&help::invalid_short("cmp", other));
                                    return;
                                }
                            }
                        }
                    } else {
                        files.push(a.clone());
                    }
                    i += 1;
                }
                if files.is_empty() {
                    self.syntax_err(&help::missing_operand("cmp"));
                    return;
                }
                if files.len() > 2 {
                    self.syntax_err(&help::try_help("cmp", &concat(&["extra operand '", &files[2], "'"])));
                    return;
                }
                if files.len() == 1 {
                    files.push(String::from("-"));
                }
                self.left_name = files[0].clone();
                self.right_name = files[1].clone();
                self.stream.set_inputs(files);
            }
            "fail_open" => {
                self.stream.failed = true;
                self.stream.inputs.clear();
                if !self.silent {
                    let msg = concat(&["cmp: ", &self.stream.current, ": ", &err_msg(event.data, 0), "\n"]);
                    Out(&mut self.rows).text(STDERR, &msg);
                }
            }
            "process" => {
                if event.data.is_empty() {
                    self.stream.at_eof = true;
                    self.input_idx += 1;
                } else if self.input_idx == 0 {
                    self.left.extend_from_slice(event.data);
                } else {
                    self.right.extend_from_slice(event.data);
                }
            }
            "finish" => {
                let mut out = Out(&mut self.rows);
                if self.help_shown {
                    out.exit(0);
                    return;
                }
                if self.bad_args || self.stream.failed {
                    out.exit(2);
                    return;
                }
                let l_base = &self.left[self.skip1.min(self.left.len())..];
                let r_base = &self.right[self.skip2.min(self.right.len())..];
                let l_slice = match self.limit {
                    Some(n) => &l_base[..n.min(l_base.len())],
                    None => l_base,
                };
                let r_slice = match self.limit {
                    Some(n) => &r_base[..n.min(r_base.len())],
                    None => r_base,
                };
                let min_len = l_slice.len().min(r_slice.len());
                let mut line_num = 1u64;
                let mut differ = false;
                let mut verbose_out = String::new();

                for idx in 0..min_len {
                    if l_slice[idx] != r_slice[idx] {
                        differ = true;
                        if self.list_all {
                            verbose_out.push_str(&decimal((idx + 1) as u64));
                            verbose_out.push(' ');
                            verbose_out.push_str(&octal_u32(l_slice[idx] as u32));
                            if self.show_bytes {
                                verbose_out.push(' ');
                                verbose_out.push_str(&fmt_byte_repr(l_slice[idx]));
                            }
                            verbose_out.push(' ');
                            verbose_out.push_str(&octal_u32(r_slice[idx] as u32));
                            if self.show_bytes {
                                verbose_out.push(' ');
                                verbose_out.push_str(&fmt_byte_repr(r_slice[idx]));
                            }
                            verbose_out.push('\n');
                        } else {
                            if !self.silent {
                                let msg = if self.show_bytes {
                                    concat(&[
                                        &self.left_name, " ", &self.right_name,
                                        " differ: byte ", &decimal((idx + 1) as u64),
                                        ", line ", &decimal(line_num),
                                        " is ", &octal_u32(l_slice[idx] as u32), " ", &fmt_byte_repr(l_slice[idx]),
                                        " ", &octal_u32(r_slice[idx] as u32), " ", &fmt_byte_repr(r_slice[idx]), "\n",
                                    ])
                                } else {
                                    concat(&[
                                        &self.left_name, " ", &self.right_name,
                                        " differ: byte ", &decimal((idx + 1) as u64),
                                        ", line ", &decimal(line_num), "\n",
                                    ])
                                };
                                out.text(STDOUT, &msg);
                            }
                            out.exit(1);
                            return;
                        }
                    }
                    if l_slice[idx] == b'\n' {
                        line_num += 1;
                    }
                }
                if !verbose_out.is_empty() {
                    out.text(STDOUT, &verbose_out);
                }
                if l_slice.len() != r_slice.len() {
                    differ = true;
                    if !self.silent {
                        let shorter = if l_slice.len() < r_slice.len() { &self.left_name } else { &self.right_name };
                        let msg = concat(&[
                            "cmp: EOF on ", shorter, " after byte ", &decimal(min_len as u64), "\n",
                        ]);
                        out.text(STDERR, &msg);
                    }
                }
                out.exit(if differ { 1 } else { 0 });
            }
            _ => unreachable!(),
        }
    }
}
