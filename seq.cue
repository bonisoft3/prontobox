package prontobox

import pronto "github.com/bonisoft3/pronto"

// seq [-s SEP] [-w] [FIRST [INC]] LAST: print sequence of numbers.
seq: pronto.#Machine & {
	config: {
		id:      "seq"
		initial: "idle"
		states: {
			idle: on: start: {target: "finished", actions: "run"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _}
		actions: run: _
	}
}
