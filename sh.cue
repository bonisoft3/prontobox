package prontobox

import pronto "github.com/bonisoft3/pronto"

// sh [-e] [-x] [-c CMD | SCRIPT] [ARGS...]: POSIX shell in an import-free Wasm guest.
sh: pronto.#Machine & {
	config: {
		id:      "sh"
		initial: "idle"
		states: {
			idle: on: start: {target: "running", actions: "start"}
			running: always: [
				{target: "waiting", guard: "needs_host", actions: "emit_request"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:    {target: "running", actions: "deliver"}
				data:    {target: "running", actions: "deliver"}
				entries: {target: "running", actions: "deliver"}
				delta:   {target: "running", actions: "deliver"}
				error:   {target: "running", actions: "deliver"}
				stdin:   {target: "running", actions: "deliver"}
				tick:    {target: "running", actions: "deliver"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, entries: _, error: _, stdin: _, tick: _, delta: _}
		guards: needs_host: _
		actions: {start: _, emit_request: _, finish: _, deliver: _}
	}
}
