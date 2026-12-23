import Incremental.Sources
import Incremental.Escapes
import Incremental.Dependencies
import Incremental.Inventory
import Incremental.Fragments
import Incremental.Titles

namespace Incremental

open Dependencies

variable {Id Fact Finding : Type} [DecidableEq Id]

/-- A fixed rule invocation reads only the facts on paths leading to its
    owner. Global rules and changed plans must instead run in full. -/
def LocalTo (next : Id → List Id) (run : Id → (Id → Fact) → List Finding) : Prop :=
  ∀ owner before after,
    (∀ source, Reach next [source] owner → before source = after source) →
    run owner before = run owner after

/-- Reuse the old findings only outside the computed closure. The report
    plan can have repeated owners and need not include every source node. -/
theorem recheck_eq_full (next : Id → List Id) (nodes edits plan : List Id)
    (covers : ∀ u v, v ∈ next u → v ∈ nodes)
    (before after : Id → Fact) (complete : ∀ u, u ∉ edits → before u = after u)
    (run : Id → (Id → Fact) → List Finding) (locality : LocalTo next run) :
    plan.flatMap (fun owner =>
      if owner ∈ expand next nodes edits then run owner after else run owner before) =
    plan.flatMap (fun owner => run owner after) := by
  suffices same : ∀ owner,
      (if owner ∈ expand next nodes edits then run owner after else run owner before) =
        run owner after by
    exact congrArg (fun f => plan.flatMap f) (funext same)
  intro owner
  split
  · rfl
  · rename_i skipped
    apply locality
    intro source path
    apply complete
    intro changed
    exact skipped ((expand_iff next nodes edits covers owner).mpr
      (Reach.extend (.seed changed) path))

end Incremental
