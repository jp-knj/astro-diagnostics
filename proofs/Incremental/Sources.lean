/- Model one source after rediscovery, when paths have been mapped to the new
   inventory. A failed read is distinct from a successful read of empty bytes. -/
namespace Incremental.Sources

inductive Cache (B : Type) where
  | absent
  | unreadable
  | ready (bytes : B)
  deriving Repr, DecidableEq

inductive Action where
  | skip | reuse | parse
  deriving Repr, DecidableEq

variable {B : Type} [DecidableEq B]

/-- Only a previously readable file may be skipped. Forced full comparisons
    use notified = true for every source. -/
def action (old : Cache B) (notified : Bool) (disk : Option B) : Action :=
  match old with
  | .ready bytes =>
    if !notified then .skip else if disk = some bytes then .reuse else .parse
  | _ => .parse

theorem skip_iff (old : Cache B) (notified : Bool) (disk : Option B) :
    action old notified disk = .skip ↔
      notified = false ∧ ∃ bytes, old = .ready bytes := by
  cases old <;> cases notified <;> simp [action]
  split <;> simp

theorem reuse_iff (old : Cache B) (notified : Bool) (disk : Option B) :
    action old notified disk = .reuse ↔
      notified = true ∧ ∃ bytes, old = .ready bytes ∧ disk = some bytes := by
  cases old <;> cases notified <;> simp [action]

def fresh (disk : Option B) : Cache B :=
  match disk with
  | none => .unreadable
  | some bytes => .ready bytes

def update (old : Cache B) (notified : Bool) (disk : Option B) : Cache B :=
  match action old notified disk with
  | .parse => fresh disk
  | _ => old

/-- Completeness concerns previously readable, unreported files only.
    No assumption about timestamps, lengths or the old numeric ID is needed. -/
def Complete (old : Cache B) (notified : Bool) (disk : Option B) : Prop :=
  ∀ bytes, old = .ready bytes → notified = false → disk = some bytes

theorem update_eq_fresh_iff (old : Cache B) (notified : Bool) (disk : Option B) :
    update old notified disk = fresh disk ↔ Complete old notified disk := by
  cases old <;> cases notified <;> cases disk <;> simp [update, action, fresh, Complete]
  · exact eq_comm
  · split <;> simp_all

/-- A new ID can have an old record only after the path, app and kind match.
    A missing match (including a new file) forces extraction. -/
theorem remap_eq_fresh {I J : Type} (original : I → Cache B)
    (previous : J → Option I) (notified : J → Bool) (disk : J → Option B)
    (complete : ∀ j i, previous j = some i → Complete (original i) (notified j) (disk j)) :
    (fun j => update (((previous j).map original).getD .absent) (notified j) (disk j)) =
      (fun j => fresh (disk j)) := by
  funext j
  apply (update_eq_fresh_iff ..).mpr
  cases h : previous j with
  | none => simp [Complete]
  | some i => exact complete j i h

end Incremental.Sources
