/- The plan is the selected content pages in a fixed inventory. A key is
   a (parent directory, trimmed title) pair. A missing or unreliable title
   has no key. The two snapshots straddle any number of pending edits. -/
namespace Incremental.Titles

variable {Page Key : Type} [DecidableEq Key]

def touched (pages : List Page) (before after : Page → Option Key) (k : Key) : Bool :=
  pages.any fun p => decide (before p ≠ after p ∧ (before p = some k ∨ after p = some k))

def scheduled (pages : List Page) (before after : Page → Option Key) (p : Page) : Bool :=
  match after p with
  | none => (before p).isSome
  | some k => touched pages before after k

def members (pages : List Page) (title : Page → Option Key) (k : Key) : List Page :=
  pages.filter fun p => decide (title p = some k)

/-- A duplicate finding records both the title group and the number of
    sibling pages in it. A singleton produces no finding. -/
def finding (pages : List Page) (title : Page → Option Key) (p : Page) : Option (Key × Nat) := do
  let k ← title p
  let n := (members pages title k).length
  if n > 1 then some (k, n) else none

theorem changed_scheduled (pages : List Page) (before after : Page → Option Key)
    (p : Page) (included : p ∈ pages) (changed : before p ≠ after p) :
    scheduled pages before after p = true := by
  unfold scheduled
  cases h : after p with
  | none => cases b : before p <;> simp_all
  | some k =>
    exact List.any_eq_true.mpr ⟨p, included, decide_eq_true ⟨changed, Or.inr h⟩⟩

/-- If no page entered or left this group, the full list of members is stable. -/
theorem untouched (pages : List Page) (before after : Page → Option Key)
    (k : Key) (same : touched pages before after k = false) :
    members pages before k = members pages after k := by
  unfold members
  apply List.filter_congr
  intro p hp
  by_cases eq : before p = after p
  · rw [eq]
  · have h : ¬(before p = some k ∨ after p = some k) := by
      intro key
      have hit : touched pages before after k = true :=
        List.any_eq_true.mpr ⟨p, hp, decide_eq_true ⟨eq, key⟩⟩
      simp [same] at hit
    simp only [not_or] at h
    simp [h.1, h.2]

/-- Every affected group is recomputed in its entirety, even when the
    edited owner has moved elsewhere or lost its title. -/
theorem group_complete (pages : List Page) (before after : Page → Option Key)
    (k : Key) (hit : touched pages before after k = true) :
    members (pages.filter (scheduled pages before after)) after k = members pages after k := by
  unfold members
  rw [List.filter_filter]
  apply List.filter_congr
  intro p _
  by_cases current : after p = some k
  · simp [scheduled, current, hit]
  · simp [current]

theorem incremental_eq_full (pages : List Page) (before after : Page → Option Key)
    (p : Page) (included : p ∈ pages) :
    (if scheduled pages before after p then
       finding (pages.filter (scheduled pages before after)) after p
     else finding pages before p) = finding pages after p := by
  split
  · rename_i run
    cases h : after p with
    | none => simp [finding, h]
    | some k =>
      have hit : touched pages before after k = true := by simpa [scheduled, h] using run
      simp [finding, h, group_complete pages before after k hit]
  · rename_i skip
    have same : before p = after p := by
      by_cases eq : before p = after p
      · exact eq
      · exact (skip (changed_scheduled pages before after p included eq)).elim
    cases h : after p with
    | none => simp [finding, same, h]
    | some k =>
      have stable : touched pages before after k = false := by simpa [scheduled, h] using skip
      simp [finding, same, h, untouched pages before after k stable]

/- Pending edits may include reverted changes. Pages outside the selected
   content plan are filtered out before constructing this list. -/
variable [DecidableEq Page]

theorem touched_pending (pages edits : List Page) (before after : Page → Option Key)
    (selected : ∀ p ∈ edits, p ∈ pages)
    (stable : ∀ p ∈ pages, p ∉ edits → before p = after p) (k : Key) :
    touched edits before after k = touched pages before after k := by
  apply Bool.eq_iff_iff.mpr
  simp only [touched, List.any_eq_true, decide_eq_true_eq]
  constructor
  · rintro ⟨p, hp, changed, key⟩
    exact ⟨p, selected p hp, changed, key⟩
  · rintro ⟨p, hp, changed, key⟩
    have edited : p ∈ edits := by
      by_cases mem : p ∈ edits
      · exact mem
      · exact (changed (stable p hp mem)).elim
    exact ⟨p, edited, changed, key⟩

/-- Look up an affected group by hash, then confirm the exact key. An
    unchanged page keeps its old bucket. Hashes need not be injective. -/
def indexed {Bucket : Type} [DecidableEq Bucket] (hash : Key → Bucket)
    (edits : List Page) (before after : Page → Option Key) (p : Page) : Bool :=
  let bucket := ((if p ∈ edits then after else before) p).map hash
  match after p with
  | none => decide (p ∈ edits) && (before p).isSome
  | some current =>
    edits.any fun q => decide (before q ≠ after q) &&
      [before q, after q].any (fun key =>
        key.map hash == bucket && decide (key = some current))

theorem indexed_eq_scheduled {Bucket : Type} [DecidableEq Bucket] (hash : Key → Bucket)
    (pages edits : List Page) (before after : Page → Option Key)
    (selected : ∀ p ∈ edits, p ∈ pages)
    (stable : ∀ p ∈ pages, p ∉ edits → before p = after p)
    (p : Page) (hp : p ∈ pages) :
    indexed hash edits before after p = scheduled pages before after p := by
  have current : (if p ∈ edits then after else before) p = after p := by
    split
    · rfl
    · exact stable p hp ‹_›
  unfold indexed scheduled
  rw [current]
  cases h : after p with
  | none =>
    by_cases mem : p ∈ edits
    · simp [mem]
    · simp [stable p hp mem, h]
  | some k =>
    simp only [← touched_pending pages edits before after selected stable]
    unfold touched
    apply List.any_congr rfl
    intro q
    by_cases old : before q = some k <;> by_cases new : after q = some k <;>
      simp [old, new]

end Incremental.Titles
