import Pronto
import Lean.Data.Json

/-!
Hardened differential testing oracle for `apps/prontobox` against `Pronto.lean`.

Exercises the proven core abstractions from `Pronto.lean` directly on real
recorded `PRONTO_EFFECT_LOG` streams and `PRONTO_CHART_TRACE` traces:
  1. `charts`           — `Pronto.Arrow`, `chartViolations`, `recompute`, fault-injection (`detects`/`traced`), all 94 charts
  2. `du_dbsp`          — `Pronto.App`, `Delta Int`, `viewDeltas`, `integ`, `incShown` at every `NEXT` barrier & final view
  3. `effects_admitted` — `Pronto.Admitted`, `world`, `checkAdmitted_sound` over real keys, deepest-first `rm`, `cp`/`mv --resume`, negative fault injection
  4. `newtonian_time`   — `ARM_TIMER`/`CANCEL_TIMERS`/`CLOCK`/`EV_TICK` timer-table invariants, `Admitted` over timer keys, fault injection
  5. `quiescence`       — `allBranches_settle` via `Pronto.settles` DAG rank over every `always` branch of all 94 charts + cycle fault injection
-/

namespace DiffTest

open Lean (Json)

-- ============================================================================
-- Binary decoding helpers (matches plugins/pronto/cli/core/src/proto.rs & host.zig)
-- ============================================================================

def OP_START : UInt8 := 1
def OP_ENTRIES : UInt8 := 3
def OP_DONE : UInt8 := 4
def OP_ERROR : UInt8 := 5
def OP_CHANGED : UInt8 := 6
def OP_TICK : UInt8 := 8

def REQ_LIST : UInt8 := 13
def REQ_STAT : UInt8 := 14
def REQ_UNLINK : UInt8 := 15
def REQ_WATCH : UInt8 := 16
def REQ_NEXT : UInt8 := 17
def REQ_OPEN_READ : UInt8 := 21
def REQ_STAT_FOLLOW : UInt8 := 24
def REQ_TEMP_CREATE : UInt8 := 25
def REQ_COMMIT_TEMP : UInt8 := 28
def REQ_MKDIR : UInt8 := 29
def REQ_RENAME : UInt8 := 31
def REQ_SET_META : UInt8 := 32
def REQ_SYMLINK : UInt8 := 33
def REQ_LINK : UInt8 := 34
def REQ_CLOCK : UInt8 := 37
def REQ_AWAIT_TICK : UInt8 := 40
def REQ_CHOWN : UInt8 := 41
def REQ_TRUNCATE : UInt8 := 45

def ELOG_EFFECT : UInt8 := 1
def ELOG_ARM_TIMER : UInt8 := 2
def ELOG_CANCEL_TIMERS : UInt8 := 3
def ELOG_STDOUT : UInt8 := 4
def ELOG_EXIT : UInt8 := 5

def KIND_DIR : UInt8 := 2

def readU16LE (b : ByteArray) (off : Nat) : Nat :=
  if off + 2 ≤ b.size then
    (b.get! off).toNat + (b.get! (off + 1)).toNat * 256
  else 0

def readU32LE (b : ByteArray) (off : Nat) : Nat :=
  if off + 4 ≤ b.size then
    (b.get! off).toNat
    + (b.get! (off + 1)).toNat * 256
    + (b.get! (off + 2)).toNat * 65536
    + (b.get! (off + 3)).toNat * 16777216
  else 0

def readU64LE (b : ByteArray) (off : Nat) : Nat :=
  if off + 8 ≤ b.size then
    readU32LE b off + readU32LE b (off + 4) * 4294967296
  else 0

def readI64LE (b : ByteArray) (off : Nat) : Int :=
  if off + 8 ≤ b.size then
    let u := readU64LE b off
    let two63 : Nat := 9223372036854775808
    let two64 : Nat := 18446744073709551616
    if u ≥ two63 then Int.ofNat u - Int.ofNat two64 else Int.ofNat u
  else 0

def bytesToStringLossy (b : ByteArray) : String :=
  String.fromUTF8! b

def splitNulStrings (b : ByteArray) : List String :=
  if b.size == 0 then []
  else
    let rec go (i start : Nat) (acc : List String) : List String :=
      if _h : i < b.size then
        if b.get! i == 0 then
          go (i + 1) (i + 1) (acc ++ [bytesToStringLossy (b.extract start i)])
        else
          go (i + 1) start acc
      else
        acc ++ [bytesToStringLossy (b.extract start b.size)]
    go 0 0 []

def splitStartArgs (b : ByteArray) : List String :=
  if b.size == 0 then []
  else if b.get! (b.size - 1) == 0 then
    if b.size == 1 then [""]
    else splitNulStrings (b.extract 0 (b.size - 1))
  else splitNulStrings b

structure FsEntry where
  kind : UInt8
  size : Nat
  name : String
  deriving Repr, BEq

def decodeEntries (payload : ByteArray) : List FsEntry :=
  let rec go (p : Nat) (fuel : Nat) (acc : List FsEntry) : List FsEntry :=
    match fuel with
    | 0 => acc
    | fuel' + 1 =>
      if p + 71 ≤ payload.size then
        let kind := payload.get! p
        let sz := readU64LE payload (p + 37)
        let nlen := readU16LE payload (p + 69)
        if p + 71 + nlen ≤ payload.size then
          let nm := bytesToStringLossy (payload.extract (p + 71) (p + 71 + nlen))
          go (p + 71 + nlen) fuel' (acc ++ [{ kind := kind, size := sz, name := nm }])
        else acc
      else acc
  go 0 (payload.size + 1) []

inductive EffectLogRec where
  | effect (req evOp live : UInt8) (nowMs : Int) (reqData respData : ByteArray)
  | armTimer (owner : UInt8) (nowMs : Int) (delayMs : Nat) (name : String)
  | cancelTimers (owner : UInt8) (nowMs : Int)
  | stdout (chunk : String)
  | exit (code : UInt8)

def parseEffectLog (raw : ByteArray) : Except String (List EffectLogRec) :=
  let rec go (p : Nat) (fuel : Nat) (acc : List EffectLogRec) : Except String (List EffectLogRec) :=
    match fuel with
    | 0 => .error "parseEffectLog exhausted fuel"
    | fuel' + 1 =>
      if p == raw.size then .ok acc
      else if p > raw.size then .error "parseEffectLog past EOF"
      else
        let tag := raw.get! p
        if tag == ELOG_EFFECT then
          if p + 20 ≤ raw.size then
            let req := raw.get! (p + 1)
            let evOp := raw.get! (p + 2)
            let live := raw.get! (p + 3)
            let nowMs := readI64LE raw (p + 4)
            let reqLen := readU32LE raw (p + 12)
            let reqStart := p + 16
            let reqEnd := reqStart + reqLen
            if reqEnd + 4 ≤ raw.size then
              let respLen := readU32LE raw reqEnd
              let respStart := reqEnd + 4
              let respEnd := respStart + respLen
              if respEnd ≤ raw.size then
                let recItem := EffectLogRec.effect req evOp live nowMs (raw.extract reqStart reqEnd) (raw.extract respStart respEnd)
                go respEnd fuel' (acc ++ [recItem])
              else .error "truncated ELOG_EFFECT respData"
            else .error "truncated ELOG_EFFECT reqData"
          else .error "truncated ELOG_EFFECT header"
        else if tag == ELOG_ARM_TIMER then
          if p + 20 ≤ raw.size then
            let owner := raw.get! (p + 1)
            let nowMs := readI64LE raw (p + 2)
            let delayMs := readU64LE raw (p + 10)
            let nlen := readU16LE raw (p + 18)
            if p + 20 + nlen ≤ raw.size then
              let nm := bytesToStringLossy (raw.extract (p + 20) (p + 20 + nlen))
              go (p + 20 + nlen) fuel' (acc ++ [.armTimer owner nowMs delayMs nm])
            else .error "truncated ELOG_ARM_TIMER name"
          else .error "truncated ELOG_ARM_TIMER header"
        else if tag == ELOG_CANCEL_TIMERS then
          if p + 10 ≤ raw.size then
            let owner := raw.get! (p + 1)
            let nowMs := readI64LE raw (p + 2)
            go (p + 10) fuel' (acc ++ [.cancelTimers owner nowMs])
          else .error "truncated ELOG_CANCEL_TIMERS"
        else if tag == ELOG_STDOUT then
          if p + 5 ≤ raw.size then
            let n := readU32LE raw (p + 1)
            if p + 5 + n ≤ raw.size then
              let chunk := bytesToStringLossy (raw.extract (p + 5) (p + 5 + n))
              go (p + 5 + n) fuel' (acc ++ [.stdout chunk])
            else .error "truncated ELOG_STDOUT data"
          else .error "truncated ELOG_STDOUT header"
        else if tag == ELOG_EXIT then
          if p + 2 ≤ raw.size then
            let code := raw.get! (p + 1)
            go (p + 2) fuel' (acc ++ [.exit code])
          else .error "truncated ELOG_EXIT"
        else .error s!"unknown effect log tag {tag}"
  go 0 (raw.size + 1) []

def readEffectLogIO (path : String) : IO (List EffectLogRec) := do
  let raw ← IO.FS.readBinFile path
  IO.ofExcept (parseEffectLog raw)

-- ============================================================================
-- Small JSON extraction helpers
-- ============================================================================

def getObj (j : Json) : List (String × Json) :=
  match j with
  | Json.obj kvs => kvs.toList
  | _ => []

def getArr (j : Json) : List Json :=
  match j with
  | Json.arr xs => xs.toList
  | _ => []

def getStr? (j : Json) : Option String :=
  match j with
  | Json.str s => some s
  | _ => none

def getBool? (j : Json) : Option Bool :=
  match j with
  | Json.bool b => some b
  | _ => none

def getInt? (j : Json) : Option Int :=
  match j with
  | Json.num n =>
    if n.exponent == 0 then some n.mantissa else none
  | _ => none

def lookupField? (j : Json) (k : String) : Option Json :=
  (getObj j).find? (fun (nm, _) => nm == k) |>.map Prod.snd

-- ============================================================================
-- Suite 1 & 5 helpers: Parsing `.pronto/charts.json`
-- ============================================================================

structure ChartSpec where
  name : String
  initial : String
  stateNames : List String
  arrows : List (Pronto.Arrow String String Unit)
  alwaysEdges : List (String × Option String × String)

def resolveInitial (states : List (String × Json)) (s : String) : String :=
  let rec go (cur : String) (fuel : Nat) : String :=
    match fuel with
    | 0 => cur
    | f + 1 =>
      match states.find? (fun (k, _) => k == cur) with
      | some (_, stJson) =>
        match lookupField? stJson "initial" >>= getStr? with
        | some child => go child f
        | none => cur
      | none => cur
  go s (states.length + 1)

def parseGuardOpt (arrJson : Json) : Option String :=
  match lookupField? arrJson "guard" with
  | some (Json.str g) => some g
  | some (Json.arr xs) => (xs.toList.head?).bind getStr?
  | _ => none

def parseChartSpec (name : String) (cj : Json) : Option ChartSpec := do
  let rawInit ← lookupField? cj "initial" >>= getStr?
  let statesJson ← lookupField? cj "states"
  let states := getObj statesJson
  let stateNames := states.map Prod.fst
  let initAtomic := resolveInitial states rawInit
  let descendants (owner : String) : List String :=
    owner :: (stateNames.filter (fun s => s.startsWith (owner ++ ".")))

  let mut arrows : List (Pronto.Arrow String String Unit) := []
  let mut alwaysEdges : List (String × Option String × String) := []

  for (stName, stJson) in states do
    let sources := descendants stName
    -- `on` transitions
    match lookupField? stJson "on" with
    | some onJson =>
      for (evName, arrJson) in getObj onJson do
        let tgtOpt := lookupField? arrJson "target" >>= getStr?
        for src in sources do
          let tgt := match tgtOpt with
            | some t => resolveInitial states t
            | none => src
          arrows := { source := src, on := evName, guard := (), target := tgt } :: arrows
    | none => pure ()

    -- `always` transitions: preserve EVERY edge and its optional guard (including self-loops if any)
    match lookupField? stJson "always" with
    | some alJson =>
      for arrJson in getArr alJson do
        let tgtOpt := lookupField? arrJson "target" >>= getStr?
        let guardOpt := parseGuardOpt arrJson
        let tgt := match tgtOpt with
          | some t => resolveInitial states t
          | none => stName
        arrows := { source := stName, on := "always", guard := (), target := tgt } :: arrows
        alwaysEdges := (stName, guardOpt, tgt) :: alwaysEdges
    | none => pure ()

    -- `after` transitions
    match lookupField? stJson "after" with
    | some afterJson =>
      for (delayName, listJson) in getObj afterJson do
        for arrJson in getArr listJson do
          let tgtOpt := lookupField? arrJson "target" >>= getStr?
          for src in sources do
            let tgt := match tgtOpt with
              | some t => resolveInitial states t
              | none => src
            arrows := { source := src, on := "after:" ++ delayName, guard := (), target := tgt } :: arrows
    | none => pure ()

  return {
    name := name
    initial := initAtomic
    stateNames := stateNames
    arrows := arrows
    alwaysEdges := alwaysEdges
  }

def loadCharts (chartsJsonText : String) : IO (List (String × ChartSpec)) := do
  let j ← IO.ofExcept (Json.parse chartsJsonText)
  let chartsObj ← match lookupField? j "charts" with
    | some c => pure (getObj c)
    | none => throw (IO.userError "charts.json missing 'charts'")
  let mut out := []
  for (nm, cj) in chartsObj do
    match parseChartSpec nm cj with
    | some spec => out := (nm, spec) :: out
    | none => throw (IO.userError s!"failed to parse chart {nm}")
  return out

-- ============================================================================
-- Suite 1: Chart trace differential verification across ALL 94 charts
-- ============================================================================

structure TraceStep where
  chart : String
  key : String
  to : String
  deriving Inhabited

def splitTabs (s : String) : List String :=
  s.splitOn "\t"

def parseTraceSteps (content : String) : List TraceStep :=
  content.splitOn "\n"
    |>.filterMap fun raw =>
      let line := raw.trimAscii.toString
      if line.isEmpty then none
      else
        match splitTabs line with
        | chart :: _state :: key :: _idx :: to :: _ =>
          some { chart := chart, key := key, to := to }
        | _ => none

def traceApp (initial : String) : Pronto.App String TraceStep where
  seed := initial
  update := fun _ e => e.to

def checkChartSuite (charts : List (String × ChartSpec)) (traceFiles : List String) : IO (Nat × Nat) := do
  let mut allSteps : List TraceStep := []
  for tf in traceFiles do
    let txt ← IO.FS.readFile tf
    allSteps := allSteps ++ parseTraceSteps txt
  if allSteps.isEmpty then
    throw (IO.userError "Suite 1: no trace steps loaded")

  let mut checkedSteps := 0
  let mut checkedCharts := 0
  let mut missingCharts : List String := []
  let mut firstValidRun : Option (ChartSpec × List TraceStep) := none

  for (nm, spec) in charts do
    let chartSteps := allSteps.filter (fun s => s.chart == nm)
    if chartSteps.isEmpty then
      missingCharts := missingCharts ++ [nm]
    else
      checkedCharts := checkedCharts + 1
      let mut runs : List (List TraceStep) := []
      let mut cur : List TraceStep := []
      for st in chartSteps do
        if st.key == "start" && !cur.isEmpty then
          runs := runs ++ [cur]
          cur := [st]
        else
          cur := cur ++ [st]
      if !cur.isEmpty then
        runs := runs ++ [cur]

      for runSteps in runs do
        if firstValidRun.isNone && runSteps.length ≥ 2 then
          firstValidRun := some (spec, runSteps)
        let app := traceApp spec.initial
        let viols := Pronto.chartViolations (fun _ _ => true) id TraceStep.key spec.arrows
        for i in List.range runSteps.length do
          let v := Pronto.recompute app viols runSteps i
          if !v.isEmpty then
            throw (IO.userError s!"Suite 1 chart violation in {nm} at commit {i} (key={runSteps[i]!.key}, to={runSteps[i]!.to}): {repr v}")
          checkedSteps := checkedSteps + 1

  if !missingCharts.isEmpty then
    throw (IO.userError s!"Suite 1: missing chart traces for {missingCharts.length} charts: {repr missingCharts}")

  -- Negative fault injection exercising `Pronto.detects` and `Pronto.traced` persistence
  match firstValidRun with
  | none => throw (IO.userError "Suite 1: expected at least one run with ≥ 2 steps for fault injection")
  | some (spec, runSteps) =>
    let app := traceApp spec.initial
    let viols := Pronto.chartViolations (fun _ _ => true) id TraceStep.key spec.arrows
    let badIdx := 1
    let mut badRun : List TraceStep := []
    for (st, idx) in runSteps.zip (List.range runSteps.length) do
      if idx == badIdx then
        badRun := badRun ++ [{ st with to := "__ILLEGAL_STATE__" }]
      else
        badRun := badRun ++ [st]
    let vAtBad := Pronto.recompute app viols badRun badIdx
    if vAtBad.isEmpty then
      throw (IO.userError "Suite 1 fault injection failed to detect injected illegal state")
    let extended := badRun ++ [{ chart := spec.name, key := "start", to := spec.initial }]
    let vPersisted := Pronto.recompute app viols extended badIdx
    if vPersisted != vAtBad then
      throw (IO.userError "Suite 1 fault persistence failed: longer ledger altered earlier violation")

  return (checkedCharts, checkedSteps)

-- ============================================================================
-- Suite 2: Queue-independent DBSP view oracle for `du` & `du --watch`
--   Uses real request paths from PRONTO_EFFECT_LOG and checks EVERY `NEXT`
--   intermediate snapshot plus final stdout against `Pronto.integ (Pronto.viewDeltas ...)`.
-- ============================================================================

inductive DuEv where
  | startArgs (args : List String)
  | statOk (path : String) (entry : FsEntry)
  | statErr (path : String)
  | listOk (dir : String) (rows : List FsEntry)
  | listErr (dir : String)
  | nextBarrier
  | other
  deriving Repr

structure DuState where
  roots : List String
  seen : List (String × UInt8 × Nat) -- (path, kind, size)
  deriving Repr

def joinChildPath (dir name : String) : String :=
  dir ++ "/" ++ name

def removeSubtree (seen : List (String × UInt8 × Nat)) (path : String) : List (String × UInt8 × Nat) :=
  let below := path ++ "/"
  seen.filter (fun (p, _, _) => p != path && !p.startsWith below)

def upsertSeen (seen : List (String × UInt8 × Nat)) (path : String) (kind : UInt8) (size : Nat) :
    List (String × UInt8 × Nat) :=
  (seen.filter (fun (p, _, _) => p != path)) ++ [(path, kind, size)]

def lookupSeen? (seen : List (String × UInt8 × Nat)) (path : String) : Option (UInt8 × Nat) :=
  seen.find? (fun (p, _, _) => p == path) |>.map (fun (_, k, sz) => (k, sz))

def directChildren (seen : List (String × UInt8 × Nat)) (dir : String) : List String :=
  let below := dir ++ "/"
  seen.filterMap fun (p, _, _) =>
    if p.startsWith below then
      let rest := p.drop below.length |>.toString
      if !rest.contains '/' then some p else none
    else none

def duObserve (s : DuState) (path : String) (kind : UInt8) (rawSize : Nat) : DuState :=
  let sz := if kind == KIND_DIR then 0 else rawSize
  match lookupSeen? s.seen path with
  | none =>
    { s with seen := upsertSeen s.seen path kind sz }
  | some (k, _) =>
    if k != kind then
      let s1 := { s with seen := removeSubtree s.seen path }
      { s1 with seen := upsertSeen s1.seen path kind sz }
    else
      { s with seen := upsertSeen s.seen path kind sz }

def trimTrailingSlash (a : String) : String :=
  if a.length > 1 && a.endsWith "/" then (a.dropEnd 1).toString else a

def duStep (s : DuState) (ev : DuEv) : DuState :=
  match ev with
  | .startArgs argv =>
    let rec parseArgs (xs : List String) (roots : List String) : List String :=
      match xs with
      | [] => roots
      | a :: rest =>
        if a == "-b" || a == "--watch" || (a.startsWith "-" && a.length > 1) then
          parseArgs rest roots
        else
          parseArgs rest (roots ++ [trimTrailingSlash a])
    let rs := parseArgs argv []
    let roots := if rs.isEmpty then ["."] else rs
    { s with roots := roots }
  | .statOk p e => duObserve s p e.kind e.size
  | .statErr p => { s with seen := removeSubtree s.seen p }
  | .listOk dir rows =>
    if (lookupSeen? s.seen dir).isNone then s
    else
      let names := rows.map (fun r => joinChildPath dir r.name)
      let gone := (directChildren s.seen dir).filter (fun p => !names.contains p)
      let s1 := gone.foldl (fun st p => { st with seen := removeSubtree st.seen p }) s
      rows.foldl (fun st r => duObserve st (joinChildPath dir r.name) r.kind r.size) s1
  | .listErr dir => { s with seen := removeSubtree s.seen dir }
  | .nextBarrier | .other => s

def duApp : Pronto.App DuState DuEv where
  seed := { roots := [], seen := [] }
  update := duStep

def duTotals (s : DuState) : String → Int := fun p =>
  match lookupSeen? s.seen p with
  | some (k, sz) =>
    if k == KIND_DIR then
      let below := p ++ "/"
      s.seen.foldl (fun acc (q, qk, qsz) =>
        if qk != KIND_DIR && q.startsWith below then acc + Int.ofNat qsz else acc
      ) 0
    else if s.roots.contains p then
      Int.ofNat sz
    else 0
  | none => 0

def duTotalsAt (p : String) (s : DuState) : Int :=
  duTotals s p

def nonNegViolation (_ : DuState) (_ : DuEv) (s' : DuState) : List String :=
  s'.seen.filterMap fun (p, _, _) =>
    if duTotals s' p < 0 then some p else none

def parseDuStdoutView (stdout : String) : List (String × Nat) :=
  let stepRow (acc : List (String × Nat)) (line : String) : List (String × Nat) :=
    if line.trimAscii.toString.isEmpty then acc
    else match splitTabs line with
      | n :: p :: _ =>
        let cleaned := acc.filter (fun (k, _) => k != p)
        if n == "-" then cleaned
        else match n.toNat? with
          | some val => cleaned ++ [(p, val)]
          | none => acc
      | _ => acc
  stdout.splitOn "\n" |>.foldl stepRow []

def effectLogToDu (recs : List EffectLogRec) : (List DuEv × List (Nat × String) × String) :=
  Id.run do
    let mut evs : List DuEv := []
    let mut barriers : List (Nat × String) := []
    let mut outAcc := ""
    for r in recs do
      match r with
      | .stdout chunk =>
        outAcc := outAcc ++ chunk
      | .effect req evOp _ _ reqData respData =>
        if evOp == OP_START then
          evs := evs ++ [.startArgs (splitStartArgs respData)]
        else if req == REQ_STAT then
          let p := bytesToStringLossy reqData
          if evOp == OP_ENTRIES then
            match (decodeEntries respData).head? with
            | some e => evs := evs ++ [.statOk p e]
            | none => evs := evs ++ [.other]
          else if evOp == OP_ERROR then
            evs := evs ++ [.statErr p]
          else
            evs := evs ++ [.other]
        else if req == REQ_LIST then
          let dir := bytesToStringLossy reqData
          if evOp == OP_ENTRIES then
            evs := evs ++ [.listOk dir (decodeEntries respData)]
          else if evOp == OP_ERROR then
            evs := evs ++ [.listErr dir]
          else
            evs := evs ++ [.other]
        else if req == REQ_NEXT then
          -- Snapshot right BEFORE consuming EV_CHANGED at this NEXT barrier
          if !evs.isEmpty then
            barriers := barriers ++ [(evs.length, outAcc)]
          evs := evs ++ [.nextBarrier]
        else
          evs := evs ++ [.other]
      | _ => pure ()
    if !evs.isEmpty then
      barriers := barriers ++ [(evs.length, outAcc)]
    return (evs, barriers, outAcc)

def verifyDuBarrier (label : String) (barrierIdx : Nat) (st : DuState)
    (getIntegrated : String → Option Int) (stdoutView : List (String × Nat)) : IO Unit := do
  let leanKeys := st.seen.filterMap fun (p, k, _) =>
    if k == KIND_DIR || st.roots.contains p then some p else none
  for p in leanKeys do
    let gotFold := duTotals st p
    let gotDbsp ← match getIntegrated p with
      | some v => pure v
      | none => throw (IO.userError s!"Suite 2 ({label}@{barrierIdx}): missing integrated value for {p}")
    if gotFold != gotDbsp then
      throw (IO.userError s!"Suite 2 ({label}@{barrierIdx}): DBSP integ mismatch on {p}: fold={gotFold} vs integ={gotDbsp}")
    match stdoutView.find? (fun (wp, _) => wp == p) with
    | none =>
      throw (IO.userError s!"Suite 2 ({label}@{barrierIdx}): path {p} missing from du stdout (lean={gotFold})")
    | some (_, wantSz) =>
      if gotDbsp != Int.ofNat wantSz then
        throw (IO.userError s!"Suite 2 ({label}@{barrierIdx}): total mismatch on {p}: lean_dbsp={gotDbsp} vs stdout={wantSz}")
  for (wp, wantSz) in stdoutView do
    if !leanKeys.contains wp then
      throw (IO.userError s!"Suite 2 ({label}@{barrierIdx}): extra path {wp}={wantSz} in du stdout absent from Lean model")

def checkDuSuite (scenarios : List (String × String × String × Bool)) : IO (Nat × Nat) := do
  let mut checked := 0
  let mut totalBarriers := 0
  for (label, effPath, expectedStdout, isWatch) in scenarios do
    let recs ← readEffectLogIO effPath
    let (evs, barriers, loggedStdout) := effectLogToDu recs
    if evs.isEmpty then
      throw (IO.userError s!"Suite 2 ({label}): empty du effect log")
    if loggedStdout != expectedStdout then
      throw (IO.userError s!"Suite 2 ({label}): effect-log stdout drifted from process stdout")
    if isWatch && barriers.length < 2 then
      throw (IO.userError s!"Suite 2 ({label}): expected intermediate NEXT barriers for watch mode, got {barriers.length}")

    let allStates := Pronto.states duApp evs
    for i in List.range evs.length do
      let v2 := Pronto.recompute duApp nonNegViolation evs i
      if !v2.isEmpty then
        throw (IO.userError s!"Suite 2 ({label}): negative total at commit {i}")

    let mut allKeys : List String := []
    for st in allStates do
      for (p, k, _) in st.seen do
        if (k == KIND_DIR || st.roots.contains p) && !allKeys.contains p then
          allKeys := allKeys ++ [p]

    -- Precompute per-key DBSP streams once ($O(N)$ per key) so we can query every barrier!
    let mut integTable : List (String × List Int) := []
    for p in allKeys do
      let deltas := Pronto.viewDeltas duApp (duTotalsAt p) evs
      let integratedList := Pronto.integ (duTotalsAt p duApp.seed) deltas
      if integratedList.any (fun v => v < 0) then
        throw (IO.userError s!"Suite 2 ({label}): negative integrated total on {p}")
      if !evs.isEmpty then
        let sampleViol := Pronto.incShown duApp (duTotalsAt p) (fun v => if v < 0 then [p] else []) evs (evs.length - 1)
        if !sampleViol.isEmpty then
          throw (IO.userError s!"Suite 2 ({label}): incShown violation on {p}")
      integTable := integTable ++ [(p, integratedList)]

    for ((evCount, rawStdout), bIdx) in barriers.zip (List.range barriers.length) do
      let idx := evCount - 1
      let st ← match allStates[idx]? with
        | some s => pure s
        | none => throw (IO.userError s!"Suite 2 ({label}): barrier idx {idx} out of range")
      let viewAtBarrier := parseDuStdoutView rawStdout
      let lookupDbsp (p : String) : Option Int :=
        (integTable.find? (fun (k, _) => k == p)).bind (fun (_, xs) => xs[idx]?)
      verifyDuBarrier label bIdx st lookupDbsp viewAtBarrier
      totalBarriers := totalBarriers + 1

    checked := checked + 1
  return (checked, totalBarriers)

-- ============================================================================
-- Suite 3: Real-key `Pronto.Admitted`, deepest-first, `--resume` & reference plans
-- ============================================================================

def freshBool [DecidableEq K] (req out : E → Option K) (a : List E) (e : E) : Bool :=
  match out e with
  | none => true
  | some k => (a.any (fun x => decide (req x = some k))) && !(a.any (fun x => decide (out x = some k)))

theorem freshBool_sound [DecidableEq K] (req out : E → Option K) (a : List E) (e : E)
    (h : freshBool req out a e = true) : Pronto.Fresh req out a e := by
  intro k hk
  unfold freshBool at h
  rw [hk] at h
  simp only [Bool.and_eq_true, Bool.not_eq_true', List.any_eq_true, List.any_eq_false,
    decide_eq_true_eq] at h
  exact ⟨h.1, fun ⟨x, hx, ho⟩ => h.2 x hx ho⟩

def checkAdmittedFrom [DecidableEq K] (req out : E → Option K) : List E → List E → Bool
  | _, [] => true
  | pref, e :: rest => freshBool req out pref e && checkAdmittedFrom req out (pref ++ [e]) rest

theorem checkAdmittedFrom_sound [DecidableEq K] (req out : E → Option K) :
    ∀ (a : List E) (e : E) (b pref : List E),
      checkAdmittedFrom req out pref (a ++ e :: b) = true →
      Pronto.Fresh req out (pref ++ a) e
  | [], e, b, pref, h => by
    simp only [List.nil_append, checkAdmittedFrom, Bool.and_eq_true] at h
    simpa using freshBool_sound req out pref e h.1
  | x :: a', e, b, pref, h => by
    simp only [List.cons_append, checkAdmittedFrom, Bool.and_eq_true] at h
    have ih := checkAdmittedFrom_sound req out a' e b (pref ++ [x]) h.2
    simpa [List.append_assoc] using ih

def checkAdmitted [DecidableEq K] (req out : E → Option K) (ℓ : List E) : Bool :=
  checkAdmittedFrom req out [] ℓ

theorem checkAdmitted_sound [DecidableEq K] (req out : E → Option K) (ℓ : List E)
    (h : checkAdmitted req out ℓ = true) : Pronto.Admitted req out ℓ := by
  intro a e b hl
  rw [hl] at h
  have := checkAdmittedFrom_sound req out a e b [] h
  simpa using this

inductive EffectEv where
  | request (k : String)
  | outcome (k : String)
  | other
  deriving Repr, DecidableEq

def effReq : EffectEv → Option String
  | .request k => some k
  | _ => none

def effOut : EffectEv → Option String
  | .outcome k => some k
  | _ => none

def doneStatus? (evOp : UInt8) (resp : ByteArray) : Option UInt8 :=
  if evOp == OP_DONE && resp.size ≥ 1 then some (resp.get! 0) else none

def doneMsg (resp : ByteArray) : String :=
  if resp.size ≥ 1 then bytesToStringLossy (resp.extract 1 resp.size) else ""

def preconditionRefusalViolations (_ : Unit) (r : EffectLogRec) (_ : Unit) : List String :=
  match r with
  | .effect _ evOp _ _ _ resp =>
    if evOp == OP_ERROR then
      let msg := bytesToStringLossy resp
      if msg.contains "changed since it was observed" then [msg] else []
    else if evOp == OP_DONE && resp.size ≥ 2 && resp.get! 0 != 0 then
      let msg := doneMsg resp
      if msg.contains "changed since it was observed" then [msg] else []
    else []
  | _ => []

def decodeUnlinkPath? (reqData : ByteArray) : Option String :=
  if reqData.size ≥ 17 then some (bytesToStringLossy (reqData.extract 17 reqData.size)) else none

def decodeMkdirPath? (reqData : ByteArray) : Option String :=
  if reqData.size ≥ 4 then some (bytesToStringLossy (reqData.extract 4 reqData.size)) else none

def decodeCommitTemp? (reqData : ByteArray) : Option (Nat × String × String) :=
  if reqData.size ≥ 24 then
    let h := readU32LE reqData 0
    let dstLen := readU16LE reqData 22
    if 24 + dstLen ≤ reqData.size then
      let dst := bytesToStringLossy (reqData.extract 24 (24 + dstLen))
      let src := bytesToStringLossy (reqData.extract (24 + dstLen) reqData.size)
      some (h, dst, src)
    else none
  else none

def decodeRename? (reqData : ByteArray) : Option (String × String) :=
  if reqData.size ≥ 20 then
    let srcLen := readU16LE reqData 18
    if 20 + srcLen ≤ reqData.size then
      let src := bytesToStringLossy (reqData.extract 20 (20 + srcLen))
      let dst := bytesToStringLossy (reqData.extract (20 + srcLen) reqData.size)
      some (src, dst)
    else none
  else none

def checkDeepestFirst (paths : List String) : Bool :=
  let rec go (xs : List String) : Bool :=
    match xs with
    | [] => true
    | p :: rest =>
      !(rest.any (fun later => later.startsWith (p ++ "/"))) && go rest
  go paths

def rewritePrefix (srcRoot dstRoot p : String) : Option String :=
  if p == srcRoot then some dstRoot
  else if p.startsWith (srcRoot ++ "/") then
    let suf := p.drop srcRoot.length |>.toString
    some (dstRoot ++ suf)
  else none

def takeUpToFirstReq (reqKind : UInt8) (recs : List EffectLogRec) : List EffectLogRec :=
  let rec go (xs acc : List EffectLogRec) : List EffectLogRec :=
    match xs with
    | [] => acc
    | r :: rest =>
      match r with
      | .effect req _ _ _ _ _ =>
        if req == reqKind then acc ++ [r] else go rest (acc ++ [r])
      | _ => go rest (acc ++ [r])
  go recs []

def collectObservedAndExit (recs : List EffectLogRec) : (List (String × UInt8) × Option UInt8) :=
  Id.run do
    let mut obs : List (String × UInt8) := []
    let mut exitCode : Option UInt8 := none
    let recordObs (cur : List (String × UInt8)) (p : String) (k : UInt8) : List (String × UInt8) :=
      if cur.any (fun (q, _) => q == p) then cur else cur ++ [(p, k)]
    for r in recs do
      match r with
      | .exit c => exitCode := some c
      | .effect req evOp _ _ reqData respData =>
        if (req == REQ_STAT || req == REQ_STAT_FOLLOW) && evOp == OP_ENTRIES then
          let p := bytesToStringLossy reqData
          match (decodeEntries respData).head? with
          | some e => obs := recordObs obs p e.kind
          | none => pure ()
        else if req == REQ_LIST && evOp == OP_ENTRIES then
          let dir := bytesToStringLossy reqData
          for e in decodeEntries respData do
            obs := recordObs obs (joinChildPath dir e.name) e.kind
      | _ => pure ()
    return (obs, exitCode)

structure EffScenario where
  label : String
  kind : String -- "rm" | "rm_hold" | "cp" | "cp_resume" | "mv_exdev" | "mv_resume"
  logs : List String
  exitCode : Int
  srcRoot : String
  dstRoot : String

def runEffectFaultInjection : IO Unit := do
  -- 1. Duplicate outcome must be rejected by `checkAdmitted`
  let dup := checkAdmitted effReq effOut [.request "unlink:a", .outcome "unlink:a", .outcome "unlink:a"]
  if dup then
    throw (IO.userError "Suite 3 fault injection failed: checkAdmitted accepted duplicate outcome")
  -- 2. Unrequested outcome must be rejected by `checkAdmitted`
  let ghost := checkAdmitted effReq effOut [.outcome "commit:ghost"]
  if ghost then
    throw (IO.userError "Suite 3 fault injection failed: checkAdmitted accepted unrequested outcome")
  -- 3. Re-requesting and double-settling an already-settled key must be rejected
  let dbl := checkAdmitted effReq effOut [.request "k", .outcome "k", .request "k", .outcome "k"]
  if dbl then
    throw (IO.userError "Suite 3 fault injection failed: checkAdmitted accepted double outcome on same key")

def verifyRmScenario (sc : EffScenario) (expectHold : Bool) : IO Unit := do
  let logPath ← match sc.logs.head? with
    | some p => pure p
    | none => throw (IO.userError s!"Suite 3 ({sc.label}): missing effect log")
  let recs ← readEffectLogIO logPath
  let (observed, loggedExit) := collectObservedAndExit recs
  if loggedExit != some (Int.toNat sc.exitCode).toUInt8 then
    throw (IO.userError s!"Suite 3 ({sc.label}): logged exit {repr loggedExit} != {sc.exitCode}")

  -- Construct ledger for Pronto.Admitted WITHOUT synthesizing fake keys:
  -- requests are emitted ONLY for paths genuinely observed via STAT/LIST,
  -- outcomes are emitted for each live REQ_UNLINK target path.
  let mut effs : List EffectEv := []
  let mut liveUnlinks : List (String × UInt8) := []
  let mut liveKeys : List String := []
  let mut seenObs : List String := []

  for r in recs do
    match r with
    | .effect req evOp live _ reqData respData =>
      if (req == REQ_STAT || req == REQ_STAT_FOLLOW) && evOp == OP_ENTRIES then
        let p := bytesToStringLossy reqData
        if !seenObs.contains p then
          seenObs := seenObs ++ [p]
          effs := effs ++ [.request ("unlink:" ++ p)]
      else if req == REQ_LIST && evOp == OP_ENTRIES then
        let dir := bytesToStringLossy reqData
        for e in decodeEntries respData do
          let cp := joinChildPath dir e.name
          if !seenObs.contains cp then
            seenObs := seenObs ++ [cp]
            effs := effs ++ [.request ("unlink:" ++ cp)]
      else if req == REQ_UNLINK && live == 1 then
        let up ← match decodeUnlinkPath? reqData with
          | some p => pure p
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed UNLINK request")
        let st := (doneStatus? evOp respData).getD 255
        let k := "unlink:" ++ up
        effs := effs ++ [.outcome k]
        liveUnlinks := liveUnlinks ++ [(up, st)]
        liveKeys := liveKeys ++ [k]
      else
        effs := effs ++ [.other]
    | _ => pure ()

  if !checkAdmitted effReq effOut effs then
    throw (IO.userError s!"Suite 3 ({sc.label}): checkAdmitted failed over real observed/unlink keys!")
  let w := Pronto.world liveKeys
  for k in liveKeys do
    if w.count k > 1 then
      throw (IO.userError s!"Suite 3 ({sc.label}): duplicate unlink key {k} in Pronto.world")

  let unlinkedPaths := liveUnlinks.map Prod.fst
  if !checkDeepestFirst unlinkedPaths then
    throw (IO.userError s!"Suite 3 ({sc.label}): unlink order violated deepest-first invariant: {repr unlinkedPaths}")

  -- Precondition refusal check via `Pronto.recompute`
  let dummyApp : Pronto.App Unit EffectLogRec := { seed := (), update := fun _ _ => () }
  let mut refusalIndices : List Nat := []
  for i in List.range recs.length do
    let v := Pronto.recompute dummyApp preconditionRefusalViolations recs i
    if !v.isEmpty then
      refusalIndices := refusalIndices ++ [i]

  if !expectHold then
    if !refusalIndices.isEmpty || sc.exitCode != 0 then
      throw (IO.userError s!"Suite 3 ({sc.label}): unexpected refusal or non-zero exit")
    let okPaths := liveUnlinks.filterMap fun (p, st) => if st == 0 then some p else none
    let obsPaths := observed.map Prod.fst
    for op in obsPaths do
      if !okPaths.contains op then
        throw (IO.userError s!"Suite 3 ({sc.label}): rm reference model expected unlink of observed path {op}")
    if okPaths.length != obsPaths.length then
      throw (IO.userError s!"Suite 3 ({sc.label}): unlink count {okPaths.length} != observed {obsPaths.length}")
  else
    if refusalIndices.isEmpty || sc.exitCode != 1 then
      throw (IO.userError s!"Suite 3 ({sc.label}): rm_hold expected changed-file refusal violation & exit 1")
    let failedUnlinks := liveUnlinks.filter (fun (_, st) => st != 0)
    if failedUnlinks.isEmpty then
      throw (IO.userError s!"Suite 3 ({sc.label}): rm_hold expected failed UNLINK status")
    for (fp, _) in failedUnlinks do
      -- Verify no ancestor directory of the refused path was unlinked
      let ancUnlinked := liveUnlinks.any (fun (p, st) => st == 0 && fp.startsWith (p ++ "/"))
      if ancUnlinked then
        throw (IO.userError s!"Suite 3 ({sc.label}): ancestor directory unlinked despite refused child {fp}")

def verifyCpOrResumeScenario (sc : EffScenario) (isResume : Bool) : IO Unit := do
  -- Verify temp handle lifecycle discipline (no double-alloc before commit, no commit on non-temp/closed handle,
  -- and every `(TEMP_CREATE -> COMMIT_TEMP)` lease passes `Pronto.Admitted` under `(h, gen)`).
  let checkRunHandles (tag : String) (runRecs : List EffectLogRec) : IO Unit := do
    let mut active : List (Nat × Nat) := []
    let mut gen : Nat := 0
    let mut hEffs : List EffectEv := []
    for r in runRecs do
      match r with
      | .effect req evOp live _ reqData respData =>
        if req == REQ_TEMP_CREATE && live == 1 && evOp == OP_DONE && respData.size ≥ 5 then
          let h := readU32LE respData 1
          if active.any (fun (ah, _) => ah == h) then
            throw (IO.userError s!"Suite 3 ({sc.label}/{tag}): TEMP_CREATE returned already-active handle {h}")
          gen := gen + 1
          active := active ++ [(h, gen)]
          hEffs := hEffs ++ [.request s!"lease:{h}#{gen}"]
        else if req == REQ_COMMIT_TEMP && live == 1 then
          match decodeCommitTemp? reqData with
          | some (h, _, _) =>
            match active.find? (fun (ah, _) => ah == h) with
            | some (_, hg) =>
              active := active.filter (fun (ah, _) => ah != h)
              hEffs := hEffs ++ [.outcome s!"lease:{h}#{hg}"]
            | none =>
              hEffs := hEffs ++ [.outcome s!"lease:{h}#unallocated"]
          | none =>
            throw (IO.userError s!"Suite 3 ({sc.label}/{tag}): malformed COMMIT_TEMP")
      | _ => pure ()
    if !checkAdmitted effReq effOut hEffs then
      throw (IO.userError s!"Suite 3 ({sc.label}/{tag}): handle Pronto.Admitted failed!")
    if !active.isEmpty then
      throw (IO.userError s!"Suite 3 ({sc.label}/{tag}): leaked uncommitted temp handles {repr active}")

  let recs ← match isResume, sc.logs with
    | false, [p1] => do
      let r1 ← readEffectLogIO p1
      checkRunHandles "live" r1
      pure r1
    | true, [p1, p2] => do
      let r1 ← readEffectLogIO p1
      let r2 ← readEffectLogIO p2
      -- Verify `r2` recalls the pre-crash commit (`live == 0`) without re-executing it live (`live == 1`)!
      let prefix1 := takeUpToFirstReq REQ_COMMIT_TEMP r1
      checkRunHandles "pre-crash" prefix1
      let recalledCommits := r2.filterMap fun r =>
        match r with
        | .effect req _ live _ reqData _ =>
          if req == REQ_COMMIT_TEMP && live == 0 then decodeCommitTemp? reqData else none
        | _ => none
      let liveCommits2 := r2.filterMap fun r =>
        match r with
        | .effect req _ live _ reqData _ =>
          if req == REQ_COMMIT_TEMP && live == 1 then decodeCommitTemp? reqData else none
        | _ => none
      if recalledCommits.isEmpty then
        throw (IO.userError s!"Suite 3 ({sc.label}): resume log missing recalled COMMIT_TEMP (live == 0)")
      for (_, dst, _) in recalledCommits do
        if liveCommits2.any (fun (_, dst2, _) => dst2 == dst) then
          throw (IO.userError s!"Suite 3 ({sc.label}): resume re-executed already-committed dst {dst} live!")
      -- Combine pre-crash trace up to 1st COMMIT_TEMP + live suffix (`live == 1`) of resumed run
      let liveSuffix := r2.filter fun r =>
        match r with
        | .effect _ _ live _ _ _ => live == 1
        | .exit _ => true
        | _ => false
      checkRunHandles "resumed-live" liveSuffix
      pure (prefix1 ++ liveSuffix)
    | _, _ => throw (IO.userError s!"Suite 3 ({sc.label}): unexpected log count for cp scenario")

  if sc.exitCode != 0 then
    throw (IO.userError s!"Suite 3 ({sc.label}): expected exit 0, got {sc.exitCode}")

  let (observed, _) := collectObservedAndExit recs
  let mut pathEffs : List EffectEv := []
  let mut seenObs : List String := []
  let mut liveMkdirs : List String := []
  let mut liveCommits : List (String × String) := [] -- (dst, src)

  for r in recs do
    match r with
    | .effect req evOp live _ reqData respData =>
      if (req == REQ_STAT || req == REQ_STAT_FOLLOW) && evOp == OP_ENTRIES then
        let p := bytesToStringLossy reqData
        if !seenObs.contains p then
          seenObs := seenObs ++ [p]
          match rewritePrefix sc.srcRoot sc.dstRoot p, (decodeEntries respData).head? with
          | some dp, some e =>
            if e.kind == KIND_DIR then
              pathEffs := pathEffs ++ [.request ("mkdir:" ++ dp)]
            else
              pathEffs := pathEffs ++ [.request ("commit:" ++ dp)]
          | _, _ => pure ()
      else if req == REQ_LIST && evOp == OP_ENTRIES then
        let dir := bytesToStringLossy reqData
        for e in decodeEntries respData do
          let sp := joinChildPath dir e.name
          if !seenObs.contains sp then
            seenObs := seenObs ++ [sp]
            match rewritePrefix sc.srcRoot sc.dstRoot sp with
            | some dp =>
              if e.kind == KIND_DIR then
                pathEffs := pathEffs ++ [.request ("mkdir:" ++ dp)]
              else
                pathEffs := pathEffs ++ [.request ("commit:" ++ dp)]
            | none => pure ()
      else if req == REQ_MKDIR && live == 1 then
        let mp ← match decodeMkdirPath? reqData with
          | some p => pure p
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed MKDIR")
        pathEffs := pathEffs ++ [.outcome ("mkdir:" ++ mp)]
        liveMkdirs := liveMkdirs ++ [mp]
      else if req == REQ_COMMIT_TEMP && live == 1 then
        let (_, dst, src) ← match decodeCommitTemp? reqData with
          | some x => pure x
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed COMMIT_TEMP")
        if !seenObs.contains src then
          throw (IO.userError s!"Suite 3 ({sc.label}): COMMIT_TEMP src '{src}' was never observed!")
        pathEffs := pathEffs ++ [.outcome ("commit:" ++ dst)]
        liveCommits := liveCommits ++ [(dst, src)]
      else
        pathEffs := pathEffs ++ [.other]
    | _ => pure ()

  if !checkAdmitted effReq effOut pathEffs then
    throw (IO.userError s!"Suite 3 ({sc.label}): path Pronto.Admitted failed on cp effects!")

  -- Lean pure reference cp tree check
  let mut wantDirs : List String := []
  let mut wantFiles : List (String × String) := []
  for (sp, k) in observed do
    match rewritePrefix sc.srcRoot sc.dstRoot sp with
    | some dp =>
      if k == KIND_DIR then wantDirs := wantDirs ++ [dp]
      else wantFiles := wantFiles ++ [(dp, sp)]
    | none => pure ()
  for d in wantDirs do
    if !liveMkdirs.contains d then
      throw (IO.userError s!"Suite 3 ({sc.label}): missing MKDIR {d} expected by cp reference model")
  for (dp, sp) in wantFiles do
    if !liveCommits.contains (dp, sp) then
      throw (IO.userError s!"Suite 3 ({sc.label}): missing COMMIT_TEMP ({sp} -> {dp}) expected by cp reference model")

def verifyMvExdevScenario (sc : EffScenario) : IO Unit := do
  let logPath ← match sc.logs.head? with
    | some p => pure p
    | none => throw (IO.userError s!"Suite 3 ({sc.label}): missing mv_exdev log")
  let recs ← readEffectLogIO logPath
  if sc.exitCode != 0 then
    throw (IO.userError s!"Suite 3 ({sc.label}): expected exit 0")
  let (observed, _) := collectObservedAndExit recs
  let mut effs : List EffectEv := []
  let mut seenObs : List String := []
  let mut liveUnlinks : List String := []
  let mut liveCommits : List (String × String) := []
  let mut fileUnlinkAfterCommitOk := true

  for r in recs do
    match r with
    | .effect req evOp live _ reqData respData =>
      if (req == REQ_STAT || req == REQ_STAT_FOLLOW) && evOp == OP_ENTRIES then
        let sp := bytesToStringLossy reqData
        if !seenObs.contains sp then
          seenObs := seenObs ++ [sp]
          effs := effs ++ [.request ("unlink:" ++ sp)]
          match rewritePrefix sc.srcRoot sc.dstRoot sp, (decodeEntries respData).head? with
          | some dp, some e =>
            if e.kind == KIND_DIR then
              effs := effs ++ [.request ("mkdir:" ++ dp)]
            else
              effs := effs ++ [.request ("commit:" ++ dp)]
          | _, _ => pure ()
      else if req == REQ_LIST && evOp == OP_ENTRIES then
        let dir := bytesToStringLossy reqData
        for e in decodeEntries respData do
          let sp := joinChildPath dir e.name
          if !seenObs.contains sp then
            seenObs := seenObs ++ [sp]
            effs := effs ++ [.request ("unlink:" ++ sp)]
            match rewritePrefix sc.srcRoot sc.dstRoot sp with
            | some dp =>
              if e.kind == KIND_DIR then
                effs := effs ++ [.request ("mkdir:" ++ dp)]
              else
                effs := effs ++ [.request ("commit:" ++ dp)]
            | none => pure ()
      else if req == REQ_MKDIR && live == 1 then
        let mp ← match decodeMkdirPath? reqData with
          | some p => pure p
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed MKDIR")
        effs := effs ++ [.outcome ("mkdir:" ++ mp)]
      else if req == REQ_COMMIT_TEMP && live == 1 then
        let (_, dst, src) ← match decodeCommitTemp? reqData with
          | some x => pure x
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed COMMIT_TEMP")
        effs := effs ++ [.outcome ("commit:" ++ dst)]
        liveCommits := liveCommits ++ [(dst, src)]
      else if req == REQ_UNLINK && live == 1 then
        let up ← match decodeUnlinkPath? reqData with
          | some p => pure p
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed UNLINK")
        let isDir := reqData.get! 0 == KIND_DIR
        if !isDir && !liveCommits.any (fun (_, src) => src == up) then
          fileUnlinkAfterCommitOk := false
        effs := effs ++ [.outcome ("unlink:" ++ up)]
        liveUnlinks := liveUnlinks ++ [up]
      else pure ()
    | _ => pure ()

  if !checkAdmitted effReq effOut effs then
    throw (IO.userError s!"Suite 3 ({sc.label}): Pronto.Admitted failed on mv_exdev")
  if !fileUnlinkAfterCommitOk then
    throw (IO.userError s!"Suite 3 ({sc.label}): mv --exdev unlinked a file before COMMIT_TEMP completed")
  if !checkDeepestFirst liveUnlinks then
    throw (IO.userError s!"Suite 3 ({sc.label}): mv --exdev unlinks were not deepest-first")
  for (sp, k) in observed do
    if !liveUnlinks.contains sp then
      throw (IO.userError s!"Suite 3 ({sc.label}): mv --exdev missed unlinking {sp}")
    if k != KIND_DIR then
      match rewritePrefix sc.srcRoot sc.dstRoot sp with
      | some dp =>
        if !liveCommits.contains (dp, sp) then
          throw (IO.userError s!"Suite 3 ({sc.label}): mv --exdev missed copying {sp} -> {dp}")
      | none => pure ()

def verifyMvResumeScenario (sc : EffScenario) : IO Unit := do
  let (r1, r2) ← match sc.logs with
    | [p1, p2] => do
      let a ← readEffectLogIO p1
      let b ← readEffectLogIO p2
      pure (a, b)
    | _ => throw (IO.userError s!"Suite 3 ({sc.label}): expected 2 logs for mv_resume")
  let prefix1 := takeUpToFirstReq REQ_RENAME r1
  let recalledRenames := r2.filterMap fun r =>
    match r with
    | .effect req _ live _ reqData _ =>
      if req == REQ_RENAME && live == 0 then decodeRename? reqData else none
    | _ => none
  let liveRenames2 := r2.filterMap fun r =>
    match r with
    | .effect req _ live _ reqData _ =>
      if req == REQ_RENAME && live == 1 then decodeRename? reqData else none
    | _ => none
  if recalledRenames.isEmpty || liveRenames2.isEmpty then
    throw (IO.userError s!"Suite 3 ({sc.label}): expected recalled prefix RENAME and live suffix RENAME")
  for (src, _) in recalledRenames do
    if liveRenames2.any (fun (s2, _) => s2 == src) then
      throw (IO.userError s!"Suite 3 ({sc.label}): mv --resume re-executed already-renamed src {src}!")

  let combined := prefix1 ++ (r2.filter fun r =>
    match r with
    | .effect _ _ live _ _ _ => live == 1
    | .exit _ => true
    | _ => false)
  let mut effs : List EffectEv := []
  let mut seenObs : List String := []
  let mut liveRenames : List String := []
  for r in combined do
    match r with
    | .effect req evOp live _ reqData _ =>
      if (req == REQ_STAT || req == REQ_STAT_FOLLOW) && evOp == OP_ENTRIES then
        let sp := bytesToStringLossy reqData
        if !seenObs.contains sp then
          seenObs := seenObs ++ [sp]
          effs := effs ++ [.request ("rename:" ++ sp)]
      else if req == REQ_RENAME && live == 1 then
        let (src, _) ← match decodeRename? reqData with
          | some x => pure x
          | none => throw (IO.userError s!"Suite 3 ({sc.label}): malformed RENAME")
        effs := effs ++ [.outcome ("rename:" ++ src)]
        liveRenames := liveRenames ++ [src]
      else pure ()
    | _ => pure ()
  if !checkAdmitted effReq effOut effs then
    throw (IO.userError s!"Suite 3 ({sc.label}): Pronto.Admitted failed across mv --resume crash recovery!")
  if liveRenames.length < 2 then
    throw (IO.userError s!"Suite 3 ({sc.label}): expected ≥ 2 unique renamed sources across mv --resume")

def checkEffectsSuite (items : List EffScenario) : IO Nat := do
  runEffectFaultInjection
  let mut checked := 0
  for sc in items do
    if sc.kind == "rm" then
      verifyRmScenario sc false
    else if sc.kind == "rm_hold" then
      verifyRmScenario sc true
    else if sc.kind == "cp" then
      verifyCpOrResumeScenario sc false
    else if sc.kind == "cp_resume" then
      verifyCpOrResumeScenario sc true
    else if sc.kind == "mv_exdev" then
      verifyMvExdevScenario sc
    else if sc.kind == "mv_resume" then
      verifyMvResumeScenario sc
    else
      throw (IO.userError s!"Suite 3 ({sc.label}): unknown kind '{sc.kind}'")
    checked := checked + 1
  return checked

-- ============================================================================
-- Suite 4: Newtonian Clock & Full Timer Table (`ARM_TIMER`/`CANCEL_TIMERS`/`EV_TICK`)
-- ============================================================================

structure TimerEntry where
  owner : UInt8
  name : String
  armedAtMs : Int
  delayMs : Nat
  seq : Nat
  deriving Repr, BEq

structure TimeState where
  prevMonoNs : Nat
  watchSecs : List Int
  ticksFired : List String
  activeTimers : List TimerEntry
  nextSeq : Nat
  deriving Repr

inductive TimeEv where
  | armTimer (owner : UInt8) (nowMs : Int) (delayMs : Nat) (name : String)
  | cancelTimers (owner : UInt8)
  | clockSample (rtNs : Int) (monoNs : Nat)
  | tick (nowMs : Int) (dueAtMs : Int) (monoNs : Nat) (delayName : String)
  | other
  deriving Repr

def findActiveTimer? (timers : List TimerEntry) (name : String) : Option TimerEntry :=
  timers.find? (fun t => t.name == name)

def timeStep (s : TimeState) (e : TimeEv) : TimeState :=
  match e with
  | .armTimer owner nowMs delayMs name =>
    let filtered := s.activeTimers.filter (fun t => !(t.owner == owner && t.name == name))
    let entry : TimerEntry := { owner := owner, name := name, armedAtMs := nowMs, delayMs := delayMs, seq := s.nextSeq }
    { s with activeTimers := filtered ++ [entry], nextSeq := s.nextSeq + 1 }
  | .cancelTimers owner =>
    let remaining := s.activeTimers.filter (fun t => !(owner.toNat == 255 || t.owner == owner))
    { s with activeTimers := remaining }
  | .clockSample rtNs mn =>
    { s with prevMonoNs := mn, watchSecs := s.watchSecs ++ [rtNs / 1000000000] }
  | .tick _ _ mn d =>
    let remaining := s.activeTimers.filter (fun t => t.name != d)
    { s with prevMonoNs := mn, ticksFired := s.ticksFired ++ [d], activeTimers := remaining }
  | .other => s

def timeApp : Pronto.App TimeState TimeEv where
  seed := { prevMonoNs := 0, watchSecs := [], ticksFired := [], activeTimers := [], nextSeq := 0 }
  update := timeStep

def timeViolations (s : TimeState) (e : TimeEv) (_ : TimeState) : List String :=
  match e with
  | .clockSample _ mn =>
    if mn < s.prevMonoNs then [s!"mono decreased: {mn} < {s.prevMonoNs}"] else []
  | .tick nowMs dueAtMs mn delayName => Id.run do
    let mut errs : List String := []
    if mn < s.prevMonoNs then
      errs := errs ++ [s!"tick mono decreased: {mn} < {s.prevMonoNs}"]
    match findActiveTimer? s.activeTimers delayName with
    | none =>
      errs := errs ++ [s!"tick '{delayName}' fired with no matching active timer (cancelled or never armed)"]
    | some tm =>
      let expectDue := tm.armedAtMs + Int.ofNat tm.delayMs
      -- Check dueAtMs == armedAtMs + delayMs (when delay is bounded; 0-duration infinity cap is ignored)
      if tm.delayMs < 1000000000000 && dueAtMs != expectDue then
        errs := errs ++ [s!"tick '{delayName}' dueAtMs={dueAtMs} != armedAtMs({tm.armedAtMs})+delayMs({tm.delayMs})"]
      if nowMs < dueAtMs then
        errs := errs ++ [s!"tick '{delayName}' fired early: nowMs={nowMs} < dueAtMs={dueAtMs}"]
    return errs
  | .armTimer _ _ _ _ | .cancelTimers _ | .other => []

def effectLogToTimeEvents (recs : List EffectLogRec) : List TimeEv :=
  recs.filterMap fun r =>
    match r with
    | .armTimer owner nowMs delayMs nm => some (.armTimer owner nowMs delayMs nm)
    | .cancelTimers owner _ => some (.cancelTimers owner)
    | .effect req evOp _ nowMs _ resp =>
      if req == REQ_CLOCK && evOp == OP_DONE && resp.size ≥ 17 then
        let rt := readI64LE resp 1
        let mn := readU64LE resp 9
        some (.clockSample rt mn)
      else if evOp == OP_TICK && resp.size ≥ 16 then
        let due := readI64LE resp 0
        let mn := readU64LE resp 8
        let delay := bytesToStringLossy (resp.extract 16 resp.size)
        some (.tick nowMs due mn delay)
      else none
    | _ => none

def timeEventsToAdmitted (evs : List TimeEv) : List EffectEv :=
  let rec go (xs : List TimeEv) (active : List (UInt8 × String × Nat)) (seq : Nat) (acc : List EffectEv) : List EffectEv :=
    match xs with
    | [] => acc
    | e :: rest =>
      match e with
      | .armTimer owner _ _ nm =>
        let active' := active.filter (fun (o, n, _) => !(o == owner && n == nm)) ++ [(owner, nm, seq)]
        go rest active' (seq + 1) (acc ++ [.request ("timer:" ++ nm ++ "#" ++ toString seq)])
      | .cancelTimers owner =>
        let active' := active.filter (fun (o, _, _) => !(owner.toNat == 255 || o == owner))
        go rest active' seq acc
      | .tick _ _ _ nm =>
        match active.find? (fun (_, n, _) => n == nm) with
        | some (_, _, tseq) =>
          let active' := active.filter (fun (_, n, s) => !(n == nm && s == tseq))
          go rest active' seq (acc ++ [.outcome ("timer:" ++ nm ++ "#" ++ toString tseq)])
        | none =>
          -- Unarmed / cancelled timer outcome will reliably fail `checkAdmitted`!
          go rest active seq (acc ++ [.outcome ("timer:" ++ nm ++ "#unarmed")])
      | _ => go rest active seq acc
  go evs [] 0 []

def runTimeFaultInjection : IO Unit := do
  -- 1. Early tick fault: armed at 1000ms for 5000ms, fired at 2000ms < 6000ms
  let earlyEvs : List TimeEv := [
    .armTimer 0 1000 5000 "wait",
    .tick 2000 6000 100 "wait",
  ]
  let vEarly := Pronto.recompute timeApp timeViolations earlyEvs 1
  if vEarly.isEmpty then
    throw (IO.userError "Suite 4 fault injection failed: early tick went undetected")
  -- 2. Cancelled timer tick fault: armed, cancelled, then tick fired
  let cancelEvs : List TimeEv := [
    .armTimer 0 1000 5000 "deadline",
    .cancelTimers 0,
    .tick 6000 6000 100 "deadline",
  ]
  let vCancel := Pronto.recompute timeApp timeViolations cancelEvs 2
  if vCancel.isEmpty then
    throw (IO.userError "Suite 4 fault injection failed: tick after CANCEL_TIMERS went undetected")

def checkTimeSuite (items : List (String × String × Int × String × Option String)) : IO Nat := do
  runTimeFaultInjection
  let mut checked := 0
  for (label, effPath, exitCode, stdoutText, expectedTick?) in items do
    let recs ← readEffectLogIO effPath
    let evs := effectLogToTimeEvents recs
    for i in List.range evs.length do
      let v := Pronto.recompute timeApp timeViolations evs i
      if !v.isEmpty then
        throw (IO.userError s!"Suite 4 ({label}): timer/clock violation at {i}: {repr v}")
    let timerEffs := timeEventsToAdmitted evs
    if !checkAdmitted effReq effOut timerEffs then
      throw (IO.userError s!"Suite 4 ({label}): timer keys failed Pronto.Admitted!")
    let final := Pronto.fold timeApp evs
    match expectedTick? with
    | some wantDelay =>
      if !final.ticksFired.contains wantDelay then
        throw (IO.userError s!"Suite 4 ({label}): expected tick '{wantDelay}', got {repr final.ticksFired}")
      if label.startsWith "timeout_expire" && exitCode != 124 then
        throw (IO.userError s!"Suite 4 ({label}): expected exit 124 on deadline tick, got {exitCode}")
    | none =>
      if final.ticksFired.contains "deadline" then
        throw (IO.userError s!"Suite 4 ({label}): unexpected deadline tick fired")
    if label == "watch" then
      let wantSecs := (stdoutText.splitOn "\n").filterMap (fun ln => ln.trimAscii.toString.toInt?)
      if wantSecs.isEmpty || final.watchSecs != wantSecs then
        throw (IO.userError s!"Suite 4 ({label}): clock fold {repr final.watchSecs} != stdout {repr wantSecs}")
    checked := checked + 1
  return checked

-- ============================================================================
-- Suite 5: All-branches `always` DAG rank & `Pronto.settles` soundness
-- ============================================================================

def checkAllEdgesDecrease [DecidableEq S] (rank : S → Nat) (edges : List (S × S)) : Bool :=
  edges.all (fun (u, v) => decide (rank v < rank u))

theorem checkAllEdgesDecrease_sound [DecidableEq S] (rank : S → Nat) (edges : List (S × S))
    (h : checkAllEdgesDecrease rank edges = true) :
    ∀ u v, (u, v) ∈ edges → rank v < rank u := by
  intro u v huv
  unfold checkAllEdgesDecrease at h
  rw [List.all_eq_true] at h
  exact of_decide_eq_true (h (u, v) huv)

/-- Connects our executable all-branches DAG check directly to `Pronto.settles`:
any `always` selector `step` whose steps stay in `edges` settles within `rank s` steps. -/
theorem allBranches_settle [DecidableEq S] (step : S → Option S) (rank : S → Nat)
    (edges : List (S × S))
    (hreach : ∀ s s', step s = some s' → (s, s') ∈ edges)
    (hdec : checkAllEdgesDecrease rank edges = true) :
    ∀ (n : Nat) (s : S), rank s ≤ n → ¬ Pronto.Exhausted step n s :=
  Pronto.settles step rank (fun s s' hs =>
    checkAllEdgesDecrease_sound rank edges hdec s s' (hreach s s' hs))

/-- Lexicographic rank theorem connecting audited one-shot guarded variant edges
(`rem` strictly decreases) + residual DAG (`dagRank` strictly decreases) directly to `Pronto.settles`. -/
theorem guardedCycle_settles [DecidableEq S]
    (step : (S × Nat) → Option (S × Nat))
    (dagRank : S → Nat) (M : Nat)
    (hM : ∀ s, dagRank s < M)
    (dagEdges backEdges : List (S × S))
    (hstep : ∀ s rem s' rem', step (s, rem) = some (s', rem') →
      ((s, s') ∈ dagEdges ∧ rem' = rem) ∨ ((s, s') ∈ backEdges ∧ rem' < rem))
    (hdec : checkAllEdgesDecrease dagRank dagEdges = true) :
    ∀ (n : Nat) (st : S × Nat), st.2 * M + dagRank st.1 ≤ n →
      ¬ Pronto.Exhausted step n st := by
  apply Pronto.settles step (fun st => st.2 * M + dagRank st.1)
  intro ⟨s, rem⟩ ⟨s', rem'⟩ hs
  rcases hstep s rem s' rem' hs with ⟨hdag, rfl⟩ | ⟨_, hlt⟩
  · have hlt := checkAllEdgesDecrease_sound dagRank dagEdges hdec s s' hdag
    exact Nat.add_lt_add_left hlt (rem' * M)
  · dsimp only
    have h1 : dagRank s' < M := hM s'
    have h2 : rem' + 1 ≤ rem := hlt
    have h3 : (rem' + 1) * M ≤ rem * M := Nat.mul_le_mul_right M h2
    rw [Nat.add_mul, Nat.one_mul] at h3
    omega

def auditedVariantEdges : List (String × String × String × String) := [
  ("cp", "deciding", "unplanned", "planning"),
  ("du", "deciding", "unreported", "reporting"),
  ("ls", "deciding", "to_print", "printing"),
  ("mv", "deciding", "unplanned", "planning"),
  ("rm", "deciding", "unplanned", "planning"),
]

def lookupRank (ranks : List (String × Nat)) (s : String) : Nat :=
  (ranks.find? (fun (k, _) => k == s)).map Prod.snd |>.getD 0

def computeDagRanks (states : List String) (edges : List (String × String)) : List (String × Nat) :=
  let init := states.map (fun s => (s, 0))
  let rounds := states.length + 1
  let rec pass (cur : List (String × Nat)) (fuel : Nat) : List (String × Nat) :=
    match fuel with
    | 0 => cur
    | f + 1 =>
      let next := states.map fun u =>
        let r0 := lookupRank cur u
        let outs := edges.filter (fun (src, _) => src == u) |>.map Prod.snd
        let r1 := outs.foldl (fun best v => Nat.max best (lookupRank cur v + 1)) r0
        (u, r1)
      pass next f
  pass init rounds

def checkQuiescenceSuite (charts : List (String × ChartSpec)) (traceFiles : List String) :
    IO (Nat × Nat × Nat × Nat) := do
  let mut maxRank := 0
  let mut pureDagCharts := 0
  let mut auditedCharts := 0

  for (nm, spec) in charts do
    let wantAudited := auditedVariantEdges.filter (fun (c, _, _, _) => c == nm)
    for (_, src, guard, tgt) in wantAudited do
      if !spec.alwaysEdges.any (fun (s, g?, t) => s == src && g? == some guard && t == tgt) then
        throw (IO.userError s!"Suite 5: stale audited variant edge ({nm}: {src} -[{guard}]-> {tgt})")

    let mut variantEdges : List (String × String) := []
    let mut residualEdges : List (String × String) := []
    for (src, g?, tgt) in spec.alwaysEdges do
      let isAudited := wantAudited.any (fun (_, s, g, t) => s == src && g? == some g && t == tgt)
      if isAudited then
        variantEdges := variantEdges ++ [(src, tgt)]
      else
        residualEdges := residualEdges ++ [(src, tgt)]

    let ranks := computeDagRanks spec.stateNames residualEdges
    let rankFn := lookupRank ranks
    if !checkAllEdgesDecrease rankFn residualEdges then
      throw (IO.userError s!"Suite 5: chart {nm} has cyclic or non-decreasing residual `always` edges across branches!")
    for st in spec.stateNames do
      let r := rankFn st
      if r > spec.stateNames.length then
        throw (IO.userError s!"Suite 5: chart {nm} state {st} rank {r} exceeds state count")
      if r > maxRank then maxRank := r
    if variantEdges.isEmpty then
      pureDagCharts := pureDagCharts + 1
    else
      auditedCharts := auditedCharts + 1

  -- Trace corroboration: inside every contiguous `always` burst (superstep between external events),
  -- each audited one-shot target (`planning`/`reporting`/`printing`) is entered at most once.
  let mut allSteps : List TraceStep := []
  for tf in traceFiles do
    let txt ← IO.FS.readFile tf
    allSteps := allSteps ++ parseTraceSteps txt

  for (nm, _, _, tgt) in auditedVariantEdges do
    let chartSteps := allSteps.filter (fun s => s.chart == nm)
    let mut burstHits := 0
    for st in chartSteps do
      if st.key != "always" then
        burstHits := 0
      else if st.to == tgt then
        burstHits := burstHits + 1
        if burstHits > 1 then
          throw (IO.userError s!"Suite 5: audited chart {nm} re-entered '{tgt}' ({burstHits}x) in one always superstep!")

  -- Negative fault injection: 2-branch graph whose SECOND `always` edge forms a cycle (`a -> done`, `a -> b`, `b -> a`).
  let cyclicStates := ["a", "b", "done"]
  let cyclicEdges := [("a", "done"), ("a", "b"), ("b", "a")]
  let badRanks := computeDagRanks cyclicStates cyclicEdges
  if checkAllEdgesDecrease (lookupRank badRanks) cyclicEdges then
    throw (IO.userError "Suite 5 fault injection failed: cyclic second `always` branch passed rank check!")

  return (charts.length, pureDagCharts, auditedCharts, maxRank)

-- ============================================================================
-- Driver entrypoint reading `<manifest.json>`
-- ============================================================================

def runManifest (manifestPath : String) : IO Unit := do
  let mTxt ← IO.FS.readFile manifestPath
  let m ← IO.ofExcept (Json.parse mTxt)
  let chartsPath ← match lookupField? m "chartsPath" >>= getStr? with
    | some p => pure p
    | none => throw (IO.userError "manifest missing chartsPath")
  let chartsTxt ← IO.FS.readFile chartsPath
  let charts ← loadCharts chartsTxt

  let traces := (lookupField? m "traces" |>.map getArr |>.getD []).filterMap getStr?
  let duScenarios := (lookupField? m "duScenarios" |>.map getArr |>.getD []).filterMap fun x => do
    let label ← lookupField? x "label" >>= getStr?
    let effLog ← lookupField? x "effectLog" >>= getStr?
    let out ← lookupField? x "stdout" >>= getStr?
    let isW ← lookupField? x "isWatch" >>= getBool?
    return (label, effLog, out, isW)
  let effItems := (lookupField? m "effectScenarios" |>.map getArr |>.getD []).filterMap fun x => do
    let label ← lookupField? x "label" >>= getStr?
    let kind ← lookupField? x "kind" >>= getStr?
    let logs := (lookupField? x "logs" |>.map getArr |>.getD []).filterMap getStr?
    let code ← lookupField? x "code" >>= getInt?
    let srcRoot ← lookupField? x "srcRoot" >>= getStr?
    let dstRoot ← lookupField? x "dstRoot" >>= getStr?
    return ({ label := label, kind := kind, logs := logs, exitCode := code, srcRoot := srcRoot, dstRoot := dstRoot } : EffScenario)
  let timeItems := (lookupField? m "timeScenarios" |>.map getArr |>.getD []).filterMap fun x => do
    let label ← lookupField? x "label" >>= getStr?
    let effLog ← lookupField? x "effectLog" >>= getStr?
    let code ← lookupField? x "code" >>= getInt?
    let out ← lookupField? x "stdout" >>= getStr?
    let tick? := lookupField? x "expectedTick" >>= getStr?
    return (label, effLog, code, out, tick?)

  let (nCharts, nSteps) ← checkChartSuite charts traces
  let (nDu, nBarriers) ← checkDuSuite duScenarios
  let nEff ← checkEffectsSuite effItems
  let nTime ← checkTimeSuite timeItems
  let (nQCharts, nPureDag, nAudited, maxRank) ← checkQuiescenceSuite charts traces

  IO.println s!"PASS charts ({nCharts} charts, {nSteps} steps + fault injection)"
  IO.println s!"PASS du_dbsp ({nDu} scenarios, {nBarriers} NEXT/final barriers vs Pronto.integ)"
  IO.println s!"PASS effects_admitted ({nEff} scenarios incl. --resume, deepest-first & fault injection)"
  IO.println s!"PASS newtonian_time ({nTime} clock/timer logs + timer-table fault injection)"
  IO.println s!"PASS quiescence ({nQCharts} charts: {nPureDag} pure-DAG + {nAudited} audited guarded-variant, max DAG rank <= {maxRank} + cycle fault injection)"

end DiffTest

def main (args : List String) : IO UInt32 := do
  match args with
  | [manifestPath] =>
    DiffTest.runManifest manifestPath
    return 0
  | _ =>
    IO.eprintln "usage: DiffTest.lean <manifest.json>"
    return 2

#print axioms DiffTest.checkAdmitted_sound
#print axioms DiffTest.checkAllEdgesDecrease_sound
#print axioms DiffTest.allBranches_settle
#print axioms DiffTest.guardedCycle_settles
