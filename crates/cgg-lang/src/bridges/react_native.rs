//! React Native native modules: JavaScript calls `NativeModules.X.m()`
//! (or a TurboModule spec's method) and the bridge runs the native
//! module's exported method. The key is `Module.method`, the module
//! being the name JavaScript knows it by:
//!
//! * ObjC: `RCT_EXPORT_MODULE()` (the class name, `RCT`/`RK` prefix
//!   dropped) or `RCT_EXPORT_MODULE(Name)`; methods `RCT_EXPORT_METHOD(m:…)`,
//!   `RCT_REMAP_METHOD(js, m:…)` and the synchronous variants. A Swift
//!   module is declared from ObjC with `RCT_EXTERN_MODULE(Class, Super)`
//!   and `RCT_EXTERN_METHOD(m:…)`: the handler is the Swift `Class.m`.
//! * Java/Kotlin: the class's `getName()` (or `@ReactModule(name = …)`),
//!   a literal or a constant the file declares; methods `@ReactMethod`.
//! * JavaScript/TypeScript: `NativeModules.X.m()`, a local bound to
//!   `NativeModules.X`, `const { X } = NativeModules` or
//!   `TurboModuleRegistry.get[Enforcing]('X')`, and the methods of a
//!   `Spec extends TurboModule` interface of a file exporting
//!   `TurboModuleRegistry.get…<Spec>('X')`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use cgg_core::facts::ViewRef;
use regex::Regex;

use super::{Source, literal, matching, string_value, word_start};

pub const PROTOCOL: &str = "react-native";
const SPACE: &str = "module";

pub fn applies(language: &str, text: &str) -> bool {
    match language {
        "objc" => {
            text.contains("RCT_EXPORT_MODULE") || text.contains("RCT_EXTERN_MODULE")
        }
        "java" | "kotlin" => text.contains("ReactMethod"),
        "javascript" | "typescript" => {
            text.contains("NativeModules") || text.contains("TurboModuleRegistry")
        }
        _ => false,
    }
}

pub(crate) fn collect(language: &str, src: &Source, out: &mut Vec<ViewRef>) {
    match language {
        "objc" => objc(src, out),
        "java" | "kotlin" => jvm(src, out),
        _ => js(src, out),
    }
}

static OBJC_IMPL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@implementation\s+(\w+)").unwrap());
static OBJC_EXPORT_MODULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bRCT_EXPORT_MODULE\s*\(\s*(\w*)\s*\)").unwrap());
static OBJC_EXTERN_MODULE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\bRCT_EXTERN(?:_REMAP)?_MODULE\s*\(\s*(\w+)\s*,\s*(\w+)\s*(?:,\s*(\w+)\s*)?\)",
    )
    .unwrap()
});
static OBJC_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\bRCT_(EXPORT_METHOD|EXPORT_BLOCKING_SYNCHRONOUS_METHOD|REMAP_METHOD|REMAP_BLOCKING_SYNCHRONOUS_METHOD|EXPORT_SYNCHRONOUS_TYPED_METHOD|EXTERN_METHOD|EXTERN__BLOCKING_SYNCHRONOUS_METHOD|EXTERN_REMAP_METHOD)\s*\(",
    )
    .unwrap()
});

/// The name React Native gives a module class: `RCTShare` → `Share`.
fn module_of_class(class: &str) -> &str {
    for p in ["RCT", "RK"] {
        if let Some(rest) = class.strip_prefix(p)
            && rest.starts_with(|c: char| c.is_ascii_uppercase())
        {
            return rest;
        }
    }
    class
}

fn first_word(s: &str) -> &str {
    let s = s.trim_start();
    let end = s
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(s.len());
    &s[..end]
}

fn objc(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    // Regions: each `@implementation` to the next; a file declaring a
    // Swift module with `RCT_EXTERN_MODULE` has `@interface … @end`.
    let mut starts: Vec<(usize, Option<String>)> = OBJC_IMPL
        .captures_iter(m)
        .map(|c| (c.get(0).map_or(0, |g| g.start()), Some(c[1].to_string())))
        .collect();
    for c in OBJC_EXTERN_MODULE.captures_iter(m) {
        starts.push((c.get(0).map_or(0, |g| g.start()), None));
    }
    starts.sort_by_key(|(s, _)| *s);
    for (i, (start, class)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(m.len(), |(s, _)| *s);
        let region = &m[*start..end];
        // (JS module name, Swift class when the module is extern)
        let (module, swift) = if let Some(class) = class {
            let Some(c) = OBJC_EXPORT_MODULE.captures(region) else {
                continue;
            };
            let named = &c[1];
            let module = if named.is_empty() {
                module_of_class(class).to_string()
            } else {
                named.to_string()
            };
            (module, None)
        } else {
            let Some(c) = OBJC_EXTERN_MODULE.captures(region) else {
                continue;
            };
            // `RCT_EXTERN_REMAP_MODULE(JsName, Class, Super)`.
            if let Some(_sup) = c.get(3) {
                (c[1].to_string(), Some(c[2].to_string()))
            } else {
                (c[1].to_string(), Some(c[1].to_string()))
            }
        };
        for mc in OBJC_METHOD.captures_iter(region) {
            let whole = mc.get(0).unwrap();
            let open = start + whole.end() - 1;
            let Some(close) = matching(m, open) else {
                continue;
            };
            let inner = &m[open + 1..close - 1];
            let kind = &mc[1];
            let (js, sel) = if kind.starts_with("REMAP") || kind == "EXTERN_REMAP_METHOD"
            {
                let Some((a, rest)) = inner.split_once(',') else {
                    continue;
                };
                let sel = first_word(rest);
                let a = a.trim();
                (if a.is_empty() { sel } else { a }, sel)
            } else if kind == "EXPORT_SYNCHRONOUS_TYPED_METHOD" {
                let Some((_, rest)) = inner.split_once(',') else {
                    continue;
                };
                let w = first_word(rest);
                (w, w)
            } else {
                let w = first_word(inner);
                (w, w)
            };
            if js.is_empty() {
                continue;
            }
            let key = format!("{module}.{js}");
            let r = match &swift {
                Some(class) => src.serve(
                    PROTOCOL,
                    SPACE,
                    &key,
                    start + whole.start(),
                    &format!(
                        "target={class}.{sel}\nlang=swift\nframework=react-native\nkind=ffi\nshape=attribute"
                    ),
                ),
                None => {
                    // The method body, which the method's span holds.
                    let Some(body) = m[close..].find('{').map(|i| close + i) else {
                        continue;
                    };
                    src.serve(PROTOCOL, SPACE, &key, body + 1, "")
                }
            };
            out.extend(r);
        }
    }
}

static REACT_MODULE_ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@ReactModule\s*\(\s*name\s*=\s*([^,)]+)").unwrap());
static GET_NAME_JAVA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bString\s+getName\s*\(\s*\)\s*\{\s*return\s+([^;}]+)").unwrap()
});
static GET_NAME_KT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bfun\s+getName\s*\(\s*\)\s*(?::\s*String\s*)?(?:=\s*([^\n;]+)|\{\s*return\s+([^\n;}]+))")
        .unwrap()
});
static REACT_METHOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@ReactMethod\b").unwrap());

fn jvm(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    let module = REACT_MODULE_ATTR
        .captures(m)
        .and_then(|c| string_value(&c[1], src.text))
        .or_else(|| {
            GET_NAME_JAVA
                .captures(m)
                .and_then(|c| string_value(&c[1], src.text))
        })
        .or_else(|| {
            GET_NAME_KT.captures(m).and_then(|c| {
                c.get(1)
                    .or(c.get(2))
                    .and_then(|g| string_value(g.as_str(), src.text))
            })
        });
    let Some(module) = module else {
        return;
    };
    for a in REACT_METHOD.find_iter(m) {
        let mut i = a.end();
        // `@ReactMethod(isBlockingSynchronousMethod = true)`.
        let skip_parens = |i: usize| -> usize {
            let j = i + m[i..].len() - m[i..].trim_start().len();
            if m[j..].starts_with('(') {
                matching(m, j).unwrap_or(j)
            } else {
                i
            }
        };
        i = skip_parens(i);
        // Further annotations, modifiers and the return type, to the `(`
        // of the parameter list; the method's name is the word before it.
        loop {
            let rest = m[i..].trim_start();
            let j = m.len() - rest.len();
            if let Some(after) = rest.strip_prefix('@') {
                let w = first_word(after);
                i = skip_parens(j + 1 + w.len());
                continue;
            }
            i = j;
            break;
        }
        let Some(open) = m[i..].find('(').map(|p| i + p) else {
            continue;
        };
        let before = m[i..open].trim_end();
        let name_end = i + before.len();
        let name: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if name.is_empty() {
            continue;
        }
        let at = name_end - name.len();
        out.extend(src.serve(PROTOCOL, SPACE, &format!("{module}.{name}"), at, ""));
    }
}

static DESTRUCTURE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:const|let|var)\s*\{([^}]*)\}\s*=\s*(?:ReactNative\s*\.\s*)?NativeModules\b",
    )
    .unwrap()
});
static BOUND: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?:const|let|var)\s+(\w+)\s*(?::[^=;]+)?=\s*(?:ReactNative\s*\.\s*)?(?:NativeModules\s*(?:\.\s*(\w+)|\[\s*['"](\w+)['"]\s*\])|TurboModuleRegistry\s*\.\s*get(?:Enforcing)?\s*(?:<[^>]*>)?\s*\(\s*['"](\w+)['"])"#,
    )
    .unwrap()
});
static DIRECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\bNativeModules\s*\??\.\s*(\w+)\s*\??\.\s*(\w+)\s*(?:\?\.\s*)?\(")
        .unwrap()
});
static MEMBER_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\w+)\s*\??\.\s*(\w+)\s*(?:\?\.\s*)?\(").unwrap());
static EXPORT_SPEC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"export\s+default\s+(?:\(\s*)?TurboModuleRegistry\s*\.\s*get(?:Enforcing)?\s*<\s*(\w+)\s*>\s*\(\s*['"](\w+)['"]"#,
    )
    .unwrap()
});

fn js(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    let mut locals: BTreeMap<String, String> = BTreeMap::new();
    for c in DESTRUCTURE.captures_iter(m) {
        for item in c[1].split(',') {
            let item = item.trim();
            let (module, local) = match item.split_once(':') {
                Some((a, b)) => (a.trim(), b.trim()),
                None => (item, item),
            };
            if !module.is_empty() && !local.is_empty() {
                locals.insert(local.to_string(), module.to_string());
            }
        }
    }
    for c in BOUND.captures_iter(m) {
        if let Some(module) = c.get(2).or(c.get(3)).or(c.get(4)) {
            locals.insert(c[1].to_string(), module.as_str().to_string());
        }
    }
    for c in DIRECT.captures_iter(m) {
        let at = c.get(0).unwrap().start();
        out.extend(src.call(PROTOCOL, SPACE, &format!("{}.{}", &c[1], &c[2]), at));
    }
    if !locals.is_empty() {
        for c in MEMBER_CALL.captures_iter(m) {
            let g = c.get(1).unwrap();
            if !word_start(m, g.start()) {
                continue;
            }
            if let Some(module) = locals.get(&c[1]) {
                out.extend(src.call(
                    PROTOCOL,
                    SPACE,
                    &format!("{module}.{}", &c[2]),
                    g.start(),
                ));
            }
        }
    }
    // A TurboModule spec: each method of the interface is the client's
    // declaration of the native method.
    for c in EXPORT_SPEC.captures_iter(m) {
        let (spec, module) = (&c[1], &c[2]);
        let Ok(head) = Regex::new(&format!(
            r"interface\s+{}\s+extends\s+TurboModule\s*\{{",
            regex::escape(spec)
        )) else {
            continue;
        };
        let Some(h) = head.find(m) else { continue };
        let open = h.end() - 1;
        let Some(close) = matching(m, open) else {
            continue;
        };
        let body = &m[open + 1..close - 1];
        let mut depth = 0i32;
        let mut line_start = 0;
        for (i, ch) in body.char_indices() {
            match ch {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                _ => {}
            }
            if ch == '\n' || i + 1 == body.len() {
                line_start = i + 1;
                continue;
            }
            if depth == 1 && ch == '(' && i >= line_start {
                // `  m(a: T): R;` / `readonly m: (…) => R` is skipped.
                let before = body[line_start..i].trim();
                let name = before.trim_end_matches('?').trim();
                let name = name.split('<').next().unwrap_or(name).trim();
                if !name.is_empty()
                    && name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && literal(name).is_none()
                {
                    let at = open
                        + 1
                        + line_start
                        + body[line_start..].find(name).unwrap_or(0);
                    out.extend(src.call(
                        PROTOCOL,
                        SPACE,
                        &format!("{module}.{name}"),
                        at,
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(lang: &str, text: &str) -> Vec<(String, String)> {
        let src = Source::new(text);
        let mut out = Vec::new();
        collect(lang, &src, &mut out);
        out.into_iter().map(|v| (v.kind, v.name)).collect()
    }

    #[test]
    fn objc_modules_and_methods() {
        let k = keys(
            "objc",
            "@implementation RCTShare\nRCT_EXPORT_MODULE();\nRCT_EXPORT_METHOD(share:(NSString *)t)\n{\n}\nRCT_REMAP_METHOD(find, findWith:(id)r)\n{\n}\n@end\n",
        );
        assert_eq!(
            k,
            vec![
                ("channel-bridge-serve".into(), "Share.share".into()),
                ("channel-bridge-serve".into(), "Share.find".into())
            ]
        );
        let k = keys(
            "objc",
            "@interface RCT_EXTERN_MODULE(Counter, NSObject)\nRCT_EXTERN_METHOD(increment:(nonnull NSNumber *)n)\n@end\n",
        );
        assert_eq!(
            k,
            vec![("channel-bridge-serve".into(), "Counter.increment".into())]
        );
    }

    #[test]
    fn jvm_module_names() {
        let k = keys(
            "kotlin",
            "class M : ReactContextBaseJavaModule() {\n  override fun getName() = NAME\n  companion object { const val NAME = \"Cal\" }\n  @ReactMethod\n  fun create(a: String) {}\n  @ReactMethod(isBlockingSynchronousMethod = true)\n  @Suppress(\"x\")\n  fun now(): Double = 0.0\n}\n",
        );
        assert_eq!(
            k,
            vec![
                ("channel-bridge-serve".into(), "Cal.create".into()),
                ("channel-bridge-serve".into(), "Cal.now".into())
            ]
        );
    }

    #[test]
    fn js_clients() {
        let k = keys(
            "typescript",
            "import { NativeModules } from 'react-native';\nconst { Cal, Toast: T } = NativeModules;\nconst S = NativeModules.Share;\nfunction f() { Cal.create(); T.show(); S.share(); NativeModules.Other.go(); x.Cal.no(); }\n",
        );
        let names: Vec<&str> = k.iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(
            names,
            vec!["Other.go", "Cal.create", "Toast.show", "Share.share"]
        );
    }
}
