//! AngularJS 1.x: string-named dependency injection, `$routeProvider`
//! routes and template bindings.

use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

#[test]
fn injection_routes_and_templates() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/detail.component.js",
        "angular.module('app').component('phoneDetail', {\n\
         \x20 templateUrl: 'detail.template.html',\n\
         \x20 controller: ['$routeParams', 'Phone', function PhoneDetailController($routeParams, Phone) {\n\
         \x20   var self = this;\n\
         \x20   self.setImage = function setImage(url) { self.url = url; };\n\
         \x20   self.unused = function unused() {};\n\
         \x20 }]\n\
         });\n",
    );
    write(
        tmp.path(),
        "app/phone.service.js",
        "angular.module('app').factory('Phone', ['$resource', function ($resource) {\n\
         \x20 return $resource('x');\n\
         }]);\n",
    );
    write(
        tmp.path(),
        "app/list.controller.js",
        "function ListCtrl(Phone, $scope) {\n\
         \x20 $scope.refresh = function refresh() { return Phone.query(); };\n\
         }\n\
         ListCtrl.$inject = ['Phone', '$scope'];\n\
         angular.module('app').controller('ListCtrl', ListCtrl);\n",
    );
    write(
        tmp.path(),
        "app/app.config.js",
        "angular.module('app').config(['$routeProvider', function config($routeProvider) {\n\
         \x20 $routeProvider.when('/phones/:id', {template: '<phone-detail></phone-detail>'}).\n\
         \x20   when('/phones', {templateUrl: 'list.html', controller: 'ListCtrl as vm'});\n\
         }]);\n",
    );
    write(
        tmp.path(),
        "app/detail.template.html",
        "<ul>\n  <li><img ng-click=\"$ctrl.setImage(img)\" /></li>\n  <li ng-click=\"$ctrl.missing()\"></li>\n</ul>\n",
    );
    write(
        tmp.path(),
        "app/list.html",
        "<button data-ng-click=\"vm.refresh()\">Go</button>\n",
    );
    // Not AngularJS: jQuery's `$.when`, and a file that never names angular.
    write(
        tmp.path(),
        "lib/other.js",
        "function load() { return $.when(a(), b()); }\nvar reg = { factory: function (n, f) {} };\nreg.factory('Phone', function Fake() {});\n",
    );

    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = g["callables"].as_object().unwrap();
    let qn = |id: &serde_json::Value| {
        c[id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let edges: Vec<(String, String, String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["via"].to_string(),
                e["confidence"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let has = |src: &str, dst: &str, via: &str| {
        edges
            .iter()
            .any(|(s, d, v, _)| s.contains(src) && d.ends_with(dst) && v.contains(via))
    };
    // DI: the array's strings, and `$inject`, name the factory.
    assert!(
        has("PhoneDetailController", "handler_at_1", "angularjs-di"),
        "{edges:#?}"
    );
    assert!(
        has("ListCtrl", "handler_at_1", "angularjs-di"),
        "{edges:#?}"
    );
    assert!(
        edges
            .iter()
            .filter(|(_, _, v, _)| v.contains("angularjs-di"))
            .all(|(_, _, _, conf)| conf == "low")
    );
    // The look-alike in lib/other.js is never a service.
    assert!(!edges.iter().any(|(_, d, _, _)| d == "Fake"), "{edges:#?}");
    // Routes render the component and the named controller.
    assert!(
        has(
            "network::angularjs-route::/phones/:id",
            "PhoneDetailController",
            "angularjs-route"
        ),
        "{edges:#?}"
    );
    assert!(
        has(
            "network::angularjs-route::/phones",
            "ListCtrl",
            "angularjs-route"
        ),
        "{edges:#?}"
    );
    // Template bindings enter controller methods; unbound ones do not.
    assert!(
        has("ui::angularjs-template", "setImage", "angularjs-template"),
        "{edges:#?}"
    );
    assert!(
        has("ui::angularjs-template", "refresh", "angularjs-template"),
        "{edges:#?}"
    );
    assert!(
        !edges
            .iter()
            .any(|(s, d, _, _)| s.contains("angularjs-template") && d == "unused")
    );
    assert!(
        !edges
            .iter()
            .any(|(s, _, _, _)| s.contains("$.when") || s.contains("lib/other"))
    );
}

#[test]
fn pug_templates_bind_like_html() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "app/list.controller.js",
        "function ListCtrl($scope) {\n\
         \x20 $scope.refresh = function refresh() { return 1; };\n\
         }\n\
         angular.module('app').controller('ListCtrl', ListCtrl);\n\
         angular.module('app').config(['$routeProvider', function config($routeProvider) {\n\
         \x20 $routeProvider.when('/list', {templateUrl: 'views/list.html', controller: 'ListCtrl'});\n\
         }]);\n",
    );
    write(
        tmp.path(),
        "views/list.pug",
        "div\n  button.btn(type=\"button\", ng-click=\"refresh()\") Go\n",
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let mmd = String::from_utf8_lossy(&out.stdout);
    assert!(mmd.contains("views/list.pug:2 ng-click"), "{mmd}");
}
