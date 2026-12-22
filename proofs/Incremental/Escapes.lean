/- Each resolved (file, span) has one count. The same site may occur many
   times in one consumer and may also be reached through re-exports. -/
namespace Incremental.Escapes

def adjust (old : Nat) (delta : Int) : Nat := (old + delta).toNat

def invalidate (old next : Nat) : Bool := (old == 0) != (next == 0)

/-- Removing old contributions and adding replacements as one signed
    delta has the same result as recounting every remaining occurrence. -/
theorem recount {Site : Type} [DecidableEq Site] (site : Site)
    (untouched before after : List Site) :
    adjust ((untouched ++ before).count site)
      ((after.count site : Int) - before.count site) =
      (untouched ++ after).count site := by
  simp only [adjust, List.count_append]
  omega

theorem invalidate_iff (old next : Nat) :
    invalidate old next = true ↔
      (old = 0 ∧ 0 < next) ∨ (0 < old ∧ next = 0) := by
  cases old <;> cases next <;> simp [invalidate]

theorem transfer (untouched before after : Nat) (h : untouched > 0 ∨ (before > 0 ∧ after > 0)) :
    invalidate (untouched + before) (adjust (untouched + before) ((after : Int) - before)) =
      false := by
  apply Bool.eq_false_iff.mpr
  intro crossing
  have change := (invalidate_iff ..).mp crossing
  unfold adjust at change
  omega

/-- A net invalidation is the parity of the two intermediate crossings,
    even when a definition briefly has no writer during a batch. -/
theorem compose (a b c : Nat) :
    invalidate a c = (invalidate a b != invalidate b c) := by
  unfold invalidate
  cases (a == 0) <;> cases (b == 0) <;> cases (c == 0) <;> decide

end Incremental.Escapes
