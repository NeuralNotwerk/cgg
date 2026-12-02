//! File-system routers: Next.js pages, route handlers and middleware are
//! network entries named by their route.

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

fn graph(dir: &Path) -> String {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn nextjs_routes_come_from_the_file_layout() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "package.json",
        "{\"dependencies\": {\"next\": \"15\"}}\n",
    );
    write(
        tmp.path(),
        "src/app/(shop)/items/[id]/page.tsx",
        "import Link from 'next/link';\nexport default function ItemPage() { return <Link href=\"/\" />; }\n",
    );
    write(
        tmp.path(),
        "src/app/api/items/route.ts",
        "import { NextResponse } from 'next/server';\nexport async function GET() { return NextResponse.json([]); }\nfunction helper() {}\n",
    );
    write(
        tmp.path(),
        "src/pages/legacy/index.tsx",
        "import Head from 'next/head';\nexport default function Legacy() { return <Head />; }\n\
         export async function getServerSideProps() { return { props: {} }; }\n",
    );
    write(
        tmp.path(),
        "src/middleware.ts",
        "import { NextResponse } from 'next/server';\nexport function middleware() { return NextResponse.next(); }\n",
    );
    let g = graph(tmp.path());
    for entry in [
        "network::nextjs::/items/[id] ",
        "network::nextjs::GET /api/items ",
        "network::nextjs::/legacy ",
        "network::nextjs::/ ",
    ] {
        assert!(g.contains(entry), "{entry}:\n{g}");
    }
    assert!(!g.contains("nextjs::helper"), "{g}");
}

#[test]
fn an_app_directory_without_nextjs_is_not_a_router() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/app/page.ts",
        "export default function Page() { return 1; }\n",
    );
    let g = graph(tmp.path());
    assert!(!g.contains("nextjs::"), "{g}");
}
