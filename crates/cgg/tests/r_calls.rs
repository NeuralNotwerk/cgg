//! R: what defines a function, the ways one is called without `f(…)`, and
//! the methods of classes, objects and generics.

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use tempfile::TempDir;

fn run(files: &[(&str, &str)], flags: &[&str]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (name, body) in files {
        let p = dir.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir.path())
        .arg("-q")
        .args(flags)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    run(files, &["-t", "json", "--no-entry-nodes"])
}

/// What `src` calls, as `"callee confidence"`; by reference, `"&callee …"`.
#[track_caller]
fn expect(g: &serde_json::Value, src: &str, want: &[&str]) {
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
    };
    assert!(
        g["callables"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| c["qualified_name"] == src),
        "no callable {src}"
    );
    let got: BTreeSet<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| qn(&e["src"]) == src)
        .map(|e| {
            let by = if e["via"].to_string().contains("reference") {
                "&"
            } else {
                ""
            };
            format!(
                "{by}{} {}",
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap()
            )
        })
        .collect();
    let want: BTreeSet<String> = want.iter().map(|s| s.to_string()).collect();
    assert_eq!(got, want, "calls of {src}");
}

fn dead(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = run(
        files,
        &[
            "--dead-code",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--no-graph",
        ],
    );
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["qualified_name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn every_way_to_name_a_function() {
    let g = graph(&[(
        "a.R",
        "\"quoted\" <- function(x) 1\n\
         `back ticked` <- function(x) 2\n\
         sup <<- \\(x) 5\n\
         assign('asg', function(x) 6)\n\
         (function(x) 7) -> right\n\
         `%+%` <- function(a, b) paste0(a, b)\n\
         \"level<-\" <- function(x, value) x\n\
         level <- function(x) x\n\
         pick <- if (new) function(x) 1 else function(x) 2\n\
         other <- quoted\n\
         function(x) 8 -> body_only\n\
         late <- not_yet\n\
         not_yet <- function() late()\n\
         use <- function(x) { quoted(1); `back ticked`(1); 'sup'(1); (asg)(1); right(1) }\n\
         ops <- function(x) { 'a' %+% 'b'; x %in% 1 }\n\
         set <- function(x) { level(x) <- 2; names(x) <- 'a'; x }\n\
         both <- function(x) { level(x)[1] <- 2; x }\n\
         cond <- function(x) pick(x)\n\
         alias <- function(x) other(x)\n\
         none <- function() body_only(1)\n",
    )]);
    expect(
        &g,
        "use",
        &[
            "quoted high",
            "back ticked high",
            "sup high",
            "asg high",
            "right high",
        ],
    );
    expect(&g, "ops", &["%+% high"]);
    // `level(x) <- 2` calls `level<-` alone; `level(x)[1] <- 2` reads first.
    expect(&g, "set", &["level<- high"]);
    expect(&g, "both", &["level<- high", "level high"]);
    expect(&g, "cond", &["pick medium"]);
    expect(&g, "alias", &["quoted high"]);
    // `function(x) 8 -> body_only` assigns in its body.
    expect(&g, "none", &[]);
    // The name was given before the function it would lead back to.
    expect(&g, "not_yet", &[]);
}

#[test]
fn the_nearest_definition_in_force_is_called() {
    let g = graph(&[(
        "a.R",
        "f <- function() 1\n\
         f <- function() 2\n\
         use <- function() f()\n\
         branch <- function(x) {\n\
           if (x) cb <- function(y) one(y) else cb <- function(y) two(y)\n\
           cb(1)\n\
         }\n\
         param <- function(cb) cb(1)\n\
         one <- function(x) x\n\
         two <- function(x) x\n\
         own <- function() { kept <- function() 1; kept() }\n\
         outside <- function() kept()\n\
         test_that('a', { mk <- function() 1; ta <- function() mk() })\n\
         test_that('b', { mk <- function() 2; tb <- function() mk() })\n",
    )]);
    expect(&g, "use", &["f high"]);
    expect(&g, "branch", &["cb medium"]);
    expect(&g, "param", &[]);
    expect(&g, "own", &["kept high"]);
    expect(&g, "outside", &[]);
    expect(&g, "ta", &["mk high"]);
    expect(&g, "tb", &["mk high"]);
}

#[test]
fn pipes_and_functions_run_by_name() {
    let g = graph(&[(
        "a.R",
        "f <- function(x, y) x\n\
         g <- function(x) x\n\
         bare <- function(x) x %>% f\n\
         chain <- function(x) x %>% f(2) %>% g() |> f()\n\
         others <- function(x) { x %<>% f; x %T>% g }\n\
         exposes <- function(x) x %$% f\n\
         outer <- function(x) x %>% dplyr::f\n\
         param <- function(x, f) x %>% f\n\
         docall <- function(x) { do.call(f, x); do.call('g', x) }\n\
         again <- function(n) if (n > 0) Recall(n - 1)\n\
         anon <- function(x) sapply(x, function(i) Recall(i))\n",
    )]);
    expect(&g, "bare", &["f high"]);
    expect(&g, "chain", &["f high", "g high"]);
    expect(&g, "others", &["f high", "g high"]);
    expect(&g, "exposes", &[]);
    expect(&g, "outer", &[]);
    expect(&g, "param", &[]);
    expect(&g, "docall", &["f high", "g high"]);
    expect(&g, "again", &["again high"]);
    expect(&g, "anon", &[]);
}

const VALUES: &str = "f <- function(x) x\n\
     g <- function(x) x\n\
     apply_it <- function(xs) lapply(xs, f)\n\
     by_name <- function(xs) apply(xs, 1, 'g')\n\
     partial <- function(xs) purrr::partial(f, y = 1)\n\
     param <- function(f) lapply(1, f)\n\
     data <- function() { f <- 3; lapply(1, f) }\n\
     result <- function(x) if (x) f else g\n\
     default <- function(cb = f) cb(1)\n\
     text <- function() cat('g')\n\
     tool(impl)\n\
     impl <- function(x) 1\n";

#[test]
fn functions_passed_as_values() {
    let g = run(&[("a.R", VALUES)], &["-t", "json", "--reference-edges"]);
    expect(&g, "apply_it", &["&f high"]);
    expect(&g, "by_name", &["&g high"]);
    expect(&g, "partial", &["&f high"]);
    expect(&g, "param", &[]);
    expect(&g, "data", &[]);
    expect(&g, "result", &["&f high", "&g high"]);
    expect(&g, "default", &["&f high"]);
    expect(&g, "text", &[]);
    // Off by default, and a use to the dead-code report.
    expect(&graph(&[("a.R", VALUES)]), "apply_it", &[]);
    assert!(!dead(&[("a.R", VALUES)]).contains("impl"));
}

#[test]
fn s3_generics_reach_their_own_methods() {
    let files = [
        ("a/DESCRIPTION", "Package: a\n"),
        (
            "a/R/a.R",
            "area <- function(x, ...) UseMethod('area')\n\
             area.sq <- function(x, ...) NextMethod()\n\
             area.default <- function(x, ...) 0\n\
             print.sq <- function(x, ...) cat(format(x))\n\
             is.sq <- function(x) inherits(x, 'sq')\n\
             as <- function(x) UseMethod('as')\n\
             as.list <- function(x) UseMethod('as.list')\n\
             as.list.sq <- function(x) 1\n\
             as.sq <- function(x) 1\n\
             main <- function(s) { area(s); print(s); summary(s) }\n",
        ),
        ("b/DESCRIPTION", "Package: b\n"),
        (
            "b/R/b.R",
            "area <- function(x) UseMethod('area')\n\
             area.tri <- function(x) 1\n\
             summary <- function(x) 1\n",
        ),
    ];
    let g = graph(&files);
    expect(&g, "main", &["area high"]);
    // Two generics of one name, each with its own package's methods.
    expect(
        &g,
        "area",
        &["area.sq medium", "area.default medium", "area.tri medium"],
    );
    expect(&g, "area.sq", &["area.default medium"]);
    expect(&g, "area.default", &[]);
    expect(&g, "as", &["as.sq medium"]);
    expect(&g, "as.list", &["as.list.sq medium"]);
    let b = "b.R";
    let from_a = g["edges"].as_array().unwrap().iter().any(|e| {
        let file = |end: &str| {
            let c = &g["callables"][e[end].as_str().unwrap()];
            let f = &g["files"][c["file"].as_str().unwrap()]["path"];
            f.as_str().unwrap().ends_with(b)
        };
        file("src") != file("dst")
    });
    assert!(!from_a, "no edge between the packages");
    // `print` is R's: it runs `print.sq`; nothing runs `is.sq`.
    let dead = dead(&files);
    assert!(
        !dead.contains("print.sq") && dead.contains("is.sq"),
        "{dead:?}"
    );
}

#[test]
fn the_fanout_cap_bounds_a_generic() {
    let body = "g <- function(x) UseMethod('g')\n\
         g.a <- function(x) 1\ng.b <- function(x) 1\ng.c <- function(x) 1\n\
         r <- function(x) x$m()\nK <- R6Class('K', public = list(m = function() 1))\n";
    let with = |cap| run(&[("a.R", body)], &["-t", "json", "--fanout-cap", cap]);
    expect(&with("3"), "g", &["g.a medium", "g.b medium", "g.c medium"]);
    expect(&with("2"), "g", &[]);
    expect(&with("2"), "r", &["K.m medium"]);
    expect(&with("0"), "g", &[]);
    expect(&with("0"), "r", &[]);
}

#[test]
fn s4_and_s7_methods() {
    let g = graph(&[(
        "a.R",
        "setGeneric('area', function(s) standardGeneric('area'))\n\
         setMethod('area', 'Circle', function(s) helper(s))\n\
         setMethod('area', signature(s = 'Sq', t = 'Sq'), function(s, t) 1)\n\
         setMethod('show', 'Circle', function(object) helper(object))\n\
         setReplaceMethod('name', 'Circle', function(x, value) helper(x))\n\
         S7::method(print, S7::class_list) <- function(x) helper(x)\n\
         helper <- function(x) x\n\
         main <- function(x) { area(x); show(x) }\n",
    )]);
    expect(&g, "main", &["area high"]);
    expect(&g, "area", &["area,Circle medium", "area,Sq,Sq medium"]);
    expect(&g, "show,Circle", &["helper high"]);
    expect(&g, "name<-,Circle", &["helper high"]);
    expect(&g, "print,class_list", &["helper high"]);
}

#[test]
fn classes_and_objects() {
    let g = graph(&[
        ("DESCRIPTION", "Package: p\n"),
        (
            "R/a.R",
            "Base <- R6::R6Class('Base', public = list(\n\
               initialize = function(x) private$setup(x),\n\
               run = function() { self$step(); step() },\n\
               step = function() 1\n\
             ), private = list(setup = function(x) helper(x)))\n\
             helper <- function(x) x\n\
             step <- function() 1\n\
             free <- function() 1\n",
        ),
        (
            "R/b.R",
            "Child <- R6::R6Class('Child', inherit = Base, public = list(\n\
               engine = NULL,\n\
               initialize = function() { self$engine <- Engine$new(); super$initialize(1) },\n\
               step = function() { super$step(); self$engine$go() },\n\
               missing = function() self$free()\n\
             ))\n\
             Engine <- R6::R6Class('Engine', public = list(go = function() 1))\n\
             make <- function() { ch <- Child$new(); ch$run() }\n\
             chain <- function() Child$new()$step()\n\
             twice <- function(x) { v <- Child$new(); v <- x; v$run() }\n\
             any <- function(x) { x$go(); x$free() }\n",
        ),
    ]);
    expect(&g, "Base.initialize", &["Base.setup high"]);
    // A bare name is a function, never a method.
    expect(&g, "Base.run", &["Base.step high", "step high"]);
    expect(&g, "Child.initialize", &["Base.initialize high"]);
    expect(&g, "Child.step", &["Base.step high", "Engine.go high"]);
    expect(&g, "Child.missing", &[]);
    expect(&g, "make", &["Child.initialize high", "Base.run high"]);
    expect(&g, "chain", &["Child.initialize high", "Child.step high"]);
    expect(&g, "twice", &["Child.initialize high", "Base.run medium"]);
    // Through a receiver of no known type, a member and no free function.
    expect(&g, "any", &["Engine.go medium"]);
}

#[test]
fn reference_classes_protos_and_lists() {
    let g = graph(&[(
        "a.R",
        "Acc <- setRefClass('Acc', methods = list(\n\
           dep = function(x) { log_it(); .self$log_it() },\n\
           log_it = function() 1\n\
         ))\n\
         Acc$methods(wd = function(x) dep(-x))\n\
         Sav <- setRefClass('Sav', contains = 'Acc', methods = list(\n\
           dep = function(x) callSuper(x)))\n\
         Geom <- ggproto('Geom', NULL, draw = function(self) 1)\n\
         Bar <- ggproto('Bar', Geom,\n\
           draw = function(self) ggproto_parent(Geom, self)$draw(),\n\
           use = function(self) self$draw())\n\
         handlers <- list(on = function(x) 1, nested = list(off = function() 1))\n\
         env <- new.env()\n\
         env$go <- function() 1\n\
         direct <- function() { Bar$draw(); handlers$on(1); handlers$nested$off(); env$go() }\n\
         other <- function(handlers) handlers$on(1)\n",
    )]);
    expect(&g, "Acc.dep", &["Acc.log_it high"]);
    expect(&g, "Acc.wd", &["Acc.dep high"]);
    expect(&g, "Sav.dep", &["Acc.dep high"]);
    expect(&g, "Bar.draw", &["Geom.draw high"]);
    expect(&g, "Bar.use", &["Bar.draw high"]);
    expect(
        &g,
        "direct",
        &[
            "Bar.draw high",
            "handlers.on high",
            "handlers.nested.off high",
            "env.go high",
        ],
    );
    expect(&g, "other", &[]);
}

#[test]
fn a_ubiquitous_function_is_a_call_where_the_tree_defines_it() {
    let g = graph(&[
        ("p/DESCRIPTION", "Package: p\n"),
        ("p/R/a.R", "print <- function(x) base::print(x)\n"),
        ("p/R/b.R", "use <- function() print(1)\n"),
        ("s/x.R", "script <- function() print(1)\n"),
    ]);
    expect(&g, "use", &["print high"]);
    expect(&g, "print", &[]);
    expect(&g, "script", &[]);
}

#[test]
fn what_r_and_its_users_call_is_not_dead() {
    let dead = dead(&[
        ("DESCRIPTION", "Package: p\n"),
        (
            "R/a.R",
            ".onLoad <- function(lib, pkg) set_up()\n\
             set_up <- function() 1\n\
             .First.lib <- function(lib, pkg) 1\n\
             #' Title\n#' @export\npublic <- function() 1\n\
             # not @export\nunused <- function() 1\n\
             K <- R6Class('K', active = list(val = function() 1), public = list(gone = function() 1))\n",
        ),
        (
            "api/plumber.R",
            "#* @get /x\nfunction(req) handled(req)\nhandled <- function(x) x\n",
        ),
    ]);
    let want: BTreeSet<String> =
        [".First.lib", "unused", "K.gone"].map(String::from).into();
    assert_eq!(dead, want);
}
