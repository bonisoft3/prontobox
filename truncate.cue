package prontobox

import pronto "github.com/bonisoft3/pronto"

// truncate [-c] [-r RFILE] [-s SIZE] FILE...: shrink or extend files to size.
truncate: pronto.#Machine & {
	config: {
		id:      "truncate"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "truncating", guard: "to_trunc", actions: "request_trunc"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "deciding", actions: "stat_ok"}
				error:   {target: "deciding", actions: "stat_err"}
			}
			truncating: on: {
				done:  {target: "deciding", actions: "trunc_ok"}
				error: {target: "deciding", actions: "trunc_err"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, done: _, error: _}
		guards: {to_stat: _, to_trunc: _}
		actions: {read_args: _, request_stat: _, request_trunc: _, stat_ok: _, stat_err: _, trunc_ok: _, trunc_err: _, finish: _}
	}
}
