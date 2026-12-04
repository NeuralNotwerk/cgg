# Regression repositories for the 0.15.0 stacks

Pinned public repositories, with their 0.14.1 baselines and the results
expected once each 0.15.0 stack (JSP and Spring dispatch, Salesforce,
classic ASP.NET, user rules for private RPC, Lombok, deploy-config
Lambda handlers, SSM documents, procedural SQL, AngularJS and HAML,
React components and shared state) landed. Re-run them when changing
any of those readers. The work items themselves shipped in 0.15.0
(CHANGELOG); what remains is in `BACKLOG.md`.

Baselines were measured with cgg 0.14.1:
`cgg <path> -t json -o out.json --framework-coverage`. Commits are the
shallow-clone HEADs on 2026-12-01; pin them so the numbers reproduce.
"Expected" is the acceptance target for the item. Where a count is given, treat
it as a floor, not an exact match.

## P0-1 JSP, and P1-3 Spring dispatch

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

## P0-2 Salesforce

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

## P0-3 Classic ASP.NET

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

## P3-0 User rules for private RPC frameworks

No public repo; use the synthetic fixture. A `@Service`-annotated class with an
`@Operation` method, a class extending `AbstractPutThingActivity` with `enact`,
and a `Handler` with `before`/`after`, all importing `org.acme.rpc.*`. With the
three rules from P3-0, 0.14.1 produces:

- `acme-rpc-ops` → `GetThing.getThing` (and not `notAnOp`);
- `acme-rpc-activity` → `PutThingActivity.enact` (and not `other`);
- `acme-rpc-handler` → `AuthHandler.before` and `AuthHandler.after`.

Keep this as a regression test once the doc example lands.

## P1-1 Lombok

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

## P1-2 Lambda handlers in deploy config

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

## P1-4 SSM documents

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

## P1-5 SQL procedural code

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

## P1-6 AngularJS 1.x and HAML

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

## P2-1 React function components, and P2-2 shared state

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

## P2-3 Smaller items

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

## Running the corpus

Clone each repo at the pinned commit; sparse checkouts are fine for lombok,
serverless-patterns, serverless/examples, sql-server-samples and redux. Run the
same cgg command before and after each change. Diff the coverage table, the
entry nodes, and the in-degree of the named callables above. A change passes
when:

- every "Expected" line for its item holds;
- the "Baseline" numbers for other items do not regress.
