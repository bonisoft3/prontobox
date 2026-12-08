package prontobox

import pronto "github.com/bonisoft3/pronto"

// date: reads recorded host clock and renders formatted date/time.
date: pronto.#Machine & {
	config: {
		id:      "date"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_clock"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "waiting"},
			]
			waiting: on: done: {target: "finished", actions: "format_clock"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _}
		guards: failed: _
		actions: {read_clock: _, format_clock: _, finish: _}
	}
}
