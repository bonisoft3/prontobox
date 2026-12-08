// Hardened Lean 4 differential oracle suite against Pronto's verified model
// (`plugins/pronto/cli/lean/Pronto.lean`): runs real recorded `PRONTO_EFFECT_LOG`
// streams, `--ledger`/`--replay`/`--resume` runs, seeded PRNG randomized trees,
// and all 94 chart traces through Lean 4 (`DiffTest.lean`).
import assert from "node:assert/strict";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { build, nativePlatform } from "@bonisoft3/pronto/cli/build.ts";
import { type Emitted } from "@bonisoft3/pronto/cli/conformance.ts";

const app = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const { binary } = await build(app, nativePlatform());
const bin = path.dirname(binary);
const isWin = Deno.build.os === "windows";
function command(utility: string, args: string[]): [string, string[]] {
  return isWin ? [binary, [utility, ...args]] : [path.join(bin, utility), args];
}
const cliLean = fileURLToPath(import.meta.resolve("@bonisoft3/pronto/cli/lean/Pronto.lean"));
const docsLean = fileURLToPath(import.meta.resolve("@bonisoft3/pronto/docs/decisions/evidence/proven-cortex/Pronto.lean"));
const diffLean = path.join(app, "lean/DiffTest.lean");
const emitted = JSON.parse(await Deno.readTextFile(path.join(app, ".pronto/charts.json"))) as Emitted;

const tree = { "t/a/one": "12345", "t/a/b/two": "x".repeat(3000), "t/c/three": "hi\n", "t/empty/": "" };
const enc = (s: string) => new TextEncoder().encode(s);

type Run = { code: number; stdout: string; stderr: string };
async function run(
  work: string,
  utility: string,
  args: string[],
  traceFile: string,
  stdin?: Uint8Array,
  effectLog?: string,
): Promise<Run> {
  const env: Record<string, string> = { ...Deno.env.toObject(), PRONTO_CHART_TRACE: traceFile };
  if (effectLog) env.PRONTO_EFFECT_LOG = effectLog;
  const [exe, argv] = command(utility, args);
  const child = new Deno.Command(exe, {
    args: argv,
    cwd: work,
    stdin: stdin ? "piped" : "null",
    stdout: "piped",
    stderr: "piped",
    env,
  }).spawn();
  const outPromise = child.output();
  if (stdin) {
    const w = child.stdin.getWriter();
    await w.write(stdin);
    await w.close();
  }
  const r = await outPromise;
  const dec = (b: Uint8Array) => new TextDecoder().decode(b);
  return { code: r.code, stdout: dec(r.stdout), stderr: dec(r.stderr) };
}

async function scratch(files: Record<string, string> = {}, links: Record<string, string> = {}): Promise<string> {
  const dir = await Deno.makeTempDir({ prefix: "pronto-leandiff-" });
  for (const [p, text] of Object.entries(files)) {
    await Deno.mkdir(path.dirname(path.join(dir, p)), { recursive: true });
    if (p.endsWith("/")) await Deno.mkdir(path.join(dir, p), { recursive: true });
    else await Deno.writeTextFile(path.join(dir, p), text);
  }
  for (const [p, target] of Object.entries(links)) await Deno.symlink(target, path.join(dir, p));
  return dir;
}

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

const sorted = (s: string) => s.trim().split("\n").filter(Boolean).sort().join("\n");

async function expectedDu(work: string, root: string): Promise<string> {
  const totals = new Map<string, number>();
  const walk = async (p: string, ancestors: string[]) => {
    const st = await Deno.lstat(path.join(work, p));
    if (st.isDirectory) {
      totals.set(p, totals.get(p) ?? 0);
      for await (const e of Deno.readDir(path.join(work, p))) await walk(`${p}/${e.name}`, [...ancestors, p]);
    } else {
      for (const a of ancestors) totals.set(a, (totals.get(a) ?? 0) + st.size);
    }
  };
  await walk(root, []);
  return sorted([...totals].map(([p, n]) => `${n}\t${p}`).join("\n"));
}

async function runDuWatchScenario(
  work: string,
  traceFile: string,
  ledgerFile: string,
  effectLog: string,
  steps: () => Promise<void>,
): Promise<string> {
  const [duExe, duArgv] = command("du", ["--ledger", ledgerFile, "--watch", "t"]);
  const child = new Deno.Command(duExe, {
    args: duArgv,
    cwd: work,
    stdout: "piped",
    stderr: "inherit",
    env: { ...Deno.env.toObject(), PRONTO_CHART_TRACE: traceFile, PRONTO_EFFECT_LOG: effectLog },
  }).spawn();
  let printed = "";
  const reading = (async () => {
    for await (const chunk of child.stdout.pipeThrough(new TextDecoderStream())) printed += chunk;
  })();
  const view = () => {
    const rows = new Map<string, string>();
    for (const line of printed.split("\n").filter(Boolean)) {
      const [n, p] = line.split("\t");
      if (n === "-") rows.delete(p);
      else rows.set(p, n);
    }
    return sorted([...rows].map(([p, n]) => `${n}\t${p}`).join("\n"));
  };
  const settles = async (what: string) => {
    const want = await expectedDu(work, "t");
    for (let i = 0; i < 60 && view() !== want; i++) await new Promise((r) => setTimeout(r, 100));
    assert.equal(view(), want, `du --watch failed to settle after ${what}`);
  };
  try {
    await settles("initial scan");
    await steps();
    await settles("final mutation");
  } finally {
    if (isWin) child.kill(); else child.kill("SIGTERM");
    await child.status;
    await reading;
  }
  const rep = await run(work, "du", ["--replay", ledgerFile, "--watch", "t"], traceFile);
  assert.equal(rep.stdout, printed);
  assert.equal(rep.code, 125);
  return printed;
}

/** Exercise every chart in `.pronto/charts.json` at least once so Lean's Suite 1 verifies all 94 charts. */
async function traceAllCharts(traceFile: string): Promise<void> {
  const work = await scratch({
    "a.txt": "alpha\nbeta\nalpha\n",
    "b.txt": "alpha\ngamma\n",
    "dir/sub.txt": "hello world\n",
    "empty_dir/": "",
  }, { "sym": "a.txt" });
  try {
    const invocations: [string, string[], Uint8Array?][] = [
      ["awk", ["{print $1}", "a.txt"]],
      ["base64", ["a.txt"]],
      ["basename", ["dir/sub.txt"]],
      ["bc", [], enc("2+3\n")],
      ["bunzip2", ["--help"]],
      ["bzip2", ["-c", "a.txt"]],
      ["cat", ["a.txt"]],
      ["chgrp", ["0", "a.txt"]],
      ["chmod", ["0644", "a.txt"]],
      ["chown", ["-h", "0", "sym"]],
      ["cksum", ["a.txt"]],
      ["cmp", ["a.txt", "b.txt"]],
      ["comm", ["a.txt", "b.txt"]],
      [" cp".trim(), ["a.txt", "a_cp.txt"]],
      ["cpio", ["-o"], enc("a.txt\n")],
      ["cut", ["-c1-3", "a.txt"]],
      ["date", ["--clock", "1700000000000", "-u", "+%s"]],
      ["dc", [], enc("2 3 + p\n")],
      ["dd", ["if=a.txt", "of=dd.out", "bs=4", "count=2"]],
      ["df", ["."]],
      ["diff", ["a.txt", "b.txt"]],
      ["dirname", ["dir/sub.txt"]],
      ["dos2unix", ["a.txt"]],
      ["echo", ["ok"]],
      ["env", []],
      ["expand", ["a.txt"]],
      ["expr", ["1", "+", "2"]],
      ["false", []],
      ["find", ["dir"]],
      ["fold", ["-w4", "a.txt"]],
      ["grep", ["alpha", "a.txt"]],
      ["gunzip", ["--help"]],
      ["gzip", ["-c", "a.txt"]],
      ["head", ["-n1", "a.txt"]],
      ["hexdump", ["a.txt"]],
      ["install", ["a.txt", "inst.txt"]],
      ["ln", ["-s", "a.txt", "sym2"]],
      ["ls", ["dir"]],
      ["md5sum", ["a.txt"]],
      ["mkdir", ["mk1"]],
      ["mkfifo", ["fifo1"]],
      ["mknod", ["nod1", "p"]],
      ["mktemp", ["tmp.XXXXXX"]],
      ["mv", ["a_cp.txt", "a_mv.txt"]],
      ["nl", ["a.txt"]],
      ["od", ["-tx1", "a.txt"]],
      ["paste", ["a.txt", "b.txt"]],
      ["patch", ["--help"]],
      ["printenv", []],
      ["printf", ["%s\\n", "hi"]],
      ["pwd", []],
      ["readlink", ["sym"]],
      ["realpath", ["sym"]],
      ["rev", ["a.txt"]],
      ["rm", ["a_mv.txt"]],
      ["rmdir", ["empty_dir"]],
      ["sed", ["s/alpha/omega/", "a.txt"]],
      ["seq", ["3"]],
      ["sh", ["-c", "echo sh_ok"]],
      ["sha1sum", ["a.txt"]],
      ["sha256sum", ["a.txt"]],
      ["sha512sum", ["a.txt"]],
      ["shuf", ["-n2", "a.txt"]],
      ["sleep", ["--clock", "1700000000000", "--fast-time", "1"]],
      ["sort", ["a.txt"]],
      ["split", ["-l1", "a.txt", "sp_"]],
      ["stat", ["a.txt"]],
      ["strings", ["a.txt"]],
      ["sync", ["."]],
      ["tac", ["a.txt"]],
      ["tail", ["-n1", "a.txt"]],
      ["tar", ["-cf", "out.tar", "a.txt"]],
      ["tee", ["tee.out"], enc("tee_line\n")],
      ["test", ["1", "-eq", "1"]],
      ["time", ["--clock", "1700000000000", "--fast-time", "echo", "timed"]],
      ["timeout", ["--clock", "1700000000000", "--fast-time", "2", "echo", "ok"]],
      ["touch", ["touched"]],
      ["tr", ["a-z", "A-Z"], enc("abc\n")],
      ["true", []],
      ["truncate", ["-s", "2", "touched"]],
      ["unexpand", ["a.txt"]],
      ["uniq", ["a.txt"]],
      ["unix2dos", ["a.txt"]],
      ["unxz", ["--help"]],
      ["unzip", ["--help"]],
      ["usleep", ["--clock", "1700000000000", "--fast-time", "10"]],
      ["watch", ["--clock", "1700000000000", "--fast-time", "-n", "1", "-c", "1", "-t", "echo", "w"]],
      ["wc", ["-l", "a.txt"]],
      ["xargs", ["echo"], enc("x1 x2\n")],
      ["xxd", ["a.txt"]],
      ["xz", ["-c", "a.txt"]],
      ["zcat", ["--help"]],
    ];
    for (const [util, args, stdin] of invocations) {
      await run(work, util, args, traceFile, stdin);
    }
    // `yes` loops until stdout pipe closes (EPIPE).
    const [yesExe, yesArgv] = command("yes", ["y"]);
    const yesChild = new Deno.Command(yesExe, {
      args: yesArgv,
      cwd: work,
      stdin: "null",
      stdout: "piped",
      stderr: "piped",
      env: { ...Deno.env.toObject(), PRONTO_CHART_TRACE: traceFile },
    }).spawn();
    const rdr = yesChild.stdout.getReader();
    await rdr.read();
    await rdr.cancel();
    await yesChild.stderr.cancel();
    await yesChild.status;

    const seenCharts = new Set(
      (await Deno.readTextFile(traceFile))
        .split("\n")
        .filter(Boolean)
        .map((ln) => ln.split("\t")[0]),
    );
    const missing = Object.keys(emitted.charts).filter((c) => !seenCharts.has(c));
    assert.deepEqual(missing, [], `Missing trace coverage for charts: ${missing.join(", ")}`);
  } finally {
    await Deno.remove(work, { recursive: true });
  }
}

Deno.test("Pronto.lean matches canonical proof verbatim and compiles with standard axioms only", async () => {
  const cliText = await Deno.readTextFile(cliLean);
  try {
    const docsText = await Deno.readTextFile(docsLean);
    assert.equal(cliText, docsText, "cli/lean/Pronto.lean drifted from proven-cortex/Pronto.lean");
  } catch (err) {
    if (!(err instanceof Deno.errors.NotFound)) throw err;
  }
  const tmp = await Deno.makeTempDir({ prefix: "pronto-olean-" });
  try {
    const res = await new Deno.Command("lean", {
      args: ["--root=" + path.dirname(cliLean), "-o", path.join(tmp, "Pronto.olean"), cliLean],
      stdout: "piped",
      stderr: "piped",
    }).output();
    const out = new TextDecoder().decode(res.stdout) + new TextDecoder().decode(res.stderr);
    assert.equal(res.code, 0, out);
    assert.ok(!out.includes("sorryAx"), `unexpected sorryAx in Pronto.lean:\n${out}`);
  } finally {
    await Deno.remove(tmp, { recursive: true });
  }
});

Deno.test("Lean 4 hardened differential oracle checks all 94 charts, intermediate DBSP barriers, real effects, timers & DAG quiescence", async () => {
  const tmp = await Deno.makeTempDir({ prefix: "pronto-diff-run-" });
  const oleanDir = path.join(tmp, "olean");
  await Deno.mkdir(oleanDir, { recursive: true });
  const traceFile = path.join(tmp, "trace.tsv");
  const temps: string[] = [];

  try {
    const comp = await new Deno.Command("lean", {
      args: ["--root=" + path.dirname(cliLean), "-o", path.join(oleanDir, "Pronto.olean"), cliLean],
      stdout: "piped",
      stderr: "piped",
    }).output();
    assert.equal(comp.code, 0, new TextDecoder().decode(comp.stderr));

    // ---------------- Suite 2: du static + scripted watch + 3 seeded PRNG watch runs ----------------
    const duScenarios: { label: string; effectLog: string; stdout: string; isWatch: boolean }[] = [];

    const duStaticWork = await scratch(tree, { "t/link": "a/one" });
    temps.push(duStaticWork);
    const duStaticLedger = path.join(tmp, "du_static.ledger");
    const duStaticEff = path.join(tmp, "du_static.eff");
    const duStatic = await run(duStaticWork, "du", ["--ledger", duStaticLedger, "t"], traceFile, undefined, duStaticEff);
    assert.equal(duStatic.code, 0, duStatic.stderr);
    assert.equal((await run(duStaticWork, "du", ["--replay", duStaticLedger, "t"], traceFile)).stdout, duStatic.stdout);
    duScenarios.push({ label: "du_static_tree", effectLog: duStaticEff, stdout: duStatic.stdout, isWatch: false });

    const duFileLedger = path.join(tmp, "du_file.ledger");
    const duFileEff = path.join(tmp, "du_file.eff");
    const duFile = await run(duStaticWork, "du", ["--ledger", duFileLedger, "t/a/one"], traceFile, undefined, duFileEff);
    assert.equal(duFile.code, 0, duFile.stderr);
    assert.equal((await run(duStaticWork, "du", ["--replay", duFileLedger, "t/a/one"], traceFile)).stdout, duFile.stdout);
    duScenarios.push({ label: "du_single_file", effectLog: duFileEff, stdout: duFile.stdout, isWatch: false });

    const duWatchWork = await scratch(tree, { "t/link": "a/one" });
    temps.push(duWatchWork);
    const duWatchLedger = path.join(tmp, "du_watch_scripted.ledger");
    const duWatchEff = path.join(tmp, "du_watch_scripted.eff");
    const pause = () => new Promise((r) => setTimeout(r, 150));
    const duWatchOut = await runDuWatchScenario(duWatchWork, traceFile, duWatchLedger, duWatchEff, async () => {
      await Deno.writeTextFile(path.join(duWatchWork, "t/a/one"), "more\n", { append: true });
      await pause();
      await Deno.writeTextFile(path.join(duWatchWork, "t/a/b/new"), "y".repeat(700));
      await pause();
      await Deno.mkdir(path.join(duWatchWork, "t/d/e"), { recursive: true });
      await Deno.writeTextFile(path.join(duWatchWork, "t/d/e/f"), "x\n");
      await pause();
      await Deno.remove(path.join(duWatchWork, "t/c/three"));
      await pause();
      await Deno.rename(path.join(duWatchWork, "t/a/b"), path.join(duWatchWork, "t/c/b"));
      await pause();
      // File -> Dir -> File replacement testing DBSP subtree retraction + reinsertion
      await Deno.writeTextFile(path.join(duWatchWork, "t/swap"), "initial_file");
      await pause();
      await Deno.remove(path.join(duWatchWork, "t/swap"));
      await Deno.mkdir(path.join(duWatchWork, "t/swap"), { recursive: true });
      await Deno.writeTextFile(path.join(duWatchWork, "t/swap/inner"), "inside_dir");
      await pause();
      await Deno.remove(path.join(duWatchWork, "t/swap"), { recursive: true });
      await Deno.writeTextFile(path.join(duWatchWork, "t/swap"), "back_to_file");
      await pause();
      await Deno.remove(path.join(duWatchWork, "t/d"), { recursive: true });
      await pause();
      await Deno.truncate(path.join(duWatchWork, "t/a/one"), 0);
      await pause();
    });
    duScenarios.push({ label: "du_watch_scripted", effectLog: duWatchEff, stdout: duWatchOut, isWatch: true });

    for (const [tag, initSeed, stepsCount] of [
      ["du_watch_rand_1", 0x51a7c0de, 14],
      ["du_watch_rand_2", 0x12345678, 14],
      ["du_watch_rand_3", 0xdeadbeef, 12],
    ] as const) {
      const randWork = await scratch(tree);
      temps.push(randWork);
      const randLedger = path.join(tmp, `${tag}.ledger`);
      const randEff = path.join(tmp, `${tag}.eff`);
      let seed = initSeed >>> 0;
      const nextRand = () => {
        seed = (Math.imul(1664525, seed) + 1013904223) >>> 0;
        return seed;
      };
      const out = await runDuWatchScenario(randWork, traceFile, randLedger, randEff, async () => {
        for (let step = 0; step < stepsCount; step++) {
          const op = nextRand() % 6;
          const idx = nextRand() % 4;
          const target = path.join(randWork, `t/a/r${idx}.dat`);
          const dirTarget = path.join(randWork, `t/dir_${idx}`);
          if (op === 0) {
            await Deno.writeTextFile(target, "z".repeat((nextRand() % 300) + 1)).catch(() => {});
          } else if (op === 1) {
            await Deno.writeTextFile(target, "extra", { create: true, append: true }).catch(() => {});
          } else if (op === 2) {
            await Deno.truncate(target, 0).catch(() => {});
          } else if (op === 3) {
            await Deno.mkdir(dirTarget, { recursive: true }).catch(() => {});
            await Deno.writeTextFile(path.join(dirTarget, "f"), "hi".repeat((nextRand() % 20) + 1)).catch(() => {});
          } else if (op === 4) {
            // Replace dir_idx with a regular file or vice versa
            await Deno.remove(dirTarget, { recursive: true }).catch(() => {});
            await Deno.writeTextFile(dirTarget, "swapped_file");
            await new Promise((r) => setTimeout(r, 80));
            await Deno.remove(dirTarget).catch(() => {});
            await Deno.mkdir(dirTarget, { recursive: true });
            await Deno.writeTextFile(path.join(dirTarget, "re"), "rebuilt");
          } else {
            await Deno.remove(target).catch(() => {});
          }
          await new Promise((r) => setTimeout(r, 140));
        }
      });
      duScenarios.push({ label: tag, effectLog: randEff, stdout: out, isWatch: true });
    }

    // ---------------- Suite 3: Real-key Effects, Preconditions & `--resume` ----------------
    const rmWork = await scratch(tree);
    temps.push(rmWork);
    const rmLedger = path.join(tmp, "rm_tree.ledger");
    const rmEff = path.join(tmp, "rm_tree.eff");
    const rmRun = await run(rmWork, "rm", ["--ledger", rmLedger, "-r", "t"], traceFile, undefined, rmEff);
    assert.equal(rmRun.code, 0, rmRun.stderr);
    assert.equal((await run(rmWork, "rm", ["--replay", rmLedger, "-r", "t"], traceFile)).code, 0);

    const rmHoldWork = await scratch(tree);
    temps.push(rmHoldWork);
    const rmHoldLedger = path.join(tmp, "rm_hold.ledger");
    const rmHoldEff = path.join(tmp, "rm_hold.eff");
    const [rmExe, rmArgv] = command("rm", ["--ledger", rmHoldLedger, "--hold", "-r", "t"]);
    const rmChild = new Deno.Command(rmExe, {
      args: rmArgv,
      cwd: rmHoldWork,
      stdin: "piped",
      stdout: "piped",
      stderr: "piped",
      env: { ...Deno.env.toObject(), PRONTO_CHART_TRACE: traceFile, PRONTO_EFFECT_LOG: rmHoldEff },
    }).spawn();
    const errs = rmChild.stderr.pipeThrough(new TextDecoderStream()).getReader();
    let holdErr = "";
    while (!holdErr.includes("holding")) holdErr += (await errs.read()).value ?? "";
    await Deno.writeTextFile(path.join(rmHoldWork, "t/a/b/two"), "mutated", { append: true });
    const hw = rmChild.stdin.getWriter();
    await hw.write(enc("go\n"));
    await hw.close();
    for (let r = await errs.read(); !r.done; r = await errs.read()) holdErr += r.value;
    const holdStatus = await rmChild.status;
    await rmChild.stdout.cancel();
    assert.equal(holdStatus.code, 1);
    assert.match(holdErr, /changed since it was observed/);
    const rmHoldReplay = await run(rmHoldWork, "rm", ["--replay", rmHoldLedger, "--hold", "-r", "t"], traceFile);
    assert.equal(rmHoldReplay.code, holdStatus.code);

    const cpWork = await scratch(tree);
    temps.push(cpWork);
    const cpLedger = path.join(tmp, "cp_tree.ledger");
    const cpEff = path.join(tmp, "cp_tree.eff");
    const cpRun = await run(cpWork, "cp", ["--ledger", cpLedger, "-r", "t", "dst"], traceFile, undefined, cpEff);
    assert.equal(cpRun.code, 0, cpRun.stderr);
    assert.equal((await run(cpWork, "cp", ["--replay", cpLedger, "-r", "t", "dst"], traceFile)).code, 0);

    // Crash + `--resume` mid-flight for `cp -r`
    const cpResWork = await scratch({ "src/one.txt": "111", "src/two.txt": "222", "src/sub/three.txt": "333" });
    temps.push(cpResWork);
    const cpResFullLedger = path.join(tmp, "cp_res.ledger");
    const cpResPart1Eff = path.join(tmp, "cp_res_part1.eff");
    const cpResPart1 = await run(cpResWork, "cp", ["--ledger", cpResFullLedger, "-r", "src", "dst"], traceFile, undefined, cpResPart1Eff);
    assert.equal(cpResPart1.code, 0, cpResPart1.stderr);
    const cpBytes = await Deno.readFile(cpResFullLedger);
    const firstCommit = splitLedger(cpBytes).find((r) => r.req === 28); // COMMIT_TEMP
    assert.ok(firstCommit, "expected COMMIT_TEMP in cp resume ledger");
    const cpPartialLedger = path.join(tmp, "cp_res.partial.ledger");
    await Deno.writeFile(cpPartialLedger, cpBytes.slice(0, firstCommit.end));
    await Deno.remove(path.join(cpResWork, "dst/two.txt"));
    await Deno.remove(path.join(cpResWork, "dst/sub/three.txt"));
    const cpResPart2Eff = path.join(tmp, "cp_res_part2.eff");
    const cpResPart2 = await run(cpResWork, "cp", ["--resume", cpPartialLedger, "-r", "src", "dst"], traceFile, undefined, cpResPart2Eff);
    assert.equal(cpResPart2.code, 0, cpResPart2.stderr);

    const mvWork = await scratch(tree);
    temps.push(mvWork);
    const mvLedger = path.join(tmp, "mv_exdev.ledger");
    const mvEff = path.join(tmp, "mv_exdev.eff");
    const mvRun = await run(mvWork, "mv", ["--ledger", mvLedger, "--exdev", "t", "moved"], traceFile, undefined, mvEff);
    assert.equal(mvRun.code, 0, mvRun.stderr);
    assert.equal((await run(mvWork, "mv", ["--replay", mvLedger, "--exdev", "t", "moved"], traceFile)).code, 0);

    // Crash + `--resume` mid-flight for `mv`
    const mvResWork = await scratch({ "s1": "one", "s2": "two", "dst/": "" });
    temps.push(mvResWork);
    const mvResFullLedger = path.join(tmp, "mv_res.ledger");
    const mvResPart1Eff = path.join(tmp, "mv_res_part1.eff");
    const mvResPart1 = await run(mvResWork, "mv", ["--ledger", mvResFullLedger, "s1", "s2", "dst"], traceFile, undefined, mvResPart1Eff);
    assert.equal(mvResPart1.code, 0, mvResPart1.stderr);
    const mvBytes = await Deno.readFile(mvResFullLedger);
    const firstRename = splitLedger(mvBytes).find((r) => r.req === 31); // RENAME
    assert.ok(firstRename, "expected RENAME in mv resume ledger");
    const mvPartialLedger = path.join(tmp, "mv_res.partial.ledger");
    await Deno.writeFile(mvPartialLedger, mvBytes.slice(0, firstRename.end));
    await Deno.rename(path.join(mvResWork, "dst/s2"), path.join(mvResWork, "s2"));
    const mvResPart2Eff = path.join(tmp, "mv_res_part2.eff");
    const mvResPart2 = await run(mvResWork, "mv", ["--resume", mvPartialLedger, "s1", "s2", "dst"], traceFile, undefined, mvResPart2Eff);
    assert.equal(mvResPart2.code, 0, mvResPart2.stderr);

    // ---------------- Suite 4: Newtonian Clock & Timers ----------------
    const timeWork = await scratch();
    temps.push(timeWork);
    const dateLedger = path.join(tmp, "date.ledger");
    const dateEff = path.join(tmp, "date.eff");
    const dateRun = await run(timeWork, "date", ["--ledger", dateLedger, "--clock", "1700000000000", "-u", "+%s"], traceFile, undefined, dateEff);
    assert.equal(dateRun.code, 0, dateRun.stderr);
    assert.equal((await run(timeWork, "date", ["--replay", dateLedger], traceFile)).stdout, dateRun.stdout);

    const sleepLedger = path.join(tmp, "sleep.ledger");
    const sleepEff = path.join(tmp, "sleep.eff");
    const sleepRun = await run(timeWork, "sleep", ["--ledger", sleepLedger, "--clock", "1700000000000", "--fast-time", "5"], traceFile, undefined, sleepEff);
    assert.equal(sleepRun.code, 0, sleepRun.stderr);
    assert.equal((await run(timeWork, "sleep", ["--replay", sleepLedger], traceFile)).code, 0);

    const toOkLedger = path.join(tmp, "timeout_ok.ledger");
    const toOkEff = path.join(tmp, "timeout_ok.eff");
    const toOkRun = await run(timeWork, "timeout", ["--ledger", toOkLedger, "--clock", "1700000000000", "--fast-time", "5", "sleep", "1"], traceFile, undefined, toOkEff);
    assert.equal(toOkRun.code, 0, toOkRun.stderr);
    assert.equal((await run(timeWork, "timeout", ["--replay", toOkLedger], traceFile)).code, 0);

    const toExpLedger = path.join(tmp, "timeout_expire.ledger");
    const toExpEff = path.join(tmp, "timeout_expire.eff");
    const toExpRun = await run(timeWork, "timeout", ["--ledger", toExpLedger, "--clock", "1700000000000", "--fast-time", "1", "sleep", "5"], traceFile, undefined, toExpEff);
    assert.equal(toExpRun.code, 124, toExpRun.stderr);
    assert.equal((await run(timeWork, "timeout", ["--replay", toExpLedger], traceFile)).code, 124);

    const watchLedger = path.join(tmp, "watch.ledger");
    const watchEff = path.join(tmp, "watch.eff");
    const watchRun = await run(timeWork, "watch", ["--ledger", watchLedger, "--clock", "1700000000000", "--fast-time", "-n", "5", "-c", "3", "-t", "date", "-u", "+%s"], traceFile, undefined, watchEff);
    assert.equal(watchRun.code, 0, watchRun.stderr);
    assert.equal(watchRun.stdout, "1700000000\n1700000005\n1700000010\n");
    assert.equal((await run(timeWork, "watch", ["--replay", watchLedger], traceFile)).stdout, watchRun.stdout);

    // Ensure all 94 charts in `.pronto/charts.json` have real traces for Suite 1
    await traceAllCharts(traceFile);

    // Invoke executable Lean 4 differential verifier
    const manifestPath = path.join(tmp, "manifest.json");
    await Deno.writeTextFile(manifestPath, JSON.stringify({
      chartsPath: path.join(app, ".pronto/charts.json"),
      traces: [traceFile],
      duScenarios,
      effectScenarios: [
        { label: "rm_tree", kind: "rm", logs: [rmEff], code: rmRun.code, srcRoot: "t", dstRoot: "" },
        { label: "rm_hold_mutated", kind: "rm_hold", logs: [rmHoldEff], code: holdStatus.code, srcRoot: "t", dstRoot: "" },
        { label: "cp_tree", kind: "cp", logs: [cpEff], code: cpRun.code, srcRoot: "t", dstRoot: "dst" },
        { label: "cp_resume", kind: "cp_resume", logs: [cpResPart1Eff, cpResPart2Eff], code: cpResPart2.code, srcRoot: "src", dstRoot: "dst" },
        { label: "mv_exdev", kind: "mv_exdev", logs: [mvEff], code: mvRun.code, srcRoot: "t", dstRoot: "moved" },
        { label: "mv_resume", kind: "mv_resume", logs: [mvResPart1Eff, mvResPart2Eff], code: mvResPart2.code, srcRoot: "", dstRoot: "dst" },
      ],
      timeScenarios: [
        { label: "date", effectLog: dateEff, code: dateRun.code, stdout: dateRun.stdout, expectedTick: null },
        { label: "sleep", effectLog: sleepEff, code: sleepRun.code, stdout: sleepRun.stdout, expectedTick: "wait" },
        { label: "timeout_ok", effectLog: toOkEff, code: toOkRun.code, stdout: toOkRun.stdout, expectedTick: "child:wait" },
        { label: "timeout_expire", effectLog: toExpEff, code: toExpRun.code, stdout: toExpRun.stdout, expectedTick: "deadline" },
        { label: "watch", effectLog: watchEff, code: watchRun.code, stdout: watchRun.stdout, expectedTick: "interval" },
      ],
    }, null, 2));

    const leanRes = await new Deno.Command("lean", {
      args: ["--run", diffLean, manifestPath],
      cwd: app,
      env: { ...Deno.env.toObject(), LEAN_PATH: oleanDir },
      stdout: "piped",
      stderr: "piped",
    }).output();
    const leanOut = new TextDecoder().decode(leanRes.stdout);
    const leanErr = new TextDecoder().decode(leanRes.stderr);
    assert.equal(leanRes.code, 0, `Lean DiffTest failed:\nstdout:\n${leanOut}\nstderr:\n${leanErr}`);
    assert.ok(!leanOut.includes("sorryAx") && !leanErr.includes("sorryAx"), "sorryAx detected");
    for (const suite of ["PASS charts", "PASS du_dbsp", "PASS effects_admitted", "PASS newtonian_time", "PASS quiescence"]) {
      assert.ok(leanOut.includes(suite), `Missing '${suite}' in Lean output:\n${leanOut}`);
    }
    console.log(leanOut.trim());
  } finally {
    await Deno.remove(tmp, { recursive: true }).catch(() => {});
    for (const d of temps) await Deno.remove(d, { recursive: true }).catch(() => {});
  }
});
