package prontobox

import pronto "github.com/bonisoft3/pronto"

// shuf [-e] [-i LO-HI] [-n COUNT] [-r] [-z] [FILE]: shuffle lines using recorded host ENTROPY.
shuf: pronto.#Machine & {
	config: {
		id:      "shuf"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "opening", guard: "to_open", actions: "request_open"},
				{target: "reading_stdin", guard: "to_stdin", actions: "request_stdin"},
				{target: "rand_wait", actions: "request_rand"},
			]
			opening: on: {
				done:  {target: "reading_file", actions: "open_and_read"}
				error: {target: "finished", actions: "fail_open"}
			}
			reading_file: on: data: {target: "chunk_file", actions: "process"}
			chunk_file: always: [
				{target: "closing", guard: "at_eof", actions: "request_close"},
				{target: "reading_file", actions: "request_read"},
			]
			closing: on: done: {target: "rand_wait", actions: "request_rand"}
			reading_stdin: on: stdin: {target: "chunk_stdin", actions: "process"}
			chunk_stdin: always: [
				{target: "rand_wait", guard: "at_eof", actions: "request_rand"},
				{target: "reading_stdin", actions: "request_stdin"},
			]
			rand_wait: on: done: {target: "finished", actions: "on_entropy"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _, data: _, stdin: _}
		guards: {failed: _, to_open: _, to_stdin: _, at_eof: _}
		actions: {read_args: _, request_open: _, request_stdin: _, request_rand: _, open_and_read: _, fail_open: _, process: _, request_close: _, request_read: _, on_entropy: _, finish: _}
	}
}
