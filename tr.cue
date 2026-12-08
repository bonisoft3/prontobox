package prontobox

import pronto "github.com/bonisoft3/pronto"

// tr [-c|-C] [-d] [-s] SET1 [SET2]: translate, squeeze, or delete stdin bytes.
tr: pronto.#Machine & {
	config: {
		id:      "tr"
		initial: "idle"
		states: {
			idle: on: start: {target: "started", actions: "read_args"}
			started: always: [
				{target: "finished", guard: "at_end", actions: "finish"},
				{target: "reading", actions: "request_stdin"},
			]
			reading: on: stdin: {target: "processed", actions: "transform"}
			processed: always: [
				{target: "finished", guard: "at_end", actions: "finish"},
				{target: "reading", actions: "request_stdin"},
			]
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, stdin: _}
		guards: at_end: _
		actions: {read_args: _, finish: _, request_stdin: _, transform: _}
	}
}
