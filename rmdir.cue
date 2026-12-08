package prontobox

import pronto "github.com/bonisoft3/pronto"

// rmdir [-p] [--ignore-fail-on-non-empty] DIR...: remove empty directories.
rmdir: pronto.#Machine & {
	config: {
		id:      "rmdir"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "removing", guard: "to_remove", actions: "request_unlink"},
				{target: "finished", actions: "finish"},
			]
			removing: on: done: {target: "deciding", actions: "done_unlink"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _}
		guards: to_remove: _
		actions: {read_args: _, request_unlink: _, done_unlink: _, finish: _}
	}
}
