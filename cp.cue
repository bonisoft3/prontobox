package prontobox

import pronto "github.com/bonisoft3/pronto"

// cp [-r|-R] [-p] [-P] [-L] [-n] SRC... DST: observe sources and destination,
// plan, and copy via owned temporary files with source preconditions.
cp: pronto.#Machine & {
	config: {
		id:      "cp"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating_follow", guard: "to_stat_follow", actions: "request_stat_follow"},
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "planning", guard: "unplanned", actions: "plan"},
				{target: "finished", guard: "dry_run", actions: "print_plan"},
				{target: "making_dir", guard: "to_mkdir", actions: "request_mkdir"},
				{target: "reading_link", guard: "to_readlink", actions: "request_readlink"},
				{target: "opening_src", guard: "to_copy_file", actions: "request_open_src"},
				{target: "finished", actions: "finish"},
			]
			planning: always: {target: "deciding"}
			stating_follow: on: {
				entries: {target: "deciding", actions: "observe_src"}
				error: {target: "deciding", actions: "fail_stat"}
			}
			stating: on: {
				entries: {target: "deciding", actions: "observe_stat"}
				error: {target: "deciding", actions: "observe_stat_err"}
			}
			listing: on: {
				entries: {target: "deciding", actions: "observe_listing"}
				error: {target: "deciding", actions: "fail_list"}
			}
			making_dir: on: {
				done: {target: "deciding", actions: "apply_ok"}
				error: {target: "deciding", actions: "fail_apply"}
			}
			reading_link: on: {
				done: {target: "making_symlink", actions: "request_symlink"}
			}
			making_symlink: on: {
				done: {target: "deciding", actions: "apply_ok"}
				error: {target: "deciding", actions: "fail_apply"}
			}
			opening_src: on: {
				done: {target: "creating_temp", actions: "request_temp"}
				error: {target: "deciding", actions: "fail_apply"}
			}
			creating_temp: on: {
				done: {target: "reading_src", actions: "temp_created"}
				error: {target: "closing_err_src", actions: "fail_temp"}
			}
			closing_err_src: on: {
				done: {target: "deciding"}
			}
			reading_src: on: data: {target: "chunk_src", actions: "ingest_chunk"}
			chunk_src: always: [
				{target: "closing_src", guard: "copy_eof", actions: "request_close_src"},
				{target: "writing_temp", actions: "request_write_temp"},
			]
			writing_temp: on: {
				done: {target: "reading_src", actions: "request_read_src"}
			}
			closing_src: on: done: {target: "committing_temp", actions: "request_commit_temp"}
			committing_temp: on: done: {target: "committed", actions: "record_commit"}
			committed: always: [
				{target: "finished", guard: "conflicted", actions: "refuse"},
				{target: "setting_meta", guard: "to_set_meta", actions: "request_set_meta"},
				{target: "deciding"},
			]
			setting_meta: on: {
				done: {target: "deciding", actions: "apply_ok"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _, data: _}
		guards: {to_stat_follow: _, to_stat: _, to_list: _, unplanned: _, dry_run: _, to_mkdir: _, to_readlink: _, to_copy_file: _, copy_eof: _, conflicted: _, to_set_meta: _}
		actions: {read_args: _, request_stat_follow: _, request_stat: _, request_list: _, plan: _, print_plan: _, request_mkdir: _, request_readlink: _, request_open_src: _, finish: _, observe_src: _, fail_stat: _, observe_stat: _, observe_stat_err: _, observe_listing: _, fail_list: _, apply_ok: _, fail_apply: _, request_symlink: _, request_temp: _, temp_created: _, fail_temp: _, ingest_chunk: _, request_close_src: _, request_write_temp: _, request_read_src: _, request_commit_temp: _, record_commit: _, refuse: _, request_set_meta: _}
	}
}
