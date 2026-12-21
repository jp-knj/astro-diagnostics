import Presence
open Presence

def label : Presence → String
  | absent => "absent"
  | present => "present"
  | unknown => "unknown"

def main : IO Unit := do
  let states := [absent, present, unknown]
  for a in states do
    for b in states do
      IO.println s!"merge {label a} {label b} {label (merge a b)}"
    for ok in [false, true] do
      IO.println s!"missing {label a} {ok} {missing a ok}"
      for n in [0, 1] do
        IO.println s!"unused {label a} {n} {ok} {unused a n ok}"
  for n in [0, 1, 2] do
    IO.println s!"unique {n} {uniqueTarget n}"
