/- Presence abstracts the possible sources of one key. Unknown reasons
   distinguish diagnostics in Rust, but never change the decision. -/
inductive Presence where
  | absent | present | unknown
  deriving DecidableEq, Repr

namespace Presence

def merge : Presence → Presence → Presence
  | present, _ | _, present => present
  | unknown, _ | _, unknown => unknown
  | absent, absent => absent

def aggregate (xs : List Presence) := xs.foldr merge absent

def missing (p : Presence) (complete : Bool) : Bool :=
  complete && decide (p = absent)

def unused (p : Presence) (count : Nat) (resolved : Bool) : Bool :=
  missing p (decide (count > 0) && resolved)

def uniqueTarget (count : Nat) : Bool := decide (count = 1)

theorem merge_absent (a b : Presence) :
    merge a b = absent ↔ a = absent ∧ b = absent := by
  cases a <;> cases b <;> decide

theorem aggregate_absent (xs : List Presence) :
    aggregate xs = absent ↔ ∀ p ∈ xs, p = absent := by
  induction xs with
  | nil => simp [aggregate]
  | cons a xs ih =>
    change merge a (aggregate xs) = absent ↔ _
    simp [merge_absent, ih]

theorem missing_iff (xs : List Presence) (complete : Bool) :
    missing (aggregate xs) complete = true ↔
      complete = true ∧ ∀ p ∈ xs, p = absent := by
  simp [missing, aggregate_absent]

theorem unknown_spread (xs : List Presence) (complete : Bool) (h : unknown ∈ xs) :
    missing (aggregate xs) complete = false := by
  apply Bool.eq_false_iff.mpr
  intro reported
  have contra := ((missing_iff xs complete).mp reported).2 unknown h
  cases contra

theorem no_callers (p : Presence) (resolved : Bool) :
    unused p 0 resolved = false := by
  simp [unused, missing]

theorem unused_iff (xs : List Presence) (resolved : Bool) :
    unused (aggregate xs) xs.length resolved = true ↔
      (xs.length > 0 ∧ resolved = true) ∧ ∀ p ∈ xs, p = absent := by
  simp [unused, missing_iff]

theorem ambiguous_target (n : Nat) (h : n > 1) :
    uniqueTarget n = false := by
  simp [uniqueTarget, Nat.ne_of_gt h]

end Presence
