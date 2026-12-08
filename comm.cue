package prontobox

import pronto "github.com/bonisoft3/pronto"

// comm [-1] [-2] [-3] [--output-delimiter=STR] FILE1 FILE2: compare sorted files.
comm: pronto.#Machine & {
	config: {
		id:      "comm"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "opening", guard: "to_open", actions: "request_open"},
				{target: "reading_file", guard: "need_file", actions: "request_read"},
				{target: "reading_stdin", guard: "need_stdin", actions: "request_stdin"},
				{target: "closing", guard: "to_close", actions: "request_close"},
				{target: "finished", actions: "finish"},
			]
			opening: on: {
				done: {target: "deciding", actions: "open_ok"}
				error: {target: "deciding", actions: "fail_open"}
			}
			reading_file: on: data: {target: "deciding", actions: "feed"}
			reading_stdin: on: stdin: {target: "deciding", actions: "feed"}
			closing: on: done: {target: "deciding", actions: "close_ok"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _, data: _, stdin: _}
		guards: {to_open: _, need_file: _, need_stdin: _, to_close: _}
		actions: {read_args: _, request_open: _, request_read: _, request_stdin: _, request_close: _, finish: _, open_ok: _, fail_open: _, feed: _, close_ok: _}
	}
}
