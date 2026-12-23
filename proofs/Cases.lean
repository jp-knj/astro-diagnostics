import Incremental

open Incremental

/- Compact cross-language cases. The Rust tests use actual files, the
   production worklist and the production escape-count update. -/
private def sources : IO Unit := do
  let previous : List (String × Sources.Cache Nat) :=
    [("new", .absent), ("bad", .unreadable), ("empty", .ready 0), ("a", .ready 1)]
  let contents : List (String × Option Nat) :=
    [("bad", none), ("empty", some 0), ("a", some 1), ("b", some 2)]
  for (name, old) in previous do
    for notified in [false, true] do
      for (input, disk) in contents do
        -- The watcher contract excludes omitted edits to readable sources.
        if Sources.update old notified disk == Sources.fresh disk then
          let decision := match Sources.action old notified disk with
            | .skip => "skip"
            | .reuse => "reuse"
            | .parse => "parse"
          IO.println s!"source {name} {notified} {input} {decision}"

/- Two fixed modules and three optional entries (page, asset, page).
   Emit the old owner of each new slot, or "-" for a new path. -/
private def inventories : IO Unit := do
  let layout := fun (mask : Nat) => ["a.ts", "b.ts"] ++
    (["a.mdx", "banner.svg", "b.mdx"].zipIdx.filterMap fun (name, i) =>
      if mask.testBit i then some name else none)
  for old in List.range 8 do
    for new in List.range 8 do
      let mut row := s!"index {old} {new}"
      for j in List.range (layout new).length do
        let owner := Inventory.previous (layout old) (layout new) j
        row := row ++ " " ++ ((owner.map toString).getD "-")
      IO.println row

/- One included owner (0) can link to either or both excluded targets
   (1 and 2). After retargeting, try each subset of changed targets. -/
private def fragments : IO Unit := do
  let targets := fun (mask : Nat) => [1, 2].filter fun i => mask.testBit (i - 1)
  for old in List.range 4 do
    let initial := Fragments.replace (fun _ => []) 0 (targets old)
    for new in List.range 4 do
      let index := Fragments.refresh initial (fun _ => targets new) [0]
      let mut row := s!"fragment {old} {new}"
      for mask in List.range 4 do
        let rerun := Fragments.affected (targets mask) index 0
        row := row ++ s!" {rerun}"
      IO.println row

/- Two editable pages with titles absent, X or Y. Four siblings keep
   X, X, Y and Z. Two pages in another directory share X. -/
private def titles : IO Unit := do
  let pages := List.range 8
  let key := fun (state p : Nat) =>
    let title := [state % 3, state / 3, 1, 1, 2, 3, 1, 1][p]?.getD 0
    if title == 0 then none else some (decide (p ≥ 6), title)
  for old in List.range 9 do
    for new in List.range 9 do
      -- Force all titles into the same bucket to exercise the exact-key check.
      let scope := pages.filter (Titles.indexed (fun _ => 0) [0, 1] (key old) (key new))
      let findings := pages.filter fun p => (Titles.finding pages (key new) p).isSome
      IO.println s!"title {old} {new} {scope.length} {findings.length}"

private def escapes : IO Unit := do
  for kept in List.range 3 do
    for removed in List.range 3 do
      for added in List.range 3 do
        let old := kept + removed
        let count := Escapes.adjust old ((added : Int) - removed)
        let dirty := Escapes.invalidate old count
        IO.println s!"escape {kept} {removed} {added} {count} {dirty}"

/- Six directed non-loop edges in row-major order. Each row gives the
   closure bitmask for every seed subset, from 0 through 7. -/
private def graphs : IO Unit := do
  let nodes := [0, 1, 2]
  let edges := [(0, 1), (0, 2), (1, 0), (1, 2), (2, 0), (2, 1)]
  for mask in List.range 64 do
    let next := fun u => edges.zipIdx.filterMap fun ((a, b), i) =>
      if a == u && mask.testBit i then some b else none
    let mut row := s!"graph {mask}"
    for seeds in List.range 8 do
      let reached := Dependencies.expand next nodes (nodes.filter seeds.testBit)
      let bits := (nodes.filter fun v => reached.contains v).map fun v => 2 ^ v
      row := row ++ s!" {bits.sum}"
    IO.println row

def main : IO Unit := do
  sources
  inventories
  fragments
  escapes
  graphs
  titles
