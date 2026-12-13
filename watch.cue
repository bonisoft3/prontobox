package prontobox

import pronto "github.com/bonisoft3/pronto"

// watch: re-runs an in-process command per ticker `after` interval.
watch: pronto.#Machine & {
	config: {
		id:      "watch"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "parse"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "running", actions: "start"},
			]
			running: always: [
				{target: "waiting", guard: "needs_host", actions: "emit_request"},
				{target: "sleeping", guard: "should_wait", actions: "schedule_next"},
				{target: "finished", actions: "finish"},
			]
			waiting: on: {
				done:    {target: "running", actions: "deliver"}
				data:    {target: "running", actions: "deliver"}
				entries: {target: "running", actions: "deliver"}
				delta:   {target: "running", actions: "deliver"}
				error:   {target: "running", actions: "deliver"}
				stdin:   {target: "running", actions: "deliver"}
			}
			sleeping: after: interval: {target: "running", actions: "resume_next"}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, data: _, entries: _, error: _, stdin: _, tick: _, delta: _}
		delays: interval: "interval_ms"
		guards: {failed: _, needs_host: _, should_wait: _}
		actions: {parse: _, start: _, emit_request: _, finish: _, deliver: _, schedule_next: _, resume_next: _}
	}
}
