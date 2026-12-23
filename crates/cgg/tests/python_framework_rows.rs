//! Python framework rows of the P0/P1 round: the web frameworks' app and
//! blueprint hooks, Django class-based-view and DRF hooks, celery signals
//! and task hooks, the pytest and unittest gaps, and the library rows
//! (`atexit`, threads, SQLAlchemy, APScheduler, typer, scrapy, Lightning,
//! the Django admin, dramatiq). Each test pins what enters and a
//! lookalike that must not.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, body: &str) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(p, body).unwrap();
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let tmp = TempDir::new().unwrap();
    for (rel, body) in files {
        write(tmp.path(), rel, body);
    }
    tmp
}

/// `entry node -> target` for every framework entry edge.
fn entries(dir: &Path) -> BTreeSet<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--jobs", "1"])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json graph");
    let name = |id: &serde_json::Value| -> String {
        doc["callables"][id.as_str().unwrap_or_default()]["qualified_name"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (name(&e["src"]), name(&e["dst"])))
        .filter(|(s, _)| s.starts_with("<framework-entry>"))
        .map(|(s, d)| format!("{s} -> {d}"))
        .collect()
}

/// `rule qualified_name` for every root a framework rule marks, and the
/// stderr of the run (its coverage table).
fn rule_roots(dir: &Path) -> (BTreeSet<String>, String) {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    let roots = doc["roots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["rule"] == "framework:rule")
        .map(|r| {
            let detail = r["detail"].as_str().unwrap_or_default();
            let rule = detail
                .split('`')
                .nth(1)
                .and_then(|d| d.split(':').next())
                .unwrap_or_default();
            format!(
                "{rule} {}",
                r["qualified_name"].as_str().unwrap_or_default()
            )
        })
        .collect();
    (
        roots,
        String::from_utf8_lossy(&out.get_output().stderr).to_string(),
    )
}

/// Whether some entry of framework `fw` enters a target named `target`.
fn enters(v: &BTreeSet<String>, fw: &str, target: &str) -> bool {
    v.iter()
        .any(|e| e.contains(&format!("::{fw}::")) && e.ends_with(&format!("-> {target}")))
}

fn has(v: &BTreeSet<String>, want: &str) -> bool {
    v.contains(want)
}

#[test]
fn web_app_and_blueprint_hooks_enter() {
    let t = tree(&[
        (
            "fa.py",
            "from fastapi import FastAPI\napp = FastAPI()\n\n\
             @app.on_event(\"startup\")\nasync def startup():\n    pass\n\n\
             def on_boot():\n    pass\n\n\
             app.add_event_handler(\"shutdown\", on_boot)\n",
        ),
        (
            "fl.py",
            "from flask import Flask, Blueprint\napp = Flask(__name__)\n\
             bp = Blueprint('bp', __name__)\n\n\
             @app.teardown_appcontext\ndef close_db(exc):\n    pass\n\n\
             @app.context_processor\ndef inject():\n    return {}\n\n\
             def not_found(e):\n    return 'nf'\n\n\
             app.register_error_handler(404, not_found)\n\n\
             @app.cli.command('init-db')\ndef init_db():\n    pass\n\n\
             @bp.app_errorhandler(500)\ndef bp_err(e):\n    pass\n\n\
             @bp.before_app_request\ndef bp_before():\n    pass\n\n\
             @bp.app_template_filter('money')\ndef money(v):\n    return v\n\n\
             def helper():\n    pass\n",
        ),
        (
            "fl_click.py",
            "import click\nfrom flask import Flask\napp = Flask(__name__)\n\n\
             @app.cli.command('seed')\n@click.option('--n')\ndef seed(n):\n    pass\n",
        ),
        (
            "qt.py",
            "from quart import Quart, Blueprint\napp = Quart(__name__)\n\
             bp = Blueprint('bp', __name__)\n\n\
             @app.teardown_appcontext\nasync def q_close(exc):\n    pass\n\n\
             @bp.app_errorhandler(500)\nasync def q_err(e):\n    pass\n",
        ),
        (
            "fc.py",
            "import falcon\n\nclass Things:\n\
             \x20   def on_get(self, req, resp):\n        pass\n\
             \x20   def on_get_collection(self, req, resp):\n        pass\n\
             \x20   def other(self):\n        pass\n\n\
             app = falcon.App()\n\
             app.add_route('/things', Things(), suffix='collection')\n",
        ),
        (
            "rb.py",
            "from robyn import Robyn\napp = Robyn(__file__)\n\n\
             @app.websocket('/ws')\nasync def ws(websocket):\n    pass\n\n\
             @ws.on_connect\nasync def ws_connect(websocket):\n    return 'hi'\n\n\
             @ws.on_close\nasync def ws_close(websocket):\n    return 'bye'\n",
        ),
    ]);
    let e = entries(t.path());
    for (fw, target) in [
        ("fastapi", "fa.startup"),
        ("fastapi", "fa.on_boot"),
        ("flask", "fl.close_db"),
        ("flask", "fl.inject"),
        ("flask", "fl.not_found"),
        ("flask", "fl.bp_err"),
        ("flask", "fl.bp_before"),
        ("flask", "fl.money"),
        ("flask-cli", "fl.init_db"),
        ("quart", "qt.q_close"),
        ("quart", "qt.q_err"),
        ("falcon", "fc.Things.on_get_collection"),
        ("robyn", "rb.ws"),
        ("robyn", "rb.ws_connect"),
        ("robyn", "rb.ws_close"),
    ] {
        assert!(enters(&e, fw, target), "{fw} {target}: {e:#?}");
    }
    assert!(
        e.iter()
            .any(|x| x.contains("fastapi::on_event(\"startup\")")),
        "{e:#?}"
    );
    // Where the file imports click, the command is click's alone.
    assert!(enters(&e, "click", "fl_click.seed"), "{e:#?}");
    assert!(!enters(&e, "flask-cli", "fl_click.seed"), "{e:#?}");
    for wrong in ["fl.helper", "fc.Things.other"] {
        assert!(!e.iter().any(|x| x.ends_with(wrong)), "{wrong}: {e:#?}");
    }
}

#[test]
fn django_view_hooks_drf_actions_and_error_handlers() {
    let t = tree(&[
        (
            "app/views.py",
            "from django.views.generic import ListView, FormView\n\
             from django.views.decorators.http import require_GET\n\
             from django.http import HttpResponse\n\
             from rest_framework import viewsets\n\
             from rest_framework.decorators import action\n\n\
             class ItemList(ListView):\n\
             \x20   def get_queryset(self):\n        return []\n\
             \x20   def get_context_data(self, **kw):\n        return {}\n\
             \x20   def helper(self):\n        pass\n\n\
             class ItemForm(FormView):\n\
             \x20   def form_valid(self, form):\n        return None\n\n\
             class ItemViewSet(viewsets.ModelViewSet):\n\
             \x20   def perform_create(self, serializer):\n        pass\n\
             \x20   @action(detail=True, methods=['post'], url_path='publish-now')\n\
             \x20   def publish(self, request, pk=None):\n        pass\n\
             \x20   @action(detail=False, methods=['get'])\n\
             \x20   def recent(self, request):\n        pass\n\
             \x20   def not_a_hook(self):\n        pass\n\n\
             @require_GET\ndef only_get(request):\n    return HttpResponse('x')\n\n\
             def not_found(request, exception):\n    return HttpResponse('nf')\n\n\
             def server_error(request):\n    return HttpResponse('e')\n",
        ),
        (
            "app/urls.py",
            "from django.urls import path\nfrom . import views\n\n\
             urlpatterns = [path('get/', views.only_get)]\n\n\
             handler404 = 'app.views.not_found'\n\
             handler500 = views.server_error\n",
        ),
    ]);
    let e = entries(t.path());
    let (roots, _) = rule_roots(t.path());
    for want in [
        "django-views views.ItemList.get_queryset",
        "django-views views.ItemList.get_context_data",
        "django-views views.ItemForm.form_valid",
        "django-views views.ItemViewSet.perform_create",
    ] {
        assert!(has(&roots, want), "{want}: {roots:#?}");
    }
    for wrong in ["views.ItemList.helper", "views.ItemViewSet.not_a_hook"] {
        assert!(
            !roots.iter().any(|r| r.ends_with(wrong)),
            "{wrong}: {roots:#?}"
        );
        assert!(!e.iter().any(|x| x.ends_with(wrong)), "{wrong}: {e:#?}");
    }
    // An action is routed by its `url_path`, else by its own name; the
    // `methods` list is not its route.
    assert!(
        has(
            &e,
            "<framework-entry>::network::drf-actions::action(\"publish-now\") -> views.ItemViewSet.publish"
        ),
        "{e:#?}"
    );
    assert!(
        has(
            &e,
            "<framework-entry>::network::drf-actions::action(\"recent\") -> views.ItemViewSet.recent"
        ),
        "{e:#?}"
    );
    // The `path()` route stands; the decorator does not evict it.
    assert!(
        has(
            &e,
            "<framework-entry>::network::django::path(\"get/\") -> views.only_get"
        ),
        "{e:#?}"
    );
    assert!(
        !has(
            &e,
            "<framework-entry>::network::django::views.only_get -> views.only_get"
        ),
        "{e:#?}"
    );
    // The error views, through a dotted string and a value.
    assert!(enters(&e, "django", "views.not_found"), "{e:#?}");
    assert!(enters(&e, "django", "views.server_error"), "{e:#?}");
}

#[test]
fn a_decorator_alone_still_enters_and_a_path_route_alone_stays() {
    let t = tree(&[
        (
            "views.py",
            "from django.contrib.auth.decorators import login_required\n\n\
             @login_required\ndef secret(request):\n    return 1\n\n\
             @login_required\ndef unrouted(request):\n    return 2\n",
        ),
        (
            "urls.py",
            "from django.urls import path\nfrom . import views\n\n\
             urlpatterns = [path('secret/', views.secret)]\n",
        ),
    ]);
    let e = entries(t.path());
    assert!(
        has(
            &e,
            "<framework-entry>::network::django::path(\"secret/\") -> views.secret"
        ),
        "{e:#?}"
    );
    assert!(
        !has(
            &e,
            "<framework-entry>::network::django::views.secret -> views.secret"
        ),
        "{e:#?}"
    );
    // With no route anywhere, the decorator's entry is the only one.
    assert!(
        has(
            &e,
            "<framework-entry>::network::django::views.unrouted -> views.unrouted"
        ),
        "{e:#?}"
    );
}

#[test]
fn pytest_hooks_and_unittest_module_protocol_are_test_entries() {
    let t = tree(&[
        (
            "tests/conftest.py",
            "import pytest\n\n\
             def pytest_addoption(parser):\n    pass\n\n\
             def pytest_configure(config):\n    pass\n\n\
             def helper():\n    return 2\n",
        ),
        (
            "tests/sub/conftest.py",
            "def pytest_runtest_setup(item):\n    pass\n",
        ),
        (
            "tests/test_ut.py",
            "import unittest\n\n\
             def setUpModule():\n    pass\n\n\
             def tearDownModule():\n    pass\n\n\
             def load_tests(loader, tests, pattern):\n    return tests\n\n\
             class T(unittest.TestCase):\n\
             \x20   def test_a(self):\n        pass\n\
             \x20   def setUpModule(self):\n        pass\n",
        ),
        (
            "tests/test_dj.py",
            "from django.test import SimpleTestCase, TestCase\n\
             from rest_framework.test import APITestCase\n\n\
             class A(SimpleTestCase):\n    def test_x(self):\n        pass\n\n\
             class C(APITestCase):\n    def test_z(self):\n        pass\n\n\
             class D(TestCase):\n\
             \x20   @classmethod\n\
             \x20   def setUpTestData(cls):\n        pass\n",
        ),
    ]);
    let e = entries(t.path());
    for want in [
        "<framework-entry>::test::pytest -> conftest.pytest_addoption",
        "<framework-entry>::test::pytest -> conftest.pytest_configure",
        "<framework-entry>::test::pytest -> conftest.pytest_runtest_setup",
        "<framework-entry>::test::py-unittest-module -> test_ut.setUpModule",
        "<framework-entry>::test::py-unittest-module -> test_ut.tearDownModule",
        "<framework-entry>::test::py-unittest-module -> test_ut.load_tests",
        "<framework-entry>::test::py-unittest -> test_dj.A.test_x",
        "<framework-entry>::test::py-unittest -> test_dj.C.test_z",
        "<framework-entry>::test::py-unittest -> test_dj.D.setUpTestData",
    ] {
        assert!(has(&e, want), "{want}: {e:#?}");
    }
    assert!(!e.iter().any(|x| x.ends_with("conftest.helper")), "{e:#?}");
    // A method named like the module protocol is not it.
    assert!(
        !e.iter()
            .any(|x| x.contains("py-unittest-module") && x.ends_with("T.setUpModule")),
        "{e:#?}"
    );
}

#[test]
fn celery_signals_and_task_hooks() {
    let t = tree(&[(
        "tasks.py",
        "from celery import Celery, Task\n\
         from celery.signals import worker_ready\n\
         from celery import signals\n\n\
         app = Celery('x')\n\n\
         @worker_ready.connect\ndef on_ready(sender, **kw):\n    pass\n\n\
         @signals.task_failure.connect\ndef on_fail(sender=None, **kw):\n    pass\n\n\
         def on_shutdown(sender, **kw):\n    pass\n\n\
         signals.worker_shutdown.connect(on_shutdown)\n\n\
         class BaseTask(Task):\n\
         \x20   def on_failure(self, exc, task_id, args, kwargs, einfo):\n        pass\n\
         \x20   def after_return(self, *a):\n        pass\n\
         \x20   def helper(self):\n        pass\n",
    )]);
    let e = entries(t.path());
    for target in ["tasks.on_ready", "tasks.on_fail", "tasks.on_shutdown"] {
        assert!(enters(&e, "celery-signals", target), "{target}: {e:#?}");
    }
    // The call form is celery's, not Django's receiver-qualified `connect`.
    assert!(!enters(&e, "django-hooks", "tasks.on_shutdown"), "{e:#?}");
    let (roots, _) = rule_roots(t.path());
    for want in [
        "celery-task-hooks tasks.BaseTask.on_failure",
        "celery-task-hooks tasks.BaseTask.after_return",
    ] {
        assert!(has(&roots, want), "{want}: {roots:#?}");
    }
    assert!(
        !roots.iter().any(|r| r.ends_with("BaseTask.helper")),
        "{roots:#?}"
    );
}

#[test]
fn library_rows_enter_or_root_their_callbacks() {
    let t = tree(&[
        (
            "lib.py",
            "import atexit\nimport threading\nimport multiprocessing\n\
             from sqlalchemy import event\nfrom sqlalchemy.orm import validates\n\
             import typer\n\n\
             @atexit.register\ndef bye():\n    pass\n\n\
             class Worker(threading.Thread):\n\
             \x20   def run(self):\n        pass\n\
             \x20   def helper(self):\n        pass\n\n\
             class Proc(multiprocessing.Process):\n\
             \x20   def run(self):\n        pass\n\n\
             class User:\n\
             \x20   @validates('email')\n\
             \x20   def validate_email(self, key, v):\n        return v\n\n\
             def on_connect(conn, rec):\n    pass\n\n\
             event.listen('engine', 'connect', on_connect)\n\n\
             def main(name: str):\n    print(name)\n\n\
             if __name__ == '__main__':\n    typer.run(main)\n",
        ),
        (
            "jobs.py",
            "from apscheduler.schedulers.background import BackgroundScheduler\n\
             import dramatiq\nfrom dramatiq import GenericActor\n\n\
             def listener(event):\n    pass\n\n\
             sched = BackgroundScheduler()\n\
             sched.add_listener(listener)\n\n\
             class Job(GenericActor):\n\
             \x20   def perform(self, x):\n        pass\n",
        ),
        (
            "spider.py",
            "import scrapy\n\nclass S(scrapy.Spider):\n\
             \x20   name = 's'\n\
             \x20   def parse_item(self, response):\n        pass\n\
             \x20   def unused(self):\n        pass\n",
        ),
        (
            "light.py",
            "import lightning as L\n\n\
             class M(L.LightningModule):\n\
             \x20   def on_train_epoch_end(self):\n        pass\n\
             \x20   def train_dataloader(self):\n        pass\n\
             \x20   def training_step(self, b, i):\n        pass\n\
             \x20   def shared_step(self, b):\n        pass\n\
             \x20   def helper(self):\n        pass\n\n\
             class CB(L.Callback):\n\
             \x20   def on_train_start(self, trainer, pl_module):\n        pass\n",
        ),
        (
            "admin.py",
            "from django.contrib import admin\n\n\
             class MyAdmin(admin.ModelAdmin):\n\
             \x20   def get_queryset(self, request):\n        return None\n\
             \x20   def has_delete_permission(self, request, obj=None):\n        return False\n\
             \x20   @admin.action(description='x')\n\
             \x20   def make_published(self, request, qs):\n        pass\n\
             \x20   def helper(self):\n        pass\n",
        ),
    ]);
    let e = entries(t.path());
    for (fw, target) in [
        ("py-atexit", "lib.bye"),
        ("sqlalchemy-events", "lib.User.validate_email"),
        ("sqlalchemy-events", "lib.on_connect"),
        ("click", "lib.main"),
        ("apscheduler", "jobs.listener"),
        ("dramatiq", "jobs.Job.perform"),
    ] {
        assert!(enters(&e, fw, target), "{fw} {target}: {e:#?}");
    }
    let (roots, _) = rule_roots(t.path());
    for want in [
        "py-threading lib.Worker.run",
        "py-threading lib.Proc.run",
        "scrapy spider.S.parse_item",
        "lightning light.M.on_train_epoch_end",
        "lightning light.M.train_dataloader",
        "lightning light.M.training_step",
        "lightning light.CB.on_train_start",
        "django-modeladmin admin.MyAdmin.get_queryset",
        "django-modeladmin admin.MyAdmin.has_delete_permission",
        "django-modeladmin admin.MyAdmin.make_published",
    ] {
        assert!(has(&roots, want), "{want}: {roots:#?}");
    }
    for wrong in [
        "lib.Worker.helper",
        "spider.S.unused",
        "light.M.helper",
        "light.M.shared_step",
        "admin.MyAdmin.helper",
    ] {
        assert!(
            !roots.iter().any(|r| r.ends_with(wrong)),
            "{wrong}: {roots:#?}"
        );
    }
}

#[test]
fn a_convention_rule_whose_handler_another_rule_entered_is_no_gap() {
    let t = tree(&[(
        "handler.py",
        "from aws_lambda_powertools import Logger\nlogger = Logger()\n\n\
         @logger.inject_lambda_context\ndef lambda_handler(event, context):\n    return 1\n",
    )]);
    let e = entries(t.path());
    assert!(
        enters(&e, "aws-lambda-powertools", "handler.lambda_handler"),
        "{e:#?}"
    );
    let (_, err) = rule_roots(t.path());
    let seen = err
        .split("seen, no rules")
        .nth(1)
        .unwrap_or_default()
        .split("Entry-node coverage")
        .next()
        .unwrap_or_default()
        .to_string();
    assert!(!seen.contains("aws-lambda"), "{err}");
}

/// A task is labelled by its name, never by a setting or an argument.
#[test]
fn a_task_label_is_the_tasks_name() {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(
        tmp.path().join("t.py"),
        r#"from celery import shared_task
from huey import RedisHuey, crontab
from rq import Queue
import marimo

huey = RedisHuey("x")
q = Queue()
app = marimo.App()

@shared_task(name="mail.send")
def send(): pass

@shared_task(queue="slow")
def slow(): pass

@huey.periodic_task(crontab(minute="0"))
def hourly(): pass

def fetch(url): pass

def go():
    q.enqueue(fetch, "http://example.com/x")

@app.cell
def cell(): pass

@app.function
def helper(): pass
"#,
    )
    .unwrap();
    let out = std::process::Command::new(assert_cmd::cargo::cargo_bin("cgg"))
        .args(["--jobs", "1", "-q"])
        .arg(tmp.path())
        .output()
        .unwrap();
    let g = String::from_utf8(out.stdout).unwrap();
    for want in [
        "celery::task",
        "huey::t.hourly",
        "rq::t.fetch",
        "celery::t.slow",
        "marimo::t.cell",
    ] {
        let want = want.replace("celery::task", "mail.send");
        assert!(g.contains(&want), "no `{want}` in:\n{g}");
    }
    for no in ["(\"0\")", "\"slow\"", "http://example", "marimo::t.helper"] {
        assert!(!g.contains(no), "`{no}` in:\n{g}");
    }
}
