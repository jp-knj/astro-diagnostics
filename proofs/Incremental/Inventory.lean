/- A snapshot is a unique sequence of workspace-relative paths. Native
   modules occupy the first positions, followed by pages and assets. -/
namespace Incremental.Inventory

variable {Path : Type} [DecidableEq Path]

def lookup (paths : List Path) (p : Path) : Option Nat :=
  if p ∈ paths then some (paths.idxOf p) else none

theorem lookup_iff {paths : List Path} (unique : paths.Nodup) (p : Path) (i : Nat) :
    lookup paths p = some i ↔ paths[i]? = some p := by
  unfold lookup
  split
  · rename_i member
    rw [Option.some.injEq, List.getElem?_eq_some_iff]
    constructor
    · rintro rfl
      exact ⟨List.idxOf_lt_length_of_mem member, List.getElem_idxOf _⟩
    · rintro ⟨bound, rfl⟩
      exact unique.idxOf_getElem i bound
  · rename_i missing
    exact iff_of_false (by simp) (fun h => missing (List.mem_of_getElem? h))

/-- A page-only inventory change preserves every native target ID. -/
theorem stable_module (modules oldPages newPages : List Path) (p : Path) (native : p ∈ modules) :
    lookup (modules ++ oldPages) p = lookup (modules ++ newPages) p := by
  simp [lookup, List.idxOf_append, native]

theorem module_iff (modules pages : List Path) (p : Path) :
    (∃ i < modules.length, lookup (modules ++ pages) p = some i) ↔ p ∈ modules := by
  by_cases native : p ∈ modules
  · simp [lookup, List.idxOf_append, native, List.idxOf_lt_length_of_mem]
  · simp [lookup, List.idxOf_append, native]
    omega

/-- Find the retained owner of a page by path, even after renumbering. -/
def previous (old next : List Path) (j : Nat) : Option Nat :=
  next[j]?.bind (lookup old)

theorem previous_iff {old : List Path} (unique : old.Nodup) (next : List Path) (j i : Nat) :
    previous old next j = some i ↔
      ∃ p, next[j]? = some p ∧ old[i]? = some p := by
  simp only [previous, Option.bind_eq_some_iff, lookup_iff unique]

/-- Moving a cached record out of its old slot is safe: two new owners
    cannot claim the same retained entry. -/
theorem single_owner {old next : List Path} (oldUnique : old.Nodup)
    (unique : next.Nodup) {a b i : Nat}
    (ha : previous old next a = some i) (hb : previous old next b = some i) : a = b := by
  obtain ⟨p, pa, pi⟩ := (previous_iff oldUnique next a i).mp ha
  obtain ⟨q, qb, qi⟩ := (previous_iff oldUnique next b i).mp hb
  have eq := Option.some.inj (pi.symm.trans qi)
  subst q
  exact Option.some.inj (((lookup_iff unique p a).mpr pa).symm.trans
    ((lookup_iff unique p b).mpr qb))

end Incremental.Inventory
