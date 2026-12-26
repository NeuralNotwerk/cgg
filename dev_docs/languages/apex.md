# apex

> After 0.22.11 (2026-12-26): calls are settled by declared types before
> linking (`cgg_resolve::apex_types`, facts from `plugins/apex_facts.rs`):
> overloads of one argument count by argument type, names and types in any
> case, platform receivers kept out of the tree. Accessors with a body, class
> and instance initializers are callables, `testMethod` is a test marker, and an
> Aura `helper.x()` reaches its bundle's helper (`aura_helpers`). Tests:
> `crates/cgg/tests/apex.rs`. This note supersedes what §02, §03, §05, §06, §09,
> §11 and §12 below say of these; §16 and the scorecard are updated.
>
> After 0.21.0 (2026-12-23): names take their declaration's spelling, so Apex's case-insensitivity no longer loses calls (`plugins::apex::settle_case`); Apex joined Java in the locals table, field and `this.field` typing, return types, inherited bare calls, constructors of other classes, override fan-out and `--dynamic-dispatch`; `global` and `webservice` members read as `public`, a class's member with no modifier as `private`. Tests: `crates/cgg/tests/language_modules.rs`. This note supersedes what §02–§07, §12 and §14 below say of these; §16 and the scorecard are updated.
>
> 0.17.1 (`integrate/0171`, 2026-12-08): Apex joined `OVERLOAD_ARITY_LANGS` and `binds_same_name_set`. The Java walker already recorded arity, so a typed call now reaches the whole overload set, narrowed by argument count (§03, §06, §16). Fixture `target/scratch/fx0171docs/apex`: `r2.find(1)` → `Repo.find(Integer)` and `r2.find(1, 2)` → `Repo.find(Integer, Integer)`, each `high`; `docs-fx/c/apex/ov2` (two one-argument overloads) now binds both at `medium` (`overloads`) from another class. Test `apex_typed_receiver_reaches_the_overload_set_by_arity` (`crates/cgg/tests/resolve.rs`).
>
> Re-checked against 0.17.0 (2026-12-08): no Apex-specific change; `-t json` edges below `high` now carry an `uncertain` cause (0.17.0), and Apex stays outside scoped imports and the 0.16.1 inheritance fan-out. Re-running `apex1` corrected the overload claims: a cross-file typed call binds only the last-declared overload. `file:line` citations were moved with the code through the 0.15.1→0.17.0 diff; ones marked as drifted before still may be.
>
> Re-checked against 0.15.1 (2026-12-04). New catalogue: every claim cites
> the code or a fixture run with the 0.15.1 binary
> (`target/release/cgg`). Items marked ❔ were not verified.

Salesforce Apex is read by `crates/cgg-lang/src/plugins/apex.rs` (145
lines, id `"apex"`) over the `tree-sitter-sfapex` 3.0.2 grammar
(`Cargo.toml:134`, `Cargo.lock:1771-1773`). The plugin has no walker of
its own. `extract` hands the tree to the Java walker
(`java::extract_java_like("apex", …)`, apex.rs:57; java.rs:48-87), and
Apex-only shapes are arms inside that walker: triggers (java.rs:203),
the `webservice` modifier and the `sharing:` attribute (java.rs:512-516,
`apex_sharing` java.rs:842). Salesforce markup (Visualforce, Aura,
Lightning Web Components) is read in the same run by `cgg_lang::salesforce`
and linked by `cgg-resolve/src/frameworks/salesforce.rs` (342 lines) and
`ffi::link_lwc_apex`. Apex arrived in 0.15.0 (CHANGELOG.md:180-196).

Fixtures for this document are in
`target/scratch/matrix-audit/fx-apex-sql/`:

- `apex1/`: classes, an interface, a trigger, every rule marker, a test
  class;
- `apex2/`: return-type typing, case, unreachable code;
- `sf/`: a Visualforce page, an Aura bundle and an LWC bundle;
- `sh.py`: the dump script used for every output quoted below.

Earlier audit fixture: `target/scratch/matrix-audit/fx-m0104-mx/apexsql`.

## 01. Detection & parsing

- **Extensions**: `.cls` and `.trigger` (apex.rs:32-34). Fixture `apex1`:
  every file reports `detected_via: extension:.cls` /
  `extension:.trigger`, `parse_status: ok`.
- **`.cls` vs LaTeX**: before the extension rule, a `.cls` file whose
  first non-blank line starts with `%` or `\` is classified `Unknown`
  with `detected_via: content:latex` (detect.rs:138-147, `is_latex`
  detect.rs:211-223, reads the first 2 KiB). Not measured over a LaTeX
  corpus (CHANGELOG.md:416-417).
- **Shebangs, file names**: none.
- **Signals** declared: `unreachable`, `visibility`, `attributes`, `impls`
  (apex.rs:35-43). The dead-code capability row for Apex
  (fixture `apex1`, `--dead-code`): class `analyzable`, visibility `full`,
  attributes `full`, dispatch `full`, value references `none`, exports
  `none`, test tagging `none`, max confidence `high`.
- **No fuzzing or sanitizer run** of the grammar (CHANGELOG.md:414-415).

## 02. Callables extracted

Fixture `apex1` output:

- **Methods**: `Svc.doGet`, `Repo.find` (twice, one per overload), kind
  `method`. Static and instance methods both `method`.
- **Constructors**: `Svc.Svc` (two overloads), `BaseSvc.BaseSvc`, kind
  `constructor`.
- **Nested classes**: `Svc.Inner.go`, owner path joined with `.`.
- **Interface methods**: `IWorker.work` with attribute `abstract`.
- **Triggers**: `trigger AcctTrigger on Account (before insert, after
  update)` is a `function` named `AcctTrigger` carrying
  `trigger:Account(before insert, after update)` (java.rs:203-223).
- **Attributes**: annotations as written (`@HttpGet`,
  `@AuraEnabled(cacheable=true)`, `@future`, `@IsTest`), `webservice`,
  and on every member `sharing:with|without|inherited|unspecified` from
  the enclosing class (`Svc` members `sharing:with`, `Repo` members
  `sharing:unspecified`).
- **Visibility**: `public`, `private`, `protected` as written; `global`
  members are recorded as `internal` (`Svc.doGet`, `Job.execute`), and so
  are members with no modifier (`SvcTest.mk`).
- **Not callables**: property accessors (`public Integer count { get {
  return compute(); } }`: the call inside the getter has no enclosing
  callable, `no-enclosing-callable`), enums and their constants,
  anonymous blocks, static initialisers ❔.
- **Inline test**: `classes_triggers_annotations_and_sharing`
  (apex.rs:78).

## 03. Call-site forms

Fixture `apex1`, `apex2` (edge lines as printed by `sh.py`):

| form | example | result |
| --- | --- | --- |
| bare call, same class | `helper();` | `Svc.helper` high intra-file |
| `this.m()` | `this.helper();` | `Svc.helper` high intra-file |
| static `Type.m()` | `Util.fmt('x')` | `Util.fmt` high cross-file |
| nested static | `Inner.go()` | `Svc.Inner.go` high intra-file |
| construction receiver | `new Other().go()` | `Other.go` high |
| `super.m()` | `super.base()` | `BaseSvc.base` high |
| constructor delegation | `this(new Repo())`, `super()` | `Svc.Svc` high, `BaseSvc.BaseSvc` high |
| bare inherited member | `inherited();` | unresolved, `candidates-in-other-files` |
| `new T()` with no declared constructor | `new Repo()` | unresolved, `no-candidate-in-file` |
| call in a property getter | `get { return compute(); }` | `no-enclosing-callable` |
| case-variant static call | `Util.FMT('b')`, `util.FMT('y')` | external bucket, no edge |
| lowercase receiver | `util.fmt('a')` | `Util.fmt` medium (name match) |
| platform call | `System.debug`, `Database.query` | external bucket |

- **Arity** is recorded by the Java walker, and since 0.17.1 Apex is in
  `OVERLOAD_ARITY_LANGS`: a typed call into another class's overload set
  reaches the whole set, narrowed by argument count. Fixture
  `target/scratch/fx0171docs/apex`: `r2.find(1)` binds
  `Repo.find(Integer a)` and `r2.find(1, 2)` binds `Repo.find(Integer a,
  Integer b)`, both high; a bare `find(1)` inside `Repo` binds the
  one-argument overload, high. Overloads of one count bind together at
  medium (`docs-fx/c/apex/ov2`: `a.f(1)`, `l.f(2)` and `k.f(3)` each bind
  `A.f(Integer)` and `A.f(String)`, `uncertain: overloads`). Through 0.17.0
  a typed call from another class bound only the last-declared overload
  (`apex1`).
- **SOQL/SOSL** (`[SELECT Id FROM Account WHERE Name = :q]`) and DML
  statements produce no call records.
- **Value references**: none (capability row `value_references: none`).

## 04. Imports & module resolution

- Apex has no imports: classes are global to the org. Cross-file binding
  is by owner name and method name (`cross-file:imports` resolver on
  every cross-file edge in `apex1`).
- No import records, so no external-module refusal: platform classes
  (`System`, `Database`, `String`, `Type`) land in the external bucket by
  name (`name_screen_applied: external`, `apex1` audit).
- Managed-package namespace prefixes (`ns__Class`) are not modelled ❔.
- `--externals`: N/A by design (`crates/cgg/tests/externals.rs:54-57`).
- Scoped imports (0.16.1): not applicable; `SCOPED_IMPORTS_NA` in
  `crates/cgg/tests/scoped_imports.rs` gives "Apex has no import
  mechanism".

## 05. Type inference & receiver typing

Apex is in no resolver language list of `cgg-resolve` (no `"apex"` in
`type_hints`, `heads.rs`, `INHERITANCE_LANGS`; since 0.17.1 it is in
`OVERLOAD_ARITY_LANGS`).
What types a receiver is the generic Java-walker locals plus the generic
field and constructor paths:

- **Typed local**: `Repo local = new Repo(); local.save();` →
  `Repo.save` high.
- **Field**: `private Repo repo; … repo.save();` → `Repo.save` high.
- **`this.field`**: `this.repo.save()` → `Repo.save` and `Other.save`,
  both medium (fan-out; the field type is not used).
- **Cast**: `Repo r2 = (Repo) c; r2.find(1)` → typed to `Repo` (the
  overload set narrowed by arity since 0.17.1; §03).
- **Local from a call**: `Repo x = make(); x.save();` → `Repo.save` high
  (declared type of the local).
- **Call result as receiver**: `make().save()` → `Repo.save` and
  `Other.save` medium; return types are not read.
- **Loop variable**: `for (Repo r : rs) { r.save(); }` → fan-out medium.
- **Interface-typed local**: `IWorker w = this; w.work();` →
  `IWorker.work` high (the declaration only).

## 06. Inheritance, dispatch & overloading

- **Bases** are read (the `apex-async` rule matches `Queueable` and
  `Database.Batchable<SObject>`, so `implements` is visible to detection).
- **`super.m()`** and **`super()`** bind through the base class (§03).
- **Bare inherited calls** do not: `inherited()` in `Svc` (declared in
  `BaseSvc`) stays `candidates-in-other-files`. Java and C# reach such a
  call through `member_of_calling_class`; Apex does not.
- **Interface dispatch**: none. `--dynamic-dispatch` adds no edge in
  `apex1` (34 edges with and without), so `IWorker.work` never reaches
  `Svc.work`.
- **Overloads**: each overload is its own callable; since 0.17.1 one
  class's overloads are one callee narrowed by argument count, in the
  declaring class or from another (§03). Through 0.17.0 a call in the
  declaring class bound all of them at medium and a typed call from another
  class bound only the last-declared one. `new Acct()` over two
  constructors is `ambiguous-in-file` in the audit fixture.

## 07. Scoping & shadowing

- `locals::collect` has no Apex arm (`locals.rs:505-560` lists the
  supported languages), so no parameter or local shadows a bare call and
  no lexical narrowing applies.
- Same-class preference holds through intra-file resolution
  (`helper()` → `Svc.helper` high).

## 08. Macros, preprocessor & codegen

n/a: Apex has no macros or code generation cgg could read. Lombok
synthesis runs on the shared Java walker but needs a `lombok` import,
which Apex cannot have.

## 09. FFI & cross-language links

Fixture `sf/` (`force-app/{classes,pages,aura/HH,lwc/list}`):

- **Visualforce**: `<apex:page controller="Panel_CTRL">` with
  `{!saveSettings}` and `{!title}` gives a `network` entry
  `<framework-entry>::network::visualforce::/apex/Panel` with edges to
  `Panel_CTRL.Panel_CTRL`, `Panel_CTRL.saveSettings` and
  `Panel_CTRL.getTitle` (property read as its `get` accessor), all low.
- **Aura**: `action="{!c.doInit}"` gives a `ui` entry
  `<framework-entry>::ui::aura::HH:doInit`; `component.get("c.getHousehold")`
  in the helper gives `load -> HH_LCTRL.getHousehold` high, `ffi-linker`,
  `Via::Ffi("aura-apex")`.
- **LWC**: `import getHousehold from '@salesforce/apex/HH_LCTRL.getHousehold'`
  called in `List.load` gives `List.load -> HH_LCTRL.getHousehold` high,
  `Via::Ffi("lwc-apex")` (`ffi::link_lwc_apex`); the template's
  `onclick={load}` gives `<framework-entry>::ui::lwc::list:load`.
- **Wrong edge observed**: the Aura controller's `helper.load(component)`
  binds `List.load` (the LWC class) at medium by name; the Aura helper's
  own `load` is not reached.
- `@wire` and LWC lifecycle roots: covered by
  `crates/cgg/tests/apex.rs::lwc_templates_wires_and_lifecycle`, not
  re-run here.
- Markup is read only when the run holds Apex (`crates/cgg/src/lib.rs:1579`).

## 10. Frameworks & entry points

Eight Apex rules, all with no `detect` inputs and
admitted marker-only. Fixture `apex1` framework
coverage lists every one, each entry edge `low`:

| rule | kind | marker | fixture entry |
| --- | --- | --- | --- |
| `apex-aura` | network | `@AuraEnabled`, `@RemoteAction` | `Svc.load` |
| `apex-rest` | network | `@HttpGet` and the other `@Http*` | `Svc.doGet` |
| `apex-webservice` | network | `webservice` modifier | `Svc.ws` |
| `apex-invocable` | public | `@InvocableMethod` | `Svc.inv` |
| `apex-trigger` | lifecycle | `trigger:*` attribute | `AcctTrigger` |
| `apex-async` | queue | `@future`; `Queueable`/`Batchable` `execute`/`start`/`finish` | `Svc.later`, `Svc.execute`, `Job.start`, `Job.finish`, both `Job.execute` |
| `apex-schedulable` | schedule | `Schedulable` `execute` | both `Job.execute` |
| `apex-test` | test | `@IsTest`, `@TestSetup` | `SvcTest.setup`, `SvcTest.itWorks` |

- In `Job` (both `Schedulable` and `Batchable`), both `execute`
  overloads are entered by both `apex-async` and `apex-schedulable`: the
  rules match by name, not by parameter type.
- Salesforce markup rules (`visualforce`, `aura`, `lwc`, `lwc-wire`)
  are in §09.
- Benchmark: `apex-recipes` (`scripts/benchmark.sh:66`), app
  `app-npsp-apex` (`benchmark.sh:137`).

## 11. Test harness entries

- `apex-test` mints one harness node `<framework-entry>::test::apex-test`
  with an entry edge per `@IsTest`/`@TestSetup` method (fixture `apex1`).
- The legacy `testMethod` modifier (`static testMethod void legacy()`) is
  not entered: `SvcTest.legacy` is a dead-code finding.
- `test_role` is not set on any Apex callable and the capability row
  reports `test_tagging: none`; the dead-code report withholds
  `only-used-by-tests` for Apex (`tests-not-requested`; `missing-signal` before 0.19.1).

## 12. Dead-code analysis

Fixture `apex1` and `apex2` with `--dead-code --dead-code-format json`:

- **Roots active**: `framework:entry-node`, `framework:test-harness`,
  `toplevel:invocation`.
- **Findings** are all medium, every one with
  `language-lacks-value-references`.
- **False positives observed**:
  - `Svc.work`, an interface implementation reached only through
    `IWorker.work` (no dispatch, §06);
  - `BaseSvc.inherited`, called bare from a subclass (§06; evidence
    `name-matches-unresolved-site`);
  - `SvcTest.legacy` (`testMethod`, §11);
  - constructors reached only through `new` of a class with an implicit
    constructor or from dead code.
- **Odd root**: `Svc.compute`, called inside a property getter, is a
  `toplevel:invocation` root (the getter is not a callable).
- **Unreachable code**: a call after `return` gives
  `incoming-only-from-unreachable-code` (`A.afterReturn`, `apex2`); the
  Java `cfg` table is used (java.rs:78-81).

## 13. Builtins & stdlib tables

- There is no `stdlib/apex.txt`; `stdlib.rs` has no Apex entry.
- Platform calls (`System.debug`, `String.valueOf`, `Database.query`,
  `Type.forName`, `t.newInstance()`) go to the external bucket
  (`apex1` audit: `name_screen_applied: external`), never the stdlib one
  (`0 stdlib` in the run summary).

## 14. Confidence & certainty

- **high**: static `Type.m()`, `super.m()`, constructor delegation, typed
  locals and fields, a construction receiver, same-class bare calls, LWC
  and Aura FFI edges.
- **medium**: `this.field` calls, call-result receivers, loop variables,
  every overload set, lowercase-receiver name matches.
- **low**: framework entry edges.
- **`uncertain`** (0.17.0): a `medium`/`low` edge in `-t json` carries a
  cause; for Apex `overloads` (same-class overload sets), `name-only`
  (through 0.17.0 the one-overload cross-file binding, `docs-fx/c/apex/ov2`,
  which since 0.17.1 binds the set as `overloads`),
  `candidates` (`make().save()` → `O.save`, `R.save`, `docs-fx/c/apex/ov`)
  and, under `--dead-code`, `unreachable` (a call after `throw`,
  `docs-fx/c/apex/unr`); entry edges carry none.

## 15. Dynamic use & reflection

- `dynuse` has no Apex row (no `"apex"` in `plugins/dynuse.rs`), so
  `Type.forName('Dyn')`, `t.newInstance()` and `Database.query('…')`
  screen nothing and cap no finding.
- Dynamic SOQL is not marked the way SQL `dynamic-sql` is.

## 16. Known gaps & limitations

1. Overloads stay together at `medium` where an argument's type is not known
   (an sObject field's, an `Object` value's).
2. A read or write of a property gives no edge, `--property-edges` included.
3. A receiver of unknown type is still matched by name.
4. No reflection screen (§15) and no stdlib table (§13): calls on platform
   values are external, not named.
5. A statement that begins with `Trigger.` (`Trigger.new.size();`) is a parse
   error of the grammar; inside another expression it parses.
6. No `test_role`.
7. Not fuzzed; LaTeX `.cls` detection not measured on a corpus (§01).

## Summary scorecard

| section | support | note |
| --- | --- | --- |
| 01. Detection & parsing | full | `.cls` (LaTeX sniffed out), `.trigger`; sfapex 3.0.2 |
| 02. Callables extracted | full | methods, constructors, nested classes, triggers, attributes, accessors with a body, initializers |
| 03. Call-site forms | partial | bare, `this.`, static, `super`, delegation, constructions and construction receivers; arity and argument types; case-insensitive; no value refs |
| 04. Imports & module resolution | n/a | no imports in Apex; global owner-name binding |
| 05. Type inference & receiver typing | full | typed locals, parameters, fields, casts, return types, collection elements, SOQL |
| 06. Inheritance, dispatch & overloading | full | `super`, inherited members, overrides, interface dispatch (`--dynamic-dispatch`); overloads by argument type |
| 07. Scoping & shadowing | full | locals table; a local or parameter hides a class of its name |
| 08. Macros, preprocessor & codegen | n/a | none in the language |
| 09. FFI & cross-language links | full | Visualforce, Aura (`aura-apex`, bundle helpers), LWC (`lwc-apex`, `lwc-wire`) |
| 10. Frameworks & entry points | full | 8 rules, all verified in a fixture |
| 11. Test harness entries | partial | `@IsTest`/`@TestSetup`/`testMethod`; no `test_role` |
| 12. Dead-code analysis | partial | analyzable, medium findings; no value refs or reflection screen |
| 13. Builtins & stdlib tables | none | no Apex table; platform calls are external |
| 14. Confidence & certainty | full | high only on structural paths; fan-out medium |
| 15. Dynamic use & reflection | none | no `dynuse` row |
| 16. Known gaps & limitations | n/a | see list |
