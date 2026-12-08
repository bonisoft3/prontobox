package prontobox

import pronto "github.com/bonisoft3/pronto"

// find [PATH...] [EXPR]: walk directories deterministically, evaluating POSIX predicates.
find: pronto.#Machine & {
	config: {
		id:      "find"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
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
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _}
		guards: {to_stat: _, to_list: _}
		actions: {read_args: _, request_stat: _, request_list: _, finish: _, observe_stat: _, observe_list: _, fail_op: _}
	}
}
