# cgg: framework and language coverage work items

Received 2026-12-01; tracked from `BACKLOG.md` ("Framework and language
coverage work items (2026-12-01)"), where each item's status lives.

Source: cgg 0.14.1 run with `--framework-coverage --externals=all
--module-scope-calls --property-edges` over a corpus of enterprise web services
and front ends (Java, TypeScript/JavaScript, C#, Python, Salesforce, SQL). Each
item below is a gap seen in real code, where the gap hid either the changed code
or its network entry point.

Ground rules:

- Write every fixture from scratch. Small and synthetic, one shape per fixture.
- Each entry rule needs a fixture that pins a positive (entry minted with the
  right kind) and a negative (look-alike code without the marker gets no entry).
- New edges default to the confidence level their evidence supports.
  Config-derived and name-derived links are `low` and tagged.
- Keep the coverage table honest. Anything detected but not enumerated stays
  under "seen, no rules" with a gap note.
- A graph-changing default must be opt-in or byte-identical when off, as with
  existing flags.

Priority order: P0 items hide whole files or every network entry of an app; P1
items remove large edge sets or entry kinds; P2 are refinements. Every item has
public test repos, a measured 0.14.1 baseline and expected results in the last
section.

## P0-1. JSP and JSP tag files (.jsp, .jspf, .tag, .tagx)

Today these are skipped as unknown extensions, and in Java web apps the views
are where output encoding happens.

- Extract `<% %>`, `<%= %>`, `<%! %>` as Java code (same approach as `.ipynb`
  extraction: per-file synthetic callable, real line numbers).
- Extract EL `${…}` / `#{…}`. Bean property reads resolve to getters, like
  `--property-edges`.
- Edges:
  - `<%@ include file>`, `<jsp:include page>`, `<c:import url>` → included
    file;
  - custom tag `<p:name>` → `WEB-INF/tags/name.tag` (via
    `<%@ taglib tagdir>`) or the TLD `<tag-class>` handler (`doTag`,
    `doStartTag`, `doEndTag`).
- Node attribute: mark output sites that are not encoded (`<%= %>`, bare `${}`
  in HTML context, outside `<c:out>` / `fn:escapeXml`). Metadata only; no taint
  claim.
- Same machinery should then cover ERB, EEx and Jinja (already in BACKLOG as
  P2; raise it).

## P0-2. Salesforce: Apex, Visualforce, Aura, LWC

A Salesforce repo currently analyzes zero server-side files.

- Language plugin for Apex `.cls` and `.trigger`. Evaluate the community
  tree-sitter-sfapex grammar (license, coverage of SOQL/SOSL blocks).
- Entry rules:
  - network: `@AuraEnabled`, `@RemoteAction`, `@RestResource` classes with
    `@HttpGet/@HttpPost/@HttpPut/@HttpPatch/@HttpDelete`, `webservice`
    methods, `@InvocableMethod`;
  - lifecycle (data-event): `trigger T on Obj (before insert, after update, …)`;
  - queue/schedule: `@future`, `Queueable.execute`, `Database.Batchable`
    `start/execute/finish`, `Schedulable.execute`;
  - Visualforce `<apex:page controller="C" extensions="E" action="{!m}">` and
    `<apex:component controller>`: the controller constructor and every
    `{!method}` action are network entries.
- Cross-language edges:
  - LWC `import m from '@salesforce/apex/Class.method'` → Apex method;
  - Aura `component.get("c.method")` → `@AuraEnabled` method;
  - Aura markup `{!c.handler}` → `*Controller.js` → `*Helper.js`;
  - LWC template `onclick={handler}` → component class method (kind ui);
  - `@wire(apexMethod)` → Apex method.
- Node attribute on Apex classes: `with sharing` / `without sharing` /
  `inherited sharing` / unspecified. It is authorization context.

## P0-3. Classic ASP.NET MVC 5 / Web API 2

`aspnet-mvc` detects only `Microsoft.AspNetCore*`, so .NET Framework apps get
no network entries.

- Add `System.Web.Mvc` and `System.Web.Http` to detect; add `ApiController` and
  `AsyncController` to base types. Existing attributes (`HttpGet`, `Route`, …)
  then apply. Public action methods on a `Controller` subclass are entries even
  without attributes (convention routing).
- Razor `.cshtml`: extract `@{ }`, `@expr`, `@functions`; `@Html.Raw(…)` is an
  unencoded-output attribute.
- `return View("Name")` / `View()` → `Views/<Controller>/<Name|Action>.cshtml`
  edge (low confidence).
- Autofac / Unity / Ninject registrations as DI edges (P2).

## P3-0. Document user rules for private RPC frameworks (no code change)

Already works in 0.14.1 (verified with a synthetic fixture): a
`cgg-deadcode.toml` `[[framework]]` rule covers all three common in-house RPC
shapes:

- `attributes = ["Operation"]`: an operation annotation on a method;
- `base_types = ["Abstract*Activity"]`, `methods = ["enact"]`: an override of
  an out-of-tree generated base, with glob matching;
- `base_types = ["Handler"]`, `methods = ["before", "after"]`: request-pipeline
  interceptors.

Action: add this as a worked example in `skills/cgg-frameworks/SKILL.md`, and
suggest `kind = "network"` for interceptors that run on every request.
Optional: a `pipeline` trust kind.

## P1-1. Lombok-synthesized members (Java)

Lombok-generated accessors do not exist in source, so calls to them are
unresolved. In Lombok-heavy services this is the largest single source of Java
unresolved calls (one `@Data` class alone: about 2,000 call sites).

- Synthesize `synthetic` callables (never dead-code candidates) for:
  - `@Getter` / `@Setter` (class and field level), `@Data`, `@Value`;
  - `@Builder` (`builder()`, `Builder.<field>()`, `build()`), `@SuperBuilder`,
    `toBuilder = true`;
  - `@With` (`with<Field>`), `@Accessors(fluent = true)` naming;
  - `@NoArgsConstructor` / `@AllArgsConstructor` / `@RequiredArgsConstructor`,
    `@ToString`, `@EqualsAndHashCode`, `@Delegate`.
- `@AllArgsConstructor(onConstructor = @__(@Inject))` (and `onConstructor_`)
  carries an injection marker that the JSR-330 rule should see.
- Same idea, smaller: Kotlin data classes, C# auto-properties, Java records
  (check whether they already work).

## P1-2. Lambda handlers named in deploy config

The TS/JS `aws-lambda` rule binds only `handler` / `lambdaHandler` names. Real
names live in templates cgg reads for CDK but not for CloudFormation/SAM.

- Read `AWS::Lambda::Function` and `AWS::Serverless::Function` `Handler:`
  (`path/file.export`, Java `pkg.Class::method`, Python `module.func`) in
  `.yaml/.yml/.json` templates, and `serverless.yml` `functions.*.handler`.
- Kind from the event source when declared (`Events:` Api/HttpApi → network;
  SQS/SNS/Kinesis/DynamoDB/EventBridge → queue; Schedule → schedule); otherwise
  network with a gap note.
- `aws-serverless-express` / `@vendia/serverless-express` /
  `serverless-http` wrapping an Express app: the Express routes are the
  entries.

## P1-3. Spring MVC dispatch edges (no call expression exists)

- Controller → view: `return "name"`, `new ModelAndView("name")`,
  `setViewName("name")`, resolved through `InternalResourceViewResolver`
  prefix/suffix (Java config or XML) to a JSP/Thymeleaf file. Low confidence.
- Exception → handler: `throw new X` in code reachable from an entry →
  `@ExceptionHandler(X.class)` methods (same controller or
  `@ControllerAdvice`), and `web.xml <error-page><exception-type|error-code>` →
  the error view. The common miss: a message built from request data reaches an
  error page that renders it unencoded.
- Read Spring XML (`<bean class>`, `<context:component-scan>`,
  `<mvc:annotation-driven>`, `<mvc:interceptors>`) and `web.xml`
  (`<servlet-class>`, `<filter-class>`, `<url-pattern>`). The servlet base-type
  rule finds the class today; the mapping adds the route and catches XML-only
  servlets and filters.

## P1-4. AWS Systems Manager documents

Automation and Command documents (YAML/JSON) embed scripts that are only
reachable through document parameters.

- Detect by `schemaVersion` plus `mainSteps` / `runtimeConfig`.
- Extract `aws:executeScript` `Script:` as Python or PowerShell, with
  `Handler:` naming the entry function; extract `aws:runShellScript` /
  `aws:runPowerShellScript` `commands:` as shell.
- Each document is an entry whose `parameters` are caller-supplied (network /
  untrusted). `{{ Param }}` interpolation into a script or command is an edge
  from the entry to that step, and is worth an attribute (command built from a
  parameter).
- `aws:invokeLambdaFunction`, `aws:executeAwsApi`, `aws:executeAutomation` →
  externals.

## P1-5. SQL procedural code (Db2 SQL PL first, then PL/pgSQL, T-SQL)

Stored procedures (e.g. `.sqlsp`, `.sql`, `.db2`) are skipped.

- Callables from `CREATE [OR REPLACE] PROCEDURE | FUNCTION`.
- Edges from `CALL proc(...)` and function invocations.
- Attributes on dynamic SQL: `EXECUTE IMMEDIATE`, `PREPARE … FROM`,
  string-built statements; and on administrative command calls
  (`SYSPROC.ADMIN_CMD`, shell-outs).
- Shell callers (`db2 -tvf file`, `db2 "CALL …"`, `psql -f`, `sqlcmd -i`) →
  process externals pointing at the SQL file or procedure.

## P1-6. AngularJS 1.x

The `angular` rule detects only `@angular/core`.

- New rule detecting `angular` / `angular.module(`. Registrars: `.controller`,
  `.directive`, `.component`, `.factory`, `.service`, `.provider`, `.filter`,
  `.config`, `.run`, plus `$routeProvider.when` / `$stateProvider.state`
  (`controller:`, `templateUrl:`).
- String-named DI: `['$http', 'Svc', function ($http, Svc) {…}]`, `$inject`
  arrays and bare parameter names → the registered service (low confidence).
- Templates (HTML, HAML, Pug): `ng-click`, `ng-submit`, `ng-change`, `ng-init`
  → scope or controller-as method (kind ui). `ng-bind-html` and `{{ }}` with
  `$sce.trustAsHtml` are output attributes. Adding HAML/Pug extraction helps
  Rails front ends too.

## P2-1. React function components

Only class lifecycle is recognised; most React code is function components.

- JSX `<Comp …/>` → component function edge (if not already emitted).
- `on*={fn}` props → reference edge (kind ui).
- Hooks: `useEffect(fn)` / `useCallback(fn)` bodies attached to the component.
- Attributes: `dangerouslySetInnerHTML`, `innerHTML =`, `insertAdjacentHTML`,
  `document.write`.

## P2-2. Shared-state edges (writer → reader of the same key)

Code linked only through a store has no call edge, so the consumer of written
data is never in view.

- react-query / TanStack Query: `setQueryData(key)` and
  `invalidateQueries(key)` → `useQuery(key)` readers, matched on literal or
  constant keys.
- Redux: `dispatch({type})` / action creators → reducer `case type` and
  `createSlice` reducers; `connect(mapStateToProps)` / `useSelector` →
  component.
- redux-saga: `takeEvery/takeLatest/takeLeading(type, saga)` as registrar plus
  a type link.
- Tag as `reference`, low confidence, opt-in flag.

## P2-3. Smaller items

- Starlette `Route(path, endpoint=f)`, `Mount`, `WebSocketRoute` (currently
  "seen, no rules").
- Tornado `RequestHandler` verb methods; Jupyter server extension
  `load_jupyter_server_extension` / `_load_jupyter_server_extension` and the
  handlers it registers.
- Next.js file-system routes (`pages/**`, `app/**/page.tsx`, `route.ts`,
  `getServerSideProps`).
- inversify `container.bind<T>(id).to(Impl)` → DI dispatch edges.
- Java `static {}` and instance initializer blocks extracted as callables
  (flagged as a gap in every Java tree).
- Kotlin lambdas, coroutine bodies and value references (already disclosed).
- GWT client `EntryPoint.onModuleLoad`, `@UiHandler`.

## P3. Externals attribution

Attributed share of external call sites was about 65% for Java/Kotlin and about
56% for Python, but only 15-26% for JS/TS/C#. The shortfall is receiver typing,
not missing libraries. Optional: read `package.json`, `.csproj`, `pom.xml` and
`build.gradle` to confirm library identity (the report says manifests are not
read).

## Validation checklist for each item

1. Synthetic fixture, positive and negative.
2. Coverage table: framework moves from "seen, no rules" (or absent) to
   "recognised" with the right kind.
3. For language and template plugins: files move from `unknown-extension` to
   analyzed, with correct line numbers on extracted code.
4. Byte-identical output with the feature off, where it is behind a flag.
5. Re-run on a few public repos that use the stack and check entries and edges
   by hand.

## Test repos: 0.14.1 baseline and expected results

Baselines were measured with cgg 0.14.1:
`cgg <path> -t json -o out.json --framework-coverage`. Commits are the
shallow-clone HEADs on 2026-12-01; pin them so the numbers reproduce.
"Expected" is the acceptance target for the item. Where a count is given, treat
it as a floor, not an exact match.

### P0-1 JSP, and P1-3 Spring dispatch

Repo: <https://github.com/spring-petclinic/spring-framework-petclinic> @
4ae5db929a

- Baseline: 10 .tag and 9 .jsp skipped (unknown-extension). spring: 24 network
  entries. `CrashController.triggerException` (`GET /oups`) has no edge beyond
  the entry.
- Expected, JSP:
  - all 19 files are analyzed;
  - `<petclinic:layout>` in `WEB-INF/jsp/vets/vetList.jsp` →
    `WEB-INF/tags/layout.tag` (via
    `<%@ taglib prefix="petclinic" tagdir="/WEB-INF/tags">`);
  - `${owner.firstName}` in `owners/ownerDetails.jsp` → `Person.getFirstName`;
  - `${exception.message}` in `exception.jsp` (line 12) is flagged as an
    unencoded output site, while the `<c:out value="${…}">` sites in
    `ownerDetails.jsp` are not.
- Expected, dispatch:
  - `VetController.showVetList` (`return "vets/vetList"`) →
    `WEB-INF/jsp/vets/vetList.jsp`, using
    `<mvc:jsp prefix="/WEB-INF/jsp/" suffix=".jsp"/>` from
    `src/main/resources/spring/mvc-view-config.xml`;
  - `CrashController.triggerException` (it throws) → `exception.jsp`, via
    `SimpleMappingExceptionResolver defaultErrorView="exception"` in
    `mvc-core-config.xml`. This is the reference case: request-reachable throw
    → error view that renders the message unencoded;
  - `return "redirect:/owners/{ownerId}"` gets no view edge (negative case).

### P0-2 Salesforce

Repos:

- <https://github.com/trailheadapps/apex-recipes> @ 2b45b379ed. 139 .cls, 3
  triggers, `@RestResource`, Queueable/Batchable, `@InvocableMethod`.
- <https://github.com/trailheadapps/lwc-recipes> @ b5af6ecb2f. 128 LWC modules,
  80 `@salesforce/apex/...` imports.
- <https://github.com/SalesforceFoundation/NPSP> @ f5072b4478. 1,044 .cls, 26
  triggers, 80 Visualforce pages, 35 Aura components; a large-tree stress test.

Baseline:

- apex-recipes: 21 of 594 files analyzed. All 139 .cls are skipped. The only
  framework is jest (test).
- lwc-recipes: LWC JS is analyzed; 9 .cls and 3 .cmp are skipped. No entries
  other than jest.
- NPSP: 418 of 14,135 files analyzed. No entries other than tests.

Expected:

- apex-recipes:
  - `Integration Recipes/CustomRestEndpointRecipes.cls`
    (`@RestResource(urlmapping='/integration-service/*')`): each `@HttpGet`,
    `@HttpPost`, `@HttpPut`, `@HttpPatch` and `@HttpDelete` method is a network
    entry;
  - `Async Apex Recipes/QueueableRecipes.cls`: `execute` is a queue entry;
  - `BatchApexRecipes.cls`: `start`, `execute` and `finish` are queue entries;
  - `Invocable Recipes/InvocableMethodRecipes.cls`: the `@InvocableMethod` is
    an entry;
  - `triggers/AccountTrigger.trigger`: a lifecycle (data-event) entry, with an
    edge into its handler class.
- lwc-recipes:
  - `ContactController.getContactList` (`@AuraEnabled(cacheable=true)`) is a
    network entry;
  - it receives cross-language edges from the LWC modules that import
    `@salesforce/apex/ContactController.getContactList` (35 import sites);
  - the `ContactController` node carries `with sharing`.
- NPSP:
  - `<apex:page controller="STG_PanelRel_CTRL">`: the constructor and the
    `{!action}` methods of `STG_PanelRel_CTRL` are network entries;
  - `<apex:page standardController="DataImport__c"
    extensions="BDI_ProcessSelectedDIs_CTRL">`: the extension constructor is an
    entry;
  - Aura `component.get("c.getHousehold")` → the `@AuraEnabled getHousehold`
    method;
  - `force-app/tdtm/triggers/TDTM_Opportunity.trigger` is an entry;
  - the run completes within the usual cgg time envelope for a tree of about
    14k files.

### P0-3 Classic ASP.NET

Repo: <https://github.com/dotnet-architecture/eShopModernizing> @ 63bc9ec441

- Baseline, legacy app alone
  (`eShopLegacyMVCSolution/src/eShopLegacyMVC`): 0 network entries, and 9
  .cshtml skipped. `CatalogController` (`System.Web.Mvc`) and
  `Controllers/WebApi/BrandsController` (`System.Web.Http`, `ApiController`)
  are invisible.
- Baseline, whole `eShopLegacyMVCSolution`: 39 aspnet-mvc entries, but only
  because the sibling `eShopPorted` app imports `Microsoft.AspNetCore`.
  Detection is per-language for the whole run, so the legacy controllers ride
  along. Expected results must hold when the legacy app is scanned alone.
- Expected:
  - legacy alone:
    `CatalogController.Index/Details/Create/Edit/Delete/DeleteConfirmed` and
    the WebApi `BrandsController` / `FilesController` actions are network
    entries;
  - `Dispose`, constructors and private helpers such as `ChangeUriPlaceholder`
    are not entries. Today they are, in the mixed run; that is a precision bug
    worth fixing in the same change;
  - Razor `Views/Catalog/*.cshtml` are analyzed;
  - `return View()` in `CatalogController.Index` →
    `Views/Catalog/Index.cshtml`.

### P3-0 User rules for private RPC frameworks

No public repo; use the synthetic fixture. A `@Service`-annotated class with an
`@Operation` method, a class extending `AbstractPutThingActivity` with `enact`,
and a `Handler` with `before`/`after`, all importing `org.acme.rpc.*`. With the
three rules from P3-0, 0.14.1 produces:

- `acme-rpc-ops` → `GetThing.getThing` (and not `notAnOp`);
- `acme-rpc-activity` → `PutThingActivity.enact` (and not `other`);
- `acme-rpc-handler` → `AuthHandler.before` and `AuthHandler.after`.

Keep this as a regression test once the doc example lands.

### P1-1 Lombok

Repo: <https://github.com/projectlombok/lombok> @ effbae9382, directories
`test/transform/resource/before` and `test/transform/resource/after-delombok`.
This is a ready-made oracle: each `before/X.java` has an `after-delombok/X.java`
with the generated members written out.

- Baseline: `before/` yields 433 callables and `after-delombok/` yields 2,523.
  2,099 qualified names exist only in the delomboked tree. Examples:
  - `DataPlain.java`: `Data1.getX`, `Data1.getName`, `Data1.setName`,
    `Data1.equals`, `Data1.hashCode`, `Data1.toString`, `Data1.canEqual` and
    the constructor;
  - `BuilderSimple.java`: `builder()`, `XBuilder.<field>()` and `build()`;
  - `WithPlain.java`: `with<Field>`.
- Expected: for every file pair, the names of the synthetic callables generated
  from `before/X.java` equal the callables of `after-delombok/X.java`. Compare
  by qualified name, ignoring explicitly written members. Report the
  per-annotation recall. Start with `DataPlain`, `ValuePlain`, `GetterSimple`,
  `SetterSimple`, `BuilderSimple`, `BuilderSingularLists`, `SuperBuilderBasic`,
  `WithPlain`, `WithOnClass`, `ConstructorsWithAccessors`, `ToStringPlain`,
  `EqualsAndHashCode`, `GetterLazy` and `DelegateTypesAndExcludes`. Skip files
  that pin compiler error messages (those under `messages-*`).

### P1-2 Lambda handlers in deploy config

Repos:

- <https://github.com/serverless/examples> @ 1f9507caa7, directories
  `aws-node-simple-http-endpoint`, `aws-node-rest-api-with-dynamodb`,
  `aws-node-sqs-worker`, `aws-python-scheduled-cron`;
- <https://github.com/aws-samples/serverless-patterns> @ 25789f8d60,
  directories `apigw-lambda-authorizer/nodejs/sam`, `apigw-http-api-lambda`,
  `sqs-lambda-dynamodb`.

Baseline:

- serverless/examples: 0 entries. `endpoint`, `create`, `producer`, `worker`
  and `run` are plain callables with no caller.
- serverless-patterns `apigw-lambda-authorizer`: 0 entries. Both handlers are
  named `handler`, but no file imports an AWS Lambda package, so the convention
  rule never fires.
- The CDK variants already get aws-cdk and aws-lambda entries; keep them as the
  control.

Expected:

- `serverless.yml` `handler: handler.endpoint` (event httpApi) → network entry
  on `endpoint`.
- `handler: todos/create.create` → network entry on `create` in
  `todos/create.js`. This checks path resolution.
- `aws-node-sqs-worker`: `handler.producer` (httpApi) is network;
  `handler.worker` (sqs) is queue.
- `aws-python-scheduled-cron`: `handler.run` (`schedule: rate(1 minute)`) is
  schedule.
- SAM `apigw-lambda-authorizer/nodejs/sam/template.yaml`:
  - `Handler: app.handler` is a network entry;
  - `Handler: tokenauthorizer.handler` is a network entry, since an authorizer
    runs on every API request.
- SAM Java `Handler: com.example.OrderConsumer::handleRequest` in
  `sqs-lambda-dynamodb/java/sam/template.yml` is a queue entry.

### P1-4 SSM documents

Repos:

- <https://github.com/aws-solutions/automated-security-response-on-aws> @
  60f5fe7b7e (189 documents with `aws:executeScript`);
- <https://github.com/awslabs/aws-systems-manager> @ 81deddae6d.

Baseline: 193 .yaml skipped in the first repo; the second has 69 .json and 53
.yml skipped. The documents contribute no callables.

Expected:

- `source/remediation_runbooks/ConfigureDynamoDBAutoScaling.yaml`:
  - the inline `Script: |` is extracted as Python;
  - `Handler: calculate_max_capacity` (line 68) is an entry;
  - parameters `TableId`, `MinProvisionedReadCapacity`, … are recorded as
    inputs;
  - `'{{ MinProvisionedReadCapacity }}'` in `InputPayload` links to the step.
- `source/playbooks/AFSBP/ssmdocs/AFSBP_EC2.4.yaml`:
  `Script: %%SCRIPT=common/parse_input.py%%` is a build-time include, and
  `Handler: parse_event` → `source/playbooks/common/parse_input.py:parse_event`
  (line 232). Treat it as an entry with a reference edge from the document.
- `aws-systems-manager/Documents/Command/ConfigureAgentLogsUploadToCloudwatch/`
  `ConfigureAgentLogsUploadToCloudwatch.json`:
  - the `aws:runPowerShellScript` `runCommand` lines are extracted as
    PowerShell;
  - `{{ LogLevel }}`, `{{ EnableCloudWatchUpload }}` and `{{ LogGroup }}` are
    flagged as parameter interpolation into a command.

### P1-5 SQL procedural code

Repos:

- <https://github.com/IBM/db2-samples> @ b6347a3b7f, directory `sqlpl`. 22 .db2
  and 12 .sqc (embedded SQL in C) are all skipped today.
- <https://github.com/microsoft/sql-server-samples> @ 26dc1258b4, directory
  `samples/databases/wide-world-importers/wwi-ssdt`. 336 .sql, 0 analyzed
  today.

Expected:

- `sqlpl/nestedsp.db2`: callables `MAX_SALARY`, `OUT_MEDIAN` and
  `OUT_AVERAGE`, with edges `OUT_MEDIAN → MAX_SALARY` (line 94) and
  `OUT_AVERAGE → OUT_MEDIAN` (line 118).
- `sqlpl/dynamic.db2`: callable `create_dept_table`. Its `PREPARE s1 FROM stmt`
  (line 67) carries a dynamic-SQL attribute, where `stmt` is built from
  parameter `deptNumber` (`'DEPT_'||deptNumber||'_T'`). It is the reference
  shape for SQL built from a parameter.
- wwi-ssdt: each `CREATE PROCEDURE` under `*/Stored Procedures/*.sql` is a
  callable, and `EXEC Schema.Proc` lines produce edges. For example,
  `PostDeploymentScripts/Script.PostDeployment1.sql` →
  `DataLoadSimulation.DeactivateTemporalTablesBeforeDataLoad`. Any
  `sp_executesql` / `EXEC(@sql)` gets the dynamic-SQL attribute.
- Stretch: `.sqc` embedded `EXEC SQL` blocks, mapping C hosts to procedures
  they `CALL`.

### P1-6 AngularJS 1.x and HAML

Repos:

- <https://github.com/angular/angular-phonecat> @ ef6f6eb672;
- <https://github.com/diaspora/diaspora> @ d382e334db (directory `app`) for
  HAML.

Baseline:

- phonecat: no framework recognised. The named controller functions inside the
  DI arrays (`PhoneDetailController`, `PhoneListController`) are not even
  extracted as callables. The app has 10 callables (no tests); the controller
  methods are missing.
- diaspora: Rails is recognised (161 network, 32 sidekiq queue), but 191 .haml
  are skipped. `PeopleHelper::person_image_link` and
  `ApplicationHelper::timeago` have in-degree 0, although views call them
  13+ times.

Expected:

- phonecat:
  - `phone-detail/phone-detail.component.js`:
    `component('phoneDetail', {controller: ['$routeParams', 'Phone',
    function PhoneDetailController…]})` gives callable `PhoneDetailController`,
    an entry (lifecycle or ui), and a DI edge for `Phone` → the
    `factory('Phone', …)` in `core/phone/phone.service.js`;
  - `app.config.js`
    `$routeProvider.when('/phones/:phoneId', {template: '<phone-detail>'})` →
    the `phoneDetail` component. This is a route, so the kind is network;
  - `phone-detail.template.html:13` `ng-click="$ctrl.setImage(img)"` →
    `setImage` (kind ui).
- diaspora:
  - .haml files are analyzed;
  - `= person_image_link(...)` sites → `PeopleHelper::person_image_link`;
  - `timeago(...)` in `views/conversations/_show.mobile.haml:14` →
    `ApplicationHelper::timeago`;
  - `!=` lines (`views/report/_reports.haml:16`, `:43`) and `raw(...)` are
    flagged as unescaped output sites, while `=` lines are not.

### P2-1 React function components, and P2-2 shared state

Repos:

- <https://github.com/alan2207/bulletproof-react> @ 9506629ed0
  (`apps/react-vite/src`, `apps/nextjs-app`);
- <https://github.com/reduxjs/redux> @ ce8d836221 (`examples/shopping-cart`);
- <https://github.com/redux-saga/redux-saga> @ 66f9ba71bc (`examples`).

Baseline:

- bulletproof-react: `MDPreview`, `DiscussionsList` and `CreateDiscussion` have
  in-degree 0, although they are rendered as JSX. For example,
  `<MDPreview value={comment.body} />` in
  `features/comments/components/comments-list.tsx:76`. react-hooks and nextjs
  are "seen, no rules".
- redux/redux-saga: "seen, no rules" for react and react-hooks. No action →
  reducer or `takeEvery` → saga links.

Expected:

- bulletproof-react:
  - JSX render edges: `comments-list.tsx` → `MDPreview` and
    `discussion-view.tsx:43` → `MDPreview`;
  - `md-preview.tsx:14` `dangerouslySetInnerHTML` is flagged;
  - react-query: `queryClient.invalidateQueries({queryKey: ['discussions']})`
    in `features/discussions/api/create-discussion.ts` → `useDiscussions` /
    `getDiscussions` in `get-discussions.ts` (queryKey `['discussions', …]`).
    The edge is low confidence, tagged reference;
  - Next.js `apps/nextjs-app/src/app/**/page.tsx` → network entries for the
    route implied by the path.
- redux-saga `examples/shopping-cart/src/sagas/index.js:28`:
  `takeEvery(actions.GET_ALL_PRODUCTS, getAllProducts)` → `getAllProducts`
  (registrar), plus a link from `dispatch(getAllProducts())` sites through the
  action type.
- redux `examples/shopping-cart`: `dispatch(receiveProducts(products))` in
  `actions/index.js` → the reducer `case RECEIVE_PRODUCTS` in `reducers/`.

### P2-3 Smaller items

Repos:

- Tornado: <https://github.com/tornadoweb/tornado> @ 14e5cac9cf,
  `demos/blog/blog.py`.
  - Baseline: tornado is "seen, no rules" and there are 0 entries.
  - Expected: `HomeHandler.get`, `EntryHandler.get(slug)`,
    `ArchiveHandler.get`, … are network entries, named by their routes in the
    `Application([(r"/", HomeHandler), …])` table (lines 71+).
- Jupyter server extension: <https://github.com/jupyter-server/jupyter_server>
  @ c4c5a51d2c, `examples/simple/simple_ext1`.
  - Baseline: 0 entries.
  - Expected: `SimpleApp1.initialize_handlers` registers the handlers in
    `handlers.py`; their `get` methods (`JupyterHandler` subclasses) are
    network entries.
- Starlette: <https://github.com/encode/starlette> @ f921737aae,
  `tests/test_routing.py:125`.
  - Baseline: 0 non-test entries.
  - Expected: `Route("/", endpoint=homepage, methods=["GET"])` and routes
    inside `Mount(...)` give network entries on `homepage`, `users`, …
- inversify: <https://github.com/inversify/inversify-express-example> @
  49f8a883e1.
  - Baseline: inversify-express-utils recognised (22).
  - Expected: no regression. Add `container.bind<T>(TYPES.X).to(Impl)` DI edges
    from injected interface calls to `Impl` (low confidence).

### Running the corpus

Clone each repo at the pinned commit; sparse checkouts are fine for lombok,
serverless-patterns, serverless/examples, sql-server-samples and redux. Run the
same cgg command before and after each change. Diff the coverage table, the
entry nodes, and the in-degree of the named callables above. A change passes
when:

- every "Expected" line for its item holds;
- the "Baseline" numbers for other items do not regress.
