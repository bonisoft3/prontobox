package prontobox

import pronto "github.com/bonisoft3/pronto"

// rm [-r] [-n] PATH...: observe every path, plan deepest first, then remove
// what was observed, each removal conditioned on the path still being what
// was seen. -n prints the plan and removes nothing. The rules record what they
// observe, the declared `record` keeps it as Doomed rows, and the plan is the
// `plan` duckstream's ranking of them, which the rules take back in order.
rm: pronto.#Machine & {
	config: {
		id:      "rm"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "planning", guard: "unplanned", actions: "plan"},
				{target: "finished", guard: "dry_run", actions: "print_plan"},
				{target: "removing", guard: "to_remove", actions: "request_unlink"},
				{target: "finished", actions: "finish"},
			]
			planning: on: delta: {target: "deciding", actions: "take_plan"}
			stating: on: {
				entries: {target: "deciding", actions: ["observe_path", "record"]}
				error: {target: "deciding", actions: "fail_path"}
			}
			listing: on: {
				entries: {target: "deciding", actions: ["observe_listing", "record"]}
				error: {target: "deciding", actions: "fail_path"}
			}
			removing: on: done: {target: "removed", actions: "record_removal"}
			// A path changed since it was observed stops the run: what is
			// left was planned on a tree that no longer is.
			removed: always: [
				{target: "finished", guard: "conflicted", actions: "refuse"},
				{target: "deciding"},
			]
			finished: type: "final"
		}
	}
	// Its own setup, not _setup, whose actions are all the rules' reducers:
	// `record` and `plan` are declared.
	setup: {
		types: _setup.types & {events: {start: _, entries: _, error: _, done: _, delta: _}}
		version: _setup.version
		guards: [string]: {reads: []}
		guards: {to_stat: _, to_list: _, unplanned: _, dry_run: _, to_remove: _, conflicted: _}
		actions: {
			for n in ["read_args", "request_stat", "request_list", "take_plan", "print_plan", "request_unlink", "finish", "observe_path", "observe_listing", "fail_path", "record_removal", "refuse"] {
				(n): {reads: [], writes: []}
			}
			record: [{effect: {op: "create", table: "doomed", values: {
				seq:   {raw: "context.seq"}
				path:  {raw: "context.path"}
				kind:  {raw: "context.kind"}
				size:  {raw: "context.size"}
				mtime: {raw: "context.mtime"}
			}}}]
			plan: [{raise: {stream: "plan", signal: "refresh"}}]
		}
	}
}

code: state: {
	entities: {
		// A path rm observed, in the order it did.
		Doomed: {
			table: "doomed"
			fields: [
				{name: "seq", type: "bigint", pk: true},
				{name: "path", type: "text", cel: "this.size() > 0"},
				{name: "kind", type: "int"},
				// What the removal is conditioned on: zero for a directory.
				{name: "size", type: "bigint"},
				{name: "mtime", type: "bigint"},
			]
		}
		Removal: {
			table: "removal"
			fields: [
				{name: "rank", type: "bigint", pk: true},
				{name: "path", type: "text"},
				{name: "kind", type: "int"},
				{name: "size", type: "bigint"},
				{name: "mtime", type: "bigint"},
			]
		}
	}
	// Deepest first: a path is longer than the directory holding it, so a
	// directory is removed after what it holds; ties keep observation order.
	duckstreams: plan: {
		sources: ["Doomed"]
		sink:    "Removal"
		sql: """
			SELECT row_number() OVER (ORDER BY length(path) DESC, seq), path, kind, size, mtime FROM doomed
			"""
	}
}
