package prontobox

import pronto "github.com/bonisoft3/pronto"

// tee [-a] [FILE...]: copy standard input to standard output and owned temps, committed at EOF.
tee: pronto.#Machine & {
	config: {
		id:      "tee"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "creating", guard: "to_create", actions: "request_temp"},
				{target: "opening_append", guard: "to_open_append", actions: "request_open_append"},
				{target: "reading", guard: "to_read", actions: "request_stdin"},
				{target: "committing", guard: "to_commit", actions: "request_commit"},
				{target: "finished", actions: "finish"},
			]
			creating: on: {
				done:  {target: "deciding", actions: "temp_created"}
				error: {target: "deciding", actions: "fail_op"}
			}
			opening_append: on: {
				done:  {target: "reading_append", actions: "open_and_read_append"}
				error: {target: "deciding", actions: "skip_append_open"}
			}
			reading_append: on: data: {target: "chunk_append", actions: "ingest_append"}
			chunk_append: always: [
				{target: "closing_append", guard: "append_eof", actions: "request_close_append"},
				{target: "writing_append", actions: "request_write_append"},
			]
			writing_append: on: done: {target: "reading_append", actions: "request_read_append"}
			closing_append: on: done: {target: "deciding", actions: "append_done"}
			reading: on: stdin: {target: "writing", actions: "ingest_stdin"}
			writing: always: [
				{target: "writing_handle", guard: "has_write", actions: "write_next"},
				{target: "deciding", guard: "stdin_eof", actions: "mark_commit"},
				{target: "reading", actions: "request_stdin"},
			]
			writing_handle: on: done: {target: "writing"}
			committing: on: done: {target: "deciding", actions: "commit_done"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _, data: _, stdin: _}
		guards: {to_create: _, to_open_append: _, to_read: _, to_commit: _, append_eof: _, has_write: _, stdin_eof: _}
		actions: {read_args: _, request_temp: _, request_open_append: _, request_stdin: _, request_commit: _, finish: _, temp_created: _, fail_op: _, open_and_read_append: _, skip_append_open: _, ingest_append: _, request_close_append: _, request_write_append: _, request_read_append: _, append_done: _, ingest_stdin: _, write_next: _, mark_commit: _, commit_done: _}
	}
}
