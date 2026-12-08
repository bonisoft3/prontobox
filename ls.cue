package prontobox

import pronto "github.com/bonisoft3/pronto"

// ls [-a|-A] [-l] [-1] [-d] [-r] [-S] [-t] [-R] [PATH...]: list directory contents.
ls: pronto.#Machine & {
	config: {
		id:      "ls"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "reading_link", guard: "to_readlink", actions: "request_readlink"},
				{target: "printing", guard: "to_print", actions: "print_section"},
				{target: "finished", actions: "finish"},
			]
			printing: always: {target: "deciding"}
			stating: on: {
				entries: {target: "deciding", actions: "observe_stat"}
				error: {target: "deciding", actions: "fail_stat"}
			}
			listing: on: {
				entries: {target: "deciding", actions: "observe_list"}
				error: {target: "deciding", actions: "fail_list"}
			}
			reading_link: on: {
				done: {target: "deciding", actions: "record_link"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_list: _, to_readlink: _, to_print: _}
		actions: {read_args: _, request_stat: _, request_list: _, request_readlink: _, print_section: _, finish: _, observe_stat: _, fail_stat: _, observe_list: _, fail_list: _, record_link: _}
	}
}
