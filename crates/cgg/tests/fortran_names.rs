//! Fortran: names by scope, derived types and their bindings, generics,
//! interfaces and submodules.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(args)
        .args(["--jobs", "1"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json")
}

/// The edges of `files`, one `file:line -> file:line name confidence` each,
/// are `want` and no others.
#[track_caller]
fn edges_with(files: &[(&str, &str)], flags: &[&str], want: &[&str]) {
    let mut args = vec!["-t", "json", "--no-entry-nodes"];
    args.extend(flags);
    let doc = run(files, &args);
    let node = |id: &serde_json::Value| &doc["callables"][id.as_str().unwrap_or("")];
    let file = |n: &serde_json::Value| {
        let path = &doc["files"][n["file"].as_str().unwrap_or("")]["path"];
        let path = path.as_str().unwrap_or("").replace('\\', "/");
        let known = files.iter().map(|(f, _)| *f);
        known
            .filter(|f| path.ends_with(&format!("/{f}")))
            .max_by_key(|f| f.len())
            .unwrap_or("")
    };
    let mut got: Vec<String> = doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{}:{} -> {}:{} {} {}",
                file(node(&e["src"])),
                e["site_line"],
                file(node(&e["dst"])),
                node(&e["dst"])["start_line"],
                node(&e["dst"])["qualified_name"].as_str().unwrap_or(""),
                e["confidence"].as_str().unwrap_or("")
            )
        })
        .collect();
    got.sort();
    let mut want: Vec<String> = want.iter().map(|w| w.to_string()).collect();
    want.sort();
    assert_eq!(got, want);
}

#[track_caller]
fn edges(files: &[(&str, &str)], want: &[&str]) {
    edges_with(files, &[], want);
}

/// The functions `--dead-code` reports, at any confidence.
fn dead(files: &[(&str, &str)]) -> Vec<String> {
    let args =
        "--no-graph --dead-code --dead-code-format json --dead-code-confidence low";
    let doc = run(files, &args.split(' ').collect::<Vec<_>>());
    let mut names: Vec<String> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap_or("").to_string())
        .collect();
    names.sort();
    names
}

/// `x%go()` is the binding of the type `x` is declared with, inherited,
/// overridden or reached through the parent component.
#[test]
fn a_type_bound_call_runs_the_binding_of_the_declared_type() {
    edges(
        &[(
            "a.f90",
            r"module m
type :: a
contains
 procedure :: go => go_a
 procedure :: base => base_a
end type
type, extends(a) :: b
contains
 procedure :: go => go_b
end type
contains
subroutine go_a(self)
 class(a) :: self
end subroutine
subroutine base_a(self)
 class(a) :: self
end subroutine
subroutine go_b(self)
 class(b) :: self
 call self%a%go()
end subroutine
subroutine u1(x)
 type(a) :: x
 call x%go()
end subroutine
subroutine u2(x)
 class(a) :: x
 call x%go()
end subroutine
subroutine u3(x)
 type(b) :: x
 call x%go()
end subroutine
subroutine u4(x)
 class(b) :: x
 call x%go()
 call x%base()
end subroutine
end module
",
        )],
        &[
            "a.f90:20 -> a.f90:12 m::go_a high",
            "a.f90:24 -> a.f90:12 m::go_a high",
            "a.f90:28 -> a.f90:12 m::go_a high",
            "a.f90:32 -> a.f90:18 m::go_b high",
            "a.f90:36 -> a.f90:18 m::go_b high",
            "a.f90:37 -> a.f90:15 m::base_a high",
        ],
    );
}

/// `generic :: set => …` in an extending type adds to the inherited name,
/// and an overridden specific is the override.
#[test]
fn a_generic_binding_adds_to_the_one_it_inherits() {
    edges(
        &[(
            "a.f90",
            r"module m
type :: a
contains
 procedure :: s_int
 procedure :: s_real
 generic :: set => s_int, s_real
end type
type, extends(a) :: b
contains
 procedure :: s_char
 procedure :: s_real => s_real_b
 generic :: set => s_char
end type
contains
subroutine s_int(self, v)
 class(a) :: self
 integer :: v
end subroutine
subroutine s_real(self, v)
 class(a) :: self
 real :: v
end subroutine
subroutine s_real_b(self, v)
 class(b) :: self
 real :: v
end subroutine
subroutine s_char(self, v)
 class(b) :: self
 character(*) :: v
end subroutine
subroutine u(x)
 type(b) :: x
 call x%set(1)
 call x%set(2.0)
 call x%set('c')
end subroutine
end module
",
        )],
        &[
            "a.f90:33 -> a.f90:15 m::s_int high",
            "a.f90:34 -> a.f90:23 m::s_real_b high",
            "a.f90:35 -> a.f90:27 m::s_char high",
        ],
    );
}

/// `pass(me)`, `nopass`, and a procedure component that holds a value.
#[test]
fn the_passed_object_is_not_an_argument() {
    edges(
        &[(
            "a.f90",
            r"module m
type :: a
 procedure(cb), pointer, nopass :: hook => null()
contains
 procedure, pass(me) :: put => put_a
 procedure, nopass :: make => make_a
end type
abstract interface
 subroutine cb()
 end subroutine
end interface
contains
subroutine put_a(n, me)
 integer :: n
 class(a) :: me
end subroutine
integer function make_a(n)
 integer :: n
end function
subroutine u(x)
 type(a) :: x
 integer :: k
 call x%put(3)
 k = x%make(3)
 call x%hook()
end subroutine
end module
",
        )],
        &[
            "a.f90:23 -> a.f90:13 m::put_a high",
            "a.f90:24 -> a.f90:17 m::make_a high",
        ],
    );
}

/// A `type is` branch sees the type it names, the code after it the
/// declared one.
#[test]
fn select_type_gives_the_type_of_its_branch() {
    edges(
        &[(
            "a.f90",
            r"module m
type :: a
contains
 procedure :: go => go_a
end type
type, extends(a) :: b
contains
 procedure :: go => go_b
 procedure :: extra
end type
contains
subroutine go_a(self)
 class(a) :: self
end subroutine
subroutine go_b(self)
 class(b) :: self
end subroutine
subroutine extra(self)
 class(b) :: self
end subroutine
subroutine u(x)
 class(a) :: x
 select type (y => x)
 type is (b)
  call y%extra()
 class is (a)
  call y%go()
 end select
 select type (x)
 type is (b)
  call x%extra()
  call x%go()
 end select
 call x%go()
end subroutine
end module
",
        )],
        &[
            "a.f90:25 -> a.f90:18 m::extra high",
            "a.f90:27 -> a.f90:12 m::go_a high",
            "a.f90:31 -> a.f90:18 m::extra high",
            "a.f90:32 -> a.f90:15 m::go_b high",
            "a.f90:34 -> a.f90:12 m::go_a high",
        ],
    );
}

/// A deferred binding reaches the types that implement it, at `medium`; a
/// call on one of them is its own.
#[test]
fn a_deferred_binding_reaches_the_extending_types() {
    edges(
        &[(
            "a.f90",
            r"module m
type, abstract :: shape
contains
 procedure(area_i), deferred :: area
 procedure :: report
end type
abstract interface
 real function area_i(self)
 import shape
 class(shape) :: self
 end function
end interface
type, extends(shape) :: sq
contains
 procedure :: area => sq_area
end type
type, extends(shape) :: ci
contains
 procedure :: area => ci_area
end type
contains
real function sq_area(self)
 class(sq) :: self
end function
real function ci_area(self)
 class(ci) :: self
end function
subroutine report(self)
 class(shape) :: self
 print *, self%area()
end subroutine
subroutine u(s)
 type(sq) :: s
 print *, s%area()
 call s%report()
end subroutine
end module
",
        )],
        &[
            "a.f90:30 -> a.f90:22 m::sq_area medium",
            "a.f90:30 -> a.f90:25 m::ci_area medium",
            "a.f90:34 -> a.f90:22 m::sq_area high",
            "a.f90:35 -> a.f90:28 m::report high",
        ],
    );
}

/// By the rank of an element and of a section; a vector subscript is not
/// read, so both specifics stay.
#[test]
fn a_generic_name_is_narrowed_by_rank() {
    edges(
        &[(
            "a.f90",
            r"module m
interface f
 module procedure f0, f1
end interface
contains
subroutine f0(x)
 real :: x
end subroutine
subroutine f1(x)
 real :: x(:)
end subroutine
subroutine u
 real :: a(9)
 integer :: ix(3), i
 call f(a(ix))
 call f(a(i))
 call f(a(2:3))
end subroutine
end module
",
        )],
        &[
            "a.f90:15 -> a.f90:6 m::f0 medium",
            "a.f90:15 -> a.f90:9 m::f1 medium",
            "a.f90:16 -> a.f90:6 m::f0 high",
            "a.f90:17 -> a.f90:9 m::f1 high",
        ],
    );
}

/// A generic name is narrowed by keyword and type.
#[test]
fn a_generic_name_is_narrowed_by_keyword_and_type() {
    edges(
        &[(
            "a.f90",
            r"module m
interface s
 module procedure s1, s2
end interface
contains
subroutine s1(a, flag)
 integer :: a
 logical, optional :: flag
end subroutine
subroutine s2(a, name)
 integer :: a
 character(*) :: name
end subroutine
subroutine u
 call s(1)
 call s(1, flag=.true.)
 call s(1, name='x')
 call s(1, 'x')
end subroutine
end module
",
        )],
        &[
            "a.f90:15 -> a.f90:6 m::s1 high",
            "a.f90:16 -> a.f90:6 m::s1 high",
            "a.f90:17 -> a.f90:10 m::s2 high",
            "a.f90:18 -> a.f90:10 m::s2 high",
        ],
    );
}

/// A generic name collects the specifics of the modules it extends.
#[test]
fn a_generic_name_collects_the_specifics_of_the_modules_it_extends() {
    edges(
        &[(
            "a.f90",
            r"module m1
interface show
 module procedure show_i
end interface
contains
subroutine show_i(i)
 integer :: i
end subroutine
end module
module m2
use m1
interface show
 module procedure show_r
end interface
contains
subroutine show_r(r)
 real :: r
end subroutine
end module
subroutine u
use m2
call show(1)
call show(1.0)
end subroutine
",
        )],
        &[
            "a.f90:22 -> a.f90:6 m1::show_i high",
            "a.f90:23 -> a.f90:16 m2::show_r high",
        ],
    );
}

/// `pt(1)` is the function; `pt(1.0, 2.0)` builds the type and calls
/// nothing.
#[test]
fn a_constructor_generic_takes_only_what_its_function_takes() {
    edges(
        &[(
            "a.f90",
            r"module m
type :: pt
 real :: x, y
end type
interface pt
 module procedure pt_from_int
end interface
contains
type(pt) function pt_from_int(i) result(p)
 integer, intent(in) :: i
end function
subroutine u
 type(pt) :: p
 p = pt(1)
 p = pt(1.0, 2.0)
end subroutine
end module
",
        )],
        &["a.f90:14 -> a.f90:9 m::pt_from_int high"],
    );
}

/// Interfaces and type-bound generics; operands of the language's own
/// types are the language's.
#[test]
fn operators_run_the_procedure_that_takes_the_operands() {
    edges(
        &[(
            "a.f90",
            r"module m
type :: v
contains
 procedure :: add
 procedure :: assign_r
 generic :: operator(+) => add
 generic :: assignment(=) => assign_r
end type
interface operator(==)
 module procedure eq_v
end interface
interface operator(.not.)
 module procedure not_v
end interface
interface operator(.cross.)
 module procedure cross
end interface
contains
type(v) function add(a, b)
 class(v), intent(in) :: a
 type(v), intent(in) :: b
end function
subroutine assign_r(a, r)
 class(v), intent(inout) :: a
 real, intent(in) :: r
end subroutine
logical function eq_v(a, b)
 type(v), intent(in) :: a, b
end function
logical function not_v(a)
 type(v), intent(in) :: a
end function
type(v) function cross(a, b)
 type(v), intent(in) :: a, b
end function
subroutine u(a, b)
 type(v) :: a, b, c
 logical :: l
 integer :: i, j
 c = a + b
 c = 1.0
 l = a == b
 l = .not. a
 c = a .cross. b
 c = a
 i = i + j
 l = i == j
 l = .not. l
end subroutine
end module
",
        )],
        &[
            "a.f90:40 -> a.f90:19 m::add high",
            "a.f90:41 -> a.f90:23 m::assign_r high",
            "a.f90:42 -> a.f90:27 m::eq_v high",
            "a.f90:43 -> a.f90:30 m::not_v high",
            "a.f90:44 -> a.f90:33 m::cross high",
        ],
    );
}

/// Whole, `only:` and renamed; a module that holds the function of the
/// name is still called.
#[test]
fn an_array_of_a_used_module_is_not_a_call() {
    edges(
        &[
            (
                "a.f90",
                r"module data
real :: work(10)
real, allocatable :: grid(:,:)
end module
",
            ),
            (
                "b.f90",
                r"module other
contains
real function work(i)
integer::i
work=i
end function
real function grid(i,j)
integer::i,j
grid=i
end function
end module other
",
            ),
            (
                "c.f90",
                r"subroutine q()
use data
real::x
x=work(1)+grid(1,2)
end subroutine
subroutine q2()
use data, only: work
real::x
x=work(1)
end subroutine
subroutine q3()
use data, only: w=>work
print *, w(1)
end subroutine
subroutine q4()
use other
print *, work(1)
end subroutine
",
            ),
        ],
        &["c.f90:17 -> b.f90:3 other::work high"],
    );
}

/// An array of the own module is not a call.
#[test]
fn an_array_of_the_own_module_is_not_a_call() {
    edges(
        &[(
            "a.f90",
            r"module m
real :: table(10)
real, allocatable :: w(:)
real :: s
contains
subroutine u
 real :: x
 x = table(1) + w(2)
end subroutine
end module
module n
contains
real function table(i)
end function
real function w(i)
end function
end module
",
        )],
        &[],
    );
}

/// `type, public ::` under a default `private`: the type is known, so its
/// component's rank picks the specific.
#[test]
fn access_attributes_count_as_access_statements() {
    edges(
        &[(
            "a.f90",
            r"module v
implicit none ; private
type, public :: t1
 real, pointer :: s(:,:,:) => NULL()
end type
type, public :: t2 ; private
 real, public :: s(3,3,3)
end type
end module
module ckm
interface ck
 module procedure ck2, ck3
end interface
contains
subroutine ck2(a)
 real :: a(:,:)
end subroutine
subroutine ck3(a)
 real :: a(:,:,:)
end subroutine
end module
module w
use v
use ckm
contains
subroutine u1(tv)
type(t1) :: tv
call ck(tv%s)
end subroutine
subroutine u2(tv)
type(t2) :: tv
call ck(tv%s)
end subroutine
end module
",
        )],
        &[
            "a.f90:28 -> a.f90:18 ckm::ck3 high",
            "a.f90:32 -> a.f90:18 ckm::ck3 high",
        ],
    );
}

/// A private name is not imported.
#[test]
fn a_private_name_is_not_imported() {
    edges(
        &[
            (
                "a.f90",
                r"module ma
private :: hid
contains
subroutine hid()
end subroutine
end module
",
            ),
            (
                "b.f90",
                r"module mb
contains
subroutine hid()
end subroutine
end module
",
            ),
            (
                "c.f90",
                r"subroutine q()
use ma
use mb
call hid()
end subroutine
",
            ),
        ],
        &["c.f90:4 -> b.f90:3 mb::hid high"],
    );
}

/// A name is followed through re exports and renames.
#[test]
fn a_name_is_followed_through_re_exports_and_renames() {
    edges(
        &[
            (
                "a.f90",
                r"module ma
contains
subroutine deep()
end subroutine
end module ma
",
            ),
            (
                "b.f90",
                r"module mb
use ma
implicit none
private
public :: deep
end module
",
            ),
            (
                "c.f90",
                r"program p
use mb
call deep()
end program
",
            ),
            (
                "d.f90",
                r"module mc
use ma, only: shallow => deep
end module
",
            ),
            (
                "e.f90",
                r"subroutine q()
use mc
call shallow()
end subroutine
",
            ),
            (
                "f.f90",
                r"subroutine q2()
use mc, only: xx => shallow
call xx()
end subroutine
",
            ),
        ],
        &[
            "c.f90:3 -> a.f90:3 ma::deep high",
            "e.f90:3 -> a.f90:3 ma::deep high",
            "f.f90:3 -> a.f90:3 ma::deep high",
        ],
    );
}

/// An interface body yields to the procedure.
#[test]
fn an_interface_body_yields_to_the_procedure() {
    edges(
        &[(
            "a.f90",
            r"module m
interface
real function g(x)
real::x
end function
end interface
end module
subroutine q()
real::y
interface
real function g(x)
real::x
end function
end interface
y=g(1.0)
end subroutine
real function g(x)
real::x
g=x
end function
",
        )],
        &["a.f90:15 -> a.f90:17 g high"],
    );
}

/// The interface of a dummy is not the module procedure.
#[test]
fn the_interface_of_a_dummy_is_not_the_module_procedure() {
    edges(
        &[(
            "a.f90",
            r"module m
contains
subroutine apply(f)
 interface
  subroutine f(x)
   real :: x
  end subroutine
 end interface
 call f(1.0)
end subroutine
subroutine f(x)
 real :: x
end subroutine
subroutine u
 call apply(f)
end subroutine
end module
",
        )],
        &["a.f90:15 -> a.f90:3 m::apply high"],
    );
}

/// An external procedure is found in any file.
#[test]
fn an_external_procedure_is_found_in_any_file() {
    edges(
        &[
            (
                "a.f90",
                r"subroutine q()
external :: work
call work()
end subroutine
",
            ),
            (
                "b.f90",
                r"subroutine work()
end subroutine
",
            ),
            (
                "c.f90",
                r"subroutine q2()
real, external :: fun
print *, fun(1.0)
end subroutine
real function fun(x)
real::x
fun=x
end function
",
            ),
        ],
        &[
            "a.f90:3 -> b.f90:1 work high",
            "c.f90:3 -> c.f90:5 fun high",
        ],
    );
}

/// A bare call reaches the external procedure of another file.
#[test]
fn a_bare_call_reaches_the_external_procedure_of_another_file() {
    edges(
        &[
            (
                "a.f90",
                r"subroutine lib1()
end subroutine
subroutine u()
call lib1()
end subroutine
",
            ),
            (
                "b.f90",
                r"subroutine v()
call lib1()
end subroutine
block data bd
common /x/ y
end block data
",
            ),
        ],
        &[
            "a.f90:4 -> a.f90:1 lib1 high",
            "b.f90:2 -> a.f90:1 lib1 high",
        ],
    );
}

/// Module copies go to the nearest.
#[test]
fn module_copies_go_to_the_nearest() {
    edges(
        &[
            (
                "p1/m.f90",
                r"module util
contains
subroutine go()
end subroutine
end module util
",
            ),
            (
                "p1/main.f90",
                r"program a
use util
call go()
end program
",
            ),
            (
                "p2/m.f90",
                r"module util
contains
subroutine go()
end subroutine
end module util
",
            ),
            (
                "p2/main.f90",
                r"program b
use util
call go()
end program
",
            ),
        ],
        &[
            "p1/main.f90:3 -> p1/m.f90:3 util::go medium",
            "p2/main.f90:3 -> p2/m.f90:3 util::go medium",
        ],
    );
}

/// Interface bodies, `module procedure` bodies and a helper of the
/// submodule.
#[test]
fn a_submodule_procedure_is_its_modules() {
    edges(
        &[
            (
                "a.f90",
                r"module pm
interface
module subroutine work(x)
real::x
end subroutine
module function fw(x) result(r)
real::x,r
end function
end interface
end module
",
            ),
            (
                "b.f90",
                r"submodule (pm) impl
contains
module procedure work
call helper()
end procedure
module function fw(x) result(r)
real::x,r
r=x
end function
subroutine helper()
end subroutine
end submodule
",
            ),
            (
                "c.f90",
                r"program p
use pm
real::y
call work(1.0)
y=fw(2.0)
end program
",
            ),
        ],
        &[
            "b.f90:4 -> b.f90:10 pm::helper high",
            "c.f90:4 -> b.f90:3 pm::work high",
            "c.f90:5 -> b.f90:6 pm::fw high",
        ],
    );
}

/// A submodule of a submodule sees its parents helpers.
#[test]
fn a_submodule_of_a_submodule_sees_its_parents_helpers() {
    edges(
        &[(
            "a.f90",
            r"module p
interface
 module subroutine a
 end subroutine
 module subroutine b
 end subroutine
end interface
end module
submodule (p) c1
contains
module subroutine a
 call helper
 call b
end subroutine
subroutine helper
end subroutine
end submodule
submodule (p:c1) c2
contains
module subroutine b
 call helper
end subroutine
end submodule
",
        )],
        &[
            "a.f90:12 -> a.f90:15 p::helper high",
            "a.f90:13 -> a.f90:20 p::b high",
            "a.f90:21 -> a.f90:15 p::helper high",
        ],
    );
}

/// The one of its name in the module is everybody else's.
#[test]
fn an_internal_procedure_belongs_to_its_host() {
    edges(
        &[
            (
                "a.f90",
                r"module m
contains
subroutine help()
end subroutine
subroutine a()
call help()
contains
subroutine help()
end subroutine
end subroutine
subroutine b()
call help()
end subroutine
subroutine c()
call only_in_c()
contains
subroutine only_in_c()
call help()
end subroutine
end subroutine
end module m
",
            ),
            (
                "b.f90",
                r"subroutine outer()
use m
call help()
call only_in_c()
end subroutine
",
            ),
        ],
        &[
            "a.f90:12 -> a.f90:3 m::help high",
            "a.f90:15 -> a.f90:17 m::only_in_c high",
            "a.f90:18 -> a.f90:3 m::help high",
            "a.f90:6 -> a.f90:8 m::help high",
            "b.f90:3 -> a.f90:3 m::help high",
        ],
    );
}

/// An entry is the procedure it is written in.
#[test]
fn an_entry_is_the_procedure_it_is_written_in() {
    edges(
        &[(
            "a.f90",
            r"module m
contains
subroutine main1()
return
entry alt()
end subroutine
subroutine q()
call alt()
end subroutine
end module m
",
        )],
        &["a.f90:8 -> a.f90:3 m::main1 high"],
    );
}

/// Both arms of an ifdef stay.
#[test]
fn both_arms_of_an_ifdef_stay() {
    edges(
        &[(
            "a.F90",
            r"module m
contains
#ifdef MPI
subroutine go()
end subroutine
#else
subroutine go()
end subroutine
#endif
subroutine q()
#ifdef MPI
call go()
#else
call go()
#endif
end subroutine
end module m
",
        )],
        &[
            "a.F90:12 -> a.F90:4 m::go medium",
            "a.F90:12 -> a.F90:7 m::go medium",
            "a.F90:14 -> a.F90:4 m::go medium",
            "a.F90:14 -> a.F90:7 m::go medium",
        ],
    );
}

/// A scalar function calls itself; one that returns an array indexes it.
#[test]
fn a_functions_own_name_is_its_result() {
    edges(
        &[(
            "a.f90",
            r"module m
contains
recursive function fact(n) result(r)
 integer :: n, r
 r = n * fact(n-1)
end function
recursive integer function fib(n)
 integer :: n
 fib = fib(n-1) + fib(n-2)
end function
function vec(n)
 integer :: n
 real :: vec(n)
 vec(1) = 2.0
 vec(2) = vec(1)
end function
end module
",
        )],
        &[
            "a.f90:5 -> a.f90:3 m::fact high",
            "a.f90:9 -> a.f90:7 m::fib high",
            "a.f90:9 -> a.f90:7 m::fib high",
        ],
    );
}

/// A bind c interface keeps its edges.
#[test]
fn a_bind_c_interface_keeps_its_edges() {
    edges(
        &[
            (
                "a.f90",
                r#"module m
use iso_c_binding
interface
subroutine cwork(x) bind(c,name="c_work")
import
real(c_float),value::x
end subroutine
end interface
contains
subroutine q()
call cwork(1.0)
end subroutine
subroutine fromc() bind(c,name="f_from_c")
end subroutine
end module
"#,
            ),
            (
                "b.c",
                r"void f_from_c(void);
void c_work(float x){ f_from_c(); }
",
            ),
        ],
        &[
            "a.f90:11 -> a.f90:4 m::cwork high",
            "b.c:2 -> b.c:1 f_from_c high",
        ],
    );
}

/// Passed as an argument, or the target of a procedure pointer: in use.
/// The default graph draws no edge for either.
#[test]
fn a_procedure_used_as_a_value_is_not_dead() {
    let files = [(
        "a.f90",
        r"module m
abstract interface
 real function fn(x)
 real :: x
 end function
end interface
procedure(fn), pointer :: gp => null()
type :: h
 procedure(fn), pointer, nopass :: f => null()
end type
contains
real function sq(x)
 real :: x
end function
real function cu(x)
 real :: x
end function
real function app(f, x)
 procedure(fn) :: f
 real :: x
 app = f(x)
end function
subroutine u
 type(h) :: o
 real :: r
 gp => sq
 o%f => cu
 r = gp(1.0) + o%f(2.0)
 r = app(sq, 2.0)
end subroutine
end module
",
    )];
    assert_eq!(dead(&files), ["m::u"]);
    edges(&files, &["a.f90:29 -> a.f90:18 m::app high"]);
    edges_with(
        &files,
        &["--reference-edges"],
        &[
            "a.f90:26 -> a.f90:12 m::sq medium",
            "a.f90:27 -> a.f90:15 m::cu medium",
            "a.f90:29 -> a.f90:12 m::sq medium",
            "a.f90:29 -> a.f90:18 m::app high",
        ],
    );
}

/// `final ::` procedures run when an object goes out of scope; one no type
/// names is still reported.
#[test]
fn a_final_procedure_is_not_dead() {
    assert_eq!(
        dead(&[(
            "a.f90",
            r"module m
type :: t
contains
 final :: done, done_arr
end type
contains
subroutine done(x)
 type(t) :: x
 call log_it
end subroutine
subroutine done_arr(x)
 type(t) :: x(:)
end subroutine
subroutine log_it
end subroutine
subroutine unused
end subroutine
end module
",
        )]),
        ["m::unused"]
    );
}

/// The bodies of a generic interface name its procedures, wherever those
/// are written; an interface without a name says nothing about use.
#[test]
fn a_specific_of_a_generic_interface_is_not_dead() {
    assert_eq!(
        dead(&[
            (
                "a.f90",
                r"module p
interface run
 module function run_a(s) result(r)
  integer :: s, r
 end function
 module subroutine run_b(s)
  character(*) :: s
 end subroutine
end interface
interface plain
 subroutine ext_a(i)
  integer :: i
 end subroutine
end interface
interface
 module subroutine lone(s)
  integer :: s
 end subroutine
end interface
end module
",
            ),
            (
                "b.f90",
                r"submodule (p) c
contains
module function run_a(s) result(r)
  integer :: s, r
end function
module procedure run_b
end procedure
module subroutine lone(s)
  integer :: s
end subroutine
end submodule
subroutine ext_a(i)
 integer :: i
end subroutine
",
            )
        ]),
        ["p::lone"]
    );
}

/// A name an unknown module may supply is not another module's that the
/// caller does not use.
#[test]
fn a_module_not_in_the_tree_leaves_the_call_open() {
    edges(
        &[(
            "a.f90",
            r"module a
contains
subroutine work
end subroutine
end module
module b
use netcdf
contains
subroutine u
 call work
 call nf90_open
end subroutine
end module
",
        )],
        &[],
    );
}

/// In fixed form, in the file.
#[test]
fn an_entry_of_an_external_procedure_is_found() {
    edges(
        &[(
            "a.f",
            r#"      SUBROUTINE D(N)
      INTEGER N
      CALL ALT(1.0)
      IF (N .GT. 1) CALL ALT(1.0)
      IF (N .GT. 1) CALL S2(1)
      END
      SUBROUTINE SOLVE(X)
      Y = X
      ENTRY ALT(X)
      Y = X
      END
      SUBROUTINE S2(N)
      END
"#,
        )],
        &[
            "a.f:3 -> a.f:7 SOLVE high",
            "a.f:4 -> a.f:7 SOLVE high",
            "a.f:5 -> a.f:12 S2 high",
        ],
    );
}

/// Free form.
#[test]
fn an_entry_is_found_in_another_file() {
    edges(
        &[
            (
                "a.f90",
                r#"subroutine d(n)
  integer :: n
  call alt(1.0)
  if (n > 1) call alt(1.0)
end subroutine
"#,
            ),
            (
                "b.f90",
                r#"subroutine solve(x)
  y = x
  entry alt(x)
  y = x
end subroutine
"#,
            ),
        ],
        &[
            "a.f90:3 -> b.f90:1 solve high",
            "a.f90:4 -> b.f90:1 solve high",
        ],
    );
}

/// Two programs of one tree, each with its own.
#[test]
fn copies_of_an_entry_go_to_the_nearest() {
    edges(
        &[
            (
                "p1/m.f",
                r#"      SUBROUTINE S1
      ENTRY ALT(X)
      END
"#,
            ),
            (
                "p1/u.f",
                r#"      SUBROUTINE U
      CALL ALT(1.0)
      END
"#,
            ),
            (
                "p2/m.f",
                r#"      SUBROUTINE S2
      ENTRY ALT(X)
      END
"#,
            ),
            (
                "p2/u.f",
                r#"      SUBROUTINE U
      CALL ALT(1.0)
      END
"#,
            ),
        ],
        &[
            "p1/u.f:2 -> p1/m.f:1 S1 medium",
            "p2/u.f:2 -> p2/m.f:1 S2 medium",
        ],
    );
}

/// A private one, and a function's that is `call`ed: no edge, and the
/// calls are in the unresolved list. The function reference has its edge.
#[test]
fn a_call_that_reaches_no_entry_is_recorded() {
    let files = [(
        "a.f90",
        r#"module m
  private :: hid
contains
  subroutine s
  entry hid(x)
  end subroutine
end module
real function f(x)
  real :: x, g
  entry g(x)
  g = x
end function
subroutine u
  use m
  real, external :: g
  call hid(1.0)
  y = g(1.0)
end subroutine
subroutine v
  use nowhere
  call g(1.0)
  call hid(1.0)
end subroutine
subroutine w
  external g
  call apply(g)
end subroutine
subroutine apply(h)
  external h
end subroutine
"#,
    )];
    edges(
        &files,
        &[
            "a.f90:17 -> a.f90:8 f high",
            "a.f90:26 -> a.f90:28 apply high",
        ],
    );
    let doc = run(&files, &["-t", "json", "--no-entry-nodes"]);
    let mut got: Vec<(u64, &str, &str)> = doc["unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| {
            (
                u["site_line"].as_u64().unwrap(),
                u["name"].as_str().unwrap(),
                u["reason"]["stage"].as_str().unwrap(),
            )
        })
        .collect();
    got.sort_unstable();
    let stage = "candidates-in-other-files";
    assert_eq!(
        got,
        [(16, "hid", stage), (21, "g", stage), (22, "hid", stage)]
    );
}

/// Arithmetic takes the wider type and the array's rank, a range of a
/// character variable is a character, and the intrinsics follow their name
/// or their argument.
#[test]
fn expressions_have_a_type_and_a_rank() {
    edges(
        &[
            (
                "m.f90",
                r#"module gm
  implicit none
  type base
    integer :: i
    real :: w(4)
    real, allocatable :: q(:,:)
  end type
  type, extends(base) :: kid
  end type
  interface p
    module procedure p_int, p_real, p_char, p_log, p_vec, p_mat, p_base
  end interface
  interface e
    module procedure e_scalar, e_text
  end interface
  interface o
    module procedure o_one, o_two
  end interface
  interface s
    module procedure s_star, s_int
  end interface
  interface assignment(=)
    module procedure from_int
  end interface
  interface operator(.dot.)
    module procedure dotv
  end interface
contains
  subroutine p_int(x)
    integer :: x
  end subroutine
  subroutine p_real(x)
    real :: x
  end subroutine
  subroutine p_char(x)
    character(*) :: x
  end subroutine
  subroutine p_log(x)
    logical :: x
  end subroutine
  subroutine p_vec(x)
    real, dimension(:) :: x
  end subroutine
  subroutine p_mat(x)
    real :: x(:,:)
  end subroutine
  subroutine p_base(x)
    class(base) :: x
  end subroutine
  elemental subroutine e_scalar(x)
    real, intent(in) :: x
  end subroutine
  subroutine e_text(x)
    character(*) :: x
  end subroutine
  subroutine o_one(x, flag)
    real :: x
    logical, optional :: flag
  end subroutine
  subroutine o_two(x, y, flag)
    real :: x, y
    logical, optional :: flag
  end subroutine
  subroutine s_star(x)
    class(*) :: x
  end subroutine
  subroutine s_int(x)
    integer :: x(:)
  end subroutine
  subroutine from_int(a, b)
    type(base), intent(out) :: a
    integer, intent(in) :: b
  end subroutine
  real function dotv(a, b)
    real, intent(in) :: a(:), b(:)
  end function
end module
"#,
            ),
            (
                "u.f90",
                r#"subroutine u(n, z, c, k)
  use gm
  implicit none
  integer :: n
  real :: z(n), m(3,3)
  character(4) :: c
  complex :: k
  call p(-n + 2)
  call p(z + 1.0)
  call p(n * 1.0)
  call p(n / 2)
  call p((n))
  call p(c(1:2))
  call p(2 * m)
  call p(real(n))
  call p(real(z))
  call p(int(z(1)))
  call p(sum(z))
  call p(sum(m, mask=m > 1))
  call p(iand(n, 1))
  call p(trim(c))
  call p(max(n, 2))
  call p(abs(k))
  call p(size(m, 1))
  call p(any(z > 1))
end subroutine
"#,
            ),
        ],
        &[
            "u.f90:10 -> m.f90:32 gm::p_real high",
            "u.f90:11 -> m.f90:29 gm::p_int high",
            "u.f90:12 -> m.f90:29 gm::p_int high",
            "u.f90:13 -> m.f90:35 gm::p_char high",
            "u.f90:14 -> m.f90:44 gm::p_mat high",
            "u.f90:15 -> m.f90:32 gm::p_real high",
            "u.f90:16 -> m.f90:41 gm::p_vec high",
            "u.f90:17 -> m.f90:29 gm::p_int high",
            "u.f90:18 -> m.f90:32 gm::p_real high",
            "u.f90:19 -> m.f90:32 gm::p_real high",
            "u.f90:20 -> m.f90:29 gm::p_int high",
            "u.f90:21 -> m.f90:35 gm::p_char high",
            "u.f90:22 -> m.f90:29 gm::p_int high",
            "u.f90:23 -> m.f90:32 gm::p_real high",
            "u.f90:24 -> m.f90:29 gm::p_int high",
            "u.f90:25 -> m.f90:38 gm::p_log high",
            "u.f90:8 -> m.f90:29 gm::p_int high",
            "u.f90:9 -> m.f90:41 gm::p_vec high",
        ],
    );
}

/// Operators of a derived type, a function or array that hides an
/// intrinsic, a name another module supplies, `implicit` statements, and a
/// reduction along a dimension. `p` has more procedures than the cap.
#[test]
fn an_expression_the_program_may_define_has_no_type() {
    edges(
        &[(
            "a.f90",
            r#"module t
  implicit none
  type :: v
  end type
  interface operator(+)
    module procedure add
  end interface
  interface operator(//)
    module procedure cat
  end interface
  interface sum
    module procedure sum_v
  end interface
  interface p
    module procedure p_int, p_real, p_char, p_log, p_vec, p_v
  end interface
contains
  type(v) function add(a, b)
    type(v), intent(in) :: a
    integer, intent(in) :: b
  end function
  type(v) function cat(a, b)
    character(*), intent(in) :: a
    type(v), intent(in) :: b
  end function
  type(v) function sum_v(a)
    integer, intent(in) :: a
  end function
  subroutine p_int(x)
    integer :: x
  end subroutine
  subroutine p_real(x)
    real :: x
  end subroutine
  subroutine p_char(x)
    character(*) :: x
  end subroutine
  subroutine p_log(x)
    logical :: x
  end subroutine
  subroutine p_vec(x)
    real :: x(:)
  end subroutine
  subroutine p_v(x)
    type(v) :: x
  end subroutine
end module
subroutine plain(a, z)
  use t
  implicit none
  type(v) :: a
  real :: z(3,3), real(4)
  logical :: index
  call p(a + 1)
  call p('a' // a)
  call p('a' // unknown(1))
  call p(sum(1))
  call p(real(2))
  call p(undeclared)
  call p(sum(z, 1))
  call p(index)
  call p(a + 1 + 2)
end subroutine
subroutine other(n)
  use t
  use elsewhere, only: trim
  implicit integer (a-z)
  character(3) :: n
  call p(trim(n))
  call p(zed)
end subroutine
subroutine deflt(q)
  use t, only: p, p_int
  real q(3)
  call p(xi)
  call p(ix)
  call p(p_int)
  call p(sin)
  call p(q + ix)
end subroutine
subroutine more(q)
  use t, only: p
  use nowhere
  call p(xi)
  call p(iand(2, 1))
  call p(real(xi))
end subroutine
"#,
        )],
        &[
            "a.f90:54 -> a.f90:18 t::add high",
            "a.f90:55 -> a.f90:22 t::cat high",
            "a.f90:57 -> a.f90:26 t::sum_v high",
            "a.f90:57 -> a.f90:44 t::p_v high",
            "a.f90:58 -> a.f90:32 t::p_real high",
            "a.f90:60 -> a.f90:32 t::p_real medium",
            "a.f90:60 -> a.f90:41 t::p_vec medium",
            "a.f90:61 -> a.f90:38 t::p_log high",
            "a.f90:62 -> a.f90:18 t::add high",
            "a.f90:75 -> a.f90:32 t::p_real high",
            "a.f90:76 -> a.f90:29 t::p_int high",
            "a.f90:79 -> a.f90:41 t::p_vec high",
            "a.f90:85 -> a.f90:29 t::p_int high",
        ],
    );
}

/// Every level asks for the type of the one inside, for each procedure that
/// overloads the intrinsic: asked again each time, this takes minutes.
#[test]
fn nested_calls_of_an_overloaded_intrinsic_are_typed_once() {
    let types = [
        "logical",
        "character(3)",
        "complex",
        "logical, dimension(2)",
    ];
    let mut a = String::from("module m\n  interface max\n");
    for i in 0..types.len() {
        a += &format!("    module procedure max_{i}\n");
    }
    a += "  end interface\ncontains\n";
    for (i, t) in types.iter().enumerate() {
        a += &format!("  integer function max_{i}(a, b)\n    {t} :: a, b\n  end\n");
    }
    a += "end module\nsubroutine u(k)\n  use m\n  call s(";
    a += &"max(".repeat(11);
    a += "k";
    a += &", 1)".repeat(11);
    a += ")\nend subroutine\nsubroutine s(x)\nend subroutine\n";
    edges(&[("a.f90", &a)], &["a.f90:24 -> a.f90:26 s high"]);
}

/// A preprocessor macro among the attributes of a declaration, as in code
/// that is built with static or dynamic memory: `dimension(…)` still says the
/// rank of every name, and a macro alone leaves it unknown.
#[test]
fn a_macro_in_a_declaration_hides_no_dimensions() {
    edges(
        &[(
            "a.F90",
            "module h
  interface post
    module procedure post_0d, post_2d
  end interface
  type cs_t
    real ALLOCABLE_, dimension(NI_,NJ_) :: a, &
      b
    real ALLOCABLE_ :: c, d
    real DIMS_ :: e
    real :: f = 1.0
  end type
contains
  subroutine post_0d(x)
    real, intent(in) :: x
  end subroutine
  subroutine post_2d(x)
    real, intent(in) :: x(:,:)
  end subroutine
  subroutine t(cs)
    type(cs_t), intent(in) :: cs
    call post(cs%a)
    call post(cs%b)
    call post(cs%d)
    call post(cs%e)
    call post(cs%f)
  end subroutine
end module
",
        )],
        &[
            "a.F90:21 -> a.F90:16 h::post_2d high",
            "a.F90:22 -> a.F90:16 h::post_2d high",
            "a.F90:23 -> a.F90:13 h::post_0d medium",
            "a.F90:23 -> a.F90:16 h::post_2d medium",
            "a.F90:24 -> a.F90:13 h::post_0d medium",
            "a.F90:24 -> a.F90:16 h::post_2d medium",
            "a.F90:25 -> a.F90:13 h::post_0d high",
        ],
    );
}
