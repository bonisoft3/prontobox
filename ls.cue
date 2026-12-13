package prontobox

import pronto "github.com/bonisoft3/pronto"

// ls [-a|-A] [-l] [-1] [-d] [-r] [-S] [-t] [-R] [PATH...]: list directory contents.
// The rules record each entry as they will show it; the declared `record`
// keeps it as a Listed row (a section's header as a Heading), `link` fills a
// symlink's target in and `order` the sort the flags asked for. The `listing`
// duckstream ranks each section and measures its columns; the rules print
// what it hands back.
ls: pronto.#Machine & {
	config: {
		id:      "ls"
		initial: "idle"
		states: {
			idle: on: start: {target: "deciding", actions: ["read_args", "order"]}
			deciding: always: [
				{target: "stating", guard: "to_stat", actions: "request_stat"},
				{target: "listing", guard: "to_list", actions: "request_list"},
				{target: "reading_link", guard: "to_readlink", actions: "request_readlink"},
				{target: "printing", guard: "to_print", actions: "refresh"},
				{target: "finished", actions: "finish"},
			]
			printing: on: delta: {target: "deciding", actions: "print_listing"}
			stating: on: {
				entries: {target: "deciding", actions: ["observe_stat", "record"]}
				error: {target: "deciding", actions: "fail_stat"}
			}
			listing: on: {
				entries: {target: "deciding", actions: ["observe_list", "record"]}
				error: {target: "deciding", actions: "fail_list"}
			}
			reading_link: on: {
				done: {target: "deciding", actions: ["record_link", "link"]}
			}
			finished: type: "final"
		}
	}
	// Its own setup, not _setup, whose actions are all the rules' reducers:
	// `order`, `record`, `link` and `refresh` are declared.
	setup: {
		types: _setup.types & {events: {start: _, entries: _, error: _, done: _, delta: _}}
		version: _setup.version
		guards: [string]: {reads: []}
		guards: {to_stat: _, to_list: _, to_readlink: _, to_print: _}
		actions: {
			for n in ["read_args", "request_stat", "request_list", "request_readlink", "print_listing", "finish", "observe_stat", "fail_stat", "observe_list", "fail_list", "record_link"] {
				(n): {reads: [], writes: []}
			}
			order: [{effect: {op: "upsert", table: "sort_order", values: {id: 1, sort: {raw: "context.sort"}, reverse: {raw: "context.reverse"}}}}]
			// A record names an entry, or, nameless, a section's header.
			record: [{effect: [
				{op: "create", table: "listed", rawWhere: "context.name IS NOT NULL", values: {
					seq:       {raw: "context.seq"}
					section:   {raw: "context.section"}
					name:      {raw: "context.name"}
					kind:      {raw: "context.kind"}
					mode:      {raw: "context.mode"}
					nlink:     {raw: "context.nlink"}
					uid:       {raw: "context.uid"}
					gid:       {raw: "context.gid"}
					ino:       {raw: "context.ino"}
					size:      {raw: "context.size"}
					size_text: {raw: "context.size_text"}
					time:      {raw: "context.time"}
				}},
				{op: "create", table: "heading", rawWhere: "context.name IS NULL", values: {section: {raw: "context.section"}, header: {raw: "context.header"}}},
			]}]
			link: [{effect: {op: "update", table: "listed", values: {link: {raw: "context.target"}}, rawWhere: "listed.seq = context.seq"}}]
			refresh: [{raise: {stream: "listing", signal: "refresh"}}]
		}
	}
}

code: state: {
	entities: {
		// The sort the flags asked for: name, size, time, ext or unsorted.
		SortOrder: {
			table: "sort_order"
			fields: [
				{name: "id", type: "int", pk: true},
				{name: "sort", type: "text", cel: "this in ['name', 'size', 'time', 'ext', 'unsorted']"},
				{name: "reverse", type: "int", cel: "this in [0, 1]"},
			]
			seed: [{id: 1, sort: "name", reverse: 0}]
		}
		// An entry as ls shows it, in the order it was listed. Section 0 holds
		// the operands that are not directories; each listed directory is the
		// next section.
		Listed: {
			table: "listed"
			fields: [
				{name: "seq", type: "bigint", pk: true},
				{name: "section", type: "bigint"},
				{name: "name", type: "text"},
				// What follows the last dot, for -X; none for a leading dot.
				{name: "ext", type: "text", generated: "CASE WHEN length(rtrim(name, replace(name, '.', ''))) > 1 THEN substr(name, length(rtrim(name, replace(name, '.', ''))) + 1) ELSE '' END"},
				{name: "kind", type: "int"},
				{name: "mode", type: "bigint"},
				{name: "nlink", type: "bigint"},
				{name: "uid", type: "bigint"},
				{name: "gid", type: "bigint"},
				{name: "ino", type: "bigint"},
				{name: "size", type: "bigint"},
				// The size as shown, -h's included, so its width is measured here.
				{name: "size_text", type: "text"},
				// The time -t sorts by and -l shows: modification, -u access, -c change.
				{name: "time", type: "bigint"},
				{name: "link", type: "text", required: false},
			]
		}
		Heading: {
			table: "heading"
			fields: [
				{name: "section", type: "bigint", pk: true},
				{name: "header", type: "text"},
			]
		}
		// What ls prints, by section: its header at rank 0, then its entries,
		// each beside the widths its section's columns take.
		Line: {
			table: "line"
			fields: [
				{name: "section", type: "bigint", pk: true},
				{name: "rank", type: "bigint", pk: true},
				{name: "name", type: "text"},
				for n in ["kind", "mode", "nlink", "uid", "gid"] {{name: n, type: "bigint", required: false}},
				{name: "size_text", type: "text", required: false},
				{name: "time", type: "bigint", required: false},
				{name: "ino", type: "bigint", required: false},
				{name: "link", type: "text", required: false},
				for n in ["ino_w", "nlink_w", "size_w"] {{name: n, type: "bigint", required: false}},
			]
		}
	}
	// Ranked ascending, then turned around for -r: size and time largest
	// first, ext by extension, each tie by name (bytewise, as Rust compares),
	// unsorted in listing order.
	duckstreams: listing: {
		sources: ["Listed", "SortOrder", "Heading"]
		sink:    "Line"
		sql: """
			WITH ranked AS (
			  SELECT l.*, o.reverse,
			    row_number() OVER (PARTITION BY l.section ORDER BY
			      CASE o.sort WHEN 'size' THEN -l.size WHEN 'time' THEN -l.time ELSE 0 END,
			      CASE o.sort WHEN 'ext' THEN l.ext ELSE '' END,
			      CASE o.sort WHEN 'unsorted' THEN '' ELSE l.name END,
			      l.seq) AS r,
			    count(*) OVER w AS n,
			    max(length(l.ino)) OVER w AS ino_w,
			    max(length(l.nlink)) OVER w AS nlink_w,
			    max(length(l.size_text)) OVER w AS size_w
			  FROM listed l CROSS JOIN sort_order o
			  WINDOW w AS (PARTITION BY l.section)
			)
			SELECT section, CASE WHEN reverse = 1 THEN n - r + 1 ELSE r END, name, kind, mode, nlink, uid, gid, size_text, time, ino, link, ino_w, nlink_w, size_w FROM ranked
			UNION ALL
			SELECT section, 0, header, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL FROM heading
			"""
	}
}
