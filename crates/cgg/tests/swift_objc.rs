//! Swift and Objective-C in one tree: classes each declares, called from the
//! other.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use assert_cmd::prelude::*;
use std::process::Command;
use tempfile::TempDir;

/// The JSON graph of `files`.
fn graph(files: &[(&str, &str)]) -> serde_json::Value {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, body).unwrap();
    }
    let out = Command::cargo_bin("cgg")
        .expect("cgg binary")
        .args(["-t", "json", "--jobs", "1", "--no-entry-nodes"])
        .arg(dir.path())
        .assert()
        .success();
    serde_json::from_slice(&out.get_output().stdout).expect("json graph")
}

/// The edges of `files`, `caller -> callee confidence`.
fn edges(files: &[(&str, &str)]) -> BTreeSet<String> {
    let doc = graph(files);
    let name = |id: &serde_json::Value| {
        doc["callables"][id.as_str().unwrap()]["qualified_name"]
            .as_str()
            .unwrap()
            .to_string()
    };
    doc["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let confidence = e["confidence"].as_str().unwrap();
            format!("{} -> {} {confidence}", name(&e["src"]), name(&e["dst"]))
        })
        .collect()
}

/// `caller` has exactly the edges `want`.
#[track_caller]
fn only(es: &BTreeSet<String>, caller: &str, want: &[&str]) {
    let head = format!("{caller} -> ");
    let got: Vec<&str> = es.iter().filter_map(|e| e.strip_prefix(&head)).collect();
    assert_eq!(got, want, "{caller}: {es:#?}");
}

const KIT_H: &str = "@interface Kit : NSObject\n+ (instancetype)shared;\n\
- (instancetype)initWithName:(NSString *)name;\n- (void)go;\n\
- (void)load:(NSString *)a with:(int)b;\n- (void)moveToPoint:(int)p;\n\
- (BOOL)save:(NSString *)x error:(NSError **)error;\n@end\n";
const KIT_M: &str = "#import \"Kit.h\"\n@implementation Kit\n\
+ (instancetype)shared { return nil; }\n\
- (instancetype)initWithName:(NSString *)name { return self; }\n- (void)go { }\n\
- (void)load:(NSString *)a with:(int)b { }\n- (void)moveToPoint:(int)p { }\n\
- (BOOL)save:(NSString *)x error:(NSError **)error { return YES; }\n@end\n";

#[test]
fn swift_calls_the_methods_of_an_objective_c_class() {
    let es = edges(&[
        ("Kit.h", KIT_H),
        ("Kit.m", KIT_M),
        (
            "use.swift",
            "func go(k: Kit?) { k?.go() }\n\
             func load(k: Kit) { k.load(\"x\", with: 1) }\n\
             func make() { _ = Kit(name: \"x\") }\n\
             func one() { Kit.shared() }\n\
             func save(k: Kit) throws { try k.save(\"x\") }\n\
             func move(k: Kit) { k.move(to: 3) }\n\
             func none(k: Kit) { k.missing(); k.go(1); Kit.go() }\n\
             class Sub: Kit { func z() { go() } }\n\
             class Owner { var kit: Kit\n  func y() { self.kit.go() } }\n",
        ),
    ]);
    only(&es, "go", &["Kit::go high"]);
    only(&es, "load", &["Kit::load high"]);
    only(&es, "make", &["Kit::initWithName high"]);
    only(&es, "one", &["Kit::shared high"]);
    only(&es, "save", &["Kit::save high"]);
    // Swift shortens `moveToPoint:` by the type of its argument.
    only(&es, "move", &["Kit::moveToPoint medium"]);
    only(&es, "none", &[]);
    only(&es, "Sub.z", &["Kit::go high"]);
    only(&es, "Owner.y", &["Kit::go high"]);
}

#[test]
fn objective_c_calls_what_swift_shows_it() {
    let es = edges(&[
        (
            "S.swift",
            "@objc class Alpha: NSObject {\n  @objc func add(_ a: Int, to b: Int) {}\n\
             \x20 @objc(renamed:) func other(_ x: Int) {}\n  func hidden() {}\n\
             \x20 @objc static func make() -> Alpha { fatalError() }\n}\n\
             @objcMembers class Beta: NSObject {\n  func load(name: String) throws {}\n}\n\
             class Gamma { func run() {} }\n",
        ),
        (
            "u.m",
            "@implementation User\n\
             - (void)a:(Alpha *)x { [x add:1 to:2]; [x renamed:1]; }\n\
             - (void)b { [[Alpha make] add:1 to:2]; }\n\
             - (void)c:(Beta *)b { [b loadWithName:@\"x\" error:nil]; }\n\
             - (void)d:(Alpha *)x { [x hidden]; }\n@end\n",
        ),
    ]);
    only(&es, "User::a", &["Alpha.add high", "Alpha.other high"]);
    only(&es, "User::b", &["Alpha.add high", "Alpha.make high"]);
    only(&es, "User::c", &["Beta.load high"]);
    only(&es, "User::d", &[]);
}

/// A Swift type of the name is the one Swift means.
#[test]
fn a_swift_type_of_the_name_comes_first() {
    let es = edges(&[
        ("Kit.h", KIT_H),
        ("Kit.m", KIT_M),
        (
            "a.swift",
            "struct Kit { func stop() {} }\nfunc use(k: Kit) { k.go() }\n",
        ),
    ]);
    only(&es, "use", &[]);
}

/// A category that only declares what Swift writes the body of
/// (`@interface NSAlert (Compat)`) is no second method.
#[test]
fn a_message_reaches_the_body_and_not_a_declaration_of_it() {
    let files = [
        (
            "one/a.m",
            "@interface NSAlert (Compat)\n\
             + (void)warnWithTitle:(NSString *)t message:(NSString *)m;\n@end\n\
             @implementation Doc\n\
             - (void)go { [NSAlert warnWithTitle:@\"a\" message:@\"b\"]; }\n@end\n",
        ),
        (
            "two/c.m",
            "@implementation Far\n\
             - (void)go { [NSAlert warnWithTitle:@\"a\" message:@\"b\"]; }\n@end\n",
        ),
        (
            "ext/b.swift",
            "import AppKit\n@objc extension NSAlert {\n\
             @objc(warnWithTitle:message:)\n\
             static func warn(title: String, message: String) {}\n}\n",
        ),
    ];
    let es = edges(&files);
    only(&es, "Doc::go", &["NSAlert.warn high"]);
    only(&es, "Far::go", &["NSAlert.warn high"]);
    // No code of its own, so none that could be dead.
    let g = graph(&files);
    let declared = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["qualified_name"] == "NSAlert::warnWithTitle")
        .unwrap();
    assert_eq!(declared["attributes"][0], cgg_core::AMBIENT_DECLARATION);
}

/// A `String` of a Swift class is an `NSString` where Objective-C reads it.
#[test]
fn a_swift_string_is_an_ns_string() {
    let es = edges(&[
        (
            "a.m",
            "@interface NSString (Quote)\n- (NSString *)quoted;\n@end\n\
             @implementation NSString (Quote)\n- (NSString *)quoted { return self; }\n\
             @end\n@implementation Doc\n\
             - (void)go:(Task *)t { [[t table] quoted]; }\n@end\n",
        ),
        (
            "b.swift",
            "@objcMembers class Task: NSObject {\n  let table: String = \"\"\n\
             \x20 func f() {}\n}\n",
        ),
    ]);
    only(&es, "Doc::go", &["NSString::quoted high"]);
}

/// Swift's extension of a framework class is a category of it, under the name
/// Objective-C has for the class.
#[test]
fn objective_c_reaches_a_swift_extension_of_a_framework_class() {
    let es = edges(&[
        (
            "a.swift",
            "extension Bundle { @objc func check(isMenu: Bool) {}\n\
             \x20 func hidden() {} }\n\
             extension UserDefaults { @objc class func make() {} }\n\
             extension NSView { @objc func tint() {} }\n\
             class Timer { @objc func stop() {} }\n\
             extension Timer { @objc func pause() {} }\n",
        ),
        (
            "b.m",
            "@interface V : NSView\n@end\n@implementation V\n\
             - (void)a { [NSBundle.mainBundle checkWithIsMenu:YES]; }\n\
             - (void)b { [[NSBundle mainBundle] checkWithIsMenu:YES]; }\n\
             - (void)c { NSBundle *b = [self find]; [b checkWithIsMenu:YES]; }\n\
             - (void)d { [[NSBundle mainBundle] hidden]; }\n\
             - (void)e { [NSUserDefaults make]; }\n\
             - (void)f { [self tint]; }\n\
             - (void)g:(NSTimer *)t { [t pause]; }\n@end\n",
        ),
    ]);
    for of in ["a", "b", "c"] {
        let of = format!("V::{of}");
        only(&es, &of, &["Bundle.check high"]);
    }
    only(&es, "V::d", &[]);
    only(&es, "V::e", &["UserDefaults.make high"]);
    only(&es, "V::f", &["NSView.tint high"]);
    only(&es, "V::g", &[]);
}
