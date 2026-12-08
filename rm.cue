package prontobox

import pronto "github.com/bonisoft3/pronto"

// rm [-r] [-n] PATH...: observe every path, plan deepest first, then remove
// what was observed, each removal conditioned on the path still being what
// was seen. -n prints the plan and removes nothing.
rm: pronto.#Machine & {
	config: {
		id:      "rm"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "planning", guard: "unplanned", actions: "plan"},
				{target: "finished", guard: "dry_run", actions: "print_plan"},
				{target: "removing", guard: "to_remove", actions: "request_unlink"},
				{target: "finished", actions: "finish"},
			]
			planning: always: {target: "deciding"}
			stating: on: {
				entries: {target: "deciding", actions: "observe_path"}
				error: {target: "deciding", actions: "fail_path"}
			}
			listing: on: {
				entries: {target: "deciding", actions: "observe_listing"}
				error: {target: "deciding", actions: "fail_path"}
			}
			removing: on: done: {target: "removed", actions: "record_removal"}
			// A path changed since it was observed stops the run: what is
			// left was planned on a tree that no longer is.
			removed: always: [
				{target: "finished", guard: "conflicted", actions: "refuse"},
				{target: "deciding"},
			]
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_list: _, unplanned: _, dry_run: _, to_remove: _, conflicted: _}
		actions: {read_args: _, request_stat: _, request_list: _, plan: _, print_plan: _, request_unlink: _, finish: _, observe_path: _, observe_listing: _, fail_path: _, record_removal: _, refuse: _}
	}
}
