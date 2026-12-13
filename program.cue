// The core utilities as a pronto CLI program: each utility's control flow is
// a machine (shared templates below or dedicated *.cue), its guards and
// reductions the Rust rules in src/. One binary carries them all and runs the
// one it is called as.
package prontobox

import pronto "github.com/bonisoft3/pronto"

let COMM = comm
let CP = cp
let DATE = date
let DU = du
let FIND = find
let LN = ln
let LS = ls
let MKDIR = mkdir
let MKTEMP = mktemp
let MV = mv
let READLINK = readlink
let RM = rm
let RMDIR = rmdir
let SEQ = seq
let SH = sh
let SHUF = shuf
let SORT = sort
let STAT = stat
let TEE = tee
let TEST = test
let TIMEOUT = timeout
let TOUCH = touch
let TR = tr
let TRUNCATE = truncate
let WATCH = watch
let YES = yes

// Shared machine shape for pure argv utilities needing no host I/O.
_noIo: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "finished", actions: "run"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _}
		actions: {run: _}
	}
}

// Shared machine shape for Wasm guest stream utilities (grep, diff).
_wasmFilter: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "running", actions: "start"}
			running: always: [
				{target: "waiting", guard: "needs_host", actions: "emit_request"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:  {target: "running", actions: "deliver"}
				data:  {target: "running", actions: "deliver"}
				error: {target: "running", actions: "deliver"}
				stdin: {target: "running", actions: "deliver"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, error: _, stdin: _}
		guards: needs_host: _
		actions: {start: _, emit_request: _, finish: _, deliver: _}
	}
}

// Shared machine shape for Wasm guest utilities dispatching sub-commands (including entries & timers).
_wasmGuestTimed: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "running", actions: "start"}
			running: always: [
				{target: "waiting", guard: "needs_host", actions: "emit_request"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:    {target: "running", actions: "deliver"}
				data:    {target: "running", actions: "deliver"}
				entries: {target: "running", actions: "deliver"}
				delta:   {target: "running", actions: "deliver"}
				error:   {target: "running", actions: "deliver"}
				stdin:   {target: "running", actions: "deliver"}
				tick:    {target: "running", actions: "deliver"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, entries: _, error: _, stdin: _, tick: _, delta: _}
		guards: needs_host: _
		actions: {start: _, emit_request: _, finish: _, deliver: _}
	}
}

// Shared machine shape for timed sleep/usleep utilities using ticker `after`.
_timedWait: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "parse"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "waiting"},
			]
			waiting: after: wait: {target: "finished", actions: "finish"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, tick: _}
		delays: wait: "delay_ms"
		guards: failed: _
		actions: {parse: _, finish: _}
	}
}

// Shared machine shape for single-request read utilities (`pwd`, `printenv`).
_doneOnly: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "parse"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "waiting"},
			]
			waiting: on: done: {target: "finished", actions: "deliver"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _}
		guards: failed: _
		actions: {parse: _, deliver: _, finish: _}
	}
}

// Shared machine shape for looping host request/done/error utilities (`realpath`, `df`, `sync`, `mkfifo`, `mknod`).
_resolveLoop: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "waiting", guard: "to_req", actions: "request"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:  {target: "deciding", actions: "on_done"}
				error: {target: "deciding", actions: "on_err"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _}
		guards: to_req: _
		actions: {read_args: _, request: _, on_done: _, on_err: _, finish: _}
	}
}

// Shared machine shape for recursive metadata utilities (`chmod`, `chown`, `chgrp`).
_permWalk: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "applying", guard: "to_apply", actions: "request_apply"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "deciding", actions: "observe_stat"}
				error:   {target: "deciding", actions: "fail_op"}
			}
			listing: on: {
				entries: {target: "deciding", actions: "observe_list"}
				error:   {target: "deciding", actions: "fail_op"}
			}
			applying: on: {
				done:  {target: "deciding", actions: "apply_ok"}
				error: {target: "deciding", actions: "fail_op"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_list: _, to_apply: _}
		actions: {read_args: _, request_stat: _, request_list: _, request_apply: _, finish: _, observe_stat: _, observe_list: _, fail_op: _, apply_ok: _}
	}
}

// Shared machine shape for Wasm guest filesystem tools (files + stat, no stdin).
_wasmNoStdin: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "running", actions: "start"}
			running: always: [
				{target: "waiting", guard: "needs_host", actions: "emit_request"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:    {target: "running", actions: "deliver"}
				data:    {target: "running", actions: "deliver"}
				entries: {target: "running", actions: "deliver"}
				error:   {target: "running", actions: "deliver"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, entries: _, error: _}
		guards: needs_host: _
		actions: {start: _, emit_request: _, finish: _, deliver: _}
	}
}

// Shared machine shape for Wasm guest utilities needing files, entries, and stdin.
_wasmGuest: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "running", actions: "start"}
			running: always: [
				{target: "waiting", guard: "needs_host", actions: "emit_request"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:    {target: "running", actions: "deliver"}
				data:    {target: "running", actions: "deliver"}
				entries: {target: "running", actions: "deliver"}
				error:   {target: "running", actions: "deliver"}
				stdin:   {target: "running", actions: "deliver"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, entries: _, error: _, stdin: _}
		guards: needs_host: _
		actions: {start: _, emit_request: _, finish: _, deliver: _}
	}
}

// A guest that runs utilities inside it, as env and xargs do: a utility's
// stream refresh is answered to the guest, which hands it on.
_wasmLauncher: _wasmGuest & {
	config: states: waiting: on: delta: {target: "running", actions: "deliver"}
	setup: types: events: delta: _
}

// Shared machine shape for streaming filters over zero or more files or stdin.
_streamFilter: pronto.#Machine & {
	config: {
		id:      string
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "opening", guard: "to_open", actions: "request_open"},
				{target: "reading_stdin", guard: "to_stdin", actions: "request_stdin"},
				{target: "finished", actions: "finish"},
			]
			opening: on: {
				done: {target: "reading_file", actions: "open_and_read"}
				error: {target: "deciding", actions: "fail_open"}
			}
			reading_file: on: data: {target: "chunk_file", actions: "process"}
			chunk_file: always: [
				{target: "closing", guard: "at_eof", actions: "request_close"},
				{target: "reading_file", actions: "request_read"},
			]
			closing: on: done: {target: "deciding", actions: "next_input"}
			reading_stdin: on: stdin: {target: "chunk_stdin", actions: "process"}
			chunk_stdin: always: [
				{target: "deciding", guard: "at_eof", actions: "next_input"},
				{target: "reading_stdin", actions: "request_stdin"},
			]
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _, data: _, stdin: _}
		guards: {to_open: _, to_stdin: _, at_eof: _}
		actions: {read_args: _, request_open: _, request_stdin: _, finish: _, open_and_read: _, fail_open: _, process: _, request_close: _, request_read: _, next_input: _}
	}
}

code: pronto.#CliApp & {
	name: "prontobox"
	utilities: {
		awk: machine: _wasmFilter & {config: id: "awk"}
		base64: machine: _streamFilter & {config: id: "base64"}
		basename: machine: _noIo & {config: id: "basename"}
		bc: machine: _wasmFilter & {config: id: "bc"}
		bunzip2: machine: _wasmGuest & {config: id: "bunzip2"}
		bzip2: machine: _wasmGuest & {config: id: "bzip2"}
		cat: machine: _streamFilter & {config: id: "cat"}
		chgrp: machine: _permWalk & {config: id: "chgrp"}
		chmod: machine: _permWalk & {config: id: "chmod"}
		chown: machine: _permWalk & {config: id: "chown"}
		cksum: machine: _streamFilter & {config: id: "cksum"}
		cmp: machine: _streamFilter & {config: id: "cmp"}
		comm: machine: COMM
		cp: machine: CP
		cpio: machine: _wasmGuest & {config: id: "cpio"}
		cut: machine: _streamFilter & {config: id: "cut"}
		date: machine: DATE
		dc: machine: _wasmFilter & {config: id: "dc"}
		dd: machine: _wasmFilter & {config: id: "dd"}
		df: machine: _resolveLoop & {config: id: "df"}
		diff: machine: _wasmGuest & {config: id: "diff"}
		dirname: machine: _noIo & {config: id: "dirname"}
		dos2unix: machine: _wasmFilter & {config: id: "dos2unix"}
		du: {machine: DU, watches: true}
		echo: machine: _noIo & {config: id: "echo"}
		env: machine: _wasmLauncher & {config: id: "env"}
		expand: machine: _streamFilter & {config: id: "expand"}
		expr: machine: _noIo & {config: id: "expr"}
		false: machine: _noIo & {config: id: "false"}
		find: machine: FIND
		fold: machine: _streamFilter & {config: id: "fold"}
		grep: machine: _wasmGuest & {config: id: "grep"}
		gunzip: machine: _wasmGuest & {config: id: "gunzip"}
		gzip: machine: _wasmGuest & {config: id: "gzip"}
		head: machine: _streamFilter & {config: id: "head"}
		hexdump: machine: _streamFilter & {config: id: "hexdump"}
		install: machine: _wasmNoStdin & {config: id: "install"}
		ln: machine: LN
		ls: machine: LS
		md5sum: machine: _streamFilter & {config: id: "md5sum"}
		mkdir: machine: MKDIR
		mkfifo: machine: _resolveLoop & {config: id: "mkfifo"}
		mknod: machine: _resolveLoop & {config: id: "mknod"}
		mktemp: machine: MKTEMP
		mv: machine: MV
		nl: machine: _streamFilter & {config: id: "nl"}
		od: machine: _streamFilter & {config: id: "od"}
		paste: machine: _streamFilter & {config: id: "paste"}
		patch: machine: _wasmFilter & {config: id: "patch"}
		printenv: machine: _doneOnly & {config: id: "printenv"}
		printf: machine: _noIo & {config: id: "printf"}
		pwd: machine: _doneOnly & {config: id: "pwd"}
		readlink: machine: READLINK
		realpath: machine: _resolveLoop & {config: id: "realpath"}
		rev: machine: _streamFilter & {config: id: "rev"}
		rm: machine: RM
		rmdir: machine: RMDIR
		sed: machine: _wasmFilter & {config: id: "sed"}
		seq: machine: SEQ
		sh: machine: SH
		sha1sum: machine: _streamFilter & {config: id: "sha1sum"}
		sha256sum: machine: _streamFilter & {config: id: "sha256sum"}
		sha512sum: machine: _streamFilter & {config: id: "sha512sum"}
		shuf: machine: SHUF
		sleep: machine: _timedWait & {config: id: "sleep"}
		sort: machine: SORT
		split: machine: _wasmFilter & {config: id: "split"}
		stat: machine: STAT
		strings: machine: _streamFilter & {config: id: "strings"}
		sync: machine: _resolveLoop & {config: id: "sync"}
		tac: machine: _streamFilter & {config: id: "tac"}
		tail: machine: _streamFilter & {config: id: "tail"}
		tar: machine: _wasmGuest & {config: id: "tar"}
		tee: machine: TEE
		test: machine: TEST
		time: machine: _wasmGuestTimed & {config: id: "time"}
		timeout: machine: TIMEOUT
		touch: machine: TOUCH
		tr: machine: TR
		true: machine: _noIo & {config: id: "true"}
		truncate: machine: TRUNCATE
		unexpand: machine: _streamFilter & {config: id: "unexpand"}
		uniq: machine: _streamFilter & {config: id: "uniq"}
		unix2dos: machine: _wasmFilter & {config: id: "unix2dos"}
		unxz: machine: _wasmGuest & {config: id: "unxz"}
		unzip: machine: _wasmGuest & {config: id: "unzip"}
		usleep: machine: _timedWait & {config: id: "usleep"}
		watch: machine: WATCH
		wc: machine: _streamFilter & {config: id: "wc"}
		xargs: machine: _wasmLauncher & {config: id: "xargs"}
		xxd: machine: _streamFilter & {config: id: "xxd"}
		xz: machine: _wasmGuest & {config: id: "xz"}
		yes: machine: YES
		zcat: machine: _wasmFilter & {config: id: "zcat"}
	}
	tests: ["tests/prontobox.test.ts", "tests/lean_diff.test.ts"]
	checks: {
		assets: {
			verb: "integrate"
			cmds: [
				"deno run -A --config ((^mise where github:bonisoft3/pronto | str trim) | path join deno.json) --lock ((^mise where github:bonisoft3/pronto | str trim) | path join deno.lock) --frozen ((^mise where github:bonisoft3/pronto | str trim) | path join cli/build.ts) . --all",
				"deno test -A --config ((^mise where github:bonisoft3/pronto | str trim) | path join deno.json) --lock ((^mise where github:bonisoft3/pronto | str trim) | path join deno.lock) --frozen tests/prontobox.test.ts tests/lean_diff.test.ts",
			]
			note: "every platform's release asset links, and the suite passes on this one's"
		}
	}
}

out: pronto.#cliEmit & {app: code}

// What every utility's setup shares: the context is the rules' own Rust
// state, so the chart states none, and the host's events carry bytes the rules
// parse.
_setup: {
	types: {
		context: {type: "object", fields: {}}
		view: {type: "object", fields: {}}
		events: [string]: {tier: "mecha", payload: {type: "object", fields: {}}}
	}
	version: 1
	guards: [string]: {reads: []}
	actions: [string]: {reads: [], writes: []}
}
