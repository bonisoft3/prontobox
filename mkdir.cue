package prontobox

import pronto "github.com/bonisoft3/pronto"

// mkdir [-p] [-m MODE] DIR...: create directories, with ancestors under -p.
mkdir: pronto.#Machine & {
	config: {
		id:      "mkdir"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "making", guard: "to_make", actions: "request_mkdir"},
				{target: "setting_meta", guard: "to_chmod", actions: "request_chmod"},
				{target: "finished", actions: "finish"},
			]
			stating: on: {
				entries: {target: "deciding", actions: "observe_existing"}
				error: {target: "deciding", actions: "observe_missing"}
			}
			making: on: {
				done: {target: "deciding", actions: "made_ok"}
				error: {target: "deciding", actions: "fail_mkdir"}
			}
			setting_meta: on: {
				done: {target: "deciding", actions: "chmod_ok"}
			}
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, entries: _, error: _, done: _}
		guards: {to_stat: _, to_make: _, to_chmod: _}
		actions: {read_args: _, request_stat: _, request_mkdir: _, request_chmod: _, finish: _, observe_existing: _, observe_missing: _, made_ok: _, fail_mkdir: _, chmod_ok: _}
	}
}
