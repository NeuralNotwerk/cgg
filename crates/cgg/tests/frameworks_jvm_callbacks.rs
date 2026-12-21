//! JVM container and toolkit callbacks: what Spring, the servlet container,
//! JAX-RS, the executors, the test engines, persistence, the non-Spring
//! servers and Android call on a class because of its type or annotation.
//! Each test pins both sides: the callback is rooted (or entered), and a
//! same-named member without the contract is not.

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

/// The qualified names `--dead-code` reports, at any confidence, tests
/// included.
fn dead(dir: &Path) -> BTreeSet<String> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args([
            "--dead-code",
            "--no-graph",
            "--dead-code-format",
            "json",
            "--dead-code-confidence",
            "low",
            "--include-tests",
            "--jobs",
            "1",
        ])
        .arg(dir)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_slice(&out.get_output().stdout).expect("json report");
    doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["qualified_name"].as_str().unwrap_or_default().to_string())
        .collect()
}

fn assert_live(dead: &BTreeSet<String>, names: &[&str]) {
    for n in names {
        assert!(!dead.contains(*n), "{n} reported dead: {dead:#?}");
    }
}

fn assert_dead(dead: &BTreeSet<String>, names: &[&str]) {
    for n in names {
        assert!(dead.contains(*n), "{n} not reported dead: {dead:#?}");
    }
}

#[test]
fn spring_stereotype_constructors_are_rooted() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/Svc.java",
        "package app;\nimport org.springframework.stereotype.Service;\n\
         @Service\npublic class Svc {\n    public Svc(Repo r) {}\n}\n",
    );
    write(
        d,
        "src/app/Repo.java",
        "package app;\nimport org.springframework.stereotype.Repository;\n\
         @Repository\npublic class Repo {\n    public Repo() {}\n    public Repo(String s) {}\n}\n",
    );
    // Two constructors with arguments and none `@Autowired`: Spring cannot
    // pick one, and neither does cgg.
    write(
        d,
        "src/app/Two.java",
        "package app;\nimport org.springframework.stereotype.Component;\n\
         @Component\npublic class Two {\n    public Two(int a) {}\n    public Two(String b) {}\n}\n",
    );
    // Dagger's `@Component` is not Spring's.
    write(
        d,
        "src/app/Dag.java",
        "package app;\nimport dagger.Component;\n\
         @Component\npublic class Dag {\n    public Dag(int a) {}\n}\n",
    );
    write(
        d,
        "src/app/Kt.kt",
        "package app\nimport org.springframework.stereotype.Service\n\
         @Service\nclass KtSvc(private val repo: Repo)\nclass Plain(val x: Int)\n",
    );
    let dead = dead(d);
    assert_live(&dead, &["app.Svc.Svc", "app.KtSvc"]);
    assert_dead(&dead, &["app.Two.Two", "app.Dag.Dag", "app.Plain"]);
    // Of Repo's two, the no-argument one.
    let repo: Vec<_> = dead.iter().filter(|n| *n == "app.Repo.Repo").collect();
    assert_eq!(repo.len(), 1, "{dead:#?}");
}

#[test]
fn spring_and_servlet_container_callbacks_are_rooted() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/Beans.java",
        "package app;\n\
         import org.springframework.beans.factory.InitializingBean;\n\
         import org.springframework.boot.CommandLineRunner;\n\
         import org.springframework.context.ApplicationListener;\n\
         import org.springframework.context.ApplicationContextAware;\n\
         import org.springframework.context.ApplicationContext;\n\
         import org.springframework.web.servlet.HandlerInterceptor;\n\
         import org.springframework.boot.actuate.health.HealthIndicator;\n\
         class Init implements InitializingBean { public void afterPropertiesSet() {} }\n\
         class Run implements CommandLineRunner { public void run(String... a) {} }\n\
         class Lis implements ApplicationListener<Object>, ApplicationContextAware {\n\
             public void onApplicationEvent(Object e) {}\n\
             public void setApplicationContext(ApplicationContext c) {}\n\
         }\n\
         class Icp implements HandlerInterceptor { public boolean preHandle(Object a, Object b, Object c) { return true; } }\n\
         class Hi implements HealthIndicator { public Object health() { return null; } }\n\
         class NotABean { public void afterPropertiesSet() {} public void run() {} }\n",
    );
    write(
        d,
        "src/app/Web.java",
        "package app;\n\
         import javax.servlet.http.HttpServlet;\n\
         import javax.servlet.ServletContainerInitializer;\n\
         import javax.servlet.ServletContextAttributeListener;\n\
         class S extends HttpServlet { public void init() {} public void destroy() {} }\n\
         class Sci implements ServletContainerInitializer { public void onStartup(Object c, Object x) {} }\n\
         class Al implements ServletContextAttributeListener { public void attributeAdded(Object e) {} }\n",
    );
    let dead = dead(d);
    assert_live(
        &dead,
        &[
            "app.Init.afterPropertiesSet",
            "app.Run.run",
            "app.Lis.onApplicationEvent",
            "app.Lis.setApplicationContext",
            "app.Icp.preHandle",
            "app.Hi.health",
            "app.S.init",
            "app.S.destroy",
            "app.Sci.onStartup",
            "app.Al.attributeAdded",
        ],
    );
    assert_dead(
        &dead,
        &["app.NotABean.afterPropertiesSet", "app.NotABean.run"],
    );
}

#[test]
fn jaxrs_path_folds_into_its_verb() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/Rs.java",
        "package app;\nimport javax.ws.rs.GET;\nimport javax.ws.rs.POST;\nimport javax.ws.rs.Path;\n\
         import javax.ws.rs.ext.ExceptionMapper;\n\
         @Path(\"{scopeId}/users\")\npublic class Rs {\n\
             @GET\n    @Path(\"/{id}\")\n    public String get() { return \"\"; }\n\
             @POST\n    public String create() { return \"\"; }\n\
             @Path(\"/sub\")\n    public Rs sub() { return this; }\n\
         }\n\
         class Em implements ExceptionMapper<RuntimeException> { public Object toResponse(RuntimeException e) { return null; } }\n",
    );
    write(
        d,
        "src/app/Kt.kt",
        "package app\nimport javax.ws.rs.GET\nimport javax.ws.rs.Path\n\
         @Path(\"/items\")\nclass Items {\n    @GET\n    @Path(\"/{id}\")\n    fun one(): String = \"\"\n}\n",
    );
    let e = entries(d);
    let want = [
        "<framework-entry>::network::jakarta-rs::GET(\"/{scopeId}/users/{id}\") -> app.Rs.get",
        "<framework-entry>::network::jakarta-rs::POST(\"/{scopeId}/users\") -> app.Rs.create",
        "<framework-entry>::network::jakarta-rs::Path(\"/{scopeId}/users/sub\") -> app.Rs.sub",
        "<framework-entry>::network::jakarta-rs::GET(\"/items/{id}\") -> app.Items.one",
    ];
    for w in want {
        assert!(e.contains(w), "missing {w}: {e:#?}");
    }
    // One entry per handler, and the Kotlin class's prefix enters nothing.
    for target in ["app.Rs.get", "app.Items.one", "app.Items"] {
        let n = e
            .iter()
            .filter(|s| s.ends_with(&format!(" -> {target}")))
            .count();
        let expect = usize::from(target != "app.Items");
        assert_eq!(n, expect, "{target}: {e:#?}");
    }
    assert!(
        e.iter().any(|s| s.ends_with(" -> app.Em.toResponse")),
        "{e:#?}"
    );
}

#[test]
fn executor_callbacks_are_rooted() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/C.java",
        "package app;\nimport java.util.concurrent.RecursiveTask;\n\
         import java.util.concurrent.ThreadFactory;\n\
         import java.util.concurrent.RejectedExecutionHandler;\n\
         import java.util.concurrent.ThreadPoolExecutor;\n\
         class Sum extends RecursiveTask<Long> { protected Long compute() { return 0L; } }\n\
         class Tf implements ThreadFactory { public Thread newThread(Runnable r) { return null; } }\n\
         class Ueh implements Thread.UncaughtExceptionHandler { public void uncaughtException(Thread t, Throwable e) {} }\n\
         class Rej implements RejectedExecutionHandler { public void rejectedExecution(Runnable r, ThreadPoolExecutor e) {} }\n\
         class Calc { long compute() { return 1L; } }\n",
    );
    let dead = dead(d);
    assert_live(
        &dead,
        &[
            "app.Sum.compute",
            "app.Tf.newThread",
            "app.Ueh.uncaughtException",
            "app.Rej.rejectedExecution",
        ],
    );
    assert_dead(&dead, &["app.Calc.compute"]);
}

#[test]
fn jvm_test_harness_shapes_are_entered() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/test/java/app/T.java",
        "package app;\n\
         import org.junit.jupiter.api.Test;\n\
         import org.junit.jupiter.api.extension.BeforeEachCallback;\n\
         import org.junit.jupiter.api.extension.ExtensionContext;\n\
         import org.junit.experimental.theories.DataPoints;\n\
         import org.junit.rules.TestRule;\n\
         import org.testng.ITestListener;\n\
         import io.cucumber.java.DefaultParameterTransformer;\n\
         class T { @Test void t() {} @DataPoints public static int[] pts() { return null; } }\n\
         class Ext implements BeforeEachCallback { public void beforeEach(ExtensionContext c) {} }\n\
         class R implements TestRule { public Object apply(Object s, Object d) { return s; } }\n\
         class L implements ITestListener { public void onTestFailure(Object r) {} }\n\
         class Steps { @DefaultParameterTransformer public Object tr(Object v, Object t) { return v; } }\n",
    );
    let e = entries(d);
    for target in [
        "app.T.pts",
        "app.Ext.beforeEach",
        "app.R.apply",
        "app.L.onTestFailure",
        "app.Steps.tr",
    ] {
        assert!(
            e.iter().any(|s| s.ends_with(&format!(" -> {target}"))),
            "{target} not entered: {e:#?}"
        );
    }
}

#[test]
fn persistence_and_service_loading_roots() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/P.java",
        "package app;\nimport javax.persistence.AttributeConverter;\n\
         import java.io.Externalizable;\nimport java.io.ObjectInput;\nimport java.io.ObjectOutput;\n\
         class Conv implements AttributeConverter<String, String> {\n\
             public String convertToDatabaseColumn(String a) { return a; }\n\
             public String convertToEntityAttribute(String a) { return a; }\n\
         }\n\
         class Ext implements Externalizable {\n\
             public void writeExternal(ObjectOutput o) {}\n\
             public void readExternal(ObjectInput i) {}\n\
             public void readExternal(String other) {}\n\
         }\n",
    );
    write(
        d,
        "src/module-info.java",
        "module app {\n    provides app.Codec with app.JsonCodec, app.XmlCodec;\n}\n",
    );
    write(
        d,
        "src/app/Codec.java",
        "package app;\npublic interface Codec { String encode(); }\n",
    );
    write(
        d,
        "src/app/JsonCodec.java",
        "package app;\npublic class JsonCodec implements Codec {\n    public JsonCodec() {}\n    public String encode() { return \"\"; }\n}\n",
    );
    write(
        d,
        "src/app/XmlCodec.java",
        "package app;\npublic class XmlCodec implements Codec {\n    public XmlCodec() {}\n    public String encode() { return \"\"; }\n}\n",
    );
    write(
        d,
        "src/app/Other.java",
        "package app;\npublic class Other {\n    public Other() {}\n}\n",
    );
    let dead = dead(d);
    assert_live(
        &dead,
        &[
            "app.Conv.convertToDatabaseColumn",
            "app.Conv.convertToEntityAttribute",
            "app.Ext.writeExternal",
            "app.JsonCodec.JsonCodec",
            "app.XmlCodec.XmlCodec",
        ],
    );
    assert_dead(&dead, &["app.Other.Other"]);
    // Only the hook's own signature.
    let ext = dead.iter().filter(|n| *n == "app.Ext.readExternal").count();
    assert_eq!(ext, 1, "{dead:#?}");
}

#[test]
fn messaging_and_non_spring_server_annotations_are_entered() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "src/app/M.java",
        "package app;\n\
         import org.springframework.messaging.handler.annotation.MessageExceptionHandler;\n\
         import org.springframework.messaging.rsocket.annotation.ConnectMapping;\n\
         import org.springframework.graphql.data.method.annotation.GraphQlExceptionHandler;\n\
         import io.awspring.cloud.sqs.annotation.SqsListener;\n\
         import org.springframework.kafka.annotation.DltHandler;\n\
         public class M {\n\
             @MessageExceptionHandler public void meh() {}\n\
             @ConnectMapping public void conn() {}\n\
             @GraphQlExceptionHandler public void geh() {}\n\
             @SqsListener(\"q\") public void sqs(String m) {}\n\
             @DltHandler public void dlt(String m) {}\n\
         }\n",
    );
    write(
        d,
        "src/app/Q.java",
        "package app;\n\
         import io.quarkus.scheduler.Scheduled;\n\
         import javax.ejb.Schedule;\nimport javax.ejb.Timeout;\n\
         import org.eclipse.microprofile.reactive.messaging.Incoming;\n\
         import javax.websocket.OnMessage;\n\
         public class Q {\n\
             @Scheduled(every = \"10s\") void tick() {}\n\
             @Schedule(hour = \"*\") void ejbTick() {}\n\
             @Timeout void timeout() {}\n\
             @Incoming(\"in\") void consume(String s) {}\n\
             @OnMessage public void msg(String m) {}\n\
         }\n",
    );
    write(
        d,
        "src/app/Mn.java",
        "package app;\nimport io.micronaut.scheduling.annotation.Scheduled;\n\
         public class Mn { @Scheduled(fixedDelay = \"1m\") void job() {} }\n",
    );
    // `@Scheduled` of the file's own package is nobody's.
    write(
        d,
        "src/app/own/Own.java",
        "package app.own;\npublic class Own { @Scheduled void job() {} }\n",
    );
    let e = entries(d);
    for (fw, target) in [
        ("spring-message-mapping", "app.M.meh"),
        ("spring-message-mapping", "app.M.conn"),
        ("spring-graphql", "app.M.geh"),
        ("spring-messaging", "app.M.sqs"),
        ("spring-messaging", "app.M.dlt"),
        ("quarkus-scheduler", "app.Q.tick"),
        ("ejb", "app.Q.ejbTick"),
        ("ejb", "app.Q.timeout"),
        ("microprofile-messaging", "app.Q.consume"),
        ("jakarta-websocket", "app.Q.msg"),
        ("micronaut-scheduling", "app.Mn.job"),
    ] {
        assert!(
            e.iter().any(|s| s.contains(&format!("::{fw}::"))
                && s.ends_with(&format!(" -> {target}"))),
            "{fw} does not enter {target}: {e:#?}"
        );
    }
    assert!(
        !e.iter().any(|s| s.ends_with(" -> app.own.Own.job")),
        "{e:#?}"
    );
}

#[test]
fn android_callbacks_adapters_listeners_and_fcm_are_rooted() {
    let tmp = TempDir::new().unwrap();
    let d = tmp.path();
    write(
        d,
        "app/src/main/java/com/ex/A.java",
        "package com.ex;\n\
         import androidx.appcompat.app.AppCompatActivity;\n\
         import androidx.recyclerview.widget.RecyclerView;\n\
         import androidx.lifecycle.ViewModel;\n\
         import android.view.View;\nimport android.view.ViewGroup;\nimport android.view.Menu;\n\
         import android.text.TextWatcher;\nimport android.text.Editable;\n\
         import com.google.firebase.messaging.FirebaseMessagingService;\n\
         import com.facebook.react.ReactActivity;\n\
         import android.accessibilityservice.AccessibilityService;\n\
         public class A extends AppCompatActivity {\n\
             public boolean onCreateOptionsMenu(Menu m) { return true; }\n\
             public boolean onSupportNavigateUp() { return true; }\n\
         }\n\
         class RA extends ReactActivity { protected String getMainComponentName() { return \"x\"; } }\n\
         class Adp extends RecyclerView.Adapter<Adp.VH> {\n\
             static class VH extends RecyclerView.ViewHolder { VH(View v) { super(v); } }\n\
             public VH onCreateViewHolder(ViewGroup p, int t) { return null; }\n\
             public void onBindViewHolder(VH h, int pos) {}\n\
             public int getItemCount() { return 0; }\n\
         }\n\
         class W implements TextWatcher { public void afterTextChanged(Editable e) {} }\n\
         class VM extends ViewModel { protected void onCleared() {} }\n\
         class Fcm extends FirebaseMessagingService { public void onMessageReceived(Object m) {} }\n\
         class Acc extends AccessibilityService { public void onInterrupt() {} }\n\
         class Plain { public void onClick(View v) {} public int getItemCount() { return 0; } }\n",
    );
    write(
        d,
        "app/src/main/java/com/ex/K.kt",
        "package com.ex\n\
         import android.view.View\n\
         import androidx.recyclerview.widget.DiffUtil\n\
         import androidx.lifecycle.ViewModel\n\
         class Click : View.OnClickListener { override fun onClick(v: View) {} }\n\
         object Diff : DiffUtil.ItemCallback<String>() {\n\
             override fun areItemsTheSame(a: String, b: String) = a == b\n\
         }\n\
         class KVm : ViewModel() { override fun onCleared() {} }\n",
    );
    let dead = dead(d);
    assert_live(
        &dead,
        &[
            "com.ex.A.onCreateOptionsMenu",
            "com.ex.A.onSupportNavigateUp",
            "com.ex.RA.getMainComponentName",
            "com.ex.Adp.onCreateViewHolder",
            "com.ex.Adp.onBindViewHolder",
            "com.ex.Adp.getItemCount",
            "com.ex.W.afterTextChanged",
            "com.ex.VM.onCleared",
            "com.ex.Fcm.onMessageReceived",
            "com.ex.Acc.onInterrupt",
            "com.ex.Click.onClick",
            "com.ex.Diff.areItemsTheSame",
            "com.ex.KVm.onCleared",
        ],
    );
    assert_dead(
        &dead,
        &["com.ex.Plain.onClick", "com.ex.Plain.getItemCount"],
    );
}
