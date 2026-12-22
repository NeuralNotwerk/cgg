# powershell

> Re-checked against 0.17.0 (2026-12-08): a dot-source written inside a function applies only to that function (0.16.1; `Import-Module` and `using` stay file-wide), and `-t json` edges below `high` carry an `uncertain` cause (0.17.0). `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04): AWS SSM documents whose steps run PowerShell are content-detected and their steps are `aws-ssm` entries (0.15.0), the `chocolatey-au` rule was added (0.14.0), and the cast-receiver false high is gone. `powershell.rs` is unchanged since 0.13.3; every other gap below still holds. Most `rules.rs` line numbers have drifted and are updated only where noted.
>
> Revised 2026-11-25 against cgg 0.13.3: `pwsh`/`powershell` shebangs are now detected as PowerShell (WS25), `[T]::new()` binds the class constructor (WS21), `*.Tests.ps1` files are test files and `Test-*` functions are no longer test roots (0.11.1), and `--externals` attributes Verb-Noun cmdlets as stdlib; the other gaps were re-run and still hold. `file:line` citations not otherwise revised date from the 0.11.0 audit and may have drifted.
>
> Changed after 0.21.0, against the notes below: a function's `script:`/`global:`/`local:`/`private:` scope is dropped from its name; dot-sources and `Import-Module` paths through `$PSScriptRoot`, `Split-Path`, `Join-Path` or another variable are resolved (`plugins/include_path.rs`); `.psd1` `FunctionsToExport` and `Export-ModuleMember` root functions; classes record their bases.

The PowerShell plugin is `PowerShellPlugin` in `crates/cgg-lang/src/plugins/powershell.rs`. The file is 592 lines at 0.17.0, including inline tests.

- **Grammar**: the crates.io crate `tree-sitter-powershell`, workspace pin `"0.26"` (Cargo.toml:114, crates/cgg-lang/Cargo.toml:53), loaded as `tree_sitter_powershell::LANGUAGE` (powershell.rs:21-23). Nothing is vendored.
- **Walker**: a single recursive `PowerShellWalker` (powershell.rs:44-404) acts on five node kinds (powershell.rs:62-101):
  - `function_statement` becomes a definition.
  - `class_statement` pushes the class name as scope.
  - `class_method_definition` becomes a method, constructor or static method.
  - `command` becomes a bare reference, or an import for `using`, `Import-Module` or a dot-source.
  - `invokation_expression` becomes a member call with a receiver hint.
- **Optional hooks**: the plugin overrides none of `signals()` (so every `PluginSignals` bit is false, cgg-lang lib.rs:677-679), `max_line_bytes` or `ts_language_for`. It ignores `ExtractCtx` (`_ctx`, powershell.rs:27), so reference sites and registrar verbs are never recorded.
- **Resolver kind**: the plugin trait has no `resolver_kind` method in this tree; the task's checklist names one, but `grep` finds none in `crates/cgg-lang/src/lib.rs`. Resolution uses the generic pipeline.
- **PowerShell-specific resolver code**: only the import arms at cross_file.rs:2292-2324:
  - `using-*` kinds become namespace-open prefixes.
  - `import-module` and `dot-source` are include-like, followed through `collect_include_defs` with budget 4 and trying `path`, `path.psm1` and `path.ps1`.
- **Dead-code class**: the language is listed as `SCRIPT_DRIVEN` (crates/cgg-resolve/src/deadcode/caps.rs:27-36).

Fixtures cited below live under `<scratch>/parity/powershell/` (f1 … f14, bis, bis2). Each was run with `target/release/cgg` 0.11.0 using `-t json -o out.json`. The results were dumped with `show.py` (graph) and `aud.py` (audit sidecar) in the same directory.

## 01. Detection & parsing

- **Extensions `.ps1`, `.psm1`, `.psd1`** (powershell.rs:15-17).
  - f2: `Mod.psm1` and `Mod.psd1` report `extension:.psm1` / `extension:.psd1`.
  - Matching is case-insensitive. f9: `x.PS1` → `extension:.ps1`.
- **Shebangs `pwsh`, `powershell`** (powershell.rs:18-20). On 0.11.0 they never won: detection was a substring test in registration order, and Bash's `sh` matched first (f9: `#!/usr/bin/env pwsh`, `#!/usr/bin/pwsh -NoProfile`, `#!/opt/microsoft/powershell/7/powershell` and even `s2.ps1` were all routed to bash). Since WS25 (0.11.1) the interpreter is the program's basename or the first operand after `env`, matched exactly (or followed by a version). Fixture `lang-docs/powershell/a/a.ps1` (0.13.3, `#!/usr/bin/env pwsh`) → `language: powershell`, `detected_via: shebang:pwsh`.
- **Content detection**: only AWS SSM documents whose steps run PowerShell (`content:ssm`, 0.15.0; `cgg_lang::ssm`): script lines keep their document line, and a command step is wrapped in `ssm_step_<Name>` (attribute `ssm-step:<action>`). 0.15.1 audit fixture `ssm.yaml` (`aws:runPowerShellScript`): `powershell content:ssm`, callables `ssm_step_step1` and `Do-It`, entry `<framework-entry>::network::aws-ssm::step1`.
- **Grammar**: one grammar for all three extensions. `.psd1` manifests parse as a hashtable expression and contribute nothing (f2: `Mod.psd1` gives `parse_status ok`, 0 callables, no facts).
- **Constructs that put the file in `parse_status: error`** with this grammar. Extraction proceeds on the error-recovered tree, with no re-parse or fallback.
  - Constructor chaining `S([string]$n) : base() { … }`: bis2/a.ps1 → `error`. The constructor is still extracted.
  - A call after an inline param block on the same line, `function A { param($Name) B }`: f8 → `error`, and the call `B` is **lost entirely** (no edge, no unresolved record). The same body split over lines (`function C`) yields `C -> B high`.
  - Script invocation by relative path, `./b.ps1 -X 1` inside a function: f13/a.ps1 → `error`.
  - DSC `configuration MyConfig { Node localhost { … } }`: f14 → `error`. `configuration`, `Node` and `File` are recorded as external commands.
- **Depth skip**: the shared `MAX_TREE_DEPTH` (4,000) / `SkipReason::TooDeep` gate applies (cgg/src/lib.rs, per CLAUDE.md). There is no PowerShell-specific handling.
- **Long lines / minified**: `max_line_bytes` is not overridden (default `None`, cgg-lang lib.rs:686-688).
  - f13/long.ps1, a single 3.2 KB line with 800 calls, is analyzed normally.
  - There is no locals spec (locals.rs:380-393), so the 2,000-byte locals rule never applies.

## 02. Callables extracted

Every definition has `visibility: ""`, `attributes: []`, and a `signature_hint` from `super::extract_signature` (text up to the first depth-0 `{`, plugins.rs:75).

- **`function Name { … }`** → `FreeFunction`, named by its `function_name` (powershell.rs:130-160). Test `free_function`; f1 `Get-Greeting`.
- **`function Name($a) { … }`** (parenthesised parameters) → `FreeFunction`, with `signature_hint` `function Format-Name($Value)` (f1).
- **`filter Name { … }`** → `FreeFunction` (it is a `function_statement`). Test `filter_is_callable`; f1 `Double`.
- **`workflow Name { … }`** → `FreeFunction` (f1 `Run-Flow`).
- **Nested `function`** inside a function → a separate `FreeFunction` with a **flat** name. The scope stack is only pushed by classes, so nesting is invisible in the name. f1: `Inner` is `Inner`, not `Outer.Inner`.
- **Scope-modified names** `function global:Gf` / `function script:Sf` keep the prefix in the name: `global:Gf`, `script:Sf` (f14). A bare call `Gf` then does not match (see 03).
- **Class methods** `[void] Run() { }` → `InherentMethod`, with qn `Class.Method` (`self.scope.join(".")`, powershell.rs:54-60, 162-219). Test `class_methods`; f1 `Service.Run`.
- **Static methods** `static [Service] Create()` → `StaticMethod`, detected by the `class_attribute` text containing `static` (powershell.rs:172-176, 196-197). Test `class_methods`.
- **`hidden` methods** → `InherentMethod`. `hidden` is not recorded as visibility (f1 `Service.Helper`).
- **Constructors** (method named like the enclosing class) → `Constructor` (powershell.rs:192-195). Test `class_methods`; f1 `Base.Base`, `Service.Service`.
- **Operator-named methods** such as `static [P] op_Addition(...)` are an ordinary `StaticMethod` (f14). There is no operator modelling: `$a + $a` produces no call.
- **Accessor-style methods** such as `get_X2()` are ordinary methods (f14).
- **Not extracted**:
  - **Class properties** (`[string]$Name`) and **enums** (`enum Color { Red; Green }`): f1, no callables.
  - **Script blocks** (`$sb = { param($x) … }`, `{ }` passed to `-ScriptBlock`, Pester `It { }`). No closure callables exist; calls inside them are attributed to the enclosing function, or to none at top level (f1 L28, f7).
  - **The script top level** (the body of a `.ps1`, including Azure Functions `run.ps1` with `param($Request, …)`). Calls there have `src: null`, reason `no-enclosing-callable` (f1 L28-48, f7, f12/b.ps1).
  - **DSC `configuration` blocks** (f14).
  - **Interface members**: PowerShell has none, and class base lists are not read.
  - **Generated code**: none.
- **Overloads / redefinitions**: two `function Dup` in one file → two callables with the same qn (f10/b.ps1). PowerShell's "last definition wins" rule is not modelled (see 06/07).
- **Qualified names**: free functions are their bare name, and class members are `Class.member` with no file or module prefix (powershell.rs:54-60). `simple_name` is the member name.

## 03. Call-site forms

The plugin records two shapes: `command` (bare reference, no receiver; powershell.rs:221-291) and `invokation_expression` (member name plus a receiver hint; powershell.rs:354-403). `RefRecord::arity`, `paren_less`, `value_ref`, `path_receiver`, `typed_receiver` and `arg_type` are never set.

**Supported**

- **Cmdlet/function command** `Get-Greeting -Name "world"` → bare ref `Get-Greeting`. Test `cmdlet_call_captured`; f1 L5 `Get-Greeting -> Format-Name high intra-file`.
- **Commands nested in expressions** are all walked, because `walk_children` recurses (powershell.rs:103). Each of these is recorded (f9 L15-18, f12 L10-13):
  - pipelines `A | B`;
  - subexpressions `$(Q)`, `"$(Q)"`;
  - parenthesised `(Q)` and `-Other (Q)`;
  - `if (Q) { Q }`, `return (Get-Greeting)`;
  - script-block arguments `-ScriptBlock { Get-Greeting }`;
  - `1..3 | % { Q }`.
- **Call operator with a bare name** `& Q`, and **call operator on a script block** `& { Q }`: both record `Q` (f9 L6, L8).
- **Member call on a variable** `$svc.Run()` → ref `Run`, receiver `svc` (`$` stripped). Test `method_invokation_captured`; f5.
- **`$this.M()`** → receiver `this` (f1 L22, f11).
- **Static call** `[Service]::Create()` → ref `Create`, receiver `Service` (the `type_spec` text, powershell.rs:375-385). Test `method_invokation_captured`; f5 L11 high.
- **Chained call** `[Service]::Create().Stop()` → two refs:
  - The inner one keeps receiver `Service`.
  - The outer one gets an **empty** receiver, because the first child is an `invokation_expression`, not a variable or type. It therefore resolves as a bare name. f5 L15: `Use-Chain -> Service.Stop high`, correct only because the name is unique.

**Partial or wrong**

- **Constructor calls** `[Service]::new(...)`: since WS21 (0.11.1) a type receiver with member `new` (case-insensitive, receiver without `.`) is recorded as a typed call of the class's constructor (powershell.rs:398-402; test `type_new_calls_the_class_constructor`). Fixture `lang-docs/powershell/a` (0.13.3): `[Service]::new("x")` → `Service.Service` high. A dotted type (`[System.Text.StringBuilder]::new()`) keeps the `new` record. `New-Object Service` is still a command ref `New-Object` → external (f5 L12).
- **Cast receiver** `([Base]$this).Hello()` → empty receiver (parenthesised), so it resolves as a bare name.
  - bis2/c.ps1 binds it to **itself** (`S.Hello -> S.Hello high`), which is a false high.
  - f1 refuses it as `ambiguous-in-file`.
- **Dynamic member** `$x.$m()` → ref named literally `$m`, external (f9 L13).
- **Pipeline variable receiver** `$_.Stop()` → receiver `_`. It is recorded both as unresolved (`candidates-in-other-files`) and as external `<external>::_::Stop` (f5 L16).
- **The `1..3` range** at the head of a pipeline is recorded as a *command* named `1..3` → external (f1 L41, f9 L18). This is grammar mis-classification taken literally.
- **Aliases** such as `%` and user `Set-Alias gg Get-Greeting` → `gg` / `%` stay literal and go external. Aliases are never expanded (f1 L46-47, f9 L18).
- **Module-qualified command** `Mod\Invoke-Mod`, `Microsoft.PowerShell.Utility\Write-Host` → the name keeps the `Mod\` prefix → external (f2 L12, f13/c.ps1).
- **Case**: PowerShell command names are case-insensitive, but matching is case-sensitive. `get-greeting` / `GET-GREETING` → external although `Get-Greeting` is defined in the same file (f12 L4-5).
  - Type literals behave the same way. `[svc]::Run()` bound to `Svc.Run` only by bare-name luck (f12 L8).
- **Scope-qualified call** `global:Gf` matches the def `global:Gf`, but bare `Gf` does not (f14).

**Not recorded at all**

- `& "Q"` / `& 'Format-Name' z` (quoted call-operator target): f9 L7, f1 L31.
- `& $sb` / `& $fn` (variable target): f1 L29, L45.
- `& "$PSScriptRoot/b.ps1"`, and `./b.ps1` script invocation: f12, f13.
- `${function:Q}` function-provider references, and `Invoke-Command -ScriptBlock ${function:Q}`: f9 L10-11.
- Property access `$x.Go` (correctly not a call): f9 L14.
- Dot-sourcing a *function* (`. Q`) is recorded as a dot-source *import* of path `Q`, not as a call (powershell.rs:267-282; f9 L9 produced no edge).
- Value references and registrar arguments: `ExtractCtx` is ignored, so `--reference-edges` has nothing to emit. `Register-ArgumentCompleter -CommandName Get-Greeting` → only the external `Register-ArgumentCompleter` (f12 L11).
- Arity: never recorded.

## 04. Imports & module resolution

**Import records produced by the plugin**

- **`Import-Module X`** → `ImportRecord { kind: "import-module", path: X }`. The path is the first `generic_token` / `command_name` element, with quotes stripped (powershell.rs:240-266, 329-352). Test `import_module_captured`.
  - `Import-Module -Name X`: unverified. The first element is probably the `-Name` parameter token, which is a `command_parameter` and is skipped by `first_command_argument`, so this likely works.
- **`Import-Module -Name (Join-Path … -ChildPath 'X')`** → path `X`, taken from the `-ChildPath` literal by text search (powershell.rs:245-254). Test `computed_import_module_path_records_the_child_path`; CHANGELOG.md:1929-1930 (NetworkingDsc, 82 DSC entries).
- **Dot-source** `. .\file.ps1` → `kind: "dot-source"`, with the name as the path (powershell.rs:267-282). Test `dot_source_captured`. Since 0.16.1 a dot-source inside a function carries the `function_statement`'s span as its `ImportRecord::scope` (powershell.rs:274), so its definitions are in scope there only; `Import-Module` and `using` records are file-wide. Fixture (0.17.0, `b/powershell/scoped`, the `scoped_imports.rs` row): `function A { . ./m.ps1; Get-F }` → `A -> Get-F` high; `function C { Get-F }` in the same file binds it only at medium (`name-only`, the step-1d fallback below).
- **`using namespace|module|assembly X`** → `kind: "using-namespace"` / `"using-module"` / `"using-assembly"` (powershell.rs:234-238, 293-327). Test `using_namespace_captured`.

**How the resolver uses them**

- `using-*` → pushed onto `unqualified_prefixes` (cross_file.rs:2292-2304). Step 1b then tries `<prefix>.<name>` / `<prefix>::<name>` (cross_file.rs:7031-7074). Class qns carry no namespace, so this can only match a module-like prefix; no fixture produced a 1b hit.
- `import-module` / `dot-source` → `collect_include_defs` with budget 4, trying `path`, `path.psm1` and `path.ps1` relative to the includer's directory, then a path-suffix match (cross_file.rs:2305-2324, 3777-3898).
  - Matched files' definitions go to `direct_imports`. The path is also pushed as an unqualified prefix.
  - **Not transitive**: the transitive arm only follows kinds `include` / `system-include` (cross_file.rs:3883-3897). A dot-sourced file's own dot-sources are not followed.
  - **Forward-slash paths resolve**. f3: `. ./lib/helper.ps1` → `Main -> Get-Help2 high` and `Main -> Shared high` (lib copy only, although `other/dup.ps1` also defines `Shared`).
  - **Bare module names resolve**. f3: `Import-Module Mod` → `Mod/Mod.psm1` via the last-segment index. `Main2 -> Invoke-Mod high` and `Main2 -> Get-Private high`. The second is wrong in spirit, because `Get-Private` is not exported (see below).
  - **Backslash (Windows) paths do not resolve on a POSIX host.** `.\lib\helper.ps1` is one path component, so no file matches (f2, f4/c.ps1). The calls then fall to step 1d (below): `Get-Help2` medium, and `Shared` fans to **both** copies. Backslash paths are the norm in PowerShell sources.
  - `Import-Module .\Mod\Mod.psd1` (manifest path) has the same backslash problem, and the manifest's `RootModule` is never read (f2).
  - Interpolated paths `"$PSScriptRoot\lib\helper.ps1"` → recorded verbatim. Unverified whether `$PSScriptRoot` is ever stripped; the code does no such stripping (powershell.rs:267-282).
- **Step 1d global by-simple fallback.** Any import at all, even `Import-Module Nonexistent` or `using namespace System.IO`, enables a workspace-wide bare-name lookup with ≤3 candidates (cross_file.rs:7103-7184). It binds at **medium** and binds every copy.
  - f4: `a.ps1` (`Import-Module Nonexistent`) and `b.ps1` (`using namespace`) both get `Lonely` medium and `Shared` ×2 medium.
  - A file with **no** import refuses the same calls as `candidates-in-other-files` (f3/main3.ps1, f4/d.ps1).
  - So cross-file linking of bare cmdlets depends on an unrelated import being present.
- **Exports are not modelled.** `Export-ModuleMember -Function X` is recorded as an external command (f2 Mod.psm1 L3). The `.psd1` `FunctionsToExport` list is not read (f2). Private module functions bind from importers (f3 `Get-Private high`).
- **Module-qualified calls** `Mod\Fn` → external (03).
- **`FileFacts::packages`**: never populated by this plugin.
- **heads.rs external-module refusal / `WorkspaceVocab`**: PowerShell is not among its languages (heads.rs has no `powershell` string). Built-in cmdlets go external only through the generic `no-candidate-in-file` → `name_screen_applied: external` path (f1 `Write-Host`).
- **modules.rs `not-in-imported-module`**: not applicable. `modules.rs` has no PowerShell handling (grep finds none).
- **libscope.rs**: no PowerShell scope.

## 05. Type inference & receiver typing

- **Type-literal receivers** `[Svc]::M()` are typed by their written type. They bind high intra-file (f5 L11, L17 `Use-Static2 -> Other.Run high`) and high cross-file via a dot-source (f9 `U1 -> Svc.Make high`).
- **Variable receivers are never typed.** `type_hints.rs` has no PowerShell handling, and the plugin records no locals, parameter types or `local_types`. f5, all with two classes defining `Run`:
  - `function Use-Param([Service]$svc) { $svc.Run() }` → fans to `Service.Run` **and** `Other.Run`, medium.
  - `$s = [Service]::new(); $s.Run()` → same fan-out, medium (re-run on 0.13.3, fixture `lang-docs/powershell/a`: `$s.Run()` medium although the constructor call itself now binds).
  - `$s = [Service]::Create(); $s.Stop()` → medium (unique name). The declared return type `[Service]` is not used.
  - `$s = New-Object Service; $s.Run()` → fan-out, medium.
  - `[Service]$s = Get-Thing; $s.Run()` (typed local) → fan-out, medium.
- **`$this`** → receiver `this`, untyped. f11: `$this.Hello()` in `Kid` fans to `Base.Hello` and the unrelated `Other.Hello` (medium). In bis2/e.ps1 it bound to a `S.Hello` in a **different file** (medium).
  - When the name is unique in the caller's file, it binds high intra-file (f1 `Service.Run -> Service.Hello high`, f11 `Base.Tmpl -> Base.Hook high`).
- **Casts / constructions**: `CAST_INTRINSICS` / `CONSTRUCTING_METHODS` are not used. `[T]::new()` is a typed constructor call (§03), but neither it nor `[T]$x` types the variable it is assigned to.
- **`declared_type` nullability/wrappers, closure-parameter typing (`scoped_types`), implicit receivers, `weak_receiver_type`**: not applicable. The plugin records none of the inputs.

## 06. Inheritance, dispatch & overloading

- **Base classes are not recorded.** `class Service : Base` / `class S : B, IDisposable` produce no `ClassDecl` and no bases (powershell.rs:69-82 reads only `simple_name`).
  - Inherited calls fan by name. f11: `Kid.Go` `$this.Hello()` → `Base.Hello` + `Other.Hello` medium.
  - `resolve_via_bases`, `member_of_calling_class` and `one_declaring_ancestor` never apply.
- **`base` calls**: constructor chaining `: base()` breaks the parse (01). `([Base]$this).M()` is unmodelled (03).
- **Overrides**: `Kid.Hook` overriding `Base.Hook` is not linked to `$this.Hook()` in `Base.Tmpl`, even with `--dynamic-dispatch` (f11 `out2.json` is identical). PowerShell is not in `INHERITANCE_LANGS` (dispatch.rs:143), and `trait_impl_target` is never set.
- **Interfaces** (`: IDisposable`): not recorded.
- **Overloads**: not in `OVERLOAD_ARITY_LANGS` (type_hints.rs:2635, `["java","scala","cpp","csharp","groovy","swift","kotlin","typescript"]`), and arity is never recorded.
  - Two same-named functions in one file → `ambiguous-in-file` (f10/b.ps1 `W -> Dup` refused).
  - Same-name methods in different classes of one file → `ambiguous-in-file` for bare calls (f1 L25).
- **Duck-typed fan-out** on untyped receivers follows `--fanout-cap` (default 5). f10/a.ps1: six classes with `Run` → `fanout-cap-exceeded` (candidates 6).
- **Extension methods, mixins, traits**: not applicable to the language.

## 07. Scoping & shadowing

- **`FileFacts::locals`**: none. PowerShell has no locals spec (locals.rs:380-393), so `shadowed-by-local` never fires.
- **Lexical narrowing of nested functions**: not applied. PowerShell is not in `lexically_scoped` (intra_file.rs:145).
  - f10/d.ps1: `Outer2` and `Outer3` each declare a nested `Helper` and call it, and `Top` calls `Helper`. All three calls are refused `ambiguous-in-file` (file_local 2).
  - PowerShell's dynamic scoping (a nested function is visible to callees) is likewise unmodelled.
- **Same-file preference**: a definition in the caller's file wins (intra-file stage). f1/f12 bind intra-file high when the name is unique in the file.
- **Positional / last-definition-wins shadowing**: not modelled. f10/b.ps1 redefinition → ambiguous.
- **Conditional definitions** `if ($IsWindows) { function Plat {…} } else { function Plat {…} }` → two callables, call refused `ambiguous-in-file` (f10/c.ps1). `DefRecord::conditional` is not set.
- **Scope modifiers** (`global:`, `script:`, `private:`, `local:`): kept literally in the function name; the bare call does not match (f14).

## 08. Macros, preprocessor & codegen

- Not applicable. PowerShell has no macros or preprocessor.
- No `macro:<name>` tagging and no `name_mentions`.
- Aliases (`Set-Alias`, `New-Alias`) are the closest analogue and are not expanded (f1 L46-47).
- `Invoke-Expression "Format-Name x"` string code is not parsed (f1 L43, external `Invoke-Expression` only).

## 09. FFI & cross-language links

- **`ffi::link_ffi`**: no PowerShell arm (ffi.rs has no `powershell` string).
  - `Add-Type -TypeDefinition '…C#…'` is not linked (only the `Add-Type` command would be recorded). Unverified by fixture; inferred from the absence of any handling.
  - `[DllImport]` inside an `Add-Type` string: same.
- **Cmdlets implemented in C#** (`[Cmdlet(VerbsCommon.Get, "Foo")]` classes) are not linked to PowerShell call sites named `Get-Foo`. No rule or resolver maps a C# cmdlet class to its verb-noun name (grep for `Cmdlet` in rules.rs / ffi.rs finds no PowerShell bridge; unverified beyond grep).
- **Descriptor links** (`descriptor.rs`) and **markup code-behind** (`markup.rs`): not applicable.
- **Script-to-script invocation** (`./other.ps1`, `& "$PSScriptRoot/x.ps1"`): not linked; see 03.

## 10. Frameworks & entry points

Rules whose `language` is `powershell` in `crates/cgg-core/src/frameworks/rules.rs` (five at 0.15.1; line numbers below are from 0.11.0, now azure-functions 10387, pester 13282, powershell-dsc 13299, powershell-module 13326). No multi-language rule names PowerShell.

| rule id | kind | trigger | node | effect |
| --- | --- | --- | --- | --- |
| `azure-functions` (rules.rs:4644-4664) | Network | `detect_paths: ["run.ps1"]` | `node: false`, no matchers | detect-only. Reported under `seen_no_rules` with its `gap` text; no entries (f7 HttpTrigger/run.ps1) |
| `pester` (rules.rs:6494-6509) | Test | `detect: ["Pester"]` (import prefix) | `node: true`, no matchers | detect-only. `seen_no_rules` with gap text (f7 pester/a.Tests.ps1) |
| `powershell-dsc` (rules.rs:6511-6536) | Lifecycle | `detect`: `PSDesiredStateConfiguration`, `PSDscResources`, `DscResource.Common`, `DscResource.Base`, `xPSDesiredStateConfiguration` | `node: true` | `methods`: `Get-TargetResource`, `Set-TargetResource`, `Test-TargetResource`. Mints `<framework-entry>::lifecycle::powershell-dsc::<name>` nodes with `entry` edges at **low** (f7: 4 entries) |
| `chocolatey-au` (rules.rs:13284, 0.14.0) | Lifecycle | `detect`: `au`, `AU`, `Chocolatey-AU`; `method_paths_for` gates it to `update.ps1`/`*_update.ps1` | `node: false` | `methods`: `au_GetLatest`, `au_SearchReplace`, `au_BeforeUpdate`, `au_AfterUpdate`, scope-qualified `*:` forms included. Root marks only (0.15.1 audit fixture: `global:au_GetLatest` rooted `framework:rule`, coverage `chocolatey-au (lifecycle, 1 entry)`) |
| `powershell-module` (rules.rs:6538-6563) | Cli | `detect`: `Microsoft.PowerShell.Utility`, `Microsoft.PowerShell.Management`, `Microsoft.PowerShell.Security`, `System.Management.Automation`, `PSScriptAnalyzer`, `PowerShellGet`, `Az.Accounts`, `ActiveDirectory` | `node: true`, no matchers | detect-only. `seen_no_rules` with gap text (f7 mod/m.psm1) |

- **Detection mechanics** (frameworks/mod.rs:264-337):
  - Import records are prefix-matched against `detect`, so `Import-Module`, `using module` and dot-source paths all count.
  - `detect_paths` is matched against the file path.
  - Activation is **per tree** (`is_active`, frameworks/mod.rs:612). Once any file imports a DSC module, every PowerShell `Get/Set/Test-TargetResource` in the tree becomes an entry. f7: `dsc2/res2.psm1` has no import, yet still got an entry.
- **Corpus evidence**:
  - `scripts/benchmark.sh:290` `app-importexcel-pester` (`~pester,~powershell-module`, i.e. expected detect-only).
  - `scripts/benchmark.sh:380` `app-networkingdsc-dsc` (`powershell-dsc`).
  - `scripts/benchmark.sh:92` / `431` PowerShellGet.
  - `scripts/benchmark.sh:474` `app-chocolateypackages-au` (`chocolatey-au`).
- **`member_sources_for`, `signature_methods_for`, `container_attributes_for`, `markup_kinds_for`, `visibility_entries_for`, `detect_calls_for`**: no PowerShell entries (grep of rules.rs finds the language only at the five rules above; `method_paths_for` has the `chocolatey-au` arm). The plugin records no attributes or visibility for `.ps1` source, so attribute/visibility rules could not fire anyway; SSM-converted documents carry `ssm-step:`, `ssm-input:` and `ssm-interpolated:` attributes, so a tree holding one reports PowerShell `attributes: full`.
- **`aws-ssm`** (not a RuleSpec; `deploy_templates`, 0.15.0): each script step of an SSM document is an entry, and `aws-ssm` handlers written `file#function` bind through `frameworks::deploy::resolve_ssm`. 0.15.1 audit fixture: `<framework-entry>::network::aws-ssm::RunIt -> ssm_step_RunIt`, attribute `ssm-step:aws:runPowerShellScript`.
- **Registrar verbs**: none (`ExtractCtx` is ignored).
- **Not supported**, each named in the rules' own `gap` text:
  - `[CmdletBinding()]` / `[Parameter()]` advanced functions;
  - `FunctionsToExport` / `Export-ModuleMember` public surface;
  - Azure Functions `run.ps1` top-level handlers and `function.json` triggers;
  - Pester `Describe`/`It` blocks;
  - also Universal Dashboard / Pode routes (`Add-PodeRoute -ScriptBlock {}`). No rule exists; unverified beyond grep.

## 11. Test harness entries

- **`pester`** (rules.rs:6494-6509) is kind Test but has no matchers. It mints no `<framework-entry>::test::pester` node and reports a gap (f7).
  - Its `Describe`/`It` script blocks are not callables.
  - Calls inside `It { … }` at file top level are unattributed (`no-enclosing-callable`, f7 L4 `Test-Helper`).
  - A function called there still becomes a `toplevel:invocation` root (f7: `Test-Helper top-level-invocation`).
- **No name-based tests.** On 0.11.0 `is_test_name`'s default arm made every `Test-` verb function a `builtin:test-name` test root (f7 `Test-TargetResource`). Since 0.11.1 PowerShell has no name-based tests (`is_test_name` returns `false` for `powershell`, roots.rs:1157; test asserts `Test-Connection` is not a test). Fixture `lang-docs/powershell/a` (0.13.3): `Test-Thing` is an ordinary finding.
- **`*.Tests.ps1` file gating**: since 0.11.1 `*.Tests.ps1` (case-insensitive) is a test file by name (`testfile.rs:136`; fixture `lang-docs/powershell/a/foo.Tests.ps1` → `test_role: file-name`); `Test-Thing.ps1` is not.
- **`TEST_CLASS_MEMBERS_ARE_ROOTS`**: PowerShell is not listed (rules.rs:27971, `["python","php","ruby"]`).
- **Benchmark / fuzz harnesses**: none.

## 12. Dead-code analysis

- **Class `script-driven`** (caps.rs:27-36, 165-166). For root-dependent findings, every finding gets evidence `language-is-script-driven` → confidence **Low** (cgg-core/src/deadcode.rs:314-316).
  - With the default threshold all are withheld. f6: `0 … marked unreferenced at high confidence, 5 withheld`.
  - With `--dead-code-confidence low`, 5 are shown, each with risk `language-is-script-driven, language-lacks-attributes, language-lacks-dispatch-model, language-lacks-value-references, language-lacks-visibility` (f6 `out.json.deadcode.txt`).
- **Capability row** (f6 deadcode JSON): visibility/attributes/value_references/dispatch/exports/test_tagging all `none` (attributes is `full` when the tree holds an SSM document, §10), `max_confidence: medium`, `root_rules_active: ["toplevel:invocation"]`.
- **Roots**:
  - **`toplevel:invocation`**: a function called from script top level (roots.rs:590-620). f6: `Public-Fn` rooted by `Public-Fn` on line 8, which makes `Private-Fn` reachable. f7: `Build-Body` in run.ps1, `Test-Helper` in a Pester file.
  - **`framework:entry-node`**: DSC `*-TargetResource` (f7), SSM steps (`aws-ssm`).
  - **`framework:rule`**: `chocolatey-au` `au_*` functions in `update.ps1` (§10).
  - ~~`builtin:test-name`~~: no longer applies to PowerShell since 0.11.1 (§11).
- **Not roots**:
  - `Export-ModuleMember -Function X` and `FunctionsToExport` (f6: `Unused-Fn` etc. reported, and `Public-Fn` live only because of the top-level call).
  - `[CmdletBinding()]` functions (f7 `Get-Public` reported).
  - Class methods (f6 `Thing.Used`/`Thing.Unused` reported).
- **False findings from extraction loss**: `function Get-TargetResource { param($Name) Helper-Dsc }` drops its call (01), so `Helper-Dsc` is reported dead (f6, f7).
- **Caps**: `implements-external-contract`, `macro-generated` and `reflection` never apply (no overrides, macros or dynuse).
- **Visibility**: none recorded (`hidden` is ignored).
- **Unresolved-doubt handling**: generic. Evidence `no-unresolved-site-with-name` is checked case-sensitively, so a `get-foo` call site would not count as doubt for `Get-Foo`. This follows from 03; there is no separate fixture.

## 13. Builtins & stdlib tables

- **No `stdlib/powershell.txt`.** There is still no PowerShell stdlib manifest (fixture `lang-docs/powershell/b` on 0.13.3: `--include-stdlib --include-external` gives `<external>::Write-Host`, `<external>::New-Object`, 0 stdlib).
  - Built-in cmdlets (`Write-Host`, `ForEach-Object`, `New-Object`, `Out-Null`, …) all land in the **external** bucket, not stdlib. f5 `--include-external --include-stdlib` mints `<external>::New-Object`, `<external>::ForEach-Object` and `<external>::Get-Thing` (an undefined function) alike, with 0 stdlib.
  - The step-1d stdlib screen (cross_file.rs:7109-7110) therefore never excludes a PowerShell builtin name.
- **`rust_types`-like tables, `CAST_INTRINSICS`, `CONSTRUCTING_METHODS`, implicit packages**: none for PowerShell. `[T]::new(…)` binds T's constructor (0.11.1) but does not type the variable it is assigned to (fixture `fx-13/ps3`: `Run->Foo.Foo` high; `$f.Bar()` → `Foo.Bar` and `Baz.Bar` medium).
- **`--include-stdlib`**: produces nothing for PowerShell (f5 shows 0 stdlib).
- **`--externals`** (0.12.0) does classify: a bare capitalized Verb-Noun command is attributed to stdlib `Microsoft.PowerShell` (`externals.rs`, the `"bash" | "powershell"` shell arm), any other capitalized non-Verb-Noun command is `unattributed`, and `Microsoft.PowerShell`/`System` are stdlib heads; `Start-Process`, `Invoke-Expression` and `&` are listed as process-spawn APIs (stdlib.rs `PROCESS_SPAWN_APIS`). Fixture `lang-docs/powershell/b`: `Write-Host`, `New-Object`, `Start-Process notepad` and an undefined `Get-Undefined` all land under stdlib `Microsoft.PowerShell` at medium (the Verb-Noun rule does not distinguish an undefined user function, and `Start-Process` is reported as a stdlib symbol, not a `process` site).

## 14. Confidence & certainty

- **High** comes from:
  - intra-file unique-name binding (f1, f5, f8, f12);
  - type-literal static calls (f5 `[Service]::Create()`, f9 cross-file via dot-source);
  - **dot-source / Import-Module through `direct_imports`**: f3 `Main -> Get-Help2 high`, `Main2 -> Get-Private high`.
- **False highs observed**:
  - `[Service]::Create().Stop()` outer call bound high by bare name (f5, correct only by luck).
  - `Main2 -> Get-Private high`: binds a non-exported module function.
- **Medium**:
  - every untyped-receiver member call (duck fan-out, f5/f11);
  - every step-1d workspace-name binding (f2, f4);
  - `([B]$this).Hello()` → `B.Hello`, by name (`cross-file:imports`; 0.15.1 audit fixture: no self-edge, no longer high).
- **Low**: framework entry edges (f7).
- **`uncertain` cause**: since 0.17.0 a `medium`/`low` edge in `-t json` carries an `uncertain` cause (`Uncertainty`, `cgg-core/src/graph.rs:68`). For PowerShell, fixtures (0.17.0, `b/powershell/scoped`, `b/powershell/unc`) give `name-only` (step 1d), `candidates` (several copies) and `shared-include` (a dot-sourced path two files share, one defining the name).
- **Mermaid `?` marker**: shown on every medium arrow (f5 `--include-external` mermaid: `N4 -->|?| N0`).
- `CertainCtx` / `OwnerFacts` typed-receiver certainty cannot apply, because no receiver type is ever recorded (05).

## 15. Dynamic use & reflection

- **`dynuse`**: PowerShell is not covered (plugins/dynuse.rs has no `powershell` string; the `dyn_uses` signal is false).
- `Invoke-Expression "…"`, `& $fn` with `$fn = "Name"`, `Get-Command Name`, `$obj.$m()`, `$obj.PSObject.Methods`, `[scriptblock]::Create("…")` and `Invoke-Command -ScriptBlock ${function:X}` are all unmodelled.
  - `$x.$m()` becomes a literal external `$m` (f9 L13).
  - `Invoke-Expression` is an external command (f1 L43).
- **Module loads**: `Import-Module` with a variable path (`Import-Module $modPath`) records `$modPath` literally and resolves nothing. The pester gap notes this pattern in PowerShellGet (rules.rs:6507).

## 16. Known gaps & limitations

1. ~~Shebang misrouting~~ — fixed by WS25 in 0.11.1 (§01).
2. **Script top level is not a callable**: every top-level call is unattributed (`no-enclosing-callable`). This covers scripts, Azure Functions `run.ps1` and Pester files; see the `azure-functions` gap text (rules.rs:4661).
3. **Script blocks are not callables**: Pester `Describe`/`It`, `-ScriptBlock`, `$sb = {}` (rules.rs:6507).
4. **Grammar parse failures lose calls**: an inline `param(...) Call` drops the call silently (f8). Constructor `: base()`, `./script.ps1` invocation and DSC `configuration` also put the file in error (01).
5. **Case-sensitive name matching** in a case-insensitive language (f12).
6. **No receiver typing** from parameter types, typed locals, `[T]::new()` or `New-Object` (f5).
7. **No base-class records or inheritance dispatch**, even under `--dynamic-dispatch` (f11).
8. ~~Constructors are never call targets~~ — `[T]::new()` binds the constructor since WS21 (§03); `New-Object T` still does not.
9. **Backslash import paths do not resolve** on POSIX (re-run on 0.13.3, fixture `lang-docs/powershell/a`: `. .\lib\helper.ps1` binds nothing through the import; `Shared` fans to both copies at medium), and dot-source/Import-Module is non-transitive.
10. **Any import enables workspace-wide bare-name binding** (step 1d), binding all ≤3 copies at medium (f4).
11. **Exports / visibility / attributes are not recorded**: `Export-ModuleMember`, `FunctionsToExport`, `[CmdletBinding()]`, `hidden` (rules.rs:6560 gap).
12. ~~`Test-*` verb functions are misclassified as tests~~ — fixed in 0.11.1 (§11).
13. **No stdlib table**: builtin cmdlets are indistinguishable from unknown externals (13).
14. **Aliases, module-qualified `Mod\Fn`, scope modifiers (`global:`), quoted/variable `&` targets and `${function:X}`** are unresolved or unrecorded (03, f14).
15. **Nested functions are not lexically scoped**, and redefinition / conditional definitions are ambiguous (f10).
16. **Enums, properties and DSC configurations are not extracted** (f1, f14).
17. **Grammar quirk**: a `1..3 |` range is recorded as a command (f1, f9).

Before 0.11.0 the CHANGELOG had PowerShell entries only for the computed `-ChildPath` import and the DSC detection gap; 0.11.1 adds the shebang (WS25), `[T]::new()` (WS21), `*.Tests.ps1`/`Test-*` and include-style dot-source binding entries. No `#[ignore]` PowerShell tests exist (powershell.rs:406-553; `crates/cgg/tests/detect_prefixes.rs:72` `every_detect_prefix_can_actually_fire` covers the detect prefixes via `Import-Module {prefix}`).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | partial | `.ps1/.psm1/.psd1` work case-insensitively; `pwsh`/`powershell` shebangs detected; SSM documents content-detected; several constructs break the parse and lose calls |
| 02. Callables extracted | partial | functions, filters, workflows, class methods/ctors/statics; no top level, script blocks, enums, properties or DSC configs; flat nested names |
| 03. Call-site forms | partial | commands, `&` with a bare name, `$x.M()`, `[T]::M()`, `[T]::new()` → constructor; no quoted/variable `&`, script paths, `${function:}`, aliases; case-sensitive matching |
| 04. Imports & module resolution | partial | Import-Module / dot-source / using recorded (function-scoped dot-source since 0.16.1); forward-slash paths resolve high; backslash paths fail; non-transitive; exports ignored; any import enables a medium global fallback |
| 05. Type inference & receiver typing | minimal | only type-literal receivers; variables, params, casts and `[T]::new()` untyped |
| 06. Inheritance, dispatch & overloading | none | no bases, no override linking, not in INHERITANCE_LANGS or OVERLOAD_ARITY_LANGS |
| 07. Scoping & shadowing | none | no locals, no lexical narrowing; redefinitions and conditional defs ambiguous |
| 08. Macros, preprocessor & codegen | n/a | no macros; aliases and Invoke-Expression unexpanded |
| 09. FFI & cross-language links | none | no Add-Type/C# cmdlet bridge; script invocation not linked |
| 10. Frameworks & entry points | minimal | 5 rules; powershell-dsc mints entries (tree-wide activation), chocolatey-au root-marks `au_*` in `update.ps1`, SSM steps are `aws-ssm` entries; module/pester/azure-functions detect-only |
| 11. Test harness entries | none | Pester detect-only; `*.Tests.ps1` test files; no name-based tests |
| 12. Dead-code analysis | minimal | script-driven: all findings low and withheld; only toplevel:invocation and DSC roots; exports not roots |
| 13. Builtins & stdlib tables | minimal | no stdlib/powershell.txt (cmdlets land in external); `--externals` attributes Verb-Noun commands to `Microsoft.PowerShell` |
| 14. Confidence & certainty | partial | high for intra-file and include-anchored bindings; false highs from chained receivers and non-exported module functions |
| 15. Dynamic use & reflection | none | no dynuse; Invoke-Expression, `& $fn`, `$x.$m()` unmodelled |
| 16. Known gaps & limitations | n/a | 17 gaps listed (3 fixed in 0.11.1); top-level/script-block blindness and silent call loss are the most severe |
