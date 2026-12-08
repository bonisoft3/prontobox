package prontobox

import pronto "github.com/bonisoft3/pronto"

// touch [-c] [-a] [-m] [-t STAMP] FILE...: update timestamps or create empty files.
touch: pronto.#Machine & {
	config: {
		id:      "touch"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "creating", guard: "to_create", actions: "request_temp"},
				{target: "setting_meta", guard: "to_set_meta", actions: "request_set_meta"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "deciding", actions: "observe_exists"}
				error: {target: "deciding", actions: "observe_missing"}
			}
			creating: on: {
				done: {target: "committing", actions: "request_commit"}
				error: {target: "deciding", actions: "fail_op"}
			}
			committing: on: {
				done: {target: "deciding", actions: "commit_ok"}
			}
			setting_meta: on: {
				done: {target: "deciding", actions: "meta_ok"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_create: _, to_set_meta: _}
		actions: {read_args: _, request_stat: _, request_temp: _, request_set_meta: _, finish: _, observe_exists: _, observe_missing: _, request_commit: _, fail_op: _, commit_ok: _, meta_ok: _}
	}
}
