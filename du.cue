package prontobox

import pronto "github.com/bonisoft3/pronto"

// du [-b] [--watch] [PATH...]: each directory's apparent size in bytes, as
// GNU's `du -b`. The rules record what they observe and the machine's
// declared `write` turns the records into Entry rows; the totals are the
// `totals` duckstream's sink, which the host recomputes from them, so no rule
// keeps a total or writes a row. Under --watch a directory the host reports changed is
// listed again and reconciled with the rows, and only totals that moved are
// printed.
code: state: {
	entities: {
		Entry: {
			table: "entry"
			fields: [
				{name: "path", type: "text", pk: true, cel: "this.size() > 0"},
				// The directory listed to find it; null at a root.
				{name: "parent", type: "text", required: false},
				{name: "kind", type: "int"},
				// Apparent bytes; zero for a directory and for a hard link
				// counted once already.
				{name: "size", type: "bigint", cel: "this >= 0"},
			]
			// A listing finds the children it no longer holds through it.
			indexes: [{on: "parent"}]
		}
		Total: {
			table: "total"
			fields: [
				{name: "path", type: "text", pk: true},
				{name: "kind", type: "int"},
				{name: "total", type: "bigint"},
			]
		}
	}
	// A directory's total is the size of every non-directory below it; any
	// other entry's is its own.
	duckstreams: totals: {
		sources: ["Entry"]
		sink:    "Total"
		sql: """
			WITH RECURSIVE own(dir, size) AS (
			  SELECT parent, sum(size) FROM entry WHERE kind <> 2 AND parent IS NOT NULL GROUP BY parent
			), up(dir, size) AS (
			  SELECT dir, size FROM own
			  UNION ALL
			  SELECT e.parent, up.size FROM up JOIN entry e ON e.path = up.dir WHERE e.parent IS NOT NULL
			)
			SELECT e.path, e.kind, CASE WHEN e.kind = 2 THEN coalesce(t.total, 0) ELSE e.size END
			FROM entry e LEFT JOIN (SELECT dir, sum(size) AS total FROM up GROUP BY dir) t ON t.dir = e.path
			"""
	}
}

du: pronto.#Machine & {
	config: {
		id:      "du"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: "read_args"}
			deciding: always: [
				// Watched before listed, so nothing made in between is missed.
				{target: "watching", guard: "to_watch", actions: "request_watch"},
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "reporting", guard: "unreported", actions: "refresh"},
				{target: "refreshing", guard: "watch_mode", actions: "refresh"},
				{target: "finished", actions: "finish"},
			]
			reporting: on: delta: {target: "deciding", actions: "report"}
			refreshing: on: delta: {target: "waiting", actions: "print_changes"}
			watching: on: {
				done: "deciding"
				// A directory gone before its watch began is reconciled away with its parent.
				error: "deciding"
			}
			stating: on: {
				entries: {target: "deciding", actions: ["observe_path", "write"]}
				error: {target: "deciding", actions: ["lose_path", "write"]}
			}
			listing: on: {
				entries: {target: "deciding", actions: ["reconcile", "write"]}
				error: {target: "deciding", actions: ["lose_listing", "write"]}
			}
			waiting: on: changed: {target: "deciding", actions: "queue_changes"}
			finished: type: "final"
		}
	}
	// Its own setup, not _setup, whose actions are all the rules' reducers:
	// `write` and `refresh` are declared.
	setup: {
		types: _setup.types & {events: {start: _, entries: _, error: _, done: _, changed: _, delta: _}}
		version: _setup.version
		guards: [string]: {reads: []}
		guards: {to_watch: _, to_stat: _, to_list: _, unreported: _, watch_mode: _}
		actions: {
			for n in ["read_args", "request_watch", "request_stat", "request_list", "report", "print_changes", "finish", "observe_path", "lose_path", "reconcile", "lose_listing", "queue_changes"] {
				(n): {reads: [], writes: []}
			}
			// What the rules recorded, as Entry rows. A record is an entry as
			// observed; `gone`, a path whose subtree left; `listed`, a directory
			// whose children are exactly the entries this step observed. A path
			// leaves with everything below it (the key range past "path/"), as
			// does a listed directory's child it no longer holds, and what stopped
			// being a directory loses what was below it; then each observed entry
			// is written.
			write: [{effect: [
				{op: "delete", table: "entry", rawWhere: "context.gone = 1 AND (entry.path = context.path OR (entry.path > context.path || '/' AND entry.path < context.path || '0'))"},
				{op: "delete", table: "entry", rawWhere: "context.listed = 1 AND entry.rowid IN (SELECT e.rowid FROM entry AS g JOIN entry AS e ON e.path = g.path OR (e.path > g.path || '/' AND e.path < g.path || '0') WHERE g.parent = context.path AND g.path NOT IN (SELECT path FROM temp.pronto_context WHERE listed = 0 AND gone = 0))"},
				{op: "delete", table: "entry", rawWhere: "context.gone = 0 AND context.listed = 0 AND context.kind <> 2 AND entry.path > context.path || '/' AND entry.path < context.path || '0'"},
				{op: "upsert", table: "entry", rawWhere: "context.gone = 0 AND context.listed = 0", values: {
					path:   {raw: "context.path"}
					parent: {raw: "context.parent"}
					kind:   {raw: "context.kind"}
					size:   {raw: "context.size"}
				}},
			]}]
			refresh: [{raise: {stream: "totals", signal: "refresh"}}]
		}
	}
}
