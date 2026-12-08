package prontobox

import pronto "github.com/bonisoft3/pronto"

// du [-b] [--watch] [PATH...]: each directory's apparent size in bytes, as
// GNU's `du -b`. Under --watch the totals are a maintained view: a directory
// the host reports changed is listed again and reconciled with what was
// observed, and only totals that moved are printed.
du: pronto.#Machine & {
	config: {
		id:      "du"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				// Watched before listed, so nothing made in between is missed.
				{target: "watching", guard: "to_watch", actions: "request_watch"},
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "reporting", guard: "unreported", actions: "report"},
				{target: "waiting", guard: "watch_mode", actions: "print_changes"},
				{target: "finished", actions: "finish"},
			]
			reporting: always: {target: "deciding"}
			watching: on: {
				done: "deciding"
				// A directory gone before its watch began is reconciled away with its parent.
				error: "deciding"
			}
			stating: on: {
				entries: {target: "deciding", actions: "observe_path"}
				error: {target: "deciding", actions: "lose_path"}
			}
			listing: on: {
				entries: {target: "deciding", actions: "reconcile"}
				error: {target: "deciding", actions: "lose_listing"}
			}
			waiting: on: changed: {target: "deciding", actions: "queue_changes"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _, changed: _}
		guards: {to_watch: _, to_stat: _, to_list: _, unreported: _, watch_mode: _}
		actions: {read_args: _, request_watch: _, request_stat: _, request_list: _, report: _, print_changes: _, finish: _, observe_path: _, lose_path: _, reconcile: _, lose_listing: _, queue_changes: _}
	}
}
