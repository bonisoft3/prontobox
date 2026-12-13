// The core utilities, built for this platform and run as a user runs them,
// every arrow their charts take recorded: the last test reads that record as
// the suite's coverage of the charts. Expectations are computed here, not
// read from GNU's tools, so the suite holds on every platform.
import assert from "node:assert/strict";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { build, nativePlatform } from "@bonisoft3/pronto/cli/build.ts";
import { arrows, conformance, type Emitted } from "@bonisoft3/pronto/cli/conformance.ts";

const app = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { binary } = await build(app, nativePlatform());
const bin = path.dirname(binary);
const emitted = JSON.parse(await Deno.readTextFile(path.join(app, ".pronto/charts.json"))) as Emitted;
const trace = await Deno.makeTempFile({ prefix: "prontobox-trace-" });

// Root reads a directory whatever its mode, so where the suite runs as root
// (a container's build), the steps that need one unreadable run the utility
// as nobody, in a tree nobody owns. On Windows there are no per-applet symlinks
// so `command()` invokes `binary` with `[utility, ...args]`.
const isWin = Deno.build.os === "windows";
const root = !isWin && Deno.uid() === 0;
if (root) await Deno.chmod(trace, 0o666);
const NOBODY = 65534;
async function disown(dir: string): Promise<void> {
  if (!root) return;
  const r = await new Deno.Command("chown", { args: ["-R", `${NOBODY}:${NOBODY}`, dir] }).output();
  assert.ok(r.success, `chown ${dir}`);
}
function command(utility: string, args: string[], asNobody: boolean): [string, string[]] {
  if (isWin) return [binary, [utility, ...args]];
  const exe = path.join(bin, utility);
  return asNobody && root ? ["setpriv", [`--reuid=${NOBODY}`, `--regid=${NOBODY}`, "--clear-groups", exe, ...args]] : [exe, args];
}

type Run = { code: number; stdout: string; stderr: string };
type RunRaw = { code: number; stdout: Uint8Array; stderr: string };
async function runEnvRaw(
  work: string,
  utility: string,
  args: string[],
  stdin?: Uint8Array,
  asNobody = false,
  extraEnv: Record<string, string> = {},
): Promise<RunRaw> {
  const [exe, argv] = command(utility, args, asNobody);
  const child = new Deno.Command(exe, {
    args: argv, cwd: work, stdin: stdin ? "piped" : "null", stdout: "piped", stderr: "piped",
    env: { PRONTO_CHART_TRACE: trace, ...extraEnv },
  }).spawn();
  const outPromise = child.output();
  if (stdin) { const w = child.stdin.getWriter(); await w.write(stdin); await w.close() }
  const r = await outPromise;
  return { code: r.code, stdout: r.stdout, stderr: new TextDecoder().decode(r.stderr) };
}
async function run(
  work: string,
  utility: string,
  args: string[],
  stdin?: Uint8Array,
  asNobody = false,
  extraEnv: Record<string, string> = {},
): Promise<Run> {
  const r = await runEnvRaw(work, utility, args, stdin, asNobody, extraEnv);
  return { code: r.code, stdout: new TextDecoder().decode(r.stdout), stderr: r.stderr };
}

async function scratch(files: Record<string, string> = {}, links: Record<string, string> = {}): Promise<string> {
  const dir = await Deno.makeTempDir({ prefix: "prontobox-" });
  for (const [p, text] of Object.entries(files)) {
    await Deno.mkdir(path.dirname(path.join(dir, p)), { recursive: true });
    if (p.endsWith("/")) await Deno.mkdir(path.join(dir, p), { recursive: true });
    else await Deno.writeTextFile(path.join(dir, p), text);
  }
  for (const [p, target] of Object.entries(links)) await Deno.symlink(target, path.join(dir, p));
  return dir;
}

const tree = { "t/a/one": "12345", "t/a/b/two": "x".repeat(3000), "t/c/three": "hi\n", "t/empty/": "" };

Deno.test("wc counts as GNU's does on piped input", async (t) => {
  const work = await scratch();
  const expected = (text: string) => {
    const bytes = new TextEncoder().encode(text);
    const space = (c: number) => c === 32 || (c >= 9 && c <= 13);
    let words = 0;
    bytes.forEach((c, i) => { if (!space(c) && (i === 0 || space(bytes[i - 1]))) words++ });
    const col = (n: number) => String(n).padStart(7);
    return `${col(bytes.filter((c) => c === 10).length)} ${col(words)} ${col(bytes.length)}\n`;
  };
  // Past 255 bytes, where the counts are blocked, and past the host's
  // 1 MiB reads, where a word may straddle two.
  const big = Array.from({ length: 300_000 }, (_, i) => i % 7 === 0 ? "a\tb\n" : i % 3 === 0 ? "  xyz " : "w").join("");
  for (const [name, text] of [["a few lines", "one two\n\tthree  four five\nlast"], ["nothing", ""], ["2 MB", big]] as const) {
    await t.step(name, async () => {
      const r = await run(work, "wc", [], new TextEncoder().encode(text));
      assert.equal(r.code, 0, r.stderr);
      assert.equal(r.stdout, expected(text));
    });
  }
  await t.step("files, flags (-l -w -c -m -L), total, and missing file", async () => {
    await Deno.writeTextFile(path.join(work, "a.txt"), "hi 世界\nlongerline\n");
    await Deno.writeTextFile(path.join(work, "b.txt"), "one two\n");
    assert.equal((await run(work, "wc", ["-l", "b.txt"])).stdout, "1 b.txt\n");
    assert.equal((await run(work, "wc", ["-w", "b.txt"])).stdout, "2 b.txt\n");
    assert.equal((await run(work, "wc", ["-c", "a.txt"])).stdout, "21 a.txt\n");
    assert.equal((await run(work, "wc", ["-m", "a.txt"])).stdout, "17 a.txt\n");
    assert.equal((await run(work, "wc", ["-L", "a.txt"])).stdout, "10 a.txt\n");
    const multi = await run(work, "wc", ["-l", "-w", "a.txt", "b.txt"]);
    assert.equal(multi.code, 0, multi.stderr);
    assert.match(multi.stdout, /\b3\s+\b5 total\n$/);
    assert.equal((await run(work, "wc", ["missing.txt"])).code, 1);
  });
});

/** What `du -b` prints for `root`: files and links by their own size,
 * directories by nothing but what is beneath them. */
async function expectedDu(work: string, root: string): Promise<string> {
  const totals = new Map<string, number>();
  const walk = async (p: string, ancestors: string[]) => {
    const st = await Deno.lstat(path.join(work, p));
    if (st.isDirectory) {
      totals.set(p, totals.get(p) ?? 0);
      for await (const e of Deno.readDir(path.join(work, p))) await walk(`${p}/${e.name}`, [...ancestors, p]);
    } else for (const a of ancestors) totals.set(a, (totals.get(a) ?? 0) + st.size);
    if (!st.isDirectory && ancestors.length === 0) totals.set(p, st.size);
  };
  await walk(root, []);
  return [...totals].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0).map(([p, n]) => `${n}\t${p}`).join("\n");
}
const sorted = (out: string) => out.trim().split("\n").filter(Boolean).sort((a, b) => { const [x, y] = [a.split("\t")[1], b.split("\t")[1]]; return x < y ? -1 : x > y ? 1 : 0 }).join("\n");

Deno.test("du totals as du -b does", async (t) => {
  const work = await scratch(tree, { "t/link": "a/one" });
  await t.step("a tree with an empty directory and a symlink", async () => {
    const r = await run(work, "du", ["t"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(sorted(r.stdout), await expectedDu(work, "t"));
  });
  await t.step("a file", async () => {
    assert.equal(sorted((await run(work, "du", ["t/a/one"])).stdout), await expectedDu(work, "t/a/one"));
  });
  await t.step("no operand is the working directory", async () => {
    assert.equal(sorted((await run(path.join(work, "t"), "du", [])).stdout), await expectedDu(path.join(work, "t"), "."));
  });
  await t.step("called by the binary's own name, the first argument names the utility", async () => {
    const r = await run(work, path.basename(binary), ["du", "t"]);
    assert.equal(sorted(r.stdout), await expectedDu(work, "t"));
  });
  await t.step("-c counts an operand as often as it is named", async () => {
    // Totals read from a keyed stream hold each path once; GNU du's grand
    // total sums the operands, so `du -sc t t` is twice t.
    const t1 = Number((await run(work, "du", ["-s", "t"])).stdout.split("\t")[0]);
    const r = await run(work, "du", ["-sc", "t", "t"]);
    assert.equal(r.stdout.trim().split("\n").at(-1), `${2 * t1}\ttotal`);
  });
  await t.step("a missing path", async () => {
    const r = await run(work, "du", ["nope"]);
    assert.equal(r.code, 1);
    assert.match(r.stderr, /^du: cannot access 'nope': /);
  });
  await t.step("a path outside the working directory", async () => {
    const r = await run(work, "du", ["/etc"]);
    assert.equal(r.code, 1);
    assert.match(r.stderr, /outside the working directory/);
  });
  if (!isWin) {
    await t.step("an unreadable directory is reported and left out, and so is its watch", async () => {
      const locked = await scratch(tree);
      await Deno.mkdir(path.join(locked, "t/locked"));
      await Deno.writeTextFile(path.join(locked, "t/locked/hidden"), "z".repeat(100));
      await Deno.chmod(path.join(locked, "t/locked"), 0o000);
      await disown(locked);
      try {
        const r = await run(locked, "du", ["t"], undefined, true);
        assert.equal(r.code, 1);
        assert.match(r.stderr, /du: cannot read directory 't\/locked': /);
        assert.ok(!r.stdout.includes("t/locked"));
        const [exe, argv] = command("du", ["--watch", "t"], true);
        const watching = new Deno.Command(exe, { args: argv, cwd: locked, stdout: "piped", stderr: "piped", env: { PRONTO_CHART_TRACE: trace } }).spawn();
        const errors = watching.stderr.pipeThrough(new TextDecoderStream()).getReader();
        let stderr = "";
        while (!stderr.includes("cannot read directory")) stderr += (await errors.read()).value ?? "";
        watching.kill("SIGTERM");
        await watching.status;
        await watching.stdout.cancel();
        await errors.cancel();
      } finally {
        await Deno.chmod(path.join(locked, "t/locked"), 0o755);
      }
    });
  }
  await t.step("an unknown option", async () => {
    const r = await run(work, "du", ["-Z", "t"]);
    assert.equal(r.code, 1);
    assert.match(r.stderr, /invalid option -- 'Z'/);
    assert.match(r.stderr, /Try 'du --help'/);
  });
});

Deno.test("du --watch keeps the view current and its ledger replays it", async (t) => {
  const work = await scratch(tree, { "t/link": "a/one" });
  const ledger = path.join(work, "du.ledger");
  const [duExe, duArgs] = command("du", ["--ledger", ledger, "--watch", "t"], false);
  const child = new Deno.Command(duExe, { args: duArgs, cwd: work, stdout: "piped", stderr: "inherit", env: { PRONTO_CHART_TRACE: trace } }).spawn();
  let printed = "";
  const reading = (async () => { for await (const chunk of child.stdout.pipeThrough(new TextDecoderStream())) printed += chunk })();
  // The rows printed so far, applied in order: `-` drops a directory.
  const view = () => {
    const rows = new Map<string, string>();
    for (const line of printed.split("\n").filter(Boolean)) { const [n, p] = line.split("\t"); if (n === "-") rows.delete(p); else rows.set(p, n) }
    return sorted([...rows].map(([p, n]) => `${n}\t${p}`).join("\n"));
  };
  const settles = async (what: string) => {
    const want = await expectedDu(work, "t");
    for (let i = 0; i < 60 && view() !== want; i++) await new Promise((r) => setTimeout(r, 100));
    assert.equal(view(), want, `after ${what}`);
  };
  try {
    await settles("the scan");
    const changes: [string, () => Promise<void>][] = [
      ["an append", () => Deno.writeTextFile(path.join(work, "t/a/one"), "more\n", { append: true })],
      ["a new file", () => Deno.writeTextFile(path.join(work, "t/a/b/new"), "y".repeat(700))],
      ["a new tree", async () => { await Deno.mkdir(path.join(work, "t/d/e"), { recursive: true }); await Deno.writeTextFile(path.join(work, "t/d/e/f"), "x\n"); await Deno.writeTextFile(path.join(work, "t/d/g"), "yy\n") }],
      ["a removed file", () => Deno.remove(path.join(work, "t/c/three"))],
      ["a moved directory", () => Deno.rename(path.join(work, "t/a/b"), path.join(work, "t/c/b"))],
      ["a removed tree", () => Deno.remove(path.join(work, "t/d"), { recursive: true })],
      ["a truncation", () => Deno.truncate(path.join(work, "t/a/one"), 0)],
    ];
    for (const [what, change] of changes) await t.step(what, async () => { await change(); await settles(what) });
  } finally {
    if (isWin) child.kill(); else child.kill("SIGTERM");
    await child.status;
    await reading;
  }
  await t.step("the replay prints the same rows and touches nothing", async () => {
    const r = await run(work, "du", ["--replay", ledger, "--watch", "t"]);
    assert.equal(r.stdout, printed);
    assert.equal(r.code, 125);
    assert.match(r.stderr, /the ledger ends before the run does/);
  });
});

Deno.test("rm removes what it observed, and nothing that changed since", async (t) => {
  await t.step("the plan, deepest first, under -n", async () => {
    const work = await scratch(tree);
    const r = await run(work, "rm", ["-n", "-r", "t"]);
    assert.equal(r.code, 0, r.stderr);
    const lines = r.stdout.trim().split("\n");
    assert.deepEqual(lines.map((l) => l.split(" ")[1]).sort(), ["t", "t/a", "t/a/b", "t/a/b/two", "t/a/one", "t/c", "t/c/three", "t/empty"]);
    for (let i = 1; i < lines.length; i++) assert.ok(lines[i - 1].split(" ")[1].length >= lines[i].split(" ")[1].length);
    assert.ok((await Deno.stat(path.join(work, "t"))).isDirectory);
  });
  await t.step("refusals", async () => {
    const work = await scratch(tree);
    for (const [args, message] of [[["t"], /cannot remove 't': Is a directory/], [["-r", "/etc"], /outside the working directory/], [[], /missing operand/], [["nope"], /cannot remove 'nope': /]] as const) {
      const r = await run(work, "rm", [...args]);
      assert.equal(r.code, 1);
      assert.match(r.stderr, message);
    }
  });
  if (!isWin) {
    await t.step("an unreadable directory is reported, and what can be removed is", async () => {
      const work = await scratch(tree);
      await Deno.mkdir(path.join(work, "t/locked"));
      await Deno.chmod(path.join(work, "t/locked"), 0o000);
      await disown(work);
      try {
        const r = await run(work, "rm", ["-r", "t"], undefined, true);
        assert.equal(r.code, 1);
        assert.match(r.stderr, /rm: cannot remove 't\/locked': /);
      } finally {
        await Deno.chmod(path.join(work, "t/locked"), 0o755).catch((e) => { if (!(e instanceof Deno.errors.NotFound)) throw e });
      }
    });
  }
  await t.step("a removal, recorded and replayed with the tree gone", async () => {
    const work = await scratch(tree);
    const ledger = path.join(work, "rm.ledger");
    assert.equal((await run(work, "rm", ["--ledger", ledger, "-r", "t"])).code, 0);
    await assert.rejects(Deno.stat(path.join(work, "t")), Deno.errors.NotFound);
    assert.equal((await run(work, "rm", ["--replay", ledger, "-r", "t"])).code, 0);
  });
  await t.step("a file changed between observation and removal is refused", async () => {
    const work = await scratch(tree);
    const [rmExe, rmArgs] = command("rm", ["--hold", "-r", "t"], false);
    const child = new Deno.Command(rmExe, { args: rmArgs, cwd: work, stdin: "piped", stdout: "piped", stderr: "piped", env: { PRONTO_CHART_TRACE: trace } }).spawn();
    const errors = child.stderr.pipeThrough(new TextDecoderStream()).getReader();
    let stderr = "";
    while (!stderr.includes("holding")) stderr += (await errors.read()).value ?? "";
    await Deno.writeTextFile(path.join(work, "t/a/b/two"), "changed", { append: true });
    const w = child.stdin.getWriter();
    await w.write(new TextEncoder().encode("go\n"));
    await w.close();
    for (let r = await errors.read(); !r.done; r = await errors.read()) stderr += r.value;
    const status = await child.status;
    await child.stdout.cancel();
    assert.equal(status.code, 1);
    assert.match(stderr, /refusing to remove 't\/a\/b\/two': changed since it was observed/);
    assert.ok((await Deno.readTextFile(path.join(work, "t/a/b/two"))).endsWith("changed"));
  });
});

const enc = (s: string) => new TextEncoder().encode(s);

Deno.test("cat concatenates files and stdin with formatting options", async (t) => {
  const work = await scratch({ "a.txt": "alpha\n\n\nbeta\t1\n", "b.txt": "gamma\n" });
  const big = "x".repeat(1_100_000) + "\n";
  await Deno.writeTextFile(path.join(work, "big.txt"), big);
  await t.step("plain files and stdin", async () => {
    const r = await run(work, "cat", ["a.txt", "-", "b.txt"], enc("mid\n"));
    assert.equal(r.code, 0, r.stderr);
    assert.equal(r.stdout, "alpha\n\n\nbeta\t1\nmid\ngamma\n");
  });
  await t.step("-n -s -E -T", async () => {
    const r = await run(work, "cat", ["-nsET", "a.txt"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(r.stdout, "     1\talpha$\n     2\t$\n     3\tbeta^I1$\n");
  });
  await t.step("-b skips blank lines", async () => {
    const r = await run(work, "cat", ["-b", "a.txt"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(r.stdout, "     1\talpha\n\n\n     2\tbeta\t1\n");
  });
  await t.step("multi-chunk file and stdin", async () => {
    const r1 = await run(work, "cat", ["big.txt"]);
    assert.equal(r1.code, 0);
    assert.equal(r1.stdout.length, big.length);
    const r2 = await run(work, "cat", [], enc(big));
    assert.equal(r2.code, 0);
    assert.equal(r2.stdout.length, big.length);
  });
  await t.step("missing file and symlink escape", async () => {
    await Deno.symlink("/etc/passwd", path.join(work, "esc"));
    const r1 = await run(work, "cat", ["missing"]);
    assert.equal(r1.code, 1);
    assert.match(r1.stderr, /cat: missing:/);
    const r2 = await run(work, "cat", ["esc"]);
    assert.equal(r2.code, 1);
    assert.match(r2.stderr, /outside the working directory/);
  });
});

Deno.test("head prints leading lines or bytes", async (t) => {
  const work = await scratch({ "a.txt": "1\n2\n3\n4\n5\n", "b.txt": "x\ny\nz\n" });
  const big = "ab\n".repeat(400_000); // > 1 MiB
  await Deno.writeTextFile(path.join(work, "big.txt"), big);
  await t.step("-n and -c and multi-file headers", async () => {
    const r = await run(work, "head", ["-n", "2", "a.txt", "b.txt"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(r.stdout, "==> a.txt <==\n1\n2\n\n==> b.txt <==\nx\ny\n");
    assert.equal((await run(work, "head", ["-q", "-n", "1", "a.txt", "b.txt"])).stdout, "1\nx\n");
    assert.equal((await run(work, "head", ["-c", "3", "a.txt"])).stdout, "1\n2");
  });
  await t.step("negative counts (-n -2, -c -3)", async () => {
    assert.equal((await run(work, "head", ["-n", "-2", "a.txt"])).stdout, "1\n2\n3\n");
    assert.equal((await run(work, "head", ["-c", "-3", "a.txt"])).stdout, "1\n2\n3\n4");
  });
  await t.step("multi-chunk file and stdin plus missing", async () => {
    const r1 = await run(work, "head", ["-n", "-1", "big.txt"]);
    assert.equal(r1.code, 0);
    assert.equal(r1.stdout.length, big.length - 3);
    const r2 = await run(work, "head", ["-n", "-1"], enc(big));
    assert.equal(r2.code, 0);
    assert.equal(r2.stdout.length, big.length - 3);
    assert.equal((await run(work, "head", ["nope"])).code, 1);
  });
});

Deno.test("tail prints trailing lines or bytes", async (t) => {
  const work = await scratch({ "a.txt": "1\n2\n3\n4\n5\n", "b.txt": "x\ny\n" });
  const big = "cd\n".repeat(400_000);
  await Deno.writeTextFile(path.join(work, "big.txt"), big);
  await t.step("-n, +N, -c, headers", async () => {
    assert.equal((await run(work, "tail", ["-n", "2", "a.txt"])).stdout, "4\n5\n");
    assert.equal((await run(work, "tail", ["-n", "+4", "a.txt"])).stdout, "4\n5\n");
    assert.equal((await run(work, "tail", ["-c", "4", "a.txt"])).stdout, "4\n5\n");
    assert.equal((await run(work, "tail", ["-n", "1", "a.txt", "b.txt"])).stdout, "==> a.txt <==\n5\n\n==> b.txt <==\ny\n");
  });
  await t.step("multi-chunk file and stdin plus missing", async () => {
    assert.equal((await run(work, "tail", ["-n", "2", "big.txt"])).stdout, "cd\ncd\n");
    assert.equal((await run(work, "tail", ["-n", "2"], enc(big))).stdout, "cd\ncd\n");
    assert.equal((await run(work, "tail", ["nope"])).code, 1);
  });
});

Deno.test("sort orders lines in memory and spills with -S", async (t) => {
  const work = await scratch({
    "nums.txt": "10\n2\n-5\n2\n1\n",
    "keys.txt": "b:10\na:2\na:1\nc:3\n",
  });
  await t.step("-n -u -r and -t/-k and -c", async () => {
    assert.equal((await run(work, "sort", ["-n", "-u", "nums.txt"])).stdout, "-5\n1\n2\n10\n");
    assert.equal((await run(work, "sort", ["-n", "-r", "nums.txt"])).stdout, "10\n2\n2\n1\n-5\n");
    assert.equal((await run(work, "sort", ["-t:", "-k2,2n", "-k1,1", "keys.txt"])).stdout, "a:1\na:2\nc:3\nb:10\n");
    assert.equal((await run(work, "sort", ["-c", "nums.txt"])).code, 1);
    assert.equal((await run(work, "sort", ["-c", "-n"], enc("1\n2\n10\n"))).code, 0);
  });
  await t.step("external spill and k-way merge leaves no temps behind", async () => {
    const lines = Array.from({ length: 400 }, (_, i) => `item-${String((i * 73) % 400).padStart(4, "0")}`).join("\n") + "\n";
    const expected = Array.from({ length: 400 }, (_, i) => `item-${String(i).padStart(4, "0")}`).join("\n") + "\n";
    const bigLines = Array.from({ length: 120_000 }, (_, i) => `k-${String((120_000 - i) % 1000).padStart(4, "0")}`).join("\n") + "\n";
    await Deno.writeTextFile(path.join(work, "s1.txt"), bigLines);
    await Deno.writeTextFile(path.join(work, "s2.txt"), lines);
    const r = await run(work, "sort", ["-S", "512K", "-u", "s1.txt", "s2.txt"]);
    assert.equal(r.code, 0, r.stderr);
    const got = r.stdout.trim().split("\n");
    assert.ok(got.length === 1400);
    // Also test stdin spill + multi-chunk stdin + spill from deciding.
    const rStdin = await run(work, "sort", ["-S", "256"], enc(lines));
    assert.equal(rStdin.code, 0, rStdin.stderr);
    assert.equal(rStdin.stdout, expected);
    const rBigStdin = await run(work, "sort", ["-S", "2M"], enc("z\n".repeat(400_000)));
    assert.equal(rBigStdin.code, 0);
    for await (const e of Deno.readDir(work)) {
      assert.ok(!e.name.startsWith(".prontobox.tmp."), `leftover temp ${e.name}`);
    }
    assert.equal((await run(work, "sort", ["nope"])).code, 2);
  });
});

Deno.test("uniq filters adjacent matching lines", async (t) => {
  const work = await scratch({ "u.txt": "a\na\nB\nb\nc\n" });
  const big = "same\n".repeat(250_000);
  await Deno.writeTextFile(path.join(work, "big.txt"), big);
  await t.step("-c -d -D -u -i", async () => {
    assert.equal((await run(work, "uniq", ["-c", "-i", "u.txt"])).stdout, "      2 a\n      2 B\n      1 c\n");
    assert.equal((await run(work, "uniq", ["-d", "u.txt"])).stdout, "a\n");
    assert.equal((await run(work, "uniq", ["-u", "u.txt"])).stdout, "B\nb\nc\n");
    assert.equal((await run(work, "uniq", ["-D", "-i", "u.txt"])).stdout, "a\na\nB\nb\n");
  });
  await t.step("multi-chunk file and stdin plus missing", async () => {
    assert.equal((await run(work, "uniq", ["big.txt"])).stdout, "same\n");
    assert.equal((await run(work, "uniq", [], enc(big))).stdout, "same\n");
    assert.equal((await run(work, "uniq", ["nope"])).code, 1);
  });
});

Deno.test("cut slices bytes, characters, and fields", async (t) => {
  const work = await scratch({ "c.txt": "a:b:c:d\nno-delim\n1:2:3:4\n" });
  const big = "123456\n".repeat(200_000);
  await Deno.writeTextFile(path.join(work, "big.txt"), big);
  await t.step("-f -d -s --complement --output-delimiter", async () => {
    assert.equal((await run(work, "cut", ["-d:", "-f2,4", "-s", "c.txt"])).stdout, "b:d\n2:4\n");
    assert.equal((await run(work, "cut", ["-d:", "-f2", "--complement", "--output-delimiter=|", "-s", "c.txt"])).stdout, "a|c|d\n1|3|4\n");
    assert.equal((await run(work, "cut", ["-b1-2", "big.txt"])).stdout, "12\n".repeat(200_000));
    assert.equal((await run(work, "cut", ["-c1-2"], enc(big))).stdout, "12\n".repeat(200_000));
    assert.equal((await run(work, "cut", ["-b1", "nope"])).code, 1);
  });
});

Deno.test("tr translates, deletes, and squeezes stdin", async (t) => {
  const work = await scratch();
  await t.step("translate, classes, delete, squeeze, complement", async () => {
    assert.equal((await run(work, "tr", ["a-z", "A-Z"], enc("Hello!\n"))).stdout, "HELLO!\n");
    assert.equal((await run(work, "tr", ["[:lower:]", "[:upper:]"], enc("abc1\n"))).stdout, "ABC1\n");
    assert.equal((await run(work, "tr", ["-d", "0-9"], enc("a1b2c3\n"))).stdout, "abc\n");
    assert.equal((await run(work, "tr", ["-s", " "], enc("a   b  c\n"))).stdout, "a b c\n");
    assert.equal((await run(work, "tr", ["-cd", "a-z\n"], enc("a1b2!c\n"))).stdout, "abc\n");
    assert.equal((await run(work, "tr", [])).code, 1);
  });
});

Deno.test("comm compares two sorted streams", async (t) => {
  const work = await scratch({ "f1.txt": "a\nb\nc\n", "f2.txt": "b\nc\nd\n" });
  await t.step("default columns, suppression, stdin, missing", async () => {
    assert.equal((await run(work, "comm", ["f1.txt", "f2.txt"])).stdout, "a\n\t\tb\n\t\tc\n\td\n");
    assert.equal((await run(work, "comm", ["-12", "-", "f2.txt"], enc("a\nb\nc\n"))).stdout, "b\nc\n");
    assert.equal((await run(work, "comm", ["--output-delimiter=|", "-3", "f1.txt", "f2.txt"])).stdout, "a\n|d\n");
    assert.equal((await run(work, "comm", ["nope", "f2.txt"])).code, 1);
  });
});

Deno.test("sha256sum computes and verifies FIPS 180-4 digests", async (t) => {
  const work = await scratch({ "abc.txt": "abc" });
  const big = "z".repeat(1_100_000);
  await Deno.writeTextFile(path.join(work, "big.txt"), big);
  const abcHash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
  const emptyHash = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
  await t.step("digest and -c verification", async () => {
    assert.equal((await run(work, "sha256sum", ["abc.txt"])).stdout, `${abcHash}  abc.txt\n`);
    assert.equal((await run(work, "sha256sum", [], enc(""))).stdout, `${emptyHash}  -\n`);
    await Deno.writeTextFile(path.join(work, "sums.txt"), `${abcHash}  abc.txt\n`);
    assert.equal((await run(work, "sha256sum", ["-c", "sums.txt"])).stdout, "abc.txt: OK\n");
    await Deno.writeTextFile(path.join(work, "bad.txt"), `${"0".repeat(64)}  abc.txt\n`);
    const bad = await run(work, "sha256sum", ["-c", "bad.txt"]);
    assert.equal(bad.code, 1);
    assert.equal(bad.stdout, "abc.txt: FAILED\n");
  });
  await t.step("multi-chunk file and stdin plus missing", async () => {
    const r1 = await run(work, "sha256sum", ["big.txt"]);
    assert.equal(r1.code, 0);
    const r2 = await run(work, "sha256sum", [], enc(big));
    assert.equal(r2.code, 0);
    assert.equal(r1.stdout.split(" ")[0], r2.stdout.split(" ")[0]);
    assert.equal((await run(work, "sha256sum", ["nope"])).code, 1);
  });
});

Deno.test("seq prints integer and decimal sequences", async (t) => {
  const work = await scratch();
  await t.step("ranges, -w, -s, decimals", async () => {
    assert.equal((await run(work, "seq", ["3"])).stdout, "1\n2\n3\n");
    assert.equal((await run(work, "seq", ["-w", "8", "10"])).stdout, "08\n09\n10\n");
    assert.equal((await run(work, "seq", ["-s", ",", "0", "0.25", "0.5"])).stdout, "0.00,0.25,0.50\n");
    assert.equal((await run(work, "seq", [])).code, 1);
  });
});

function splitLedger(bytes: Uint8Array): { req: number; op: number; end: number }[] {
  const out: { req: number; op: number; end: number }[] = [];
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let p = 0;
  while (p + 6 <= bytes.length) {
    const req = bytes[p];
    const op = bytes[p + 1];
    const len = dv.getUint32(p + 2, true);
    const end = p + 6 + len;
    if (end > bytes.length) break;
    out.push({ req, op, end });
    p = end;
  }
  return out;
}

Deno.test("symlink confinement blocks escapes while allowing internal relative links", async (t) => {
  const work = await scratch(
    { "inside.txt": "safe\n", "sub/nested.txt": "nest\n" },
    { "sub/ok": "../inside.txt", "esc": "/etc/passwd", "sub/esc_rel": "../../etc/passwd" },
  );
  await t.step("internal relative symlinks work for reading and resolving", async () => {
    assert.equal((await run(work, "cat", ["sub/ok"])).stdout, "safe\n");
    assert.equal((await run(work, "readlink", ["-f", "sub/ok"])).stdout.trim(), "inside.txt");
    const st = await run(work, "stat", ["-L", "-c", "%F:%s", "sub/ok"]);
    assert.equal(st.code, 0, st.stderr);
    assert.equal(st.stdout.trim(), "regular file:5");
  });
  await t.step("escaping symlinks are rejected when followed, yet lstat/readlink/rm inspect or remove the link", async () => {
    for (const bad of ["esc", "sub/esc_rel"]) {
      assert.match((await run(work, "cat", [bad])).stderr, /outside the working directory/);
      assert.match((await run(work, "cp", [bad, "out.txt"])).stderr, /outside the working directory/);
      assert.match((await run(work, "stat", ["-L", bad])).stderr, /outside the working directory/);
      assert.match((await run(work, "readlink", ["-f", bad])).stderr, /outside the working directory/);
    }
    assert.equal((await run(work, "readlink", ["esc"])).stdout.trim(), "/etc/passwd");
    assert.match((await run(work, "stat", ["esc"])).stdout, /symbolic link/);
    assert.equal((await run(work, "rm", ["esc"])).code, 0);
  });
});

Deno.test("cp copies files, trees, symlinks, metadata, and recovers via --resume", async (t) => {
  await t.step("dry-run, single file, multi-chunk file, -p, -P, -r", async () => {
    const work = await scratch({ "a.txt": "alpha\n", "dir/sub/b.txt": "beta\n" }, { "dir/sym": "../a.txt" });
    const big = "p".repeat(1_100_000);
    await Deno.writeTextFile(path.join(work, "big.bin"), big);
    if (!isWin) await Deno.chmod(path.join(work, "a.txt"), 0o751);

    const dry = await run(work, "cp", ["-n", "-r", "-P", "dir", "dry_dst"]);
    assert.equal(dry.code, 0, dry.stderr);
    assert.match(dry.stdout, /mkdir dry_dst/);
    assert.match(dry.stdout, /symlink dir\/sym -> dry_dst\/sym/);
    assert.match(dry.stdout, /copy dir\/sub\/b\.txt -> dry_dst\/sub\/b\.txt/);
    await assert.rejects(Deno.stat(path.join(work, "dry_dst")), Deno.errors.NotFound);

    assert.equal((await run(work, "cp", ["-p", "a.txt", "a_copy.txt"])).code, 0);
    const stCopy = await Deno.stat(path.join(work, "a_copy.txt"));
    if (!isWin) assert.equal((stCopy.mode ?? 0) & 0o777, 0o751);
    assert.equal((await run(work, "cp", ["big.bin", "big_copy.bin"])).code, 0);
    assert.equal((await Deno.readTextFile(path.join(work, "big_copy.bin"))).length, big.length);

    assert.equal((await run(work, "cp", ["-r", "-P", "dir", "dir_copy"])).code, 0);
    assert.equal(await Deno.readTextFile(path.join(work, "dir_copy/sub/b.txt")), "beta\n");
    assert.equal(await Deno.readLink(path.join(work, "dir_copy/sym")), "../a.txt");
  });

  await t.step("--hold refuses copy when source changes mid-flight", async () => {
    const work = await scratch({ "src.txt": "initial" });
    const [cpExe, cpArgs] = command("cp", ["--hold", "src.txt", "dst.txt"], false);
    const child = new Deno.Command(cpExe, {
      args: cpArgs,
      cwd: work,
      stdin: "piped",
      stdout: "piped",
      stderr: "piped",
      env: { PRONTO_CHART_TRACE: trace },
    }).spawn();
    const errors = child.stderr.pipeThrough(new TextDecoderStream()).getReader();
    let stderr = "";
    while (!stderr.includes("holding")) stderr += (await errors.read()).value ?? "";
    await Deno.writeTextFile(path.join(work, "src.txt"), "mutated!", { append: true });
    const w = child.stdin.getWriter();
    await w.write(enc("go\n"));
    await w.close();
    for (let r = await errors.read(); !r.done; r = await errors.read()) stderr += r.value;
    const status = await child.status;
    await child.stdout.cancel();
    assert.equal(status.code, 1);
    assert.match(stderr, /cp: refusing to copy 'src\.txt': changed since it was observed/);
    await assert.rejects(Deno.stat(path.join(work, "dst.txt")), Deno.errors.NotFound);
  });

  await t.step("--ledger + --resume completes an interrupted cp -r", async () => {
    const work = await scratch({ "src/one.txt": "111", "src/two.txt": "222" });
    const ledger = path.join(work, "cp.ledger");
    assert.equal((await run(work, "cp", ["--ledger", ledger, "-r", "src", "dst"])).code, 0);
    const bytes = await Deno.readFile(ledger);
    const recs = splitLedger(bytes);
    const firstCommit = recs.find((r) => r.req === 28); // COMMIT_TEMP
    assert.ok(firstCommit, "expected COMMIT_TEMP in cp ledger");
    const partial = path.join(work, "cp.partial.ledger");
    await Deno.writeFile(partial, bytes.slice(0, firstCommit.end));

    // Simulate crash right after one.txt committed: remove two.txt and resume.
    await Deno.remove(path.join(work, "dst/two.txt"));
    const res = await run(work, "cp", ["--resume", partial, "-r", "src", "dst"]);
    assert.equal(res.code, 0, res.stderr);
    assert.equal(await Deno.readTextFile(path.join(work, "dst/one.txt")), "111");
    assert.equal(await Deno.readTextFile(path.join(work, "dst/two.txt")), "222");
    for await (const e of Deno.readDir(path.join(work, "dst"))) {
      assert.ok(!e.name.startsWith(".prontobox.tmp."), `leftover temp ${e.name}`);
    }
  });

  await t.step("error paths hit all cp arrows", async () => {
    const work = await scratch({ "a.txt": "hi", "dir/x": "1", "existing": "x" }, { "sym": "a.txt" });
    assert.equal((await run(work, "cp", ["nope", "dst"])).code, 1);
    assert.equal((await run(work, "cp", ["-P", "nope", "dst"])).code, 1);
    assert.equal((await run(work, "cp", ["-r", "dir", "existing"])).code, 1);
    assert.equal((await run(work, "cp", ["-P", "sym", "existing"])).code, 1);
    assert.equal((await run(work, "cp", ["a.txt", "missing_dir/out"])).code, 1);

    if (!isWin) {
      await Deno.mkdir(path.join(work, "tree/locked_dir"), { recursive: true });
      await Deno.chmod(path.join(work, "tree/locked_dir"), 0o000);
      await Deno.writeTextFile(path.join(work, "locked_file"), "secret");
      await Deno.chmod(path.join(work, "locked_file"), 0o000);
      await disown(work);
      try {
        assert.equal((await run(work, "cp", ["-r", "tree", "out_dir"], undefined, true)).code, 1);
        assert.equal((await run(work, "cp", ["locked_file", "out_file"], undefined, true)).code, 1);
      } finally {
        await Deno.chmod(path.join(work, "tree/locked_dir"), 0o755);
        await Deno.chmod(path.join(work, "locked_file"), 0o644);
      }
    }
  });
});

Deno.test("mv renames, refuses changed sources, handles --exdev, and resumes", async (t) => {
  await t.step("dry-run, simple rename, and error cases", async () => {
    const work = await scratch({ "a.txt": "alpha", "d/": "" });
    const dry = await run(work, "mv", ["-n", "a.txt", "d"]);
    assert.equal(dry.code, 0, dry.stderr);
    assert.equal(dry.stdout, "rename a.txt -> d/a.txt\n");
    assert.equal(await Deno.readTextFile(path.join(work, "a.txt")), "alpha");
    assert.equal((await run(work, "mv", ["a.txt", "d"])).code, 0);
    assert.equal(await Deno.readTextFile(path.join(work, "d/a.txt")), "alpha");
    assert.equal((await run(work, "mv", ["nope", "x"])).code, 1);
  });

  await t.step("--hold refuses move when source changes mid-flight", async () => {
    const work = await scratch({ "m.txt": "v1" });
    const [mvExe, mvArgs] = command("mv", ["--hold", "m.txt", "m2.txt"], false);
    const child = new Deno.Command(mvExe, {
      args: mvArgs,
      cwd: work,
      stdin: "piped",
      stdout: "piped",
      stderr: "piped",
      env: { PRONTO_CHART_TRACE: trace },
    }).spawn();
    const errors = child.stderr.pipeThrough(new TextDecoderStream()).getReader();
    let stderr = "";
    while (!stderr.includes("holding")) stderr += (await errors.read()).value ?? "";
    await Deno.writeTextFile(path.join(work, "m.txt"), "v2", { append: true });
    const w = child.stdin.getWriter();
    await w.write(enc("go\n"));
    await w.close();
    for (let r = await errors.read(); !r.done; r = await errors.read()) stderr += r.value;
    const status = await child.status;
    await child.stdout.cancel();
    assert.equal(status.code, 1);
    assert.match(stderr, /mv: refusing to move 'm\.txt': changed since it was observed/);
    assert.equal(await Deno.readTextFile(path.join(work, "m.txt")), "v1v2");
  });

  await t.step("--exdev copies tree (files, symlinks, dirs) and unlinks deepest-first", async () => {
    const work = await scratch({ "tree/a/one": "111", "tree/b": "b".repeat(1_100_000) }, { "tree/sym": "a/one" });
    const r = await run(work, "mv", ["--exdev", "tree", "moved_tree"]);
    assert.equal(r.code, 0, r.stderr);
    await assert.rejects(Deno.stat(path.join(work, "tree")), Deno.errors.NotFound);
    assert.equal(await Deno.readTextFile(path.join(work, "moved_tree/a/one")), "111");
    assert.equal((await Deno.readTextFile(path.join(work, "moved_tree/b"))).length, 1_100_000);
    assert.equal(await Deno.readLink(path.join(work, "moved_tree/sym")), "a/one");
  });

  await t.step("--resume continues interrupted mv", async () => {
    const work = await scratch({ "s1": "one", "s2": "two", "dst/": "" });
    const ledger = path.join(work, "mv.ledger");
    assert.equal((await run(work, "mv", ["--ledger", ledger, "s1", "s2", "dst"])).code, 0);
    const bytes = await Deno.readFile(ledger);
    const recs = splitLedger(bytes);
    const firstRename = recs.find((r) => r.req === 31); // RENAME
    assert.ok(firstRename, "expected RENAME in mv ledger");
    const partial = path.join(work, "mv.partial.ledger");
    await Deno.writeFile(partial, bytes.slice(0, firstRename.end));

    // Move s2 back (preserving mtime) to simulate a crash right after s1 moved.
    await Deno.rename(path.join(work, "dst/s2"), path.join(work, "s2"));
    const res = await run(work, "mv", ["--resume", partial, "s1", "s2", "dst"]);
    assert.equal(res.code, 0, res.stderr);
    assert.equal(await Deno.readTextFile(path.join(work, "dst/s1")), "one");
    assert.equal(await Deno.readTextFile(path.join(work, "dst/s2")), "two");
    await assert.rejects(Deno.stat(path.join(work, "s2")), Deno.errors.NotFound);
  });
});

Deno.test("mkdir creates directories and ancestors", async () => {
  const work = await scratch({ "file": "x" });
  assert.equal((await run(work, "mkdir", ["-m", "0750", "single"])).code, 0);
  if (!isWin) assert.equal(((await Deno.stat(path.join(work, "single"))).mode ?? 0) & 0o777, 0o750);
  assert.equal((await run(work, "mkdir", ["-p", "a/b/c", "single"])).code, 0);
  assert.ok((await Deno.stat(path.join(work, "a/b/c"))).isDirectory);
  assert.equal((await run(work, "mkdir", ["single"])).code, 1);
  assert.equal((await run(work, "mkdir", ["-p", "file/sub"])).code, 1);
});

Deno.test("touch creates files and updates timestamps", async () => {
  const work = await scratch({ "exist": "hi" });
  assert.equal((await run(work, "touch", ["-c", "no_such"])).code, 0);
  await assert.rejects(Deno.stat(path.join(work, "no_such")), Deno.errors.NotFound);
  assert.equal((await run(work, "touch", ["-t", "202401020304.05", "created", "exist"])).code, 0);
  const expectedMs = Date.UTC(2024, 0, 2, 3, 4, 5);
  assert.equal((await Deno.stat(path.join(work, "created"))).mtime?.getTime(), expectedMs);
  assert.equal((await Deno.stat(path.join(work, "exist"))).mtime?.getTime(), expectedMs);
  assert.equal((await run(work, "touch", ["no_dir/file"])).code, 1);
  assert.equal((await run(work, "touch", ["/etc/nope"])).code, 1);
});

Deno.test("ln creates hard and symbolic links", async () => {
  const work = await scratch({ "t.txt": "target", "old.txt": "old", "dir/": "" });
  assert.equal((await run(work, "ln", ["t.txt", "hard"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "hard")), "target");
  assert.equal((await run(work, "ln", ["-s", "t.txt", "sym"])).code, 0);
  assert.equal(await Deno.readLink(path.join(work, "sym")), "t.txt");
  assert.equal((await run(work, "ln", ["-s", "-f", "old.txt", "sym"])).code, 0);
  assert.equal(await Deno.readLink(path.join(work, "sym")), "old.txt");
  assert.equal((await run(work, "ln", ["-s", "t.txt", "dir"])).code, 0);
  assert.equal(await Deno.readLink(path.join(work, "dir/t.txt")), "t.txt");
  assert.equal((await run(work, "ln", ["t.txt", "hard"])).code, 1);
  assert.equal((await run(work, "ln", ["-s", "t.txt", "old.txt"])).code, 1);
});

Deno.test("readlink prints targets and canonical paths", async () => {
  const work = await scratch({ "sub/file": "ok" }, { "s1": "sub/file", "sub/s2": "../sub/file" });
  assert.equal((await run(work, "readlink", ["s1"])).stdout, "sub/file\n");
  assert.equal((await run(work, "readlink", ["-n", "-f", "sub/s2"])).stdout, "sub/file");
  assert.equal((await run(work, "readlink", ["sub/file"])).code, 1);
});

Deno.test("ls lists entries in short, long, sorted, and recursive modes", async () => {
  const work = await scratch({ "dir/.hidden": "h", "dir/a": "1", "dir/bb": "2222", "dir/sub/c": "3" }, { "dir/link": "a" });
  assert.equal((await run(work, "ls", ["dir"])).stdout, "a\nbb\nlink\nsub\n");
  assert.equal((await run(work, "ls", ["-a", "-r", "dir"])).stdout, "sub\nlink\nbb\na\n.hidden\n..\n.\n");
  const sortedSize = (await run(work, "ls", ["-A", "-S", "dir"])).stdout;
  assert.ok(sortedSize.indexOf("bb") < sortedSize.indexOf("a"));
  assert.ok(sortedSize.includes(".hidden"));
  const lOut = await run(work, "ls", ["-l", "dir"]);
  assert.equal(lOut.code, 0, lOut.stderr);
  assert.match(lOut.stdout, /link -> a/);
  const rOut = await run(work, "ls", ["-R", "dir"]);
  assert.match(rOut.stdout, /dir:\n/);
  assert.match(rOut.stdout, /dir\/sub:\nc\n/);
  assert.equal((await run(work, "ls", ["nope"])).code, 1);

  if (!isWin) {
    await Deno.mkdir(path.join(work, "locked"));
    await Deno.chmod(path.join(work, "locked"), 0o000);
    await disown(work);
    try {
      assert.equal((await run(work, "ls", ["locked"], undefined, true)).code, 1);
    } finally {
      await Deno.chmod(path.join(work, "locked"), 0o755);
    }
  }
});

Deno.test("stat reports file metadata and custom formats", async () => {
  const work = await scratch({ "f.txt": "hello" }, { "sym": "f.txt" });
  const def = await run(work, "stat", ["f.txt", "sym"]);
  assert.equal(def.code, 0, def.stderr);
  assert.match(def.stdout, /File: 'f\.txt'/);
  assert.match(def.stdout, /File: 'sym' -> 'f\.txt'/);
  assert.equal((await run(work, "stat", ["-L", "-c", "%F:%s", "sym"])).stdout, "regular file:5\n");
  assert.equal((await run(work, "stat", ["nope"])).code, 1);
});

Deno.test("true and false return fixed exit statuses", async () => {
  const work = await scratch();
  assert.equal((await run(work, "true", [])).code, 0);
  assert.equal((await run(work, "false", ["ignored"])).code, 1);
});

Deno.test("echo formats flags and C escapes", async () => {
  const work = await scratch();
  assert.equal((await run(work, "echo", ["hello", "world"])).stdout, "hello world\n");
  assert.equal((await run(work, "echo", ["-n", "no-nl"])).stdout, "no-nl");
  assert.equal((await run(work, "echo", ["-e", "a\\tb\\x41\\0102"])).stdout, "a\tbAB\n");
  assert.equal((await run(work, "echo", ["-e", "before\\cafter", "more"])).stdout, "before");
  assert.equal((await run(work, "echo", ["-e", "-E", "raw\\n"])).stdout, "raw\\n\n");
});

Deno.test("printf formats specifiers, widths, precision, and argument recycling", async () => {
  const work = await scratch();
  const r = await run(work, "printf", ["%04d %-5s %x %.2s\\n", "7", "hi", "255", "abcd", "12", "x", "16", "yz"]);
  assert.equal(r.code, 0, r.stderr);
  assert.equal(r.stdout, "0007 hi    ff ab\n0012 x     10 yz\n");
  assert.equal((await run(work, "printf", ["%b|%o|%c", "a\\tb", "9", "Z"])).stdout, "a\tb|11|Z");
});

Deno.test("basename and dirname strip directory and suffix components", async () => {
  const work = await scratch();
  assert.equal((await run(work, "basename", ["/usr/bin/sort"])).stdout, "sort\n");
  assert.equal((await run(work, "basename", ["foo/bar.txt", ".txt"])).stdout, "bar\n");
  assert.equal((await run(work, "basename", ["-s", ".rs", "a/one.rs", "b/two.rs"])).stdout, "one\ntwo\n");
  assert.equal((await run(work, "dirname", ["/usr/bin/sort", "plain", "/"])).stdout, "/usr/bin\n.\n/\n");
});

Deno.test("base64 encodes and decodes streams", async () => {
  const work = await scratch({ "msg.bin": "Many hands make light work." });
  const encoded = await run(work, "base64", ["-w", "0", "msg.bin"]);
  assert.equal(encoded.code, 0, encoded.stderr);
  assert.equal(encoded.stdout, "TWFueSBoYW5kcyBtYWtlIGxpZ2h0IHdvcmsu");
  const wrapped = await run(work, "base64", ["-w", "8"], enc("hello!"));
  assert.equal(wrapped.code, 0);
  assert.equal(wrapped.stdout, "aGVsbG8h\n");
  const decoded = await run(work, "base64", ["-d"], enc("TWFu\neSBo\nYW5kcyBtYWtlIGxpZ2h0IHdvcmsu\n"));
  assert.equal(decoded.code, 0, decoded.stderr);
  assert.equal(decoded.stdout, "Many hands make light work.");
  assert.equal((await run(work, "base64", ["-d"], enc("bad!"))).code, 1);
  assert.equal((await run(work, "base64", ["missing.bin"])).code, 1);
});

Deno.test("tee copies stdin to stdout and files in overwrite and append modes", async () => {
  const work = await scratch({ "existing.txt": "old\n" });
  const pass = await run(work, "tee", [], enc("only-stdout\n"));
  assert.equal(pass.code, 0, pass.stderr);
  assert.equal(pass.stdout, "only-stdout\n");

  const over = await run(work, "tee", ["a.txt", "b.txt"], enc("hello\n"));
  assert.equal(over.code, 0, over.stderr);
  assert.equal(over.stdout, "hello\n");
  assert.equal(await Deno.readTextFile(path.join(work, "a.txt")), "hello\n");
  assert.equal(await Deno.readTextFile(path.join(work, "b.txt")), "hello\n");

  const appNew = await run(work, "tee", ["-a", "existing.txt", "fresh.txt"], enc("new\n"));
  assert.equal(appNew.code, 0, appNew.stderr);
  assert.equal(await Deno.readTextFile(path.join(work, "existing.txt")), "old\nnew\n");
  assert.equal(await Deno.readTextFile(path.join(work, "fresh.txt")), "new\n");

  const failDir = await run(work, "tee", ["no_such_dir/out.txt"], enc("still-stdout\n"));
  assert.equal(failDir.code, 1);
  assert.equal(failDir.stdout, "still-stdout\n");
});

Deno.test("test and [ evaluate POSIX file, string, and numeric expressions", async () => {
  const work = await scratch({ "file.txt": "abc", "empty.txt": "", "dir/": "" }, { "sym": "file.txt" });
  assert.equal((await run(work, "test", ["-f", "file.txt", "-a", "-s", "file.txt"])).code, 0);
  assert.equal((await run(work, "test", ["-s", "empty.txt"])).code, 1);
  assert.equal((await run(work, "test", ["-d", "dir", "-a", "-L", "sym"])).code, 0);
  assert.equal((await run(work, "test", ["-e", "missing"])).code, 1);
  assert.equal((await run(work, "test", ["(", "10", "-gt", "2", ")", "-o", "a", "=", "b"])).code, 0);
  assert.equal((await run(work, "test", ["!", "-z", "hi"])).code, 0);
  // Invoke `[` via direct binary argv[1]
  const bracketChild = await new Deno.Command(binary, {
    args: ["[", "-f", "file.txt", "]"],
    cwd: work,
    env: { PRONTO_CHART_TRACE: trace },
  }).output();
  assert.equal(bracketChild.code, 0);
  const badBracket = await new Deno.Command(binary, {
    args: ["[", "-f", "file.txt"],
    cwd: work,
    stderr: "piped",
    env: { PRONTO_CHART_TRACE: trace },
  }).output();
  assert.equal(badBracket.code, 2);
});

Deno.test("find walks deterministically and handles errors", async () => {
  const work = await scratch({
    "root/a.txt": "x",
    "root/B.TXT": "",
    "root/sub/c.txt": "123",
    "root/empty_dir/": "",
  });
  const byName = await run(work, "find", ["root", "-iname", "*.txt"]);
  assert.equal(byName.code, 0, byName.stderr);
  assert.equal(byName.stdout, "root/B.TXT\nroot/a.txt\nroot/sub/c.txt\n");

  const emptyItems = await run(work, "find", ["root", "-empty"]);
  assert.equal(emptyItems.code, 0, emptyItems.stderr);
  assert.equal(emptyItems.stdout, "root/B.TXT\nroot/empty_dir\n");

  const depths = await run(work, "find", ["root", "-mindepth", "1", "-maxdepth", "1", "-type", "d", "-print0"]);
  assert.equal(depths.code, 0, depths.stderr);
  assert.equal(depths.stdout, "root/empty_dir\0root/sub\0");

  assert.equal((await run(work, "find", ["no_such_root"])).code, 1);

  if (!isWin) {
    await Deno.mkdir(path.join(work, "root/locked"));
    await Deno.chmod(path.join(work, "root/locked"), 0o000);
    await disown(work);
    try {
      assert.equal((await run(work, "find", ["root"], undefined, true)).code, 1);
    } finally {
      await Deno.chmod(path.join(work, "root/locked"), 0o755);
    }
  }
});

Deno.test("grep searches regex and fixed patterns across files and stdin", async () => {
  const work = await scratch({
    "a.txt": "Alpha\nbeta 123\ngamma\n",
    "b.txt": "ALPHA\nother line\n",
  });
  const multi = await run(work, "grep", ["-i", "-n", "alpha", "a.txt", "b.txt"]);
  assert.equal(multi.code, 0, multi.stderr);
  assert.equal(multi.stdout, "a.txt:1:Alpha\nb.txt:1:ALPHA\n");

  assert.equal((await run(work, "grep", ["-c", "-v", "alpha", "b.txt"])).stdout, "2\n");
  assert.equal((await run(work, "grep", ["-i", "-l", "alpha", "a.txt", "b.txt"])).stdout, "a.txt\nb.txt\n");
  assert.equal((await run(work, "grep", ["-F", "beta", "a.txt"])).stdout, "beta 123\n");
  assert.equal((await run(work, "grep", ["-o", "[0-9]+", "a.txt"])).stdout, "123\n");
  assert.equal((await run(work, "grep", ["-q", "gamma", "a.txt"])).code, 0);
  assert.equal((await run(work, "grep", ["absent", "a.txt"])).code, 1);
  assert.equal((await run(work, "grep", ["line"], enc("first\nsecond line\n"))).stdout, "second line\n");
  assert.equal((await run(work, "grep", ["foo", "missing.txt"])).code, 2);
});

Deno.test("diff produces unified and brief comparisons across files and stdin", async () => {
  const work = await scratch({
    "a.txt": "one\ntwo\nthree\n",
    "b.txt": "one\nTWO\nthree\n",
    "ws.txt": "one\n t w o \nthree\n",
  });
  assert.equal((await run(work, "diff", ["a.txt", "a.txt"])).code, 0);
  const uni = await run(work, "diff", ["-u", "a.txt", "b.txt"]);
  assert.equal(uni.code, 1, uni.stderr);
  assert.match(uni.stdout, /--- a\.txt\n\+\+\+ b\.txt/);
  assert.match(uni.stdout, /-two\n\+TWO/);

  const brief = await run(work, "diff", ["-q", "a.txt", "b.txt"]);
  assert.equal(brief.code, 1);
  assert.equal(brief.stdout, "Files a.txt and b.txt differ\n");

  const fromStdin = await run(work, "diff", ["-q", "-", "b.txt"], enc("one\nTWO\nthree\n"));
  assert.equal(fromStdin.code, 0, fromStdin.stdout);

  assert.equal((await run(work, "diff", ["-w", "b.txt", "ws.txt"])).code, 1); // lowercase TWO vs two differs
  assert.equal((await run(work, "diff", ["-w", "a.txt", "ws.txt"])).code, 0); // whitespace-only difference ignored
  assert.equal((await run(work, "diff", ["a.txt", "missing.txt"])).code, 2);
});

Deno.test("sh executes POSIX shell scripts, pipelines, redirections, confinement, and replay", async (t) => {
  await t.step("import-free Wasm guest verification", async () => {
    const wasmBytes = await Deno.readFile(path.join(app, "dist/wasm/prontobox.wasm"));
    const mod = new WebAssembly.Module(wasmBytes);
    assert.deepEqual(WebAssembly.Module.imports(mod), []);
  });

  await t.step("POSIX constructs, functions, arithmetic, pipelines, and subshells", async () => {
    const work = await scratch({ "items.txt": "Foo\nbar\nFOO\nbaz\n" });
    const script = [
      'fact() { if [ "$1" -le 1 ]; then echo 1; else echo $(( $1 * $(fact $(( $1 - 1 ))) )); fi; }',
      'sum=0; for i in 1 2 3 4; do sum=$((sum + i)); done',
      'pipe=$(seq 1 10 | tr "\\n" " " | wc | tr -s " " | cut -d " " -f 3)',
      'top=$(cat items.txt | grep -i foo | sort -u | head -n 1)',
      'b64=$(echo hi | base64 -w 0 | base64 -d)',
      'echo "fact=$(fact 5) sum=$sum pipe=$pipe top=$top b64=$b64 argv=$0/$1/$#"',
    ].join("\n");
    const r = await run(work, "sh", ["-c", script, "myprog", "arg1"]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(r.stdout, "fact=120 sum=10 pipe=10 top=FOO b64=hi argv=myprog/arg1/1\n");
  });

  await t.step("redirections, heredocs, cd, globbing, script files, and stdin", async () => {
    const work = await scratch({
      "sub/one.txt": "alpha\nbeta\n",
      "sub/two.txt": "gamma\n",
      "run.sh": "cat <<EOF\nhi $1\nEOF\n",
    });
    const r = await run(work, "sh", ["-c", [
      "mkdir out",
      "cd sub && pwd",
      'for f in *.txt; do printf "%s\\n" "$f"; done > ../out/glob.txt',
      "cat one.txt | grep beta >> ../out/glob.txt",
      "cd ..",
      "cat < out/glob.txt",
    ].join("\n")]);
    assert.equal(r.code, 0, r.stderr);
    assert.equal(r.stdout, "/sub\none.txt\ntwo.txt\nbeta\n");

    const fileRun = await run(work, "sh", ["run.sh", "world"]);
    assert.equal(fileRun.code, 0, fileRun.stderr);
    assert.equal(fileRun.stdout, "hi world\n");

    const stdinRun = await run(work, "sh", [], enc("echo from-stdin\n"));
    assert.equal(stdinRun.code, 0, stdinRun.stderr);
    assert.equal(stdinRun.stdout, "from-stdin\n");

    const fastRun = await run(work, "sh", ["--clock", "1700000000000", "--fast-time", "-c", 'sleep 2; printf "ok\\n"']);
    assert.equal(fastRun.code, 0, fastRun.stderr);
    assert.equal(fastRun.stdout, "ok\n");

    const readWait = await run(work, "sh", ["-c", 'read x; wait; echo "got:$x"'], enc("hello\n"));
    assert.equal(readWait.code, 0, readWait.stderr);
    assert.equal(readWait.stdout, "got:hello\n");
  });

  await t.step("confinement and deterministic --ledger/--replay", async () => {
    const work = await scratch({ "f.txt": "ok\n" });
    const escRead = await run(work, "sh", ["-c", "cat ../../etc/passwd"]);
    assert.notEqual(escRead.code, 0);
    const escWrite = await run(work, "sh", ["-c", "echo bad > ../escaped.txt"]);
    assert.notEqual(escWrite.code, 0);
    const escCd = await run(work, "sh", ["-c", "cd ../.."]);
    assert.notEqual(escCd.code, 0);

    const ledger = path.join(work, "sh.ledger");
    const live = await run(work, "sh", ["--ledger", ledger, "-c", "cat f.txt; ls; echo done"]);
    assert.equal(live.code, 0, live.stderr);

    const empty = await scratch();
    const replayed = await run(empty, "sh", ["--replay", ledger]);
    assert.equal(replayed.code, live.code, replayed.stderr);
    assert.equal(replayed.stdout, live.stdout);
    assert.equal(replayed.stderr, live.stderr);
  });
});

// ---------------- Category 3: Time, Timers, & Newtonian Clock ----------------

Deno.test("date formats recorded clock and -d timestamps and replays deterministically", async () => {
  const work = await scratch();
  assert.equal((await run(work, "date", ["--clock", "1700000000000", "-u", "+%s|%Y-%m-%d %H:%M:%S %Z"])).stdout, "1700000000|2023-11-14 22:13:20 UTC\n");
  assert.equal((await run(work, "date", ["--clock", "1700000000000", "-u", "-Iseconds"])).stdout, "2023-11-14T22:13:20+00:00\n");
  assert.equal((await run(work, "date", ["--clock", "1700000000000", "-u", "-R"])).stdout, "Tue, 14 Nov 2023 22:13:20 +0000\n");
  assert.equal((await run(work, "date", ["-u", "-d", "@0", "+%Y-%m-%dT%H:%M:%SZ"])).stdout, "1970-01-01T00:00:00Z\n");
  assert.equal((await run(work, "date", ["-Z"])).code, 1);

  const ledger = path.join(work, "date.ledger");
  const live = await run(work, "date", ["--ledger", ledger, "--clock", "1700000000000", "-u", "+%s"]);
  const rep = await run(work, "date", ["--replay", ledger]);
  assert.equal(rep.code, 0, rep.stderr);
  assert.equal(rep.stdout, live.stdout);
});

Deno.test("sleep and usleep honor real delays, virtual --fast-time, and replay", async () => {
  const work = await scratch();
  assert.equal((await run(work, "sleep", ["0.02"])).code, 0);
  const t0 = performance.now();
  const v = await run(work, "sleep", ["--clock", "1700000000000", "--fast-time", "3600"]);
  const dt = performance.now() - t0;
  assert.equal(v.code, 0, v.stderr);
  assert.ok(dt < 2000, `virtual sleep took ${dt}ms`);
  assert.equal((await run(work, "sleep", ["0"])).code, 0);
  assert.equal((await run(work, "sleep", ["not-a-num"])).code, 1);

  const ledger = path.join(work, "sleep.ledger");
  const live = await run(work, "sleep", ["--ledger", ledger, "--fast-time", "5"]);
  assert.equal(live.code, 0);
  assert.equal((await run(work, "sleep", ["--replay", ledger])).code, 0);

  assert.equal((await run(work, "usleep", ["500"])).code, 0);
  assert.equal((await run(work, "usleep", ["0"])).code, 0);
  assert.equal((await run(work, "usleep", ["--fast-time", "5000000"])).code, 0);
  assert.equal((await run(work, "usleep", ["bad"])).code, 1);
});

// A guest ran ls by forwarding its stream refresh and answering the delta to
// its own chart, which took none, and treated the utilities' context records
// as requests: du, rm and ls failed inside sh, env and xargs alone.
Deno.test("utilities with state run inside the guests that launch them", async () => {
  const work = await scratch({ "d/a": "12", "d/s/b": "345", "x/one": "1" });
  const viaSh = await run(work, "sh", ["-c", "du -s d; rm -r x; ls d"]);
  assert.equal(viaSh.code, 0, viaSh.stderr);
  assert.equal(viaSh.stdout, "5\td\na\ns\n");
  const viaEnv = await run(work, "env", ["ls", "-S", "d"]);
  assert.equal(viaEnv.stdout, "s\na\n");
  const viaXargs = await run(work, "xargs", ["du", "-s"], enc("d\n"));
  assert.equal(viaXargs.stdout, "5\td\n");
});

Deno.test("time, timeout, and watch compose virtual time and inner commands", async () => {
  const work = await scratch({ "f.txt": "hello\n", "sub/a": "1" });
  const tm = await run(work, "time", ["--clock", "1700000000000", "--fast-time", "-p", "sleep", "2"]);
  assert.equal(tm.code, 0, tm.stderr);
  assert.match(tm.stderr, /real 2\.00/);
  assert.equal((await run(work, "time", ["cat", "f.txt"])).stdout, "hello\n");
  assert.match((await run(work, "time", ["ls", "sub"])).stdout, /a/);
  assert.equal((await run(work, "time", ["cat", "missing"])).code, 1);
  assert.equal((await run(work, "time", ["cat"], enc("in\n"))).stdout, "in\n");

  const expired = await run(work, "timeout", ["--clock", "1700000000000", "--fast-time", "1", "sleep", "5"]);
  assert.equal(expired.code, 124, expired.stderr);
  const doneInTime = await run(work, "timeout", ["--clock", "1700000000000", "--fast-time", "5", "sleep", "1"]);
  assert.equal(doneInTime.code, 0, doneInTime.stderr);
  const expiredYes = await run(work, "timeout", ["--fast-time", "0.05", "yes"]);
  assert.equal(expiredYes.code, 124);
  assert.equal((await run(work, "timeout", [])).code, 125);
  assert.equal((await run(work, "timeout", ["5", "cat", "f.txt"])).stdout, "hello\n");
  assert.match((await run(work, "timeout", ["5", "ls", "sub"])).stdout, /a/);
  assert.equal((await run(work, "timeout", ["5", "cat", "missing"])).code, 1);
  assert.equal((await run(work, "timeout", ["5", "cat"], enc("t-in\n"))).stdout, "t-in\n");
  const tLedger = path.join(work, "to.ledger");
  assert.equal((await run(work, "timeout", ["--ledger", tLedger, "--fast-time", "1", "sleep", "5"])).code, 124);
  assert.equal((await run(work, "timeout", ["--replay", tLedger])).code, 124);

  const w = await run(work, "watch", ["--clock", "1700000000000", "--fast-time", "-n", "5", "-c", "3", "-t", "date", "-u", "+%s"]);
  assert.equal(w.code, 0, w.stderr);
  assert.equal(w.stdout, "1700000000\n1700000005\n1700000010\n");
  assert.equal((await run(work, "watch", ["-Z"])).code, 1);
  assert.equal((await run(work, "watch", ["-e", "-c", "2", "-t", "cat", "missing"])).code, 1);
  assert.equal((await run(work, "watch", ["--clock", "1700000000000", "--fast-time", "-n", "1", "-g", "-c", "5", "-t", "date", "-u", "+%s"])).stdout, "1700000000\n1700000001\n");
  assert.equal((await run(work, "watch", ["-c", "1", "-t", "cat", "f.txt"])).stdout, "hello\n");
  assert.match((await run(work, "watch", ["-c", "1", "-t", "ls", "sub"])).stdout, /a/);
  assert.equal((await run(work, "watch", ["-c", "1", "-t", "cat"], enc("w-in\n"))).stdout, "w-in\n");
});

// ---------------- Category 2: Filesystem & Host Helpers ----------------

Deno.test("chmod, chown, and chgrp update metadata, walk -R, and handle errors", async () => {
  const work = await scratch({ "a.txt": "x", "tree/f": "y", "tree/locked/secret": "z" });
  assert.equal((await run(work, "chmod", ["0750", "a.txt"])).code, 0);
  if (!isWin) assert.equal(((await Deno.stat(path.join(work, "a.txt"))).mode ?? 0) & 0o777, 0o750);
  assert.equal((await run(work, "chmod", ["u+x,go-rx", "a.txt"])).code, 0);
  if (!isWin) assert.equal(((await Deno.stat(path.join(work, "a.txt"))).mode ?? 0) & 0o777, 0o700);
  assert.equal((await run(work, "chmod", ["-R", "u+r", "tree"])).code, 0);
  assert.equal((await run(work, "chmod", ["0644", "missing.txt"])).code, 1);
  assert.equal((await run(work, "chmod", ["0644", "../escape"])).code, 1);

  // Trigger applying|error via --hold + delete
  const holdTarget = path.join(work, "vanish.txt");
  await Deno.writeTextFile(holdTarget, "hi");
  const [chExe, chArgs] = command("chmod", ["--hold", "0600", "vanish.txt"], false);
  const child = new Deno.Command(chExe, {
    args: chArgs, cwd: work, stdin: "piped", stdout: "piped", stderr: "piped",
    env: { PRONTO_CHART_TRACE: trace },
  }).spawn();
  const errs = child.stderr.pipeThrough(new TextDecoderStream()).getReader();
  let stderr = "";
  while (!stderr.includes("holding")) stderr += (await errs.read()).value ?? "";
  await Deno.remove(holdTarget);
  const w = child.stdin.getWriter();
  await w.write(enc("go\n"));
  await w.close();
  for (let r = await errs.read(); !r.done; r = await errs.read()) stderr += r.value;
  await child.stdout.cancel();
  assert.equal((await child.status).code, 1);

  if (!isWin) {
    // Trigger listing|error on chmod/chown/chgrp using locked dir as non-root
    await Deno.chmod(path.join(work, "tree/locked"), 0o000);
    await disown(work);
    try {
      assert.equal((await run(work, "chmod", ["-R", "o+r", "tree"], undefined, true)).code, 1);
      const st = await Deno.stat(path.join(work, "a.txt"));
      const uid = st.uid ?? 0;
      const gid = st.gid ?? 0;
      assert.equal((await run(work, "chown", [`${uid}:${gid}`, "a.txt"])).code, 0);
      assert.equal((await run(work, "chown", ["missing.txt"].concat([]))).code, 1);
      assert.equal((await run(work, "chown", [`${uid}`, "missing.txt"])).code, 1);
      assert.equal((await run(work, "chown", ["-R", `${uid}:${gid}`, "tree"], undefined, true)).code, 1);
      assert.equal((await run(work, "chown", ["0:0", "a.txt"], undefined, true)).code, 1);

      assert.equal((await run(work, "chgrp", [`${gid}`, "a.txt"])).code, 0);
      assert.equal((await run(work, "chgrp", [`${gid}`, "missing.txt"])).code, 1);
      assert.equal((await run(work, "chgrp", ["-R", `${gid}`, "tree"], undefined, true)).code, 1);
      assert.equal((await run(work, "chgrp", ["0", "a.txt"], undefined, true)).code, 1);
    } finally {
      await Deno.chmod(path.join(work, "tree/locked"), 0o755);
    }
  }
});

Deno.test("rmdir, mktemp, realpath, truncate, pwd, df, sync, mkfifo, mknod", async () => {
  const work = await scratch({ "a/b/c/": "", "nonempty/f": "hi", "sub/target.txt": "0123456789", "ref": "abcd" }, { "sub/sym": "target.txt" });

  assert.equal((await run(work, "rmdir", ["-p", "a/b/c"])).code, 0);
  assert.equal((await run(work, "rmdir", ["nonempty"])).code, 1);
  assert.equal((await run(work, "rmdir", ["-Z"])).code, 1);

  const mk1 = await run(work, "mktemp", ["sub/tmp.XXXXXX"]);
  assert.equal(mk1.code, 0, mk1.stderr);
  assert.ok((await Deno.stat(path.join(work, mk1.stdout.trim()))).isFile);
  const mkd = await run(work, "mktemp", ["-d", "-p", "sub", "dir.XXXXXX"]);
  assert.equal(mkd.code, 0, mkd.stderr);
  assert.ok((await Deno.stat(path.join(work, mkd.stdout.trim()))).isDirectory);
  assert.match((await run(work, "mktemp", ["-u", "dry.XXXXXX"])).stdout, /^dry\./);
  assert.equal((await run(work, "mktemp", ["no_such_dir/x.XXXXXX"])).code, 1);
  assert.equal((await run(work, "mktemp", ["-d", "no_such_dir/x.XXXXXX"])).code, 1);
  assert.equal((await run(work, "mktemp", ["-Z"])).code, 1);
  const mkLedger = path.join(work, "mk.ledger");
  const mkLive = await run(work, "mktemp", ["--ledger", mkLedger, "-u", "det.XXXXXX"]);
  assert.equal((await run(work, "mktemp", ["--replay", mkLedger])).stdout, mkLive.stdout);

  const rp = await run(work, "realpath", ["sub/sym"]);
  assert.equal(rp.code, 0, rp.stderr);
  assert.equal(rp.stdout.trim(), "sub/target.txt");
  assert.equal((await run(work, "realpath", ["-e", "nope"])).code, 1);
  assert.equal((await run(work, "realpath", ["-m", "sub/future/file"])).code, 0);
  assert.equal((await run(work, "realpath", ["-s", "sub/sym"])).code, 0);
  assert.equal((await run(work, "realpath", ["../escape"])).code, 1);

  assert.equal((await run(work, "truncate", ["-s", "5", "sub/target.txt"])).code, 0);
  assert.equal((await Deno.stat(path.join(work, "sub/target.txt"))).size, 5);
  assert.equal((await run(work, "truncate", ["-s", "+3", "sub/target.txt"])).code, 0);
  assert.equal((await Deno.stat(path.join(work, "sub/target.txt"))).size, 8);
  assert.equal((await run(work, "truncate", ["-r", "ref", "sub/target.txt"])).code, 0);
  assert.equal((await Deno.stat(path.join(work, "sub/target.txt"))).size, 4);
  assert.equal((await run(work, "truncate", ["-c", "-s", "2", "never_created.txt"])).code, 0);
  assert.equal((await run(work, "truncate", ["-s", "2", "missing_dir/f"])).code, 1);
  assert.equal((await run(work, "truncate", ["-r", "missing_ref", "sub/target.txt"])).code, 1);
  assert.equal((await run(work, "truncate", ["-s", "bad"])).code, 1);

  assert.equal((await run(work, "pwd", [])).stdout.trim(), await Deno.realPath(work));
  assert.equal((await run(work, "pwd", ["-Z"])).code, 1);

  const dfOut = await run(work, "df", ["-h", "."]);
  assert.equal(dfOut.code, 0, dfOut.stderr);
  assert.match(dfOut.stdout, /Filesystem/);
  assert.equal((await run(work, "df", ["-k", "-P", "."])).code, 0);
  assert.equal((await run(work, "df", ["-i", "."])).code, 0);
  assert.equal((await run(work, "df", ["no_such_path"])).code, 1);

  assert.equal((await run(work, "sync", [])).code, 0);
  assert.equal((await run(work, "sync", ["ref"])).code, 0);
  assert.equal((await run(work, "sync", ["missing"])).code, 1);

  if (!isWin) {
    assert.equal((await run(work, "mkfifo", ["pipe1"])).code, 0);
    assert.equal((await run(work, "mkfifo", ["pipe1"])).code, 1);
    assert.equal((await run(work, "mknod", ["pipe2", "p"])).code, 0);
    assert.equal((await run(work, "mknod", ["pipe2", "p"])).code, 1);
    assert.equal((await run(work, "mknod", ["blk", "b", "1", "1"])).code, 1);
  } else {
    assert.equal((await run(work, "mkfifo", ["pipe1"])).code, 1);
    assert.equal((await run(work, "mknod", ["pipe2", "p"])).code, 1);
  }
});

Deno.test("printenv, env, install, and dd host & file helpers", async () => {
  const work = await scratch({ "src.txt": "helloWorld" });
  const pe = await run(work, "printenv", ["MY_KEY"], undefined, false, { MY_KEY: "val123" });
  assert.equal(pe.code, 0);
  assert.equal(pe.stdout, "val123\n");
  assert.equal((await run(work, "printenv", ["ABSENT_KEY"])).code, 1);
  assert.equal((await run(work, "printenv", ["-Z"])).code, 2);
  const peLedger = path.join(work, "pe.ledger");
  await run(work, "printenv", ["--ledger", peLedger, "MY_KEY"], undefined, false, { MY_KEY: "repVal" });
  assert.equal((await run(work, "printenv", ["--replay", peLedger])).stdout, "repVal\n");

  assert.equal((await run(work, "env", ["-i", "A=1", "B=two", "printenv", "B"])).stdout, "two\n");
  assert.equal((await run(work, "env", ["FOO=bar", "sh", "-c", "echo $FOO"])).stdout, "bar\n");
  assert.equal((await run(work, "env", ["cat", "src.txt"])).stdout, "helloWorld");
  assert.match((await run(work, "env", ["ls"])).stdout, /src\.txt/);
  assert.equal((await run(work, "env", ["cat", "missing"])).code, 1);
  assert.equal((await run(work, "env", ["cat"], enc("e-in"))).stdout, "e-in");

  assert.equal((await run(work, "install", ["-d", "deep/dir"])).code, 0);
  assert.equal((await run(work, "install", ["-D", "-m", "0755", "src.txt", "deep/sub/dst.txt"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "deep/sub/dst.txt")), "helloWorld");
  assert.equal((await run(work, "install", ["missing.txt", "deep/dst.txt"])).code, 1);

  const dd1 = await run(work, "dd", ["if=src.txt", "of=out.txt", "bs=5", "count=1", "conv=ucase"]);
  assert.equal(dd1.code, 0, dd1.stderr);
  assert.equal(await Deno.readTextFile(path.join(work, "out.txt")), "HELLO");
  assert.equal((await run(work, "dd", ["bs=4", "skip=1", "conv=lcase"], enc("0123ABCD"))).stdout, "abcd");
  assert.equal((await run(work, "dd", ["if=missing.txt"])).code, 1);
});

// ---------------- Category 1: Text, Checksums, Scripting, & Archives ----------------

Deno.test("md5sum, sha1sum, sha512sum, and cksum match standard vectors", async () => {
  const work = await scratch({ "abc": "abc", "nums": "123456789" });
  assert.equal((await run(work, "md5sum", ["abc"])).stdout, "900150983cd24fb0d6963f7d28e17f72  abc\n");
  assert.equal((await run(work, "md5sum", [], enc(""))).stdout, "d41d8cd98f00b204e9800998ecf8427e  -\n");
  assert.equal((await run(work, "md5sum", [], enc("abc"))).stdout, "900150983cd24fb0d6963f7d28e17f72  -\n");
  assert.equal((await run(work, "md5sum", ["missing"])).code, 1);

  assert.equal((await run(work, "sha1sum", ["abc"])).stdout, "a9993e364706816aba3e25717850c26c9cd0d89d  abc\n");
  assert.equal((await run(work, "sha1sum", [], enc(""))).stdout, "da39a3ee5e6b4b0d3255bfef95601890afd80709  -\n");
  assert.equal((await run(work, "sha1sum", [], enc("abc"))).stdout, "a9993e364706816aba3e25717850c26c9cd0d89d  -\n");
  assert.equal((await run(work, "sha1sum", ["missing"])).code, 1);

  assert.equal((await run(work, "sha512sum", ["abc"])).stdout, "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f  abc\n");
  assert.equal((await run(work, "sha512sum", [], enc(""))).stdout, "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e  -\n");
  assert.equal((await run(work, "sha512sum", [], enc("abc"))).stdout, "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f  -\n");
  assert.equal((await run(work, "sha512sum", ["missing"])).code, 1);

  assert.equal((await run(work, "cksum", ["nums"])).stdout, "930766865 9 nums\n");
  assert.equal((await run(work, "cksum", [], enc(""))).stdout, "4294967295 0\n");
  assert.equal((await run(work, "cksum", [], enc("123456789"))).stdout, "930766865 9\n");
  assert.equal((await run(work, "cksum", ["missing"])).code, 1);
});

Deno.test("nl, fold, expand, unexpand, rev, tac, strings, od, hexdump, and xxd", async () => {
  const work = await scratch({
    "lines.txt": "one\n\ntwo\n",
    "wrap.txt": "hello world\n",
    "tab.txt": "\tfoo    bar\n",
    "bin.dat": "AB\x00hello123\x01\x02world\n",
  });
  assert.equal((await run(work, "nl", ["-ba", "lines.txt"])).stdout, "     1\tone\n     2\t\n     3\ttwo\n");
  assert.equal((await run(work, "nl", [], enc("a\nb\n"))).stdout, "     1\ta\n     2\tb\n");
  assert.equal((await run(work, "nl", ["missing"])).code, 1);

  assert.equal((await run(work, "fold", ["-w", "5", "-s", "wrap.txt"])).stdout, "hello\n \nworld\n");
  assert.equal((await run(work, "fold", ["-w", "6", "-s", "wrap.txt"])).stdout, "hello \nworld\n");
  assert.equal((await run(work, "fold", ["-w", "3"], enc("abcdef\n"))).stdout, "abc\ndef\n");
  assert.equal((await run(work, "fold", ["missing"])).code, 1);

  assert.equal((await run(work, "expand", ["-t", "4", "tab.txt"])).stdout, "    foo    bar\n");
  assert.equal((await run(work, "expand", [], enc("\tx\n"))).stdout, "        x\n");
  assert.equal((await run(work, "expand", ["missing"])).code, 1);

  assert.equal((await run(work, "unexpand", ["-a", "-t", "4"], enc("    foo    bar\n"))).stdout, "\tfoo\t   bar\n");
  assert.equal((await run(work, "unexpand", ["tab.txt"])).code, 0);
  assert.equal((await run(work, "unexpand", ["missing"])).code, 1);

  assert.equal((await run(work, "rev", ["lines.txt"])).stdout, "eno\n\nowt\n");
  assert.equal((await run(work, "rev", [], enc("abc\n"))).stdout, "cba\n");
  assert.equal((await run(work, "rev", ["missing"])).code, 1);

  assert.equal((await run(work, "tac", ["lines.txt"])).stdout, "two\n\none\n");
  assert.equal((await run(work, "tac", [], enc("1\n2\n"))).stdout, "2\n1\n");
  assert.equal((await run(work, "tac", ["missing"])).code, 1);

  assert.equal((await run(work, "strings", ["-n", "5", "bin.dat"])).stdout, "hello123\nworld\n");
  assert.equal((await run(work, "strings", [], enc("xx\x00abcd\x00"))).stdout, "abcd\n");
  assert.equal((await run(work, "strings", ["missing"])).code, 1);

  assert.match((await run(work, "od", ["-tx1", "wrap.txt"])).stdout, /0000000 68 65 6c 6c 6f/);
  assert.match((await run(work, "od", [], enc("A"))).stdout, /0000000/);
  assert.equal((await run(work, "od", ["missing"])).code, 1);

  assert.match((await run(work, "hexdump", ["-C", "wrap.txt"])).stdout, /\|hello world\.\|/);
  assert.match((await run(work, "hexdump", [], enc("AB"))).stdout, /0000000/);
  assert.equal((await run(work, "hexdump", ["missing"])).code, 1);

  const hex = await run(work, "xxd", ["wrap.txt"]);
  assert.equal(hex.code, 0);
  assert.equal((await run(work, "xxd", ["-r"], enc(hex.stdout))).stdout, "hello world\n");
  assert.equal((await run(work, "xxd", ["missing"])).code, 1);
});

Deno.test("expr, yes, cmp, paste, and shuf", async () => {
  const work = await scratch({ "f1": "a\nb\n", "f2": "1\n2\n", "f1b": "a\nb\n", "f3": "a\nB\n" });

  assert.equal((await run(work, "expr", ["2", "+", "3", "*", "4"])).stdout, "14\n");
  assert.equal((await run(work, "expr", ["abcdef", ":", "ab\\(.*\\)f"])).stdout, "cde\n");
  assert.equal((await run(work, "expr", ["1", "/", "0"])).code, 2);

  // Spawn yes, read >= 8192 bytes (multiple YIELD chunks) then cancel pipe cleanly
  const [yesExe, yesArgs] = command("yes", ["hi"], false);
  const yesChild = new Deno.Command(yesExe, {
    args: yesArgs, cwd: work, stdout: "piped", stderr: "piped", env: { PRONTO_CHART_TRACE: trace },
  }).spawn();
  const reader = yesChild.stdout.getReader();
  let collected = 0;
  let sample = "";
  while (collected < 8192) {
    const { value, done } = await reader.read();
    if (done || !value) break;
    if (!sample) sample = new TextDecoder().decode(value.slice(0, 6));
    collected += value.length;
  }
  assert.equal(sample, "hi\nhi\n");
  await reader.cancel();
  await yesChild.stderr.cancel();
  assert.equal((await yesChild.status).code, 0);

  assert.equal((await run(work, "cmp", ["f1", "f1b"])).code, 0);
  const diffCmp = await run(work, "cmp", ["f1", "f3"]);
  assert.equal(diffCmp.code, 1);
  assert.match(diffCmp.stdout, /differ: byte 3, line 2/);
  assert.equal((await run(work, "cmp", ["-l", "f1", "f3"])).code, 1);
  assert.equal((await run(work, "cmp", ["-n", "1", "-", "f1b"], enc("a\nX\n"))).code, 0);
  assert.equal((await run(work, "cmp", ["f1", "missing"])).code, 2);

  assert.equal((await run(work, "paste", ["-d", ",", "f1", "f2"])).stdout, "a,1\nb,2\n");
  assert.equal((await run(work, "paste", ["-s", "-", "f2"], enc("x\ny\n"))).stdout, "x\ty\n1\t2\n");
  assert.equal((await run(work, "paste", ["missing"])).code, 1);

  assert.deepEqual((await run(work, "shuf", ["-e", "a", "b", "c"])).stdout.trim().split("\n").sort(), ["a", "b", "c"]);
  assert.equal((await run(work, "shuf", ["-i", "1-5", "-n", "3"])).stdout.trim().split("\n").length, 3);
  assert.deepEqual((await run(work, "shuf", ["f1"])).stdout.trim().split("\n").sort(), ["a", "b"]);
  assert.deepEqual((await run(work, "shuf", [], enc("x\ny\n"))).stdout.trim().split("\n").sort(), ["x", "y"]);
  assert.equal((await run(work, "shuf", ["missing"])).code, 1);
  assert.equal((await run(work, "shuf", ["-Z"])).code, 1);
  const sLedger = path.join(work, "shuf.ledger");
  const sLive = await run(work, "shuf", ["--ledger", sLedger, "-i", "1-20"]);
  assert.equal((await run(work, "shuf", ["--replay", sLedger])).stdout, sLive.stdout);
});

Deno.test("sed, awk, xargs, patch, bc, dc, split, dos2unix, and unix2dos", async () => {
  const work = await scratch({
    "txt": "foo 1\nbar 2\nfoo 3\n",
    "csv": "alice:10\nbob:20\nalice:5\n",
    "orig": "one\ntwo\nthree\n",
    "fix.patch": "--- a/orig\n+++ b/orig\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n",
    "prog.bc": "2^100\n",
    "prog.dc": "3 4 + p\n",
    "splitme": "1\n2\n3\n4\n5\n",
    "crlf": "a\r\nb\r\n",
    "sub/f.txt": "sub\n",
  });

  assert.equal((await run(work, "sed", ["-n", "/foo/p", "txt"])).stdout, "foo 1\nfoo 3\n");
  assert.equal((await run(work, "sed", ["-E", "-e", "s/foo ([0-9]+)/NUM:\\1/g", "-e", "2d"], enc("foo 1\ndel\nfoo 2\n"))).stdout, "NUM:1\nNUM:2\n");
  assert.equal((await run(work, "sed", ["y/abc/ABC/"], enc("abc\n"))).stdout, "ABC\n");
  assert.equal((await run(work, "sed", ["-i", "s/bar/BAR/", "txt"])).code, 0);
  assert.match(await Deno.readTextFile(path.join(work, "txt")), /BAR 2/);
  assert.equal((await run(work, "sed", ["s/x/y/", "missing"])).code, 1);

  const awk1 = await run(work, "awk", ["-F:", "{sum[$1]+=$2} END {printf \"%d,%d\\n\", sum[\"alice\"], sum[\"bob\"]}", "csv"]);
  assert.equal(awk1.code, 0, awk1.stderr);
  assert.equal(awk1.stdout, "15,20\n");
  assert.equal((await run(work, "awk", ["-v", "k=7", "BEGIN { for (i=0; i<3; i++) k+=i; print k }"])).stdout, "10\n");
  assert.equal((await run(work, "awk", ["{ gsub(/x/, \"y\"); print }"], enc("x1x\n"))).stdout, "y1y\n");
  assert.equal((await run(work, "awk", ["{print}", "missing"])).code, 2);

  assert.equal((await run(work, "xargs", ["-n", "2", "echo"], enc("a b c\n"))).stdout, "a b\nc\n");
  assert.equal((await run(work, "xargs", ["-I", "{}", "cat", "{}"], enc("sub/f.txt\n"))).stdout, "sub\n");
  assert.match((await run(work, "xargs", ["ls"], enc("sub\n"))).stdout, /f\.txt/);
  assert.notEqual((await run(work, "xargs", ["cat"], enc("missing\n"))).code, 0);

  assert.equal((await run(work, "patch", ["-p1", "-i", "fix.patch"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "orig")), "one\nTWO\nthree\n");
  assert.equal((await run(work, "patch", ["-R", "-p1"], enc("--- a/orig\n+++ b/orig\n@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three\n"))).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "orig")), "one\ntwo\nthree\n");
  assert.notEqual((await run(work, "patch", ["-i", "missing.patch"])).code, 0);

  assert.equal((await run(work, "bc", ["prog.bc"])).stdout, "1267650600228229401496703205376\n");
  assert.equal((await run(work, "bc", ["-l"], enc("scale=4; 1/3; define f(x) { return x*x; }; f(7)\nc(0)\n"))).stdout, "0.3333\n49\n1.0000\n");
  assert.notEqual((await run(work, "bc", ["missing.bc"])).code, 0);

  assert.equal((await run(work, "dc", ["prog.dc"])).stdout, "7\n");
  assert.equal((await run(work, "dc", ["-e", "5 d * sa la p"])).stdout, "25\n");
  assert.equal((await run(work, "dc", [], enc("10 3 / p\n"))).stdout, "3\n");
  assert.notEqual((await run(work, "dc", ["missing.dc"])).code, 0);

  assert.equal((await run(work, "split", ["-l", "2", "-d", "splitme", "sp_"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "sp_00")), "1\n2\n");
  assert.equal(await Deno.readTextFile(path.join(work, "sp_02")), "5\n");
  assert.equal((await run(work, "split", ["-b", "2"], enc("abcd"))).code, 0);
  assert.notEqual((await run(work, "split", ["missing"])).code, 0);

  assert.equal((await run(work, "dos2unix", ["crlf"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "crlf")), "a\nb\n");
  assert.equal((await run(work, "unix2dos", ["crlf"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "crlf")), "a\r\nb\r\n");
  assert.equal((await run(work, "dos2unix", [], enc("x\r\n"))).stdout, "x\n");
  assert.equal((await run(work, "unix2dos", [], enc("x\n"))).stdout, "x\r\n");
  assert.notEqual((await run(work, "dos2unix", ["missing"])).code, 0);
  assert.notEqual((await run(work, "unix2dos", ["missing"])).code, 0);
});

async function makeZip(items: { name: string; data: Uint8Array; deflate?: boolean }[]): Promise<Uint8Array> {
  const crcTable = new Uint32Array(256);
  for (let i = 0; i < 256; i++) {
    let c = i;
    for (let k = 0; k < 8; k++) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    crcTable[i] = c >>> 0;
  }
  const crc32 = (b: Uint8Array) => {
    let c = 0xffffffff;
    for (const x of b) c = crcTable[(c ^ x) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const parts: Uint8Array[] = [];
  const cds: Uint8Array[] = [];
  let offset = 0;
  const te = new TextEncoder();
  for (const item of items) {
    const nb = te.encode(item.name);
    let comp = item.data;
    let method = 0;
    if (item.deflate) {
      method = 8;
      const cs = new CompressionStream("deflate-raw");
      const outPromise = new Response(cs.readable).arrayBuffer();
      const w = cs.writable.getWriter();
      await w.write(new Uint8Array(item.data));
      await w.close();
      comp = new Uint8Array(await outPromise);
    }
    const crc = crc32(item.data);
    const lfh = new Uint8Array(30 + nb.length);
    const lv = new DataView(lfh.buffer);
    lv.setUint32(0, 0x04034b50, true);
    lv.setUint16(4, 20, true);
    lv.setUint16(8, method, true);
    lv.setUint32(14, crc, true);
    lv.setUint32(18, comp.length, true);
    lv.setUint32(22, item.data.length, true);
    lv.setUint16(26, nb.length, true);
    lfh.set(nb, 30);
    parts.push(lfh, comp);

    const cdh = new Uint8Array(46 + nb.length);
    const cv = new DataView(cdh.buffer);
    cv.setUint32(0, 0x02014b50, true);
    cv.setUint16(4, 20, true);
    cv.setUint16(6, 20, true);
    cv.setUint16(10, method, true);
    cv.setUint32(16, crc, true);
    cv.setUint32(20, comp.length, true);
    cv.setUint32(24, item.data.length, true);
    cv.setUint16(28, nb.length, true);
    cv.setUint32(42, offset, true);
    cdh.set(nb, 46);
    cds.push(cdh);
    offset += lfh.length + comp.length;
  }
  const cdSize = cds.reduce((s, c) => s + c.length, 0);
  const eocd = new Uint8Array(22);
  const ev = new DataView(eocd.buffer);
  ev.setUint32(0, 0x06054b50, true);
  ev.setUint16(8, items.length, true);
  ev.setUint16(10, items.length, true);
  ev.setUint32(12, cdSize, true);
  ev.setUint32(16, offset, true);
  const total = offset + cdSize + eocd.length;
  const out = new Uint8Array(total);
  let p = 0;
  for (const x of [...parts, ...cds, eocd]) { out.set(x, p); p += x.length; }
  return out;
}

Deno.test("gzip, gunzip, zcat, bzip2, bunzip2, xz, unxz, tar, unzip, and cpio", async () => {
  const work = await scratch({
    "payload.txt": "compress me please! ".repeat(50),
    "pkg/a.txt": "alpha\n",
    "pkg/sub/b.txt": "beta\n",
  }, { "pkg/sym": "a.txt" });

  // gzip / gunzip / zcat
  assert.equal((await run(work, "gzip", ["-k", "payload.txt"])).code, 0);
  assert.equal((await run(work, "zcat", ["payload.txt.gz"])).stdout, "compress me please! ".repeat(50));
  assert.equal((await run(work, "zcat", ["missing.gz"])).code, 1);
  assert.equal((await run(work, "gzip", ["-f", "payload.txt"])).code, 0);
  await assert.rejects(Deno.stat(path.join(work, "payload.txt")), Deno.errors.NotFound);
  assert.equal((await run(work, "gunzip", ["payload.txt.gz"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "payload.txt")), "compress me please! ".repeat(50));
  const gzPipe = await runEnvRaw(work, "gzip", ["-c"], enc("stream-gz"));
  assert.equal((await run(work, "zcat", [], gzPipe.stdout)).stdout, "stream-gz");
  assert.equal((await run(work, "gunzip", ["-t"], gzPipe.stdout)).code, 0);
  assert.equal((await run(work, "gzip", ["missing"])).code, 1);
  assert.equal((await run(work, "gunzip", ["missing.gz"])).code, 1);

  // bzip2 / bunzip2
  assert.equal((await run(work, "bzip2", ["payload.txt"])).code, 0);
  assert.equal((await run(work, "bunzip2", ["payload.txt.bz2"])).code, 0);
  const bzPipe = await runEnvRaw(work, "bzip2", ["-c"], enc("stream-bz2"));
  assert.equal((await run(work, "bunzip2", [], bzPipe.stdout)).stdout, "stream-bz2");
  assert.equal((await run(work, "bzip2", ["missing"])).code, 1);
  assert.equal((await run(work, "bunzip2", ["missing.bz2"])).code, 1);

  // xz / unxz
  assert.equal((await run(work, "xz", ["payload.txt"])).code, 0);
  assert.equal((await run(work, "unxz", ["payload.txt.xz"])).code, 0);
  const xzPipe = await runEnvRaw(work, "xz", ["-c"], enc("stream-xz"));
  assert.equal((await run(work, "unxz", [], xzPipe.stdout)).stdout, "stream-xz");
  assert.equal((await run(work, "xz", ["missing"])).code, 1);
  assert.equal((await run(work, "unxz", ["missing.xz"])).code, 1);

  // tar (.tgz, .tbz2, .txz, stdin, path traversal refusal)
  for (const [flag, arc] of [["-czf", "pkg.tgz"], ["-cjf", "pkg.tbz2"], ["-cJf", "pkg.txz"]] as const) {
    assert.equal((await run(work, "tar", [flag, arc, "-C", "pkg", "."])).code, 0);
    const outDir = `out_${arc}`;
    await Deno.mkdir(path.join(work, outDir));
    assert.equal((await run(work, "tar", ["-xf", arc, "-C", outDir])).code, 0);
    assert.equal(await Deno.readTextFile(path.join(work, outDir, "a.txt")), "alpha\n");
    assert.equal(await Deno.readTextFile(path.join(work, outDir, "sub/b.txt")), "beta\n");
  }
  const tarRaw = await Deno.readFile(path.join(work, "pkg.tgz"));
  assert.match((await run(work, "tar", ["-tf", "-"], tarRaw)).stdout, /sub\/b\.txt/);
  assert.notEqual((await run(work, "tar", ["-xf", "missing.tar"])).code, 0);

  // tar path traversal `../evil` refusal
  const badHdr = new Uint8Array(1536);
  badHdr.set(enc("../evil"), 0);
  badHdr.set(enc("000644 \0"), 100);
  badHdr.set(enc("00000000004\0"), 124);
  badHdr[156] = "0".charCodeAt(0);
  badHdr.set(enc("ustar\0" + "00"), 257);
  badHdr.fill(32, 148, 156);
  let sum = 0;
  for (let k = 0; k < 512; k++) sum += badHdr[k];
  badHdr.set(enc(sum.toString(8).padStart(6, "0") + "\0 "), 148);
  badHdr.set(enc("bad\n"), 512);
  assert.notEqual((await run(work, "tar", ["-xf", "-"], badHdr)).code, 0);

  // unzip (Store + DeflateRaw + ZipSlip rejection)
  const zipBytes = await makeZip([
    { name: "hello.txt", data: enc("stored"), deflate: false },
    { name: "sub/comp.txt", data: enc("deflated content ".repeat(10)), deflate: true },
  ]);
  await Deno.writeFile(path.join(work, "test.zip"), zipBytes);
  assert.match((await run(work, "unzip", ["-l", "test.zip"])).stdout, /sub\/comp\.txt/);
  assert.match((await run(work, "unzip", ["-l", "-"], zipBytes)).stdout, /hello\.txt/);
  assert.equal((await run(work, "unzip", ["-p", "test.zip", "hello.txt"])).stdout, "stored");
  assert.equal((await run(work, "unzip", ["-d", "unzipped", "test.zip"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "unzipped/sub/comp.txt")), "deflated content ".repeat(10));
  assert.notEqual((await run(work, "unzip", ["missing.zip"])).code, 0);
  const evilZip = await makeZip([{ name: "../escape.txt", data: enc("no"), deflate: false }]);
  assert.notEqual((await run(work, "unzip", ["-d", "unzipped", "-"], evilZip)).code, 0);

  // cpio newc round-trip
  const cpioArc = await runEnvRaw(work, "cpio", ["-o", "-H", "newc"], enc("pkg/a.txt\npkg/sub/b.txt\n"));
  assert.equal(cpioArc.code, 0, cpioArc.stderr);
  assert.equal((await run(work, "cpio", ["-t"], cpioArc.stdout)).stdout, "pkg/a.txt\npkg/sub/b.txt\n");
  await Deno.mkdir(path.join(work, "cpio_out"));
  assert.equal((await run(path.join(work, "cpio_out"), "cpio", ["-id"], cpioArc.stdout)).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cpio_out/pkg/sub/b.txt")), "beta\n");
  assert.notEqual((await run(work, "cpio", ["-i", "-F", "missing.cpio"])).code, 0);
});

Deno.test("regressions: rm dot, mktemp collision, touch non-clobber, mid-handle resume, timeout stdin, compress & archives", async () => {
  const work = await scratch({
    "keep.txt": "precious\n",
    "sub/inside.txt": "safe\n",
    "secret.txt": "top-secret\n",
    "exist_dir/": "",
    "cp_src/one.txt": "111",
    "cp_src/two.txt": "222",
    "link_tree/a.txt": "alpha",
    "link_tree/loop/": "",
  }, {
    "link_tree/sym": "a.txt",
    "link_tree/loop/self": "..",
  });

  // rm -r . / sub/. refuses before removing children
  assert.notEqual((await run(work, "rm", ["-r", "."])).code, 0);
  assert.notEqual((await run(work, "rm", ["-r", "sub/."])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "sub/inside.txt")), "safe\n");

  // printf '' has 1 empty arg and exits 0 (not missing operand)
  const pf = await run(work, "printf", [""]);
  assert.equal(pf.code, 0, pf.stderr);
  assert.equal(pf.stdout, "");

  // stat trailing slash on regular file fails; long nested path (>255) with short basename works
  assert.notEqual((await run(work, "stat", ["keep.txt/"])).code, 0);
  const longDir = ["d".repeat(60), "d".repeat(60), "d".repeat(60), "d".repeat(60), "d".repeat(60)].join("/");
  assert.equal((await run(work, "mkdir", ["-p", longDir])).code, 0);
  assert.equal((await run(work, "touch", [`${longDir}/leaf`])).code, 0);
  assert.equal((await run(work, "stat", [`${longDir}/leaf`])).code, 0);

  // mktemp collision retry does not clobber existing file or dir
  const mkLed = path.join(work, "mk.ledger");
  const mkFirst = await run(work, "mktemp", ["--ledger", mkLed, "tmp.XXXXXX"]);
  assert.equal(mkFirst.code, 0, mkFirst.stderr);
  const collidedName = mkFirst.stdout.trim();
  await Deno.writeTextFile(path.join(work, collidedName), "existing-content");
  const entRec = splitLedger(await Deno.readFile(mkLed)).find((r) => r.req === 47);
  assert.ok(entRec);
  const mkPartial = path.join(work, "mk.partial.ledger");
  await Deno.writeFile(mkPartial, (await Deno.readFile(mkLed)).slice(0, entRec.end));
  const mkRetry = await run(work, "mktemp", ["--resume", mkPartial, "tmp.XXXXXX"]);
  assert.equal(mkRetry.code, 0, mkRetry.stderr);
  assert.notEqual(mkRetry.stdout.trim(), collidedName);
  assert.equal(await Deno.readTextFile(path.join(work, collidedName)), "existing-content");

  const mkDirLed = path.join(work, "mkd.ledger");
  const mkdFirst = await run(work, "mktemp", ["--ledger", mkDirLed, "-d", "dir.XXXXXX"]);
  assert.equal(mkdFirst.code, 0);
  await Deno.remove(path.join(work, mkdFirst.stdout.trim()), { recursive: true });
  await Deno.mkdir(path.join(work, mkdFirst.stdout.trim()));
  const dEntRec = splitLedger(await Deno.readFile(mkDirLed)).find((r) => r.req === 47);
  assert.ok(dEntRec);
  const mkdPartial = path.join(work, "mkd.partial.ledger");
  await Deno.writeFile(mkdPartial, (await Deno.readFile(mkDirLed)).slice(0, dEntRec.end));
  const mkdRetry = await run(work, "mktemp", ["--resume", mkdPartial, "-d", "dir.XXXXXX"]);
  assert.equal(mkdRetry.code, 0, mkdRetry.stderr);
  assert.notEqual(mkdRetry.stdout.trim(), mkdFirst.stdout.trim());

  // touch --hold preserves concurrent file created before commit
  const [tExe, tArgs] = command("touch", ["--hold", "race.txt"], false);
  const tChild = new Deno.Command(tExe, {
    args: tArgs,
    cwd: work,
    stdin: "piped",
    stdout: "piped",
    stderr: "piped",
    env: { PRONTO_CHART_TRACE: trace },
  }).spawn();
  const tErrs = tChild.stderr.pipeThrough(new TextDecoderStream()).getReader();
  let tErr = "";
  while (!tErr.includes("holding")) tErr += (await tErrs.read()).value ?? "";
  await Deno.writeTextFile(path.join(work, "race.txt"), "concurrent-data");
  const tw = tChild.stdin.getWriter();
  await tw.write(enc("go\n"));
  await tw.close();
  for (let r = await tErrs.read(); !r.done; r = await tErrs.read()) tErr += r.value;
  assert.equal((await tChild.status).code, 0, tErr);
  await tChild.stdout.cancel();
  assert.equal(await Deno.readTextFile(path.join(work, "race.txt")), "concurrent-data");

  // cp --resume across an open-handle boundary (cut right after WRITE_FILE)
  const cpLed = path.join(work, "cp_mid.ledger");
  assert.equal((await run(work, "cp", ["--ledger", cpLed, "-r", "cp_src", "cp_dst"])).code, 0);
  const cpBytes = await Deno.readFile(cpLed);
  const writeRec = splitLedger(cpBytes).find((r) => r.req === 26); // WRITE_FILE
  assert.ok(writeRec);
  const cpMidPartial = path.join(work, "cp_mid.partial.ledger");
  await Deno.writeFile(cpMidPartial, cpBytes.slice(0, writeRec.end));
  await Deno.remove(path.join(work, "cp_dst/one.txt"));
  await Deno.remove(path.join(work, "cp_dst/two.txt"));
  assert.equal((await run(work, "cp", ["--resume", cpMidPartial, "-r", "cp_src", "cp_dst"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cp_dst/one.txt")), "111");
  assert.equal(await Deno.readTextFile(path.join(work, "cp_dst/two.txt")), "222");

  // cp -rL follows nested symlinks cleanly and detects symlink dir loops
  await Deno.mkdir(path.join(work, "plain_links"));
  await Deno.writeTextFile(path.join(work, "plain_links/real.txt"), "hello");
  await Deno.symlink("real.txt", path.join(work, "plain_links/alias.txt"));
  assert.equal((await run(work, "cp", ["-rL", "plain_links", "plain_copy"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "plain_copy/alias.txt")), "hello");
  assert.notEqual((await run(work, "cp", ["-rL", "link_tree", "loop_dst"])).code, 0);

  // timeout interrupts blocking idle stdin
  const [toExe, toArgs] = command("timeout", ["--clock", "1700000000000", "0.15", "cat"], false);
  const toChild = new Deno.Command(toExe, {
    args: toArgs,
    cwd: work,
    stdin: "piped",
    stdout: "piped",
    stderr: "piped",
    env: { PRONTO_CHART_TRACE: trace },
  }).spawn();
  const toRes = await toChild.status;
  await toChild.stdin.close().catch(() => {});
  await toChild.stdout.cancel();
  await toChild.stderr.cancel();
  assert.equal(toRes.code, 124);

  // gzip multi-member, -f overwrite check, 0600 mode preservation
  const gz1 = await runEnvRaw(work, "gzip", ["-c"], enc("part1 "));
  const gz2 = await runEnvRaw(work, "gzip", ["-c"], enc("part2"));
  const concatGz = new Uint8Array(gz1.stdout.length + gz2.stdout.length);
  concatGz.set(gz1.stdout, 0);
  concatGz.set(gz2.stdout, gz1.stdout.length);
  assert.equal((await run(work, "zcat", [], concatGz)).stdout, "part1 part2");
  if (!isWin) await Deno.chmod(path.join(work, "secret.txt"), 0o600);
  assert.equal((await run(work, "gzip", ["-k", "secret.txt"])).code, 0);
  if (!isWin) assert.equal(((await Deno.stat(path.join(work, "secret.txt.gz"))).mode ?? 0) & 0o777, 0o600);
  assert.notEqual((await run(work, "gzip", ["-k", "secret.txt"])).code, 0);
  assert.equal((await run(work, "gzip", ["-fk", "secret.txt"])).code, 0);

  // sh redirection failure to directory exits nonzero
  assert.notEqual((await run(work, "sh", ["-c", "echo hi > exist_dir"])).code, 0);

  // tar symlink preservation, hardlink extraction, truncated rejection; cpio truncated rejection + mode
  await Deno.mkdir(path.join(work, "tar_src"));
  await Deno.writeTextFile(path.join(work, "tar_src/orig"), "orig");
  await Deno.link(path.join(work, "tar_src/orig"), path.join(work, "tar_src/hard"));
  await Deno.symlink("orig", path.join(work, "tar_src/sym"));
  assert.equal((await run(work, "tar", ["-cf", "links.tar", "-C", "tar_src", "orig", "sym"])).code, 0);
  await Deno.mkdir(path.join(work, "tar_out"));
  assert.equal((await run(work, "tar", ["-xf", "links.tar", "-C", "tar_out"])).code, 0);
  assert.equal(await Deno.readLink(path.join(work, "tar_out/sym")), "orig");
  // Craft ustar tar with a hard-link (`typeflag='1'`) member and extract
  const hTar = new Uint8Array(1536);
  const putHdr = (off: number, name: string, type: string, link: string) => {
    hTar.set(enc(name), off);
    hTar.set(enc("000644 \0"), off + 100);
    hTar.set(enc("00000000000\0"), off + 124);
    hTar[off + 156] = type.charCodeAt(0);
    if (link) hTar.set(enc(link), off + 157);
    hTar.set(enc("ustar\0" + "00"), off + 257);
    hTar.fill(32, off + 148, off + 156);
    let s = 0;
    for (let i = 0; i < 512; i++) s += hTar[off + i];
    hTar.set(enc(s.toString(8).padStart(6, "0") + "\0 "), off + 148);
  };
  putHdr(0, "orig", "0", "");
  putHdr(512, "hl", "1", "orig");
  await Deno.mkdir(path.join(work, "hl_out"));
  assert.equal((await run(path.join(work, "hl_out"), "tar", ["-xf", "-"], hTar)).code, 0);
  assert.equal((await Deno.lstat(path.join(work, "hl_out/hl"))).nlink, 2);
  assert.notEqual((await run(work, "tar", ["-xf", "-"], hTar.slice(0, 200))).code, 0);
  assert.notEqual((await run(work, "cpio", ["-t"], enc("ab"))).code, 0);
  if (!isWin) await Deno.chmod(path.join(work, "cp_src/one.txt"), 0o600);
  const privCpio = await runEnvRaw(work, "cpio", ["-o", "-H", "newc"], enc("cp_src/one.txt\n"));
  await Deno.mkdir(path.join(work, "cpio_priv"));
  assert.equal((await run(path.join(work, "cpio_priv"), "cpio", ["-id"], privCpio.stdout)).code, 0);
  if (!isWin) assert.equal(((await Deno.stat(path.join(work, "cpio_priv/cp_src/one.txt"))).mode ?? 0) & 0o777, 0o600);
});

Deno.test("host multicall CLI help, list, version, flag errors, and =VAL syntax", async () => {
  const work = await scratch();
  const runBin = async (args: string[]): Promise<Run> => {
    const r = await new Deno.Command(binary, {
      args,
      cwd: work,
      stdin: "null",
      stdout: "piped",
      stderr: "piped",
      env: { PRONTO_CHART_TRACE: trace },
    }).output();
    return {
      code: r.code,
      stdout: new TextDecoder().decode(r.stdout),
      stderr: new TextDecoder().decode(r.stderr),
    };
  };

  for (const args of [[], ["--help"], ["-h"], ["help"]]) {
    const r = await runBin(args);
    assert.equal(r.code, 0, `${args.join(" ")} failed: ${r.stderr}`);
    assert.match(r.stdout, /Usage:/);
    assert.match(r.stdout, /prontobox <utility>/);
    assert.match(r.stdout, /--list/);
  }
  const listR = await runBin(["--list"]);
  assert.equal(listR.code, 0);
  const listed = listR.stdout.trim().split("\n");
  assert.ok(listed.includes("grep"));
  assert.ok(listed.includes("du"));
  assert.ok(listed.includes("test"));
  assert.equal((await runBin(["[", "--help", "]"])).code, 0);
  for (const flag of ["--version", "-V"]) {
    const vr = await runBin([flag]);
    assert.equal(vr.code, 0);
    assert.match(vr.stdout, /^prontobox /);
  }
  for (const [args, want] of [[["help", "ls"], /Usage: ls/], [["--help", "grep"], /Usage: grep/], [["help", "["], /Usage: test/]] as const) {
    const hr = await runBin([...args]);
    assert.equal(hr.code, 0);
    assert.match(hr.stdout, want);
  }
  const badHelp = await runBin(["help", "no_such_applet"]);
  assert.notEqual(badHelp.code, 0);
  assert.notEqual(badHelp.stderr.length, 0);
  const badApplet = await runBin(["no_such_applet"]);
  assert.notEqual(badApplet.code, 0);
  assert.notEqual(badApplet.stderr.length, 0);
  assert.notEqual((await runBin(["date", "--ledger"])).code, 0);
  assert.notEqual((await runBin(["date", "--clock=badnum"])).code, 0);
  assert.notEqual((await runBin(["date", "--replay", "a", "--resume", "b"])).code, 0);
  const clockEq = await runBin(["date", "--clock=1700000000000", "-u", "+%s"]);
  assert.equal(clockEq.code, 0);
  assert.equal(clockEq.stdout.trim(), "1700000000");
});

Deno.test("--help and POSIX preservation across all applets", async () => {
  const work = await scratch();
  const listR = await new Deno.Command(binary, { args: ["--list"], cwd: work, stdout: "piped", stderr: "piped" }).output();
  assert.equal(listR.code, 0);
  const allUtils = new TextDecoder().decode(listR.stdout).trim().split("\n");
  assert.equal(allUtils.length, 94);

  const posixSkipDirectHelp = new Set(["echo", "test", "[", "true", "false", "expr", "printf", "yes"]);
  for (const u of ["[", ...allUtils]) {
    const viaHost = await new Deno.Command(binary, {
      args: ["help", u],
      cwd: work,
      stdin: "null",
      stdout: "piped",
      stderr: "piped",
      env: { PRONTO_CHART_TRACE: trace },
    }).output();
    assert.equal(viaHost.code, 0, `prontobox help ${u}`);
    assert.match(new TextDecoder().decode(viaHost.stdout), /Usage:/, `help ${u} missing Usage:`);

    if (!posixSkipDirectHelp.has(u)) {
      const direct = await run(work, u, ["--help"]);
      assert.equal(direct.code, 0, `${u} --help exited ${direct.code}: ${direct.stderr}`);
      assert.match(direct.stdout, /Usage:/, `${u} --help missing Usage:`);
    }
  }
  for (const sample of ["du", "grep", "diff", "tar", "bc", "install", "timeout", "watch"]) {
    const shHelp = await run(work, "sh", ["-c", `${sample} --help`]);
    assert.equal(shHelp.code, 0, `sh ${sample} --help`);
    assert.match(shHelp.stdout, /Usage:/);
  }
  assert.equal((await run(work, "echo", ["--help"])).stdout, "--help\n");
  assert.equal((await run(work, "test", ["--help"])).code, 0);
  assert.equal((await run(work, "test", ["--help"])).stdout, "");
  assert.equal((await run(work, "sh", ["-c", "[ --help ]"])).code, 0);
  assert.equal((await run(work, "true", ["--help"])).code, 0);
  assert.equal((await run(work, "false", ["--help"])).code, 1);
  assert.equal((await run(work, "printf", ["--help"])).stdout, "--help");
});

Deno.test("loud failure modes and regression fixes", async () => {
  const work = await scratch({
    "f.txt": "alpha\nbeta\n",
    "a.txt": "x",
    "b.txt": "x\n",
    "u8.txt": "",
  });
  for (const [u, args] of [
    ["od", ["-Z"]],
    ["fold", ["-Z"]],
    ["expand", ["-Z"]],
    ["paste", ["-Z"]],
    ["xargs", ["-Z"]],
    ["rm", ["-Z", "f.txt"]],
    ["du", ["-Z", "."]],
    ["split", ["-l0", "f.txt"]],
  ] as const) {
    const r = await run(work, u, [...args]);
    assert.notEqual(r.code, 0, `${u} ${args.join(" ")} should fail`);
    assert.match(r.stderr, /Try '.* --help'/, `${u} missing Try help hint: ${r.stderr}`);
  }

  // `head -n 0 FILE` must complete cleanly without hanging.
  const h0 = await run(work, "head", ["-n", "0", "f.txt"]);
  assert.equal(h0.code, 0);
  assert.equal(h0.stdout, "");

  // UTF-8 safe seq delimiter & sha256sum -c filename.
  const sq = await run(work, "seq", ["-s", "é", "1", "3"]);
  assert.equal(sq.code, 0);
  assert.equal(sq.stdout, "1é2é3\n");
  const u8name = "café.txt";
  await Deno.writeTextFile(path.join(work, u8name), "hello\n");
  const sum = await run(work, "sha256sum", [u8name]);
  assert.equal(sum.code, 0);
  await Deno.writeTextFile(path.join(work, "sums.txt"), sum.stdout);
  const chk = await run(work, "sha256sum", ["-c", "sums.txt"]);
  assert.equal(chk.code, 0);
  assert.match(chk.stdout, /café\.txt: OK/);

  // unzip on empty/non-zip must fail loudly.
  await Deno.writeTextFile(path.join(work, "bad.zip"), "notazip");
  const uz = await run(work, "unzip", ["bad.zip"]);
  assert.notEqual(uz.code, 0);
  assert.match(uz.stderr, /cannot find zipfile directory/);

  // Empty -d "" paste works, diff trailing newline exits 1, awk END without rules runs.
  const ps = await run(work, "paste", ["-d", "", "f.txt", "f.txt"]);
  assert.equal(ps.code, 0);
  assert.equal(ps.stdout, "alphaalpha\nbetabeta\n");
  const df = await run(work, "diff", ["a.txt", "b.txt"]);
  assert.equal(df.code, 1);
  const aw = await run(work, "awk", ["END { print NR }", "f.txt"]);
  assert.equal(aw.code, 0);
  assert.equal(aw.stdout.trim(), "2");
});

Deno.test("BusyBox flags across native and guest applets", async () => {
  const work = await scratch({
    "lsd/big": "1234567890",
    "lsd/small": "1",
    "g/one.txt": "word1\nword12\nWORD1\n",
    "g/two.txt": "other\n",
    "lines.txt": "b\na\nb\nc\n",
    "d1.txt": "Hello  world\n\nFoo\n",
    "d2.txt": "hello world\nFoo\n",
    "dos.txt": "a\nb\n",
    "s1.txt": "x1\nx2\n",
    "s2.txt": "y1\n",
    "nums.txt": "v2\nv10\nv1\n",
  });
  // Native flags: ls -1S, du -s -d0, cp --no-clobber vs -n dry-run, wc -L, sort -V/-C, uniq -D/-w, tail +2
  const lsr = await run(work, "ls", ["-1S", "lsd"]);
  assert.equal(lsr.code, 0);
  assert.equal(lsr.stdout, "big\nsmall\n");
  assert.equal((await run(work, "du", ["-s", "-d", "0", "lsd"])).code, 0);
  await Deno.writeTextFile(path.join(work, "cp_dst.txt"), "keep");
  assert.equal((await run(work, "cp", ["--no-clobber", "lsd/big", "cp_dst.txt"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cp_dst.txt")), "keep");
  assert.equal((await run(work, "cp", ["-n", "lsd/big", "cp_dst.txt"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cp_dst.txt")), "keep");
  assert.equal((await run(work, "wc", ["-L", "lsd/big"])).stdout.trim(), "10 lsd/big");
  assert.equal((await run(work, "sort", ["-V", "nums.txt"])).stdout, "v1\nv2\nv10\n");
  assert.notEqual((await run(work, "sort", ["-C", "nums.txt"])).code, 0);
  const uq = await run(work, "uniq", ["-D"], enc("aa\naa\nbb\n"));
  assert.equal(uq.stdout, "aa\naa\n");
  assert.equal((await run(work, "tail", ["-n", "+2", "s1.txt"])).stdout, "x2\n");

  // Guest flags: grep -w/-x/-L/-m/-A/-r, diff -iB/-s, sed -s & Q, awk var=val, xargs -E/-I, patch -N, tar -tv/-Cdir, dos2unix -n
  assert.equal((await run(work, "grep", ["-w", "word1", "g/one.txt"])).stdout, "word1\n");
  assert.equal((await run(work, "grep", ["-L", "word1", "g/one.txt", "g/two.txt"])).stdout, "g/two.txt\n");
  assert.equal((await run(work, "grep", ["-m", "1", "word", "g/one.txt"])).stdout, "word1\n");
  assert.equal((await run(work, "diff", ["-iBbs", "d1.txt", "d2.txt"])).code, 0);
  assert.equal((await run(work, "sed", ["-s", "$a---", "s1.txt", "s2.txt"])).stdout, "x1\nx2\n---\ny1\n---\n");
  assert.equal((await run(work, "sed", ["-e", "2Q"], enc("a\nb\nc\n"))).stdout, "a\n");
  assert.equal((await run(work, "awk", ["END { print v }", "v=42", "s1.txt"])).stdout.trim(), "42");
  assert.equal((await run(work, "xargs", ["-E", "STOP"], enc("a b STOP c\n"))).stdout, "a b\n");
  assert.equal((await run(work, "xargs", ["-I{}"], enc("hi\n"))).stdout, "hi\n");
  assert.equal((await run(work, "unix2dos", ["-n", "dos.txt", "dos_out.txt"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "dos_out.txt")), "a\r\nb\r\n");
  assert.equal((await run(work, "tar", ["-cf", "t.tar", "-Clsd", "big"])).code, 0);
  const tv = await run(work, "tar", ["-tvf", "t.tar"]);
  assert.equal(tv.code, 0);
  assert.match(tv.stdout, /\b10 big\n/);
});

Deno.test("Codex review regressions", async () => {
  const work = await scratch({
    "mv_dir/a": "dst_old",
    "mv_new_dir/b": "newer_dst",
    "a": "src_new",
    "b": "older_src",
    "cp_t_src/inside.txt": "from_t",
    "cp_t_dst/existing.txt": "keep_t",
    "cp_u_dst/older": "keep_newer_dst",
    "older": "old_src",
    "cp_rtree/sub/f": "old_tree_src",
    "cp_rdst/sub/f": "new_tree_dst",
    "empty_pats": "",
    "hay.txt": "hello\nworld\n",
    "gr/sib/match.txt": "needle\n",
    "gr/loop_dir/x": "y\n",
    "dot_sub/keep": "1",
    "inst_src": "same_data",
  });
  await Deno.utime(path.join(work, "b"), 1_000_000, 1_000_000);
  await Deno.utime(path.join(work, "mv_new_dir/b"), 2_000_000, 2_000_000);
  await Deno.utime(path.join(work, "older"), 1_000_000, 1_000_000);
  await Deno.utime(path.join(work, "cp_u_dst/older"), 2_000_000, 2_000_000);
  await Deno.utime(path.join(work, "cp_rtree/sub/f"), 1_000_000, 1_000_000);
  await Deno.utime(path.join(work, "cp_rdst/sub/f"), 2_000_000, 2_000_000);

  // mv --no-clobber and mv -u into directory target must check resolved destination path.
  assert.equal((await run(work, "mv", ["--no-clobber", "a", "mv_dir/"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "mv_dir/a")), "dst_old");
  assert.equal(await Deno.readTextFile(path.join(work, "a")), "src_new");
  assert.equal((await run(work, "mv", ["-u", "b", "mv_new_dir/"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "mv_new_dir/b")), "newer_dst");
  assert.equal(await Deno.readTextFile(path.join(work, "b")), "older_src");

  // cp -u into dir, cp -ru recursive, and cp -rT existing dir to existing dir.
  assert.equal((await run(work, "cp", ["-u", "older", "cp_u_dst/"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cp_u_dst/older")), "keep_newer_dst");
  assert.equal((await run(work, "cp", ["-ru", "cp_rtree/.", "cp_rdst/"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cp_rdst/sub/f")), "new_tree_dst");
  assert.equal((await run(work, "cp", ["-rT", "cp_t_src", "cp_t_dst"])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "cp_t_dst/inside.txt")), "from_t");
  assert.equal(await Deno.readTextFile(path.join(work, "cp_t_dst/existing.txt")), "keep_t");

  // rm -rf dot operand (and backslash separator normalization) must be refused without deleting children.
  assert.notEqual((await run(work, "rm", ["-rf", "dot_sub\\."])).code, 0);
  assert.equal(await Deno.readTextFile(path.join(work, "dot_sub/keep")), "1");

  // chmod +t preserves special mode bit when class is omitted.
  if (!isWin) {
    assert.equal((await run(work, "chmod", ["+t", "mv_dir"])).code, 0);
    const st = await Deno.stat(path.join(work, "mv_dir"));
    assert.equal((st.mode ?? 0) & 0o1000, 0o1000);
  }

  // grep -f empty matches nothing (1) and with -v matches all (0); grep -r defaults to '.'.
  const gfEmpty = await run(work, "grep", ["-f", "empty_pats", "hay.txt"]);
  assert.equal(gfEmpty.code, 1);
  assert.equal(gfEmpty.stdout, "");
  const gfInv = await run(work, "grep", ["-v", "-f", "empty_pats", "hay.txt"]);
  assert.equal(gfInv.code, 0);
  assert.equal(gfInv.stdout, "hello\nworld\n");
  const grDot = await run(path.join(work, "gr/sib"), "grep", ["-r", "needle"]);
  assert.equal(grDot.code, 0);
  assert.match(grDot.stdout, /match\.txt:needle/);
  assert.equal((await run(work, "diff", ["-rN", "cp_t_src", "cp_rdst"])).code, 1);

  // grep -R catches dangling & cyclic symlinks while still reporting sibling matches.
  if (!isWin) {
    await Deno.symlink("missing_target", path.join(work, "gr/dangling"));
    await Deno.symlink("..", path.join(work, "gr/loop_dir/back"));
    const grRec = await run(work, "grep", ["-R", "needle", "gr"]);
    assert.equal(grRec.code, 2);
    assert.match(grRec.stdout, /gr\/sib\/match\.txt:needle/);
    assert.match(grRec.stderr, /recursive directory loop|No such file/);
    const grQuiet = await run(work, "grep", ["-Rs", "needle", "gr"]);
    assert.equal(grQuiet.code, 2);
    assert.equal(grQuiet.stderr, "");
  }

  // seq -f rounds decimals accurately and formats %g precision cleanly.
  assert.equal((await run(work, "seq", ["-f", "%.1f", "1.99", "1.99"])).stdout, "2.0\n");
  assert.equal((await run(work, "seq", ["-f", "%.3g", "1234", "1234"])).stdout, "1.23e+03\n");

  // install -C skips identical destination (preserves mtime); --strip fails loudly; cpio rejects unsupported -H format.
  assert.equal((await run(work, "install", ["-m", "0644", "inst_src", "inst_dst"])).code, 0);
  await Deno.utime(path.join(work, "inst_dst"), 1_000_000, 1_000_000);
  assert.equal((await run(work, "install", ["-C", "-m", "0644", "inst_src", "inst_dst"])).code, 0);
  assert.equal((await Deno.stat(path.join(work, "inst_dst"))).mtime?.getTime(), 1_000_000_000);
  assert.notEqual((await run(work, "install", ["--strip", "inst_src", "inst_bad"])).code, 0);
  assert.equal((await run(work, "cpio", ["-o", "--format=crc"], enc("inst_src\n"))).code, 2);
});

Deno.test("the interpreter steps every chart as XState does", async () => {
  const report = await conformance(binary, emitted);
  assert.deepEqual(report.mismatches, []);
  assert.deepEqual(report.unvisited, []);
});

// Last: what every run above took, against every arrow the charts declare.
Deno.test("the runs above take every arrow of every chart", async () => {
  const taken = new Set((await Deno.readTextFile(trace)).trim().split("\n").map((l) => { const [c, s, k, i] = l.split("\t"); return `${c}: ${s}|${k}|${i}` }));
  const declared = Object.entries(emitted.charts).flatMap(([n, c]) => arrows(c).map((a) => `${n}: ${a}`));
  const untaken = declared.filter((a) => !taken.has(a));
  console.log(`chart coverage: ${declared.length - untaken.length}/${declared.length} arrows taken by the runs`);
  assert.deepEqual(untaken, []);
});
