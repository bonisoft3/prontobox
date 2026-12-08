package prontobox

import pronto "github.com/bonisoft3/pronto"

// mktemp [-d] [-p DIR] [-u] [-q] [TEMPLATE]: create a temporary file or directory.
mktemp: pronto.#Machine & {
	config: {
		id:      "mktemp"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "finished", guard: "failed", actions: "finish"},
				{target: "rand_wait"},
			]
			rand_wait: on: done: {target: "after_rand", actions: "on_entropy"}
			after_rand: always: [
				{target: "finished", guard: "dry_run", actions: "finish"},
				{target: "making_dir", guard: "make_dir"},
				{target: "creating"},
			]
			making_dir: on: {
				done:  {target: "finished", actions: "finish"}
				error: {target: "after_commit", actions: "on_dir_err"}
			}
			creating: on: {
				done:  {target: "committing", actions: "temp_ok"}
				error: {target: "finished", actions: "temp_err"}
			}
			committing: on: done: {target: "after_commit", actions: "on_commit"}
			after_commit: always: [
				{target: "rand_wait", guard: "should_retry"},
				{target: "finished", actions: "finish"},
			]
			finished: type: "final"
		}
	}
	setup: _setup & {
		types: events: {start: _, done: _, error: _}
		guards: {failed: _, dry_run: _, make_dir: _, should_retry: _}
		actions: {read_args: _, on_entropy: _, on_dir_err: _, temp_ok: _, temp_err: _, on_commit: _, finish: _}
	}
}
