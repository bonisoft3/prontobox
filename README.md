# prontobox

BusyBox-style multi-call binary built as a pronto CLI program
([[../../plugins/pronto/docs/cli|the CLI tier]]): each utility's control flow is
a CUE `#Machine` (`program.cue` and `*.cue`), native guards and reductions are
`#![no_std]` / `#![forbid(unsafe_code)]` Rust rules (`src/`), and `std` crates
(`yash-rs`, `regex`, `similar`, `flate2`, `crabz2`, `lzma-rs`) run inside a
single import-free `wasm32-unknown-unknown` guest (`guest/`, written to
`dist/wasm/prontobox.wasm`, ~3.1 MiB, and compiled into native ~8.2 MiB binaries
via `wasm2c`).

## Applets (94 + `[`)

- **Filters, text & checksums (`#![no_std]`):**
  - `base64`, `cat`, `cksum`, `cmp`, `comm`, `cut`, `expand`, `fold`, `head`,
    `hexdump`, `md5sum`, `nl`, `od`, `paste`, `rev`, `seq`, `sha1sum`,
    `sha256sum`, `sha512sum`, `shuf` (recorded host `ENTROPY`), `sort`
    (external spill to owned temp files), `strings`, `tac`, `tail`, `tee`,
    `tr`, `unexpand`, `uniq`, `wc`, `xxd`
- **Filesystem & host helpers (`#![no_std]`):**
  - `chgrp`, `chmod`, `chown`, `cp` (plan-apply via owned temp files with
    preconditions), `df`, `du` (`--watch` live totals), `find`, `ln`, `ls`,
    `mkdir`, `mkfifo`, `mknod` (`p` FIFOs), `mktemp`, `mv` (precondition +
    `EXDEV` fallback), `printenv`, `pwd`, `readlink`, `realpath`, `rm`,
    `rmdir`, `stat`, `sync`, `touch`, `truncate`
- **Shell builtins, pure argv & streaming helpers (`#![no_std]`):**
  - `basename`, `dirname`, `echo`, `expr`, `false`, `printf`, `test` / `[`,
    `true`, `yes` (`EPIPE` clean exit + `YIELD`)
- **Time & ticker statecharts (`after` + Newtonian clock):**
  - `date` (`-u`, `-d`, `-R`, `-I`, `+FORMAT` over recorded `CLOCK`),
    `sleep`, `usleep`, `time`, `timeout`, `watch`
- **Import-free Wasm guest (`guest/` → `dist/wasm/prontobox.wasm` + `wasm2c`):**
  - Shell & host dispatch: `sh` (`yash-rs` POSIX shell with all 94 applets
    in-process), `env`, `xargs`, `install`, `dd`
  - Text, math & patch: `awk`, `sed`, `grep`, `diff`, `patch`, `bc`, `dc`,
    `split`, `dos2unix`, `unix2dos`
  - Compression & archives: `gzip`, `gunzip`, `zcat`, `bzip2`, `bunzip2`, `xz`,
    `unxz`, `tar` (`-z`/`-j`/`-J`), `unzip` (Store + Deflate), `cpio` (`newc`)

Every utility is confined to the working directory and supports `--ledger FILE`,
`--replay FILE`, `--resume FILE`, `--clock EPOCH_MS`, `--fast-time`, `--hold`,
and `--exdev`:

    prontobox sleep --clock 1700000000000 --fast-time 3600
    prontobox watch --clock 1700000000000 --fast-time -n 5 -c 3 -t date -u +%s
    prontobox timeout --ledger run.ledger --fast-time 1 sleep 5
    prontobox timeout --replay run.ledger

## Commands

    ./saytw generate        # writes what program.cue emits
    ./saytw build           # dist/<platform>/prontobox + dist/wasm/prontobox.wasm
    ./saytw lint
    ./saytw test            # the suite on this platform's binary
    ./saytw launch          # Docker container with prontobox in /usr/local/bin + /opt/prontobox/bin
    ./saytw launch@host     # print host binary path or run an applet directly
    ./saytw integrate       # baked: every platform's asset links, then the suite
    ./saytw integrate@host  # the same on the host, as pull-request CI runs it
    ./saytw release --snapshot  # dist/release/{prontobox-*.tar.gz,prontobox-windows-*.zip,prontobox.wasm,checksums.txt}
    ./saytw release         # tags HEAD and pushes to trigger mirror GitHub Release

Supported release targets: `linux-x64`, `linux-arm64`, `macos-arm64`, `macos-x64`,
`windows-x64`, and `windows-arm64`. On Windows (`prontobox.exe`), invoke utilities
via `prontobox.exe <utility> [args...]` or `prontobox.exe sh` (CWD confinement
uses component traversal + `GetFinalPathNameByHandleW` verification and blocks
drive letters, `:`, DOS device names, and escaping reparse points).

The suite checks each utility as a user runs it, verifies zero imports on
`dist/wasm/prontobox.wasm`, checks the interpreter against XState on every
chart, requires its runs to take every arrow of every chart, and runs the
hardened Lean 4 differential oracle (`lean/DiffTest.lean`,
`tests/lean_diff.test.ts`) over recorded `PRONTO_EFFECT_LOG` streams, `--resume`
recovery runs, intermediate `du --watch` DBSP barriers, timer arm/cancel/tick
ledgers, all 94 chart traces, and all-branches `always` DAG quiescence against
`Pronto.lean`.
