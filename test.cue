package prontobox

import pronto "github.com/bonisoft3/pronto"

// test EXPR: evaluate POSIX conditional expression, stating paths on demand.
test: pronto.#Machine & {
	config: {
		id:      "test"
		initial: "idle"
		states: {
			idle: on: start: {target: "evaluating", actions: "parse_args"}
			evaluating: always: [
				{target: "stating", guard: "needs_stat", actions: "request_stat"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "evaluating", actions: "observe_stat"}
				error:   {target: "evaluating", actions: "observe_missing"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _}
		guards: needs_stat: _
		actions: {parse_args: _, request_stat: _, finish: _, observe_stat: _, observe_missing: _}
	}
}
