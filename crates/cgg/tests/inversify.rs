//! InversifyJS: a call through an `@inject`ed member reaches the class the
//! container binds to that service.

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

fn edges(dir: &Path) -> Vec<(String, String, String, String)> {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .args(["-t", "json"])
        .arg(dir)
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
    g["edges"]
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
        .collect()
}

#[test]
fn injected_members_reach_bound_classes() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "types.ts",
        "export interface IWeapon { hit(): string; }\n\
         export interface IStore { open(): void; }\n\
         export const TYPES = { Weapon: Symbol.for('Weapon'), Store: Symbol.for('Store'), Self: Symbol.for('Self') };\n",
    );
    write(
        tmp.path(),
        "impl.ts",
        "import { injectable } from 'inversify';\n\
         @injectable() export class Katana { public hit() { return 'cut'; } }\n\
         @injectable() export class Sword { public hit() { return 'slash'; } }\n\
         @injectable() export class Disk { public open() {} }\n\
         @injectable() export class Plain { public go() {} }\n",
    );
    write(
        tmp.path(),
        "ninja.ts",
        "import { inject, injectable } from 'inversify';\n\
         import { IWeapon, IStore, TYPES } from './types';\n\
         import { Plain } from './impl';\n\
         @injectable() export class Ninja {\n\
         \x20 constructor(@inject(TYPES.Weapon) private weapon: IWeapon, @inject(TYPES.Store) store: IStore, @inject(TYPES.Self) private plain: Plain) {\n\
         \x20   store.open();\n\
         \x20 }\n\
         \x20 public fight() { return this.weapon.hit(); }\n\
         \x20 public idle() { return this.plain.go(); }\n\
         }\n",
    );
    write(
        tmp.path(),
        "inversify.config.ts",
        "import { Container } from 'inversify';\n\
         import { TYPES, IWeapon } from './types';\n\
         import { Katana, Disk, Plain } from './impl';\n\
         const container = new Container();\n\
         container.bind<IWeapon>(TYPES.Weapon).to(Katana).inSingletonScope();\n\
         container.bind(TYPES.Store).to(Disk);\n\
         container.bind<Plain>(TYPES.Self).to(Plain);\n",
    );
    let edges = edges(tmp.path());
    let di: Vec<(&str, &str, &str)> = edges
        .iter()
        .filter(|(_, _, v, _)| v.contains("inversify-di"))
        .map(|(s, d, _, c)| (s.as_str(), d.as_str(), c.as_str()))
        .collect();
    // The typed binding, and an untyped one found by its identifier; a
    // bare constructor parameter inside the constructor.
    assert!(
        di.contains(&("Ninja.fight", "Katana.hit", "low")),
        "{edges:#?}"
    );
    assert!(
        di.contains(&("Ninja.constructor", "Disk.open", "low")),
        "{edges:#?}"
    );
    // Only the bound class, and nothing for a class bound to itself.
    assert!(!di.iter().any(|(_, d, _)| *d == "Sword.hit"), "{edges:#?}");
    assert!(!di.iter().any(|(_, d, _)| *d == "Plain.go"), "{edges:#?}");
    assert_eq!(di.len(), 2, "{edges:#?}");
}

#[test]
fn no_inversify_no_edges() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "a.ts",
        "export class Katana { hit() {} }\n\
         function bind(x: any) { return { to(y: any) {} }; }\n\
         bind('W').to(Katana);\n\
         class N { constructor(private weapon: Katana) {} f() { this.weapon.hit(); } }\n",
    );
    let edges = edges(tmp.path());
    assert!(
        !edges.iter().any(|(_, _, v, _)| v.contains("inversify")),
        "{edges:#?}"
    );
}
