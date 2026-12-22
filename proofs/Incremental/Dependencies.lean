/- Directed edges point from a module to its importers. The reference
   worklist partitions the remaining IDs; the Rust stack inserts into a
   visited set instead. Order and duplicate edges have no semantic role. -/
namespace Incremental.Dependencies

variable {Id : Type}

inductive Reach (next : Id → List Id) (edits : List Id) : Id → Prop where
  | seed {v} : v ∈ edits → Reach next edits v
  | step {u v} : Reach next edits u → v ∈ next u → Reach next edits v

private theorem split_length (xs : List Id) (p : Id → Bool) :
    (xs.filter p).length + (xs.filter (fun x => !(p x))).length = xs.length := by
  induction xs with
  | nil => rfl
  | cons a xs ih =>
    cases h : p a <;> simp [List.filter, h] <;> omega

variable [DecidableEq Id]

private def foundIn (xs targets : List Id) := xs.filter (fun v => decide (v ∈ targets))
private def outside (xs targets : List Id) := xs.filter (fun v => !decide (v ∈ targets))

private def visit (next : Id → List Id) (seen pending remaining : List Id) : List Id :=
  match pending with
  | [] => seen
  | u :: tail =>
    let found := foundIn remaining (next u)
    let rest := outside remaining (next u)
    visit next (found ++ seen) (found ++ tail) rest
termination_by pending.length + remaining.length
decreasing_by
  have h := split_length remaining (fun v => decide (v ∈ next u))
  simp only [foundIn, outside, List.length_append, List.length_cons]
  omega

def expand (next : Id → List Id) (nodes edits : List Id) : List Id :=
  visit next edits edits (nodes.filter fun v => !decide (v ∈ edits))

private structure Inv (next : Id → List Id) (edits seen pending remaining : List Id) : Prop where
  seeds : ∀ v ∈ edits, v ∈ seen
  sound : ∀ v ∈ seen, Reach next edits v
  queued : ∀ v ∈ pending, v ∈ seen
  cover : ∀ u v, v ∈ next u → v ∈ seen ∨ v ∈ remaining
  closed : ∀ u ∈ seen, u ∉ pending → ∀ v ∈ next u, v ∈ seen

private theorem visit_correct (next : Id → List Id) (edits seen pending remaining : List Id)
    (inv : Inv next edits seen pending remaining) (v : Id) :
    v ∈ visit next seen pending remaining ↔ Reach next edits v := by
  cases hp : pending with
  | nil =>
    rw [hp] at inv
    rw [visit]
    refine ⟨inv.sound v, ?_⟩
    intro path
    induction path with
    | seed member => exact inv.seeds _ member
    | step _ edge ih => exact inv.closed _ ih (by simp) _ edge
  | cons u tail =>
    rw [hp] at inv
    rw [visit]
    apply visit_correct
    unfold foundIn outside
    have hu := inv.sound u (inv.queued u (by simp))
    constructor
    · exact fun x hx => List.mem_append_right _ (inv.seeds x hx)
    · intro x hx
      rcases List.mem_append.mp hx with found | old
      · exact .step hu (of_decide_eq_true (List.mem_filter.mp found).2)
      · exact inv.sound x old
    · intro x hx
      rcases List.mem_append.mp hx with found | queued
      · exact List.mem_append_left _ found
      · exact List.mem_append_right _ (inv.queued x (List.mem_cons_of_mem _ queued))
    · intro x y edge
      have := inv.cover x y edge
      simp only [List.mem_append, List.mem_filter, decide_eq_true_eq]
      grind
    · intro x hx done y edge
      have covered := inv.cover x y edge
      have closed := inv.closed x
      simp only [List.mem_append, List.mem_filter, decide_eq_true_eq, List.mem_cons] at *
      grind
termination_by pending.length + remaining.length
decreasing_by
  have h := split_length remaining (fun v => decide (v ∈ next u))
  simp only [hp, foundIn, outside, List.length_append, List.length_cons]
  omega

/-- Every finite graph, including cycles, self imports and disconnected
    components. The inventory must contain all importer IDs. -/
theorem expand_iff (next : Id → List Id) (nodes edits : List Id)
    (covers : ∀ u v, v ∈ next u → v ∈ nodes) (v : Id) :
    v ∈ expand next nodes edits ↔ Reach next edits v := by
  apply visit_correct
  constructor
  · exact fun _ h => h
  · exact fun _ h => .seed h
  · exact fun _ h => h
  · intro u x edge
    by_cases edited : x ∈ edits
    · exact .inl edited
    · exact .inr (List.mem_filter.mpr ⟨covers u x edge, by simp [edited]⟩)
  · exact fun _ h nh => False.elim (nh h)

omit [DecidableEq Id] in
theorem Reach.extend {next : Id → List Id} {edits : List Id} {u v : Id}
    (source : Reach next edits u) (path : Reach next [u] v) : Reach next edits v := by
  induction path with
  | seed h => simpa [List.mem_singleton.mp h] using source
  | step _ edge ih => exact .step ih edge

omit [DecidableEq Id] in
/-- Parallel edges and arbitrary self loops do not change the closure. -/
theorem reach_congr {a b : Id → List Id}
    (same : ∀ u v, u ≠ v → (v ∈ a u ↔ v ∈ b u)) (edits : List Id) (x : Id) :
    Reach a edits x ↔ Reach b edits x := by
  suffices forward : ∀ f g : Id → List Id,
      (∀ u v, u ≠ v → (v ∈ f u ↔ v ∈ g u)) → Reach f edits x → Reach g edits x from
    ⟨forward a b same, forward b a (fun u v h => (same u v h).symm)⟩
  intro f g edges path
  induction path with
  | seed h => exact .seed h
  | @step u v _ edge ih =>
    by_cases loop : u = v
    · exact loop ▸ ih
    · exact .step ih ((edges u v loop).mp edge)

end Incremental.Dependencies
