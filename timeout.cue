package prontobox

import pronto "github.com/bonisoft3/pronto"

// timeout: races an in-process command against a statechart `after` deadline.
timeout: pronto.#Machine & {
	config: {
		id:      "timeout"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "parse"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "running", actions: "start"},
			]
			running: {
				initial: "stepping"
				after: deadline: {target: "#timeout.finished", actions: "on_timeout"}
				states: {
					stepping: always: [
						{target: "waiting", guard: "needs_host", actions: "emit_request"},
						{target: "#timeout.finished", actions: "finish"},
					]
					waiting: on: {
						done:    {target: "stepping", actions: "deliver"}
						data:    {target: "stepping", actions: "deliver"}
						entries: {target: "stepping", actions: "deliver"}
						delta:   {target: "stepping", actions: "deliver"}
						error:   {target: "stepping", actions: "deliver"}
						stdin:   {target: "stepping", actions: "deliver"}
						tick:    {target: "stepping", actions: "deliver"}
					}
				}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, entries: _, error: _, stdin: _, tick: _, delta: _}
		delays: deadline: "deadline_ms"
		guards: {failed: _, needs_host: _}
		actions: {parse: _, start: _, emit_request: _, finish: _, deliver: _, on_timeout: _}
	}
}
