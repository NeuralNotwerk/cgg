//! Flutter platform channels: Dart's `MethodChannel('chan').invokeMethod('m')`
//! reaches the platform side's method-call handler (`setMethodCallHandler`
//! in Kotlin, Java, Swift, ObjC or C++) at the branch dispatching `"m"`, and
//! the platform's `channel.invokeMethod("m")` reaches a Dart handler the same
//! way. The key is `chan#m`.
//!
//! A channel is read from its construction (`MethodChannel('chan')`,
//! `MethodChannel(messenger, "chan")`, `FlutterMethodChannel(name: "chan", …)`,
//! `[FlutterMethodChannel methodChannelWithName:@"chan" …]`, a literal or a
//! constant the file declares) and the variable it is bound to. A handler's
//! dispatch strings (`case "m":`, `"m" ->` of a `when (call.method)`,
//! `call.method == "m"`, `"m".equals(call.method)`, `[@"m" isEqualToString:
//! call.method]`) take the channel whose `setMethodCallHandler` holds them
//! (or names the function holding them); elsewhere, the file's one channel.
//! A channel no construction names is `*`, matched by method alone where
//! no handler serves the key exactly.
//!
//! The handler is the callable holding the dispatch string (a closure's
//! enclosing function when the closure is not a callable of its own), and
//! is entered as `flutter-method-channel`.

use std::sync::LazyLock;

use cgg_core::facts::{ImportRecord, ViewRef};
use regex::Regex;

use super::{Source, literal, matching, split_args, string_value};

pub const PROTOCOL: &str = "flutter-method-channel";
const SERVE_EXTRA: &str = "framework=flutter-method-channel\nkind=ffi\nmatch=wildcard";

const LANGUAGES: &[&str] = &["dart", "kotlin", "java", "swift", "objc", "cpp"];

pub fn applies(language: &str, text: &str) -> bool {
    LANGUAGES.contains(&language) && text.contains("MethodChannel")
}

/// One channel construction.
struct Channel {
    start: usize,
    end: usize,
    name: Option<String>,
    var: Option<String>,
}

static CTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:Flutter|Optional)?MethodChannel\s*(?:<[^>()]*>)?\s*\(").unwrap()
});
static OBJC_CTOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\[\s*FlutterMethodChannel\s+methodChannelWithName\s*:\s*(@"[^"]*"|\w+)"#,
    )
    .unwrap()
});
static BINDING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(\w+)\s*(?::\s*[\w.<>?*]+\s*)?(?:\*\s*)?=\s*(?:const\s+|new\s+|final\s+)?$",
    )
    .unwrap()
});
static SET_HANDLER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[Ss]etMethodCallHandler\b").unwrap());
static INVOKE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:invoke(?:List|Map)?Method|InvokeMethod)\b\s*(?:<[^>()]*>)?\s*([(:])",
    )
    .unwrap()
});
static SWITCH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:switch|when)\s*\(?\s*\w+\s*\.\s*method(?:_name\s*\(\s*\))?\s*\)?\s*\{",
    )
    .unwrap()
});
static CASE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bcase\s+((?:@?"[^"\n]*"|'[^'\n]*')(?:\s*,\s*(?:@?"[^"\n]*"|'[^'\n]*'))*)\s*:"#).unwrap()
});
static WHEN_ARM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)(?:^|[{};])\s*((?:"[^"\n]*")(?:\s*,\s*"[^"\n]*")*)\s*->"#).unwrap()
});
static COMPARE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\w+\s*\.\s*method(?:_name\s*\(\s*\))?\s*(?:==|\.equals\s*\(|\.compare\s*\()\s*(@?"[^"\n]*"|'[^'\n]*')|(@?"[^"\n]*"|'[^'\n]*')\s*(?:==|\.equals\s*\()\s*\w+\s*\.\s*method\b|\[\s*(@"[^"\n]*")\s+isEqualToString\s*:\s*\w+\s*\.\s*method\s*\]|\[\s*\w+\s*\.\s*method\s+isEqualToString\s*:\s*(@"[^"\n]*")\s*\]"#,
    )
    .unwrap()
});

fn strip_label(arg: &str) -> &str {
    let a = arg.trim();
    match a.find(':') {
        Some(i)
            if !a[i..].starts_with("::")
                && a[..i]
                    .trim()
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_')
                && !a[..i].trim().is_empty() =>
        {
            a[i + 1..].trim()
        }
        _ => a,
    }
}

fn channels(src: &Source) -> Vec<Channel> {
    let m = &src.masked;
    let mut out = Vec::new();
    let bound = |start: usize| -> Option<String> {
        let line_start = m[..start].rfind(['\n', ';', '{', '}']).map_or(0, |i| i + 1);
        BINDING
            .captures(&m[line_start..start])
            .map(|c| c[1].to_string())
    };
    for c in CTOR.find_iter(m) {
        let open = c.end() - 1;
        let Some(close) = matching(m, open) else {
            continue;
        };
        let inner = &m[open + 1..close - 1];
        let name = split_args(inner)
            .iter()
            .find_map(|(_, a)| string_value(strip_label(a), src.text));
        out.push(Channel {
            start: c.start(),
            end: close,
            name,
            var: bound(c.start()),
        });
    }
    for c in OBJC_CTOR.captures_iter(m) {
        let g = c.get(0).unwrap();
        let end = matching(m, g.start()).unwrap_or(g.end());
        let name = string_value(&c[1], src.text);
        out.push(Channel {
            start: g.start(),
            end,
            name,
            var: bound(g.start()),
        });
    }
    out.sort_by_key(|c| c.start);
    out
}

/// The channel a receiver ending at `before` names: a construction ending
/// there, or the variable last bound to one.
fn receiver_channel<'c>(
    m: &str,
    before: usize,
    chans: &'c [Channel],
) -> Option<&'c Channel> {
    let head = m[..before].trim_end();
    let head = head
        .strip_suffix("?.")
        .or_else(|| head.strip_suffix('.'))
        .unwrap_or(head)
        .trim_end();
    if head.ends_with(')') || head.ends_with(']') {
        let end = head.len();
        return chans.iter().find(|c| c.end == end);
    }
    let var: String = head
        .chars()
        .rev()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if var.is_empty() {
        return None;
    }
    // The nearest binding before the use, else one after it (a field
    // declared below the method using it).
    let bound = |c: &&Channel| c.var.as_deref() == Some(var.as_str());
    chans
        .iter()
        .rev()
        .filter(bound)
        .find(|c| c.start < before)
        .or_else(|| chans.iter().find(bound))
}

/// The channel name a call or handler without its own reading takes: the
/// file's one named channel, else `*`.
fn fallback(chans: &[Channel]) -> String {
    let mut names: Vec<&str> = chans.iter().filter_map(|c| c.name.as_deref()).collect();
    names.sort();
    names.dedup();
    if names.len() == 1 {
        names[0].to_string()
    } else {
        "*".into()
    }
}

pub(crate) fn collect(
    language: &str,
    src: &Source,
    imports: &[ImportRecord],
    out: &mut Vec<ViewRef>,
) {
    let m = &src.masked;
    let chans = channels(src);
    let fallback = fallback(&chans);
    let web = imports
        .iter()
        .any(|i| i.path.starts_with("package:flutter_web_plugins"));
    // The side a handler of this file serves, and the side its calls reach.
    let (serve_space, call_space) = if language == "dart" && !web {
        ("dart", "native")
    } else {
        ("native", "dart")
    };

    // Handler regions: the argument of each `setMethodCallHandler`, and
    // the body of the function it names.
    let mut regions: Vec<(usize, usize, String)> = Vec::new();
    for h in SET_HANDLER.find_iter(m) {
        let chan = receiver_channel(m, h.start(), &chans)
            .map(|c| c.name.clone().unwrap_or_else(|| "*".into()))
            .unwrap_or_else(|| fallback.clone());
        let rest = &m[h.end()..];
        let skip = rest.len() - rest.trim_start().len();
        let at = h.end() + skip;
        let open = match m.as_bytes().get(at) {
            Some(b'(') | Some(b'{') => at,
            Some(b':') => match m[at..].find(['{', ']']) {
                Some(i) if m.as_bytes()[at + i] == b'{' => at + i,
                _ => {
                    regions.push((at, at, chan));
                    continue;
                }
            },
            _ => continue,
        };
        let Some(close) = matching(m, open) else {
            continue;
        };
        let inner = m[open + 1..close - 1].trim();
        regions.push((open, close, chan.clone()));
        // `setMethodCallHandler(_handle)`, `::onMethodCall`.
        let ident = inner
            .trim_start_matches("this")
            .trim_start_matches("::")
            .trim_start_matches('.')
            .trim();
        if !ident.is_empty()
            && ident.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !matches!(ident, "null" | "nil" | "self")
            && let Ok(def) = Regex::new(&format!(
                r"\b{}\s*\([^()]*\)\s*(?:async\s*)?(?:->\s*[\w<>?]+\s*)?\{{",
                regex::escape(ident)
            ))
        {
            for d in def.find_iter(m) {
                let o = d.end() - 1;
                if let Some(c) = matching(m, o) {
                    regions.push((o, c, chan.clone()));
                }
            }
        }
    }
    let channel_at = |at: usize| -> String {
        regions
            .iter()
            .filter(|(s, e, _)| *s <= at && at < *e)
            .min_by_key(|(s, e, _)| e - s)
            .map(|(_, _, c)| c.clone())
            .unwrap_or_else(|| fallback.clone())
    };

    // Dispatch strings: only in a file that handles method calls.
    if m.contains("MethodCall") {
        let mut sites: Vec<(usize, String)> = Vec::new();
        let mut push_lits = |list: &str, base: usize| {
            let mut from = 0;
            while let Some(i) = list[from..].find(['"', '\'']) {
                let at = from + i;
                let start = if at > 0 && list.as_bytes()[at - 1] == b'@' {
                    at - 1
                } else {
                    at
                };
                if let Some(v) = literal(&list[start..]) {
                    sites.push((base + at, v.clone()));
                    from = at + v.len() + 2;
                } else {
                    from = at + 1;
                }
            }
        };
        for s in SWITCH.find_iter(m) {
            let open = s.end() - 1;
            let Some(close) = matching(m, open) else {
                continue;
            };
            let body = &m[open..close];
            let arms: &Regex = if s.as_str().starts_with("when") {
                &WHEN_ARM
            } else {
                &CASE
            };
            for c in arms.captures_iter(body) {
                let g = c.get(1).unwrap();
                push_lits(g.as_str(), open + g.start());
            }
        }
        for c in COMPARE.captures_iter(m) {
            for i in 1..=4 {
                if let Some(g) = c.get(i) {
                    push_lits(g.as_str(), g.start());
                }
            }
        }
        sites.sort();
        sites.dedup();
        for (at, method) in sites {
            let key = format!("{}#{method}", channel_at(at));
            out.extend(src.serve(PROTOCOL, serve_space, &key, at, SERVE_EXTRA));
        }
    }

    // Calls: `channel.invokeMethod('m', …)`, `[channel invokeMethod:@"m" …]`.
    for c in INVOKE.captures_iter(m) {
        let g = c.get(0).unwrap();
        let sep = c.get(1).unwrap();
        let method = if sep.as_str() == "(" {
            let open = sep.start();
            let Some(close) = matching(m, open) else {
                continue;
            };
            split_args(&m[open + 1..close - 1])
                .first()
                .and_then(|(_, a)| string_value(a, src.text))
        } else {
            let rest = &m[sep.end()..];
            let end = rest.find([' ', ']', '\n']).unwrap_or(rest.len());
            string_value(&rest[..end], src.text)
        };
        let Some(method) = method else { continue };
        // ObjC: `[recv invokeMethod:…]`, the receiver before the verb.
        let chan = receiver_channel(m, g.start(), &chans)
            .map(|c| c.name.clone().unwrap_or_else(|| "*".into()))
            .unwrap_or_else(|| fallback.clone());
        out.extend(src.call(
            PROTOCOL,
            call_space,
            &format!("{chan}#{method}"),
            g.start(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(lang: &str, text: &str) -> Vec<(String, String, String)> {
        let src = Source::new(text);
        let mut out = Vec::new();
        collect(lang, &src, &[], &mut out);
        out.into_iter()
            .map(|v| {
                let space = v
                    .detail
                    .lines()
                    .find_map(|l| l.strip_prefix("space="))
                    .unwrap_or("")
                    .to_string();
                (v.kind, space, v.name)
            })
            .collect()
    }

    #[test]
    fn kotlin_handlers_per_channel() {
        let r = refs(
            "kotlin",
            "const val CH = \"a/b\"\nclass M {\n fun f(e: E) {\n  MethodChannel(e.m, CH).setMethodCallHandler { call, result ->\n   if (call.method == \"one\") {}\n  }\n  MethodChannel(e.m, \"c\").setMethodCallHandler { call, result ->\n   when (call.method) {\n    \"two\", \"three\" -> {}\n    else -> {}\n   }\n  }\n }\n}\n",
        );
        let keys: Vec<&str> = r.iter().map(|(_, _, k)| k.as_str()).collect();
        assert_eq!(keys, vec!["a/b#one", "c#two", "c#three"]);
        assert!(
            r.iter()
                .all(|(k, s, _)| k == "channel-bridge-serve" && s == "native")
        );
    }

    #[test]
    fn a_kotlin_when_on_one_line_serves_each_arm() {
        let r = refs(
            "kotlin",
            "fun f(e: E) { MethodChannel(e.m, \"c\").setMethodCallHandler { call, r -> when (call.method) { \"one\" -> a(\"x\"); \"two\", \"three\" -> { b() } \"four\" -> c(); else -> r.notImplemented() } } }\n",
        );
        let keys: Vec<&str> = r.iter().map(|(_, _, k)| k.as_str()).collect();
        assert_eq!(keys, vec!["c#one", "c#two", "c#three", "c#four"]);
    }

    #[test]
    fn dart_calls_and_handlers() {
        let r = refs(
            "dart",
            "class P {\n  static const MethodChannel _ch = MethodChannel('bat');\n  Future<int> level() => _ch.invokeMethod<int>('getLevel');\n  void init() { _ch.setMethodCallHandler(_handle); }\n  Future<dynamic> _handle(MethodCall call) async {\n    switch (call.method) {\n      case 'changed':\n        return 1;\n    }\n  }\n}\n",
        );
        assert!(r.contains(&(
            "channel-call".into(),
            "native".into(),
            "bat#getLevel".into()
        )));
        assert!(r.contains(&(
            "channel-bridge-serve".into(),
            "dart".into(),
            "bat#changed".into()
        )));
    }

    #[test]
    fn objc_and_swift() {
        let r = refs(
            "objc",
            "FlutterMethodChannel* ch = [FlutterMethodChannel methodChannelWithName:@\"flavor\" binaryMessenger:c];\n[ch setMethodCallHandler:^(FlutterMethodCall *call, FlutterResult result) {\n  if ([@\"getFlavor\" isEqualToString:call.method]) {}\n}];\n[ch invokeMethod:@\"ready\" arguments:nil];\n",
        );
        assert!(r.contains(&(
            "channel-bridge-serve".into(),
            "native".into(),
            "flavor#getFlavor".into()
        )));
        assert!(r.contains(&(
            "channel-call".into(),
            "dart".into(),
            "flavor#ready".into()
        )));
        let r = refs(
            "swift",
            "let channel = FlutterMethodChannel(name: \"flavor\", binaryMessenger: m)\nchannel.setMethodCallHandler({ (call, result) in\n  switch call.method {\n  case \"getFlavor\": result(1)\n  default: break\n  }\n})\n",
        );
        assert_eq!(
            r,
            vec![(
                "channel-bridge-serve".into(),
                "native".into(),
                "flavor#getFlavor".into()
            )]
        );
    }
}
