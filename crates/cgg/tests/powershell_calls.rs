//! PowerShell calls as scripts write them: on the line of a `param(…)`
//! block, in another case than the function, through a class instance, an
//! alias, a module's name or a list the grammar could not read.

use crate::everyday_calls::edges;

/// The edges of one script, without `cls`-only noise: `caller -> callee
/// confidence`.
fn one(src: &str) -> Vec<String> {
    edges(&[("a.ps1", src)]).into_iter().collect()
}

#[test]
fn a_command_on_the_line_of_a_param_block_is_called() {
    let got = one("function A { param($x) Get-H1 $x }\n\
         function B { param() Get-H2 -Y 1 | Get-H1 }\n\
         function C { param([string]$n = \"a)\") return Get-H1 }\n\
         function D { [CmdletBinding()] param($x) begin { Get-H1 } end { Get-H2 } }\n\
         function E { param($x) Get-H1\nGet-H2 }\n\
         function Get-H1 { }\nfunction Get-H2 { }\n");
    assert_eq!(
        got,
        [
            "A -> Get-H1 high",
            "B -> Get-H1 high",
            "B -> Get-H2 high",
            "C -> Get-H1 high",
            "D -> Get-H1 high",
            "D -> Get-H2 high",
            "E -> Get-H1 high",
            "E -> Get-H2 high",
        ]
    );
}

#[test]
fn names_ignore_case() {
    let got = edges(&[
        ("lib.ps1", "function Get-Foo { }\nfunction Get-Two { }\n"),
        (
            "main.ps1",
            ". $PSScriptRoot\\lib.ps1\nfunction A { get-foo; GET-LOCAL }\n\
             function Get-Local { }\n",
        ),
        // The file's own spelling comes before another file's.
        (
            "other.ps1",
            "function get-two { }\nfunction B { Get-Two; get-two }\n",
        ),
    ]);
    let got: Vec<&str> = got.iter().map(String::as_str).collect();
    assert_eq!(
        got,
        [
            "A -> Get-Foo high",
            "A -> Get-Local high",
            "B -> get-two high"
        ]
    );
}

const CLASSES: &str = "class Base { [void] Hook() { } }\n\
    class Foo : Base {\n  [Other]$O\n  Foo() { }\n  [void] Run() { }\n\
      [void] Set([int]$a) { }\n  [void] Set([int]$a, [int]$b) { }\n\
      [void] All() { $this.O.Work(); ([Base]$this).Hook(); $this.X.Work() }\n}\n\
    class Other { [void] Work() { } [void] Run() { } }\n";

#[test]
fn a_receiver_has_the_type_the_script_writes() {
    let src = format!(
        "{CLASSES}function A {{ param([Foo]$x) $x.Run() }}\n\
         function B([foo]$x) {{ $X.run() }}\n\
         function C {{ $f = [Foo]::new(); $f.Run() }}\n\
         function D {{ $f = New-Object Foo; $f.Run() }}\n\
         function E {{ [Foo]$f = Get-Thing; $f.Run() }}\n\
         function N {{ ([Foo]::new()).Run() }}\n\
         function G {{ param([Foo]$x) $x.Set(1, 2) }}\n\
         function U {{ $f = [Foo]::new(); $f = Get-Thing; $f.Run() }}\n"
    );
    let got = one(&src);
    let of = |caller: &str| -> Vec<&str> {
        got.iter()
            .filter_map(|e| e.strip_prefix(&format!("{caller} -> ")))
            .collect()
    };
    for caller in ["A", "B", "E"] {
        assert_eq!(of(caller), ["Foo.Run high"], "{caller}");
    }
    for caller in ["C", "N"] {
        assert_eq!(of(caller), ["Foo.Foo high", "Foo.Run high"], "{caller}");
    }
    assert_eq!(of("D"), ["Foo.Run high"]);
    // Two assignments disagree: any class with a `Run` may be meant.
    assert_eq!(
        of("U"),
        ["Foo.Foo high", "Foo.Run medium", "Other.Run medium"]
    );
    assert_eq!(
        of("Foo.All"),
        ["Base.Hook high", "Other.Work high", "Other.Work medium"]
    );
    // The call's argument count picks the overload: one edge.
    assert_eq!(of("G"), ["Foo.Set high"]);
}

/// `$x.Save()` runs a method: whatever `$x` is, never the function `Save`,
/// and on an unknown value never certainly a class's method.
#[test]
fn a_member_call_is_no_function_call() {
    let got = one("function Save { }\nfunction Get-P { }\n\
         class K { [void] Store() { } [string] ToString() { return '' } }\n\
         function A { $pkg.Book.Save(); $x[0].Save(); \"a\".Save(); $p.Save() }\n\
         function B { (Get-P).Save() }\n\
         function C { $a.b.Store() }\n\
         function D { (Get-P).ToString(); $x.ToString() }\n");
    assert_eq!(
        got,
        ["B -> Get-P high", "C -> K.Store medium", "D -> Get-P high"]
    );
}

#[test]
fn a_quoted_command_and_an_alias_name_their_function() {
    let got = one("Set-Alias gf Get-Foo\nNew-Alias -Name gb -Value Get-Bar\n\
         function Get-Foo { }\nfunction Get-Bar { }\n\
         function A { & 'Get-Foo' -X 1 }\nfunction B { gf; GB }\n\
         function C { & \"$dir\\x.exe\" }\n");
    assert_eq!(
        got,
        [
            "A -> Get-Foo high",
            "B -> Get-Bar high",
            "B -> Get-Foo high"
        ]
    );
}

#[test]
fn a_nested_function_is_its_own_functions() {
    let got = one("function A { function In { Get-A1 }; In }\n\
         function B { function In { Get-B1 }; In }\n\
         function Get-A1 { }\nfunction Get-B1 { }\n");
    assert_eq!(
        got,
        [
            "A -> In high",
            "B -> In high",
            "In -> Get-A1 high",
            "In -> Get-B1 high"
        ]
    );
}

#[test]
fn a_module_qualified_command_is_the_trees_only_for_its_module() {
    let got = edges(&[
        ("Mod/Mod.psd1", "@{ RootModule = 'Impl.psm1' }\n"),
        (
            "Mod/Impl.psm1",
            "function Get-X { }\nfunction Write-Host { }\n",
        ),
        (
            "main.ps1",
            "Import-Module \"$PSScriptRoot/Mod/Mod.psd1\"\n\
             function A { Mod\\Get-X }\nfunction B { Get-X }\n\
             function C { Microsoft.PowerShell.Utility\\Write-Host 1 }\n",
        ),
    ]);
    let got: Vec<&str> = got.iter().map(String::as_str).collect();
    assert_eq!(got, ["A -> Get-X high", "B -> Get-X high"]);
}

/// An unquoted list (`-Function A, B`) and a generic method call end where
/// they end: what follows is still read, and each export is named.
#[test]
fn forms_the_grammar_lost_the_next_statements_after() {
    let got = edges(&[
        (
            "M.psm1",
            "function Get-A { }\nfunction Get-B { }\nfunction Get-P { }\n\
             Export-ModuleMember -Function Get-A, Get-B\n",
        ),
        (
            "main.ps1",
            "Import-Module \"$PSScriptRoot/M.psm1\"\n\
             function A { Select-Object Id, Name\n Get-B }\n\
             function B { $n.GetValue[string]()\n if ($x) { Get-A } }\n\
             function C { $l = @( 'a', `\n 'b' `\n )\n Get-A; Get-P }\n",
        ),
    ]);
    let got: Vec<&str> = got.iter().map(String::as_str).collect();
    assert_eq!(
        got,
        ["A -> Get-B high", "B -> Get-A high", "C -> Get-A high"]
    );
}
