package prontobox

import pronto "github.com/bonisoft3/pronto"

// readlink [-f] [-n] FILE...: print symbolic link value or canonicalized path.
readlink: pronto.#Machine & {
	config: {
		id:      "readlink"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "resolving", guard: "to_resolve", actions: "request_resolve"},
				{target: "finished", actions: "finish"},
			]
			resolving: on: {
				done: {target: "deciding", actions: "record_ok"}
				error: {target: "deciding", actions: "record_err"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _}
		guards: to_resolve: _
		actions: {read_args: _, request_resolve: _, finish: _, record_ok: _, record_err: _}
	}
}
