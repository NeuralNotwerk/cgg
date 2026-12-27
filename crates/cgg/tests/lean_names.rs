//! Lean 4 names: namespaces and `open`, imports, visibility, members of
//! written types, tactics, and `macro`/`elab`/`notation` words. Each row is
//! a small tree with every edge its graph must have, and no other.

use assert_cmd::Command;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use tempfile::TempDir;

/// `(name, files, edges)`.
type Row = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
);

const ROWS: &[Row] = &[
    (
        "call",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def f := g 1
",
        )],
        &["f -> g"],
    ),
    (
        "bare_body",
        &[(
            "A.lean",
            r"def g := 1
def f := g
theorem a : True := trivial
theorem b : True := a
",
        )],
        &["b -> a", "f -> g"],
    ),
    (
        "arg",
        &[(
            "A.lean",
            r"def c := 1
def g (n : Nat) := n
def f := g c
",
        )],
        &["f -> c", "f -> g"],
    ),
    (
        "op",
        &[(
            "A.lean",
            r"def g := 1
def h := 1
def f := g + h
",
        )],
        &["f -> g", "f -> h"],
    ),
    (
        "ns",
        &[(
            "A.lean",
            r"namespace N
def g (n : Nat) := n
def f := g 1
end N
def g (n : Nat) := n
def f := g 1
def k := N.g 1
",
        )],
        &["N.f -> N.g", "f -> g", "k -> N.g"],
    ),
    (
        "two_ns",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
end A
namespace B
def g (n : Nat) := n
def f := g 1
end B
",
        )],
        &["B.f -> B.g"],
    ),
    (
        "other_ns_not_open",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
end A
def f := g 1
",
        )],
        &[],
    ),
    (
        "open",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
end A
open A
def f := g 1
",
        )],
        &["f -> A.g"],
    ),
    (
        "open_in",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
end A
open A in
def f := g 1
def h := g 1
",
        )],
        &["f -> A.g"],
    ),
    (
        "open_only",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
def h (n : Nat) := n
end A
open A (g)
def f := g 1
def k := h 1
",
        )],
        &["f -> A.g"],
    ),
    (
        "open_hiding",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
def h (n : Nat) := n
end A
open A hiding h
def f := g 1
def k := h 1
",
        )],
        &["f -> A.g"],
    ),
    (
        "open_renaming",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
end A
open A renaming g → gg
def f := gg 1
",
        )],
        &["f -> A.g"],
    ),
    (
        "nested_ns",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
namespace B
def f := g 1
end B
end A
",
        )],
        &["A.B.f -> A.g"],
    ),
    (
        "dotted_ns",
        &[(
            "A.lean",
            r"namespace A.B
def g (n : Nat) := n
end A.B
namespace A
def f := B.g 1
end A
",
        )],
        &["A.f -> A.B.g"],
    ),
    (
        "ns_same_dotted",
        &[(
            "A.lean",
            r"namespace A
def g (n : Nat) := n
end A
namespace A.B
def f := g 1
end A.B
",
        )],
        &["A.B.f -> A.g"],
    ),
    (
        "dotted_def_scope",
        &[(
            "A.lean",
            r"def A.g (n : Nat) := n
def A.f := g 1
",
        )],
        &["A.f -> A.g"],
    ),
    (
        "root",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
namespace N
def g (n : Nat) := n
def f := _root_.g 1
end N
",
        )],
        &["N.f -> g"],
    ),
    (
        "section",
        &[(
            "A.lean",
            r"section
variable (n : Nat)
def g := n
def f := g 1
end
",
        )],
        &["f -> g"],
    ),
    (
        "section_named",
        &[(
            "A.lean",
            r"namespace A
section S
def g (n : Nat) := n
end S
def f := g 1
end A
",
        )],
        &["A.f -> A.g"],
    ),
    (
        "variable_shadow",
        &[(
            "A.lean",
            r"def n (x : Nat) := x
section
variable (n : Nat → Nat)
def f := n 1
end
def k := n 1
",
        )],
        &["k -> n"],
    ),
    (
        "where",
        &[(
            "A.lean",
            r"def f (n : Nat) : Nat := go n
where
  go : Nat → Nat
    | 0 => 0
    | n+1 => h n
  h (n : Nat) := go n
def go (n : Nat) := n
",
        )],
        &["f -> f.go", "f.go -> f.h", "f.h -> f.go"],
    ),
    (
        "let_rec",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def f (n : Nat) : Nat :=
  let rec go (k : Nat) := g k
  go n
",
        )],
        &["f -> f.go", "f.go -> g"],
    ),
    (
        "let_local",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def f (n : Nat) : Nat :=
  let g := fun x => x
  g n
",
        )],
        &[],
    ),
    (
        "fun_local",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def f := fun g => g 1
def h := fun (g : Nat → Nat) => g 1
def k := (g 2, fun g => g 1)
",
        )],
        &["k -> g"],
    ),
    (
        "param_shadow",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def f (g : Nat → Nat) := g 1
",
        )],
        &[],
    ),
    (
        "match_local",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def f : List (Nat → Nat) → Nat
  | [] => g 0
  | g :: _ => g 1
",
        )],
        &["f -> g"],
    ),
    (
        "do_local",
        &[(
            "A.lean",
            r"def g : IO Nat := pure 1
def h : IO Nat := do
  let g ← foo
  g 1
def k : IO Nat := do
  let x ← g
  pure x
def m : IO Unit := do
  h
  k
",
        )],
        &["k -> g", "m -> h", "m -> k"],
    ),
    (
        "rec",
        &[(
            "A.lean",
            r"def f : Nat → Nat
  | 0 => 0
  | n+1 => f n
",
        )],
        &["f -> f"],
    ),
    (
        "mutual",
        &[(
            "A.lean",
            r"mutual
def ev : Nat → Bool
  | 0 => true
  | n+1 => od n
def od : Nat → Bool
  | 0 => false
  | n+1 => ev n
end
def z := ev 1
",
        )],
        &["ev -> od", "od -> ev", "z -> ev"],
    ),
    (
        "dot_type",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.dbl (p : P) := p.x
def f (p : P) := p.dbl
",
        )],
        &["P.dbl -> P", "P.dbl -> P.x", "f -> P", "f -> P.dbl"],
    ),
    (
        "dot_two",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
structure Q where
  x : Nat
def P.m (p : P) := 1
def Q.m (p : Q) := 1
def f (p : P) := p.m
def g (q : Q) (p : P) := q.m + p.x
",
        )],
        &[
            "P.m -> P", "Q.m -> Q", "f -> P", "f -> P.m", "g -> P", "g -> P.x", "g -> Q",
            "g -> Q.m",
        ],
    ),
    (
        "dot_list",
        &[(
            "A.lean",
            r"def List.mine (l : List Nat) := 1
structure S where
  a : Nat
def S.map (s : S) := 1
def f (l : List Nat) := l.mine
def g (l : List Nat) := l.map
",
        )],
        &["S.map -> S", "f -> List.mine"],
    ),
    (
        "dot_ident",
        &[(
            "A.lean",
            r"inductive C where
  | red
  | blue (n : Nat)
def f : C := .red
def g : C := .blue 1
def h : C → Nat
  | .red => 1
  | .blue n => n
def i := C.red
",
        )],
        &[
            "f -> C",
            "f -> C.red",
            "g -> C",
            "g -> C.blue",
            "h -> C",
            "h -> C.blue ?",
            "h -> C.red ?",
            "i -> C.red",
        ],
    ),
    (
        "pipe",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def h (a n : Nat) := n
def f := 1 |> g
def k := g <| h 1 <| 2
def m := 1 |> h 2
def p := g $ 1
def q := g ∘ g
",
        )],
        &["f -> g", "k -> g", "k -> h", "m -> h", "p -> g", "q -> g"],
    ),
    (
        "pipe_dot",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.m (p : P) := p
def mk (n : Nat) : P := ⟨n⟩
def f := mk 1 |>.m
def g := (mk 1).m.m
",
        )],
        &[
            "P.m -> P",
            "f -> P.m",
            "f -> mk",
            "g -> P.m",
            "g -> P.m ?",
            "g -> mk",
            "mk -> P",
        ],
    ),
    (
        "inst",
        &[(
            "A.lean",
            r#"class Sh (α : Type) where
  sh : α → String
def mine (n : Nat) := ""
instance : Sh Nat where
  sh n := mine n
instance foo : Sh Bool := ⟨fun _ => mine 1⟩
def f := Sh.sh 1
"#,
        )],
        &[
            "f -> Sh.sh",
            "foo -> Sh",
            "foo -> mine",
            "instShNat -> Sh",
            "instShNat -> mine",
        ],
    ),
    (
        "private",
        &[(
            "A.lean",
            r"private def g (n : Nat) := n
protected def N.h (n : Nat) := n
def f := g 1
def k := N.h 1
",
        )],
        &["f -> g", "k -> N.h"],
    ),
    (
        "private_cross",
        &[
            (
                "A.lean",
                r"private def g (n : Nat) := n
",
            ),
            (
                "B.lean",
                r"import A
def f := g 1
",
            ),
        ],
        &[],
    ),
    (
        "protected_open",
        &[(
            "A.lean",
            r"namespace N
protected def h (n : Nat) := n
def a := h 1
def b := N.h 1
end N
open N
def c := h 1
",
        )],
        &["N.b -> N.h"],
    ),
    (
        "private_two",
        &[
            (
                "A.lean",
                r"private def g (n : Nat) := n
def a := g 1
",
            ),
            (
                "B.lean",
                r"import A
private def g (n : Nat) := n
def b := g 1
",
            ),
        ],
        &["a -> g", "B.lean:b -> B.lean:g"],
    ),
    (
        "cross",
        &[
            (
                "L/A.lean",
                r"namespace A
def g (n : Nat) := n
end A
",
            ),
            (
                "B.lean",
                r"import L.A
open A
def f := g 1
def h := A.g 1
",
            ),
        ],
        &["B.lean:f -> L/A.g", "B.lean:h -> L/A.g"],
    ),
    (
        "two_libs",
        &[
            (
                "x/L/A.lean",
                r"def g (n : Nat) := n
",
            ),
            (
                "x/B.lean",
                r"import L.A
def f := g 1
",
            ),
            (
                "y/L/A.lean",
                r"def g (n : Nat) := n
",
            ),
            (
                "y/B.lean",
                r"import L.A
def f := g 1
",
            ),
        ],
        &["x/B.lean:f -> x/L/g ?", "y/B.lean:f -> y/L/g ?"],
    ),
    (
        "two_libs_decl",
        &[
            (
                "L/A.lean",
                r"def g (n : Nat) := n
",
            ),
            (
                "M/A.lean",
                r"def g (n : Nat) := n
",
            ),
            (
                "B.lean",
                r"import L.A
def f := g 1
",
            ),
            (
                "C.lean",
                r"import M.A
def f := g 1
",
            ),
        ],
        &["B.lean:f -> L/g", "C.lean:f -> M/g"],
    ),
    (
        "no_import",
        &[
            (
                "A.lean",
                r"def g (n : Nat) := n
",
            ),
            (
                "B.lean",
                r"def f := g 1
",
            ),
        ],
        &[],
    ),
    (
        "tactics",
        &[(
            "A.lean",
            r"theorem a : True := trivial
theorem b (h : 1 = 1) : True := by
  have h2 := a
  exact a
theorem c : True := by
  refine ?_
  first | apply a | exact b rfl
theorem d : True := by simp [a, ← b]; rw [a] ; exact ⟨a, b rfl⟩
",
        )],
        &["b -> a", "c -> a", "c -> b", "d -> a", "d -> b"],
    ),
    (
        "intro_local",
        &[(
            "A.lean",
            r"theorem h : True := trivial
theorem b : 1 = 1 → 1 = 1 := by
  intro h
  exact h
theorem c : True := by
  rcases foo with ⟨h, k⟩
  exact h
theorem d : True := by
  obtain ⟨x, h⟩ := foo
  exact h
theorem e : True := by
  have h := foo
  exact h
",
        )],
        &[],
    ),
    (
        "simp_attr",
        &[(
            "A.lean",
            r"@[simp] theorem a : 1 = 1 := rfl
@[ext] theorem e : 1 = 1 := rfl
theorem b : 1 = 1 := by simp
",
        )],
        &[],
    ),
    (
        "attribute_cmd",
        &[(
            "A.lean",
            r"theorem a : 1 = 1 := rfl
attribute [simp] a
",
        )],
        &[],
    ),
    (
        "notation",
        &[(
            "A.lean",
            r#"def add (a b : Nat) := a
infixl:65 " +++ " => add
notation "‖" x "‖" => add x x
def f := 1 +++ 2
"#,
        )],
        &[],
    ),
    (
        "macro",
        &[(
            "A.lean",
            r#"def g (n : Nat) := n
syntax "foo" term : term
macro "bar" x:term : term => `(g $x)
macro_rules
  | `(foo $x) => `(g $x)
def f := g 1
"#,
        )],
        &["bar -> g", "f -> g"],
    ),
    (
        "elab",
        &[(
            "A.lean",
            r#"open Lean Elab
def g (n : Nat) := n
elab "mytac" : tactic => do
  let x := g 1
  pure ()
elab_rules : tactic
  | `(tactic| foo) => do g 2
def f := g 1
"#,
        )],
        &["f -> g", "mytac -> g"],
    ),
    (
        "example_eval",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
example : g 1 = 1 := rfl
#eval g 1
#check g
",
        )],
        &[],
    ),
    (
        "main",
        &[(
            "A.lean",
            r#"def h (n : Nat) := n
def g : IO Unit := pure ()
def main (args : List String) : IO Unit := do
  g
  IO.println s!"{h 1}"
"#,
        )],
        &["main -> g", "main -> h"],
    ),
    (
        "struct_inst",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def v := 1
def g (n : Nat) := n
def f : P := { x := g 1 }
def h (p : P) := { p with x := v }
",
        )],
        &["f -> P", "f -> g", "h -> P", "h -> v"],
    ),
    (
        "ctor",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def f := P.mk 1
inductive T | a | b
open T
def k := [a, b]
",
        )],
        &["f -> P", "k -> T.a", "k -> T.b"],
    ),
    (
        "extends",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
structure Q extends P where
  y : Nat
def P.m (p : P) := 1
def f (q : Q) := q.m
def g (q : Q) := q.x
",
        )],
        &[
            "P.m -> P", "Q -> P", "f -> P.m", "f -> Q", "g -> P.x", "g -> Q",
        ],
    ),
    (
        "ifelse",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def c := true
def f := if c then g 1 else g 2
",
        )],
        &["f -> c", "f -> g"],
    ),
    (
        "by_term",
        &[(
            "A.lean",
            r"theorem a : 1 = 1 := rfl
def f := (by exact a : 1 = 1)
",
        )],
        &["f -> a"],
    ),
    (
        "termination",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
theorem dec : True := trivial
def f (n : Nat) : Nat := g n
termination_by n
decreasing_by exact dec
",
        )],
        &["f -> dec", "f -> g"],
    ),
    (
        "unicode",
        &[(
            "A.lean",
            r"def α₁ (n : Nat) := n
def f' := α₁ 1
def «a b» := f'
",
        )],
        &["a b -> f'", "f' -> α₁"],
    ),
    (
        "noncomp",
        &[(
            "A.lean",
            r"noncomputable def g (n : Nat) := n
unsafe def h := g 1
partial def k := h
private noncomputable def z := k
",
        )],
        &["h -> g", "k -> h", "z -> k"],
    ),
    (
        "abbrev_type",
        &[(
            "A.lean",
            r"abbrev Id2 (α : Type) := α
def f : Id2 Nat := 1
",
        )],
        &["f -> Id2"],
    ),
    (
        "dotted_method_ns",
        &[(
            "A.lean",
            r"structure S where
  a : Nat
namespace S
def inc (s : S) := s.a
def twice (s : S) := s.inc.inc
def run (s : S) := inc s
end S
",
        )],
        &[
            "S.inc -> S",
            "S.inc -> S.a",
            "S.run -> S",
            "S.run -> S.inc",
            "S.twice -> S",
            "S.twice -> S.inc",
            "S.twice -> S.inc ?",
        ],
    ),
    (
        "named_arg",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
def n := 2
def f := g (n := 1)
",
        )],
        &["f -> g"],
    ),
    (
        "end_part",
        &[(
            "A.lean",
            r"namespace A.B
def g (n : Nat) := n
end B
def f := B.g 1
end A
def k := A.B.g 1
",
        )],
        &["A.f -> A.B.g", "k -> A.B.g"],
    ),
    (
        "forward",
        &[(
            "A.lean",
            r"def f := g 1
def g (n : Nat) := n
def k := g 1
",
        )],
        &["k -> g"],
    ),
    (
        "auto_bound",
        &[(
            "A.lean",
            r"inductive Tree where
  | leaf
def Tree.size (t : Tree) : Nat := 0
theorem a (e : t = t) : t.size = t.size := rfl
",
        )],
        &["Tree.size -> Tree"],
    ),
    (
        "outside_ns",
        &[(
            "A.lean",
            r"def Tree.size (n : Nat) : Nat := 0
def f := Other.Tree.size 1
def k := IO.size 2
",
        )],
        &[],
    ),
    (
        "cases_names",
        &[(
            "A.lean",
            r"inductive Tree where
  | leaf
  | node (l r : Tree)
theorem a (t : Tree) : True := by
  induction t with
  | leaf => trivial
  | node l r ihl ihr => trivial
theorem b (n : Nat) : True := by
  cases n with
  | zero => trivial
  | succ m => trivial
",
        )],
        &["a -> Tree", "a -> Tree.leaf ?", "a -> Tree.node ?"],
    ),
    (
        "with_tactic",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
theorem a (n : Nat) : g n = n := by
  induction n with simp only [g]
  | zero => rfl
",
        )],
        &["a -> g"],
    ),
    (
        "let_else",
        &[(
            "A.lean",
            r#"structure P where
  x : Nat
def f (p : P) (o : Option Nat) : IO String := do
  let some a := o
    | return s!"{p.x}"
  return s!"{p.x} {a}"
"#,
        )],
        &["f -> P", "f -> P.x"],
    ),
    (
        "own_list",
        &[(
            "A.lean",
            r"namespace N
structure List where
  a : Nat
def List.size (l : List) := l.a
def f (l : List) := l.size
end N
def List.size (l : List Nat) := 1
def k (l : List Nat) := l.size
",
        )],
        &[
            "N.List.size -> N.List",
            "N.List.size -> N.List.a",
            "N.f -> N.List",
            "N.f -> N.List.size",
            "k -> List.size",
        ],
    ),
    (
        "text_only",
        &[(
            "A.lean",
            r#"def g (n : Nat) := n
/-- `g 1` -/
def f := "g 1"
-- g 1
/- g 1 /- g 2 -/ g 3 -/
def k := 1
"#,
        )],
        &[],
    ),
    (
        "local_notation",
        &[(
            "A.lean",
            r#"section
def a := 1
local notation "κ" => a
def f := κ
end
section
def b := 1
local notation "κ" => b
def g := κ
end
"#,
        )],
        &["f -> κ@3", "g -> κ@8", "κ@3 -> a", "κ@8 -> b"],
    ),
    (
        "guarded",
        &[(
            "A.lean",
            r"/-- error: no -/
#guard_msgs in def g (n : Nat) := n
def f := g 1
",
        )],
        &["f -> g"],
    ),
    (
        "unknown_type",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.go (p : P) := p.x
def f (o : Lib.Thing) := o.go
def k := fun y => y.go
",
        )],
        &["P.go -> P", "P.go -> P.x", "k -> P.go ?"],
    ),
    (
        "fields_default",
        &[(
            "A.lean",
            r"class C where
  a : Nat
  b : Nat := a + 1
instance : C where
  a := g
def g := 1
",
        )],
        &["instC -> C"],
    ),
    (
        "exported",
        &[(
            "A.lean",
            r"namespace N
def g (n : Nat) := n
end N
export N (g)
def f := g 1
",
        )],
        &["f -> N.g"],
    ),
    (
        "alias_cmd",
        &[(
            "A.lean",
            r"def g (n : Nat) := n
alias h := g
def f := h 1
",
        )],
        &["f -> h", "h -> g"],
    ),
    (
        "transitive",
        &[
            (
                "A.lean",
                r"def g (n : Nat) := n
",
            ),
            (
                "B.lean",
                r"import A
",
            ),
            (
                "C.lean",
                r"import B
def f := g 1
",
            ),
        ],
        &["C.lean:f -> g"],
    ),
    (
        "category",
        &[(
            "A.lean",
            r#"macro "exact " t:term : conv => `(conv| tactic => exact $t)
macro "absurd " t:term : tactic => `(tactic| exact $t)
macro "five" : term => `(5)
theorem a (h : 1 = 1) : 1 = 1 := by exact h
theorem b (h : 1 = 1) : 1 = 1 := absurd h h
theorem c (h : 1 = 1) : 1 = 1 := by absurd h
def d := five
"#,
        )],
        &["c -> absurd", "d -> five"],
    ),
    (
        "auto_bound_rare",
        &[(
            "A.lean",
            r"inductive Tree where
  | leaf
def Tree.nodes (t : Tree) : Nat := 0
theorem a (e : t = t) : t.nodes = t.nodes := rfl
",
        )],
        &["Tree.nodes -> Tree", "a -> Tree.nodes ?"],
    ),
    (
        "guess_common",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.map (p : P) := p.x
def f := fun y => y.map
",
        )],
        &["P.map -> P", "P.map -> P.x"],
    ),
    (
        "guess_near",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.map (p : P) := p.x
theorem a (p : P) (h : Q p) : R p := by
  obtain ⟨u, v⟩ := h
  exact u.map
",
        )],
        &["P.map -> P", "P.map -> P.x", "a -> P", "a -> P.map ?"],
    ),
    (
        "guess_predicate",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.ins (p : P) := p.x
def P.Ord (p : P) := True
theorem P.Ord.ins (p : P) : True := trivial
theorem a (p : P) (h : p.Ord ∧ p.Ord) : True := by
  obtain ⟨u, v⟩ := h
  exact u.ins
",
        )],
        &[
            "P.Ord -> P",
            "P.Ord.ins -> P",
            "P.ins -> P",
            "P.ins -> P.x",
            "a -> P",
            "a -> P.Ord",
        ],
    ),
    (
        "outside_lemma",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
def P.map (p : P) := p.x
theorem a : True := measurable_fst.map
",
        )],
        &["P.map -> P", "P.map -> P.x"],
    ),
    (
        "dot_common",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
theorem P.comp (p : P) : True := trivial
theorem P.gone (p : P) : True := trivial
theorem a : True := by exact .comp 1
theorem b : True := by exact .gone 1
",
        )],
        &["P.comp -> P", "P.gone -> P", "b -> P.gone ?"],
    ),
    (
        "variable_again",
        &[(
            "A.lean",
            r"structure P where
  x : Nat
variable {p : P}
variable (p)
def f := p.x
",
        )],
        &["f -> P.x"],
    ),
    (
        "mentions",
        &[(
            "A.lean",
            r"namespace N.Find
structure Index where
  a : Nat
end N.Find
open N
def f (i : Find.Index) := 1
def g (i : Option Find.Index) := 1
def h : IO (Find.Index × Nat) := k
abbrev Two (α : Type) := α
def m (t : Two Nat) := 1
",
        )],
        &[
            "f -> N.Find.Index",
            "g -> N.Find.Index",
            "h -> N.Find.Index",
            "m -> Two",
        ],
    ),
    (
        "mention_self",
        &[(
            "A.lean",
            r"inductive Tree where
  | leaf
  | node (l : Tree) (r : List Tree)
structure Q where
  t : Tree
inductive Rose where
  | mk (t : Tree) (r : Rose)
",
        )],
        &["Q -> Tree", "Rose -> Tree"],
    ),
    (
        "def_type",
        &[(
            "A.lean",
            r"structure T where
  x : Nat
def T.ups (t : T) := t.x
def S := T
def S.ins (s : S) := s.ups
",
        )],
        &[
            "S -> T",
            "S.ins -> S",
            "S.ins -> T.ups",
            "T.ups -> T",
            "T.ups -> T.x",
        ],
    ),
];

/// Every edge as `file:src -> file:dst`, with ` ?` after one that is not
/// `high` and `@line` after a name its file has twice.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        let p = tmp.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .current_dir(tmp.path())
        .args([".", "-t", "json", "-q"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let callables = doc["callables"].as_object().unwrap();
    let mut named: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for c in callables.values() {
        let key = (
            c["file"].as_str().unwrap(),
            c["qualified_name"].as_str().unwrap(),
        );
        *named.entry(key).or_default() += 1;
    }
    let node = |id: &serde_json::Value| {
        let c = &callables[id.as_str().unwrap()];
        let (file, name) = (
            c["file"].as_str().unwrap(),
            c["qualified_name"].as_str().unwrap(),
        );
        let path = doc["files"][file]["path"].as_str().unwrap();
        let line = if named[&(file, name)] > 1 {
            format!("@{}", c["start_line"])
        } else {
            String::new()
        };
        format!("{path}:{name}{line}")
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let sure = e["confidence"] == "high";
            let mark = if sure { "" } else { " ?" };
            format!("{} -> {}{mark}", node(&e["src"]), node(&e["dst"]))
                .replace("A.lean:", "")
        })
        .collect()
}

#[test]
fn lean_names_reach_what_lean_would_find() {
    let mut wrong = Vec::new();
    for (name, files, want) in ROWS {
        let got = edges(files);
        let want: BTreeSet<String> = want.iter().map(|e| e.to_string()).collect();
        if got != want {
            wrong.push(format!(
                "{name}: missing {:?}, extra {:?}",
                want.difference(&got).collect::<Vec<_>>(),
                got.difference(&want).collect::<Vec<_>>()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Names of the dead-code findings, at any confidence.
fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let tmp = TempDir::new().unwrap();
    for (name, body) in files {
        fs::write(tmp.path().join(name), body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .args(["--dead-code", "--no-graph", "--dead-code-format", "json"])
        .args(["--dead-code-confidence", "low"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_declaration_lean_finds_by_attribute_is_not_dead() {
    let found = dead(&[(
        "A.lean",
        r#"class Sh (α : Type) where
  sh : α
@[simp] theorem s : 1 = 1 := rfl
@[ext] theorem e : 1 = 1 := rfl
instance : Sh Nat := ⟨1⟩
macro "mytac" : tactic => `(tactic| trivial)
structure Mentioned where
  x : Nat
@[simp] theorem m (p : Mentioned) : 1 = 1 := rfl
private def used (n : Nat) := n
@[simp] theorem u (p : Mentioned) : used p.x = Sh.sh := rfl
@[inline] def unused (n : Nat) := n
private theorem alone : 1 = 1 := rfl
"#,
    )]);
    let want = ["alone", "unused"].map(String::from).into();
    assert_eq!(found, want);
}

/// `y.map` of an unknown `y` may be any type's `map`: no edge, but nothing
/// says the tree's own is unused either.
#[test]
fn a_member_no_type_settles_has_no_edge_and_is_not_dead() {
    let found = dead(&[(
        "A.lean",
        r#"structure P where
  x : Nat
private def P.map (p : P) := p.x
private theorem P.comp (p : P) : p.x = p.x := rfl
private def P.gone (p : P) := p.x
@[simp] theorem f : (fun y => y.map) = (fun y => y.map) := by exact .comp 1
"#,
    )]);
    assert_eq!(found, ["P.gone"].map(String::from).into());
}
