package prontobox

import pronto "github.com/bonisoft3/pronto"

// stat [-L] [-c FORMAT] FILE...: display file or symbolic link status.
stat: pronto.#Machine & {
	config: {
		id:      "stat"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "reading_link", guard: "to_readlink", actions: "request_readlink"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "deciding", actions: "observe_stat"}
				error: {target: "deciding", actions: "fail_stat"}
			}
			reading_link: on: {
				done: {target: "deciding", actions: "record_link"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_readlink: _}
		actions: {read_args: _, request_stat: _, request_readlink: _, finish: _, observe_stat: _, fail_stat: _, record_link: _}
	}
}
