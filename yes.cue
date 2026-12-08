package prontobox

import pronto "github.com/bonisoft3/pronto"

// yes [STRING...]: repeat line until closed pipe or signal.
yes: pronto.#Machine & {
	config: {
		id:      "yes"
		initial: "idle"
		states: {
			idle: on: start: {target: "looping", actions: "emit_chunk"}
			looping: on: done: {target: "looping", actions: "emit_chunk"}
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _}
		actions: emit_chunk: _
	}
}
