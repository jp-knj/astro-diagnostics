/- Fragment checks depend on the links in a selected page and the anchors
   in its targets. Targets themselves may be excluded from the report. -/
namespace Incremental.Fragments

variable {Id Fact Finding : Type} [DecidableEq Id]

/-- Replace all outgoing edges of one owner in the reverse index.
    Only membership matters, including for repeated links. -/
def replace (incoming : Id → List Id) (owner : Id) (targets : List Id) (target : Id) :=
  (if target ∈ targets then [owner] else []) ++
    (incoming target).filter (fun p => decide (p ≠ owner))

def refresh (incoming : Id → List Id) (targets : Id → List Id) (edited : List Id) :=
  edited.foldl (fun index p => replace index p (targets p)) incoming

theorem refresh_iff (incoming targets : Id → List Id) (edited : List Id) (p t : Id) :
    p ∈ refresh incoming targets edited t ↔
      if p ∈ edited then t ∈ targets p else p ∈ incoming t := by
  induction edited generalizing incoming with
  | nil => simp [refresh]
  | cons x xs ih =>
    change p ∈ refresh (replace incoming x (targets x)) targets xs t ↔ _
    rw [ih]
    simp only [replace, List.mem_cons, List.mem_append, List.mem_filter, decide_eq_true_eq]
    grind

def affected (dirty : List Id) (incoming : Id → List Id) (owner : Id) : Bool :=
  decide (owner ∈ dirty) || dirty.any fun t => decide (owner ∈ incoming t)

/-- For each selected owner, the updated index gives exactly the direct
    dependents of changed targets, plus the edited owners themselves. -/
theorem affected_iff (incoming targets : Id → List Id) (dirty : List Id)
    (owner : Id) (indexed : ∀ t, owner ∈ incoming t ↔ t ∈ targets owner)
    (newTargets : Id → List Id) (selectedEdits : List Id)
    (stable : owner ∉ selectedEdits → newTargets owner = targets owner) :
    affected dirty (refresh incoming newTargets selectedEdits) owner = true ↔
      owner ∈ dirty ∨ ∃ t ∈ dirty, t ∈ newTargets owner := by
  simp only [affected, Bool.or_eq_true, decide_eq_true_eq, List.any_eq_true, refresh_iff]
  by_cases edit : owner ∈ selectedEdits
  · simp [edit]
  · simp [edit, indexed, stable edit]

/-- A skipped page gives the same findings, provided only its own facts
    and the facts at its direct targets are observed. -/
theorem skipped_eq (incoming : Id → List Id) (dirty : List Id) (owner : Id)
    (before after : Id → Fact) (targets : Fact → List Id)
    (render : Fact → List Fact → List Finding)
    (complete : ∀ x, x ∉ dirty → before x = after x)
    (covered : ∀ t ∈ targets (after owner), owner ∈ incoming t)
    (skip : affected dirty incoming owner = false) :
    render (before owner) ((targets (before owner)).map before) =
    render (after owner) ((targets (after owner)).map after) := by
  simp [affected] at skip
  rw [complete owner skip.1]
  congr 1
  apply List.map_congr_left
  intro t member
  exact complete t (fun h => skip.2 t h (covered t member))

end Incremental.Fragments
