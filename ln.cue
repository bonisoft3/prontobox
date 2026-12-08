package prontobox

import pronto "github.com/bonisoft3/pronto"

// ln [-s] [-f] TARGET [LINK_NAME] | TARGET... DIR: create hard or symbolic links.
ln: pronto.#Machine & {
	config: {
		id:      "ln"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "unlinking", guard: "to_unlink", actions: "request_unlink"},
				{target: "symlinking", guard: "to_symlink", actions: "request_symlink"},
				{target: "linking", guard: "to_link", actions: "request_link"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "deciding", actions: "observe_dst"}
				error: {target: "deciding", actions: "observe_dst_missing"}
			}
			unlinking: on: done: {target: "deciding", actions: "unlink_ok"}
			symlinking: on: {
				done: {target: "deciding", actions: "link_ok"}
				error: {target: "deciding", actions: "fail_link"}
			}
			linking: on: {
				done: {target: "deciding", actions: "link_ok"}
				error: {target: "deciding", actions: "fail_link"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_unlink: _, to_symlink: _, to_link: _}
		actions: {read_args: _, request_stat: _, request_unlink: _, request_symlink: _, request_link: _, finish: _, observe_dst: _, observe_dst_missing: _, unlink_ok: _, link_ok: _, fail_link: _}
	}
}
