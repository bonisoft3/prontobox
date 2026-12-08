//! The rules of the prontobox charts (../*.cue): each utility's guards and
//! reductions, by the names its chart gives them.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::boxed::Box;
use pronto_cli::machine::{GuestStep, Machine, Utility};

mod base64;
mod cat;
mod checksums;
mod chmod;
mod chown;
mod cmp;
mod comm;
pub mod common;
mod cp;
mod cut;
mod date;
mod df;
mod du;
mod echo;
mod expr;
mod find;
mod guest_rules;
mod head;
pub mod help;
mod hex_dump;
mod ln;
mod ls;
mod mkdir;
mod mkfifo;
mod mktemp;
mod mv;
mod paste;
mod path_utils;
mod printenv;
mod printf;
mod pwd;
mod readlink;
mod realpath;
mod rm;
mod rmdir;
mod seq;
mod sha256sum;
mod shuf;
pub mod sleep;
mod sort;
mod stat;
mod sync_cmd;
mod tail;
mod tee;
mod test_cmd;
mod text_filters;
pub mod timeout_rules;
mod touch;
mod tr;
mod true_false;
mod truncate;
mod uniq;
pub mod watch_rules;
mod wc;
mod yes;

const CHARTS: &str = include_str!("../.pronto/charts.min.json");

/// Any `#![no_std]` native utility compiled directly into prontobox (and runnable inside `sh`).
pub fn native_applet(name: &str) -> Option<Box<dyn Utility>> {
    Some(match name {
        "[" => Box::new(Machine::new(CHARTS, "test", test_cmd::Test::new(true))),
        "base64" => Box::new(Machine::new(CHARTS, name, base64::Base64::default())),
        "basename" => Box::new(Machine::new(CHARTS, name, path_utils::PathUtil::basename())),
        "cat" => Box::new(Machine::new(CHARTS, name, cat::Cat::default())),
        "chgrp" => Box::new(Machine::new(CHARTS, name, chown::ChownCmd::chgrp())),
        "chmod" => Box::new(Machine::new(CHARTS, name, chmod::Chmod::default())),
        "chown" => Box::new(Machine::new(CHARTS, name, chown::ChownCmd::chown())),
        "cksum" => Box::new(Machine::new(CHARTS, name, checksums::ChecksumCmd::new(checksums::ChecksumKind::Cksum))),
        "cmp" => Box::new(Machine::new(CHARTS, name, cmp::Cmp::default())),
        "comm" => Box::new(Machine::new(CHARTS, name, comm::Comm::default())),
        "cp" => Box::new(Machine::new(CHARTS, name, cp::Cp::default())),
        "cut" => Box::new(Machine::new(CHARTS, name, cut::Cut::default())),
        "date" => Box::new(Machine::new(CHARTS, name, date::DateCmd::default())),
        "df" => Box::new(Machine::new(CHARTS, name, df::Df::default())),
        "dirname" => Box::new(Machine::new(CHARTS, name, path_utils::PathUtil::dirname())),
        "du" => Box::new(Machine::new(CHARTS, name, du::Du::default())),
        "echo" => Box::new(Machine::new(CHARTS, name, echo::Echo::default())),
        "expand" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Expand))),
        "expr" => Box::new(Machine::new(CHARTS, name, expr::Expr::default())),
        "false" => Box::new(Machine::new(CHARTS, name, true_false::ExitConst::with_code(1))),
        "find" => Box::new(Machine::new(CHARTS, name, find::Find::default())),
        "fold" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Fold))),
        "head" => Box::new(Machine::new(CHARTS, name, head::Head::default())),
        "help" => Box::new(help::HelpApplet),
        "hexdump" => Box::new(Machine::new(CHARTS, name, hex_dump::HexDump::new(hex_dump::HexKind::Hexdump))),
        "ln" => Box::new(Machine::new(CHARTS, name, ln::Ln::default())),
        "ls" => Box::new(Machine::new(CHARTS, name, ls::Ls::default())),
        "md5sum" => Box::new(Machine::new(CHARTS, name, checksums::ChecksumCmd::new(checksums::ChecksumKind::Md5))),
        "mkdir" => Box::new(Machine::new(CHARTS, name, mkdir::Mkdir::default())),
        "mkfifo" => Box::new(Machine::new(CHARTS, name, mkfifo::Mkfifo::mkfifo())),
        "mknod" => Box::new(Machine::new(CHARTS, name, mkfifo::Mkfifo::mknod())),
        "mktemp" => Box::new(Machine::new(CHARTS, name, mktemp::Mktemp::default())),
        "mv" => Box::new(Machine::new(CHARTS, name, mv::Mv::default())),
        "nl" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Nl))),
        "od" => Box::new(Machine::new(CHARTS, name, hex_dump::HexDump::new(hex_dump::HexKind::Od))),
        "paste" => Box::new(Machine::new(CHARTS, name, paste::Paste::default())),
        "printenv" => Box::new(Machine::new(CHARTS, name, printenv::Printenv::default())),
        "printf" => Box::new(Machine::new(CHARTS, name, printf::Printf::default())),
        "pwd" => Box::new(Machine::new(CHARTS, name, pwd::Pwd::default())),
        "readlink" => Box::new(Machine::new(CHARTS, name, readlink::Readlink::default())),
        "realpath" => Box::new(Machine::new(CHARTS, name, realpath::Realpath::default())),
        "rev" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Rev))),
        "rm" => Box::new(Machine::new(CHARTS, name, rm::Rm::default())),
        "rmdir" => Box::new(Machine::new(CHARTS, name, rmdir::Rmdir::default())),
        "seq" => Box::new(Machine::new(CHARTS, name, seq::Seq::default())),
        "sha1sum" => Box::new(Machine::new(CHARTS, name, checksums::ChecksumCmd::new(checksums::ChecksumKind::Sha1))),
        "sha256sum" => Box::new(Machine::new(CHARTS, name, sha256sum::Sha256sum::default())),
        "sha512sum" => Box::new(Machine::new(CHARTS, name, checksums::ChecksumCmd::new(checksums::ChecksumKind::Sha512))),
        "shuf" => Box::new(Machine::new(CHARTS, name, shuf::Shuf::default())),
        "sleep" => Box::new(Machine::new(CHARTS, name, sleep::SleepCmd::sleep())),
        "sort" => Box::new(Machine::new(CHARTS, name, sort::Sort::default())),
        "stat" => Box::new(Machine::new(CHARTS, name, stat::Stat::default())),
        "strings" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Strings))),
        "sync" => Box::new(Machine::new(CHARTS, name, sync_cmd::SyncCmd::default())),
        "tac" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Tac))),
        "tail" => Box::new(Machine::new(CHARTS, name, tail::Tail::default())),
        "tee" => Box::new(Machine::new(CHARTS, name, tee::Tee::default())),
        "test" => Box::new(Machine::new(CHARTS, name, test_cmd::Test::new(false))),
        "touch" => Box::new(Machine::new(CHARTS, name, touch::Touch::default())),
        "tr" => Box::new(Machine::new(CHARTS, name, tr::Tr::default())),
        "true" => Box::new(Machine::new(CHARTS, name, true_false::ExitConst::with_code(0))),
        "truncate" => Box::new(Machine::new(CHARTS, name, truncate::Truncate::default())),
        "unexpand" => Box::new(Machine::new(CHARTS, name, text_filters::TextFilter::new(text_filters::FilterKind::Unexpand))),
        "uniq" => Box::new(Machine::new(CHARTS, name, uniq::Uniq::default())),
        "usleep" => Box::new(Machine::new(CHARTS, name, sleep::SleepCmd::usleep())),
        "wc" => Box::new(Machine::new(CHARTS, name, wc::Wc::default())),
        "xxd" => Box::new(Machine::new(CHARTS, name, hex_dump::HexDump::new(hex_dump::HexKind::Xxd))),
        "yes" => Box::new(Machine::new(CHARTS, name, yes::Yes::default())),
        _ => return None,
    })
}

/// The utility a binary called `name` runs, dispatching Wasm-hosted utilities via `guest`.
pub fn applet_with_guest(
    name: &str,
    guest: fn(&str) -> Option<Box<dyn GuestStep>>,
) -> Option<Box<dyn Utility>> {
    if let Some(native) = native_applet(name) {
        return Some(native);
    }
    match name {
        "sh" | "grep" | "diff" | "time" | "install" | "dd" | "env"
        | "sed" | "awk" | "xargs" | "patch" | "bc" | "dc" | "split"
        | "dos2unix" | "unix2dos" | "gzip" | "gunzip" | "zcat"
        | "bzip2" | "bunzip2" | "xz" | "unxz" | "tar" | "unzip" | "cpio" => {
            let g = guest(name)?;
            Some(Box::new(Machine::new(CHARTS, name, guest_rules::GuestRules::new(g))))
        }
        "timeout" => {
            let g = guest(name)?;
            Some(Box::new(Machine::new(CHARTS, name, timeout_rules::TimeoutRules::new(g))))
        }
        "watch" => {
            let g = guest(name)?;
            Some(Box::new(Machine::new(CHARTS, name, watch_rules::WatchRules::new(g))))
        }
        _ => None,
    }
}
