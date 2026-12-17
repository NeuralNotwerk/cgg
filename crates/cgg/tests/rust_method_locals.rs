//! Rust locals bound to a method chain (`let inner = self.as_inner();`)
//! take the type the methods are declared to return; one cgg cannot type
//! never takes another function's `let` of the same name. Methods of an
//! `impl<B: Bound>` block read `B` as its bound.

use assert_cmd::Command;
use std::fs;
use tempfile::TempDir;

fn edges(body: &str) -> Vec<(String, String, String)> {
    let tmp = TempDir::new().unwrap();
    fs::write(tmp.path().join("lib.rs"), body).unwrap();
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let qn = |id: &serde_json::Value| {
        g["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                qn(&e["src"]),
                qn(&e["dst"]),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn callees(e: &[(String, String, String)], src_suffix: &str) -> Vec<String> {
    let mut v: Vec<String> = e
        .iter()
        .filter(|(s, _, _)| s.ends_with(src_suffix))
        .map(|(_, d, _)| d.clone())
        .collect();
    v.sort();
    v
}

const STORAGE: &str = r#"
pub struct Storage { n: u32 }
impl Storage {
    pub fn is_unique(&self) -> bool { true }
}
pub struct SharedVec { n: u32 }
impl SharedVec {
    pub fn is_unique(&self) -> bool { true }
}
pub struct StorageVec { s: u32 }
impl StorageVec {
    fn as_inner(&self) -> &mut SharedVec { todo!() }
    fn try_inner(&self) -> Option<SharedVec> { todo!() }
    fn make(&self) {
        let inner = Storage { n: 1 };
        inner.is_unique();
    }
    fn check(&self) -> bool {
        let inner = self.as_inner();
        inner.is_unique()
    }
    fn check_opt(&self) -> bool {
        let inner = self.try_inner()?;
        inner.is_unique()
    }
    fn check_untypable(&self) -> bool {
        let inner = self.unknown_helper();
        inner.is_unique()
    }
}
"#;

#[test]
fn self_method_chain_types_the_local() {
    let e = edges(STORAGE);
    assert_eq!(
        callees(&e, "StorageVec::check"),
        vec![
            "crate::SharedVec::is_unique".to_string(),
            "crate::StorageVec::as_inner".to_string()
        ],
        "{e:#?}"
    );
    // `?` takes the value out of the declared `Option`.
    assert!(
        callees(&e, "StorageVec::check_opt")
            .contains(&"crate::SharedVec::is_unique".to_string()),
        "{e:#?}"
    );
    assert!(
        !callees(&e, "StorageVec::check_opt")
            .contains(&"crate::Storage::is_unique".to_string()),
        "{e:#?}"
    );
}

#[test]
fn untypable_chain_never_takes_another_functions_let() {
    let e = edges(STORAGE);
    // Untyped: the call is read by name (both `is_unique`s, `medium`),
    // never as the `Storage` another function's `let inner` holds.
    let c: Vec<(String, String)> = e
        .iter()
        .filter(|(s, _, _)| s.ends_with("StorageVec::check_untypable"))
        .map(|(_, d, c)| (d.clone(), c.clone()))
        .collect();
    assert!(
        c.iter().all(|(_, conf)| conf != "high"),
        "another function's `let inner` must not type this one: {e:#?}"
    );
    assert_ne!(
        c.iter().map(|(d, _)| d.as_str()).collect::<Vec<_>>(),
        vec!["crate::Storage::is_unique"],
        "{e:#?}"
    );
}

#[test]
fn variable_receiver_chain_types_the_local() {
    let e = edges(
        r#"
pub struct Conn { a: u32 }
impl Conn { pub fn cursor(&self) -> Cursor { todo!() } }
pub struct Cursor { a: u32 }
impl Cursor { pub fn run(&self) {} }
pub struct Other { a: u32 }
impl Other { pub fn run(&self) {} }
fn other() { let cur = Other { a: 1 }; cur.run(); }
fn work(conn: &Conn) {
    let cur = conn.cursor();
    cur.run();
}
"#,
    );
    let c = callees(&e, "::work");
    assert!(c.contains(&"crate::Cursor::run".to_string()), "{e:#?}");
    assert!(!c.contains(&"crate::Other::run".to_string()), "{e:#?}");
}

#[test]
fn impl_level_bound_types_parameters_and_fields() {
    let e = edges(
        r#"
pub trait Backend { fn flush(&self); }
pub struct Disk;
impl Backend for Disk { fn flush(&self) {} }
pub struct Store<B> { backend: B }
impl<B: Backend> Store<B> {
    fn via_param(&self, b: &B) { b.flush(); }
    fn via_field(&self) { self.backend.flush(); }
}
"#,
    );
    for f in ["Store<B>::via_param", "Store<B>::via_field"] {
        let c = callees(&e, f);
        assert!(
            c.iter()
                .any(|d| d.ends_with("Backend::flush")
                    || d.ends_with("as Backend>::flush")),
            "{f}: {e:#?}"
        );
    }
}

/// A bare type the calling file declares is that file's type, not
/// another crate's of the same name (through an external wrapper too).
#[test]
fn bare_type_prefers_the_calling_files_declaration() {
    let tmp = TempDir::new().unwrap();
    let w = |p: &str, b: &str| {
        let p = tmp.path().join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    };
    w("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n");
    w(
        "a/Cargo.toml",
        "[package]\nname = \"a\"\n[dependencies]\nb = { path = \"../b\" }\nbrotli = \"1\"\n",
    );
    w("b/Cargo.toml", "[package]\nname = \"b\"\n");
    w(
        "a/src/lib.rs",
        r#"
use brotli::CompressorWriter as Enc;
pub struct Writer { n: u32 }
impl std::io::Write for Writer {
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
pub enum E { B(Enc<Writer>) }
impl E {
    pub fn take(&mut self) {
        match *self {
            Self::B(ref mut encoder) => { let _ = encoder.flush(); }
        }
    }
}
"#,
    );
    w(
        "b/src/lib.rs",
        r#"
pub struct Writer { n: u32 }
impl std::io::Write for Writer {
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
"#,
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = &g["callables"];
    let dsts: Vec<String> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| c[e["src"].as_str().unwrap()]["qualified_name"] == "a::E::take")
        .map(|e| {
            c[e["dst"].as_str().unwrap()]["qualified_name"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(dsts.iter().all(|d| d.starts_with("a::")), "{dsts:?}");
}

/// `#[zbus::proxy] trait T` generates `TProxy` / `TProxyBlocking` (or
/// the names its arguments give); a call through one reaches the trait's
/// declaration. A `#[proxy]` in a file that never names zbus is not it.
#[test]
fn proxy_traits_own_their_generated_types() {
    let e = edges(
        r#"
use zbus::proxy;
#[proxy(default_service = "org.x.N")]
trait Notifications {
    fn notify(&self, app: &str) -> zbus::Result<u32>;
}
#[zbus::proxy(interface = "org.x.Y", blocking_name = "YSync", gen_async = false)]
trait Y {
    fn ping(&self) -> zbus::Result<()>;
}
fn typed(p: &NotificationsProxyBlocking<'_>) { p.notify("x").unwrap(); }
fn renamed(p: &YSync) { p.ping().unwrap(); }
fn not_generated(p: &YProxy) { p.ping().unwrap(); }
"#,
    );
    let to = |src: &str| -> Vec<(String, String)> {
        e.iter()
            .filter(|(s, _, _)| s.ends_with(src))
            .map(|(_, d, c)| (d.clone(), c.clone()))
            .collect()
    };
    assert_eq!(
        to("::typed"),
        vec![(
            "crate::Notifications::notify".to_string(),
            "high".to_string()
        )]
    );
    assert_eq!(
        to("::renamed"),
        vec![("crate::Y::ping".to_string(), "high".to_string())]
    );
    assert!(
        to("::not_generated").iter().all(|(_, c)| c != "high"),
        "{e:#?}"
    );

    let e = edges(
        r#"
#[proxy]
trait Other { fn go(&self); }
fn f(p: &OtherProxy) { p.go(); }
"#,
    );
    assert!(e.iter().all(|(_, _, c)| c != "high"), "{e:#?}");
}

/// `let r = r.finish();`: the chain reads the earlier `r`, and the new
/// binding types only what follows the declaration.
#[test]
fn a_rebinding_chain_reads_the_earlier_binding() {
    let e = edges(
        r#"
pub struct Builder { n: u32 }
impl Builder {
    pub fn new() -> Builder { todo!() }
    pub fn finish(self) -> Router { todo!() }
}
pub struct Router { n: u32 }
impl Router { pub fn recognize(&self) {} }
pub struct Other { n: u32 }
impl Other { pub fn finish(self) {} pub fn recognize(&self) {} }
fn work() {
    let router = Builder::new();
    let router = router.finish();
    router.recognize();
}
"#,
    );
    let got: Vec<(String, String)> = e
        .iter()
        .filter(|(s, _, _)| s == "crate::work")
        .map(|(_, d, c)| (d.clone(), c.clone()))
        .collect();
    for want in ["crate::Builder::finish", "crate::Router::recognize"] {
        assert!(
            got.contains(&(want.to_string(), "high".to_string())),
            "{want}: {got:?}"
        );
    }
    assert!(
        !got.iter().any(|(d, _)| d.starts_with("crate::Other")),
        "{got:?}"
    );
}

/// `if let Some(h) = &self.hid { let h = h.lock().await; h.write() }`
/// with `hid: Option<Arc<Mutex<HidRaw>>>`: the guard derefs to `HidRaw`.
#[test]
fn a_guard_over_a_lock_held_pattern_keeps_its_type() {
    let e = edges(
        r#"
use std::sync::Arc;
use tokio::sync::Mutex;
pub struct HidRaw;
impl HidRaw { pub fn write_bytes(&self, b: &[u8]) {} }
pub struct Other;
impl Other { pub fn write_bytes(&self, b: &[u8]) {} }
pub struct Aura { pub hid: Option<Arc<Mutex<HidRaw>>> }
impl Aura {
    pub async fn go(&self) {
        if let Some(hid_raw) = &self.hid {
            let hid_raw = hid_raw.lock().await;
            hid_raw.write_bytes(&[]);
        }
    }
}
"#,
    );
    let got: Vec<(String, String)> = e
        .iter()
        .filter(|(s, _, _)| s == "crate::Aura::go")
        .map(|(_, d, c)| (d.clone(), c.clone()))
        .collect();
    assert_eq!(
        got,
        vec![("crate::HidRaw::write_bytes".to_string(), "high".to_string())]
    );
}

/// `where Self: Tr` bounds the implementing type: `a: &Self` stays it.
#[test]
fn a_self_bound_is_not_a_type_parameter() {
    let e = edges(
        r#"
pub trait CtSelect { fn ct_select(&self, o: &Self) -> Self; }
pub trait Cond { fn cond(a: &Self, b: &Self) -> Self; }
pub struct Checked<T>(T);
impl<T> CtSelect for Checked<T> { fn ct_select(&self, o: &Self) -> Self { todo!() } }
impl<T> Cond for Checked<T> where T: Copy, Self: CtSelect {
    fn cond(a: &Self, b: &Self) -> Self { a.ct_select(b) }
}
"#,
    );
    let got: Vec<(String, String)> = e
        .iter()
        .filter(|(s, _, _)| s.ends_with("as Cond>::cond"))
        .map(|(_, d, c)| (d.clone(), c.clone()))
        .collect();
    assert!(
        got.contains(&(
            "crate::<Checked<T> as CtSelect>::ct_select".to_string(),
            "high".to_string()
        )),
        "{got:?}"
    );
}

/// A chain over a value whose type is written through a crate of the
/// tree (`Option<&core_crate::Cache>`) is typed; one through an outside
/// crate is not.
#[test]
fn a_workspace_crate_path_is_read_through() {
    let tmp = TempDir::new().unwrap();
    let w = |p: &str, b: &str| {
        let p = tmp.path().join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, b).unwrap();
    };
    w(
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"core_crate\"]\n",
    );
    w(
        "app/Cargo.toml",
        "[package]\nname = \"app\"\n[dependencies]\ncore_crate = { path = \"../core_crate\" }\n",
    );
    w(
        "core_crate/Cargo.toml",
        "[package]\nname = \"core_crate\"\n",
    );
    w(
        "core_crate/src/lib.rs",
        "pub struct Cache;\nimpl Cache { pub fn put(&self, k: &str) {} }\npub struct Other;\nimpl Other { pub fn put(&self, k: &str) {} }\n",
    );
    w(
        "app/src/lib.rs",
        r#"
pub fn run(cache: Option<&core_crate::Cache>) {
    if let Some(cache) = cache {
        let cache = cache.clone();
        cache.put("k");
    }
}
"#,
    );
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json", "--no-entry-nodes"])
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let g: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let c = &g["callables"];
    let got: Vec<(String, String)> = g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| c[e["src"].as_str().unwrap()]["qualified_name"] == "app::run")
        .map(|e| {
            (
                c[e["dst"].as_str().unwrap()]["qualified_name"]
                    .as_str()
                    .unwrap()
                    .to_string(),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![("core_crate::Cache::put".to_string(), "high".to_string())]
    );
}
