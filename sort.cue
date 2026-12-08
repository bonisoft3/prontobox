package prontobox

import pronto "github.com/bonisoft3/pronto"

// sort [-r] [-n] [-u] [-f] [-b] [-s] [-t SEP] [-k KEY] [-c] [-S MEM] [FILE...]:
// sort lines, spilling runs to owned temporaries when memory exceeds -S.
sort: pronto.#Machine & {
	config: {
		id:      "sort"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "opening", guard: "to_open", actions: "request_open"},
				{target: "reading_stdin", guard: "to_stdin", actions: "request_stdin"},
				{target: "creating_temp", guard: "to_spill", actions: "request_temp"},
				{target: "merging", guard: "to_merge", actions: "start_merge"},
				{target: "finished", actions: "finish"},
			]
			opening: on: {
				done: {target: "reading_file", actions: "open_and_read"}
				error: {target: "deciding", actions: "fail_open"}
			}
			reading_file: on: data: {target: "chunk_file", actions: "ingest"}
			chunk_file: always: [
				{target: "closing", guard: "at_eof", actions: "request_close"},
				{target: "creating_temp", guard: "need_spill", actions: "request_temp"},
				{target: "reading_file", actions: "request_read"},
			]
			closing: on: done: {target: "deciding", actions: "next_input"}
			reading_stdin: on: stdin: {target: "chunk_stdin", actions: "ingest"}
			chunk_stdin: always: [
				{target: "deciding", guard: "at_eof", actions: "next_input"},
				{target: "creating_temp", guard: "need_spill", actions: "request_temp"},
				{target: "reading_stdin", actions: "request_stdin"},
			]
			creating_temp: on: done: {target: "writing_temp", actions: "write_spill"}
			writing_temp: on: done: {target: "rewinding_temp", actions: "rewind_spill"}
			rewinding_temp: on: done: {target: "resume_after_spill"}
			resume_after_spill: always: [
				{target: "reading_file", guard: "reading_from_file", actions: "request_read"},
				{target: "reading_stdin", guard: "reading_from_stdin", actions: "request_stdin"},
				{target: "deciding"},
			]
			merging: always: [
				{target: "reading_spill", guard: "spill_needs_refill", actions: "request_spill_read"},
				{target: "closing_spill", guard: "spill_done", actions: "request_spill_close"},
				{target: "finished", actions: "finish"},
			]
			reading_spill: on: data: {target: "merging", actions: "feed_spill"}
			closing_spill: on: done: {target: "merging", actions: "drop_spill"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _, data: _, stdin: _}
		guards: {to_open: _, to_stdin: _, to_spill: _, to_merge: _, at_eof: _, need_spill: _, reading_from_file: _, reading_from_stdin: _, spill_needs_refill: _, spill_done: _}
		actions: {read_args: _, request_open: _, request_stdin: _, request_temp: _, start_merge: _, finish: _, open_and_read: _, fail_open: _, ingest: _, request_close: _, request_read: _, next_input: _, write_spill: _, rewind_spill: _, request_spill_read: _, request_spill_close: _, feed_spill: _, drop_spill: _}
	}
}
