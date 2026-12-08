package prontobox

import pronto "github.com/bonisoft3/pronto"

// mv [-n] SRC... DST: observe sources and destination, rename with source
// precondition, and fall back to copy-then-unlink on EXDEV.
mv: pronto.#Machine & {
	config: {
		id:      "mv"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "planning", guard: "unplanned", actions: "plan"},
				{target: "finished", guard: "dry_run", actions: "print_plan"},
				{target: "renaming", guard: "to_rename", actions: "request_rename"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "making_dir", guard: "to_mkdir", actions: "request_mkdir"},
				{target: "reading_link", guard: "to_readlink", actions: "request_readlink"},
				{target: "opening_src", guard: "to_copy_file", actions: "request_open_src"},
				{target: "unlinking", guard: "to_unlink", actions: "request_unlink"},
				{target: "finished", actions: "finish"},
			]
			planning: always: {target: "deciding"}
			stating: on: {
				entries: {target: "deciding", actions: "observe_stat"}
				error: {target: "deciding", actions: "observe_stat_err"}
			}
			renaming: on: done: {target: "renamed", actions: "record_rename"}
			renamed: always: [
				{target: "finished", guard: "conflicted", actions: "refuse"},
				{target: "deciding"},
			]
			listing: on: {
				entries: {target: "deciding", actions: "observe_listing"}
			}
			making_dir: on: {
				done: {target: "deciding", actions: "apply_ok"}
			}
			reading_link: on: {
				done: {target: "making_symlink", actions: "request_symlink"}
			}
			making_symlink: on: {
				done: {target: "deciding", actions: "apply_ok"}
			}
			opening_src: on: {
				done: {target: "creating_temp", actions: "request_temp"}
			}
			creating_temp: on: {
				done: {target: "reading_src", actions: "temp_created"}
			}
			reading_src: on: data: {target: "chunk_src", actions: "ingest_chunk"}
			chunk_src: always: [
				{target: "closing_src", guard: "copy_eof", actions: "request_close_src"},
				{target: "writing_temp", actions: "request_write_temp"},
			]
			writing_temp: on: done: {target: "reading_src", actions: "request_read_src"}
			closing_src: on: done: {target: "committing_temp", actions: "request_commit_temp"}
			committing_temp: on: done: {target: "deciding", actions: "record_commit"}
			unlinking: on: done: {target: "deciding", actions: "record_unlink"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _, data: _}
		guards: {to_stat: _, unplanned: _, dry_run: _, to_rename: _, to_list: _, to_mkdir: _, to_readlink: _, to_copy_file: _, to_unlink: _, conflicted: _, copy_eof: _}
		actions: {read_args: _, request_stat: _, plan: _, print_plan: _, request_rename: _, request_list: _, request_mkdir: _, request_readlink: _, request_open_src: _, request_unlink: _, finish: _, observe_stat: _, observe_stat_err: _, record_rename: _, refuse: _, observe_listing: _, apply_ok: _, request_symlink: _, request_temp: _, temp_created: _, ingest_chunk: _, request_close_src: _, request_write_temp: _, request_read_src: _, request_commit_temp: _, record_commit: _, record_unlink: _}
	}
}
