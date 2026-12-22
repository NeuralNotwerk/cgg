//! Socket.IO clients whose calls the generic table cannot read: Dart's
//! `socket_io_client` (the Dart grammar has no call node), and the
//! handlers a Java, Kotlin or Dart client registers with `socket.on("ev", …)`
//! (a lambda or method reference there is no registrar value the
//! plugins capture). A client's
//! `emit("ev")` reaches the server's handlers; its `on("ev", h)` is a
//! client-space handler a server's `emit("ev")` reaches. A handler
//! named by value (`_onMessage`, `::onMessage`) is that function; an
//! inline closure is the callable holding it.

use std::sync::LazyLock;

use cgg_core::facts::{ImportRecord, ViewRef};
use regex::Regex;

use super::{Source, literal, matching, split_args};
use crate::channels::import_has_prefix;

const SERVE_EXTRA: &str = "framework=socket-io\nkind=network";

pub fn applies(language: &str, imports: &[ImportRecord]) -> bool {
    let prefix = match language {
        "dart" => "package:socket_io_client",
        "kotlin" | "java" => "io.socket.client",
        _ => return false,
    };
    imports.iter().any(|i| import_has_prefix(&i.path, prefix))
}

static EMIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*(?:emit|emitWithAck)\s*\(").unwrap());
static ON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*(?:on|once)\s*\(").unwrap());

/// An object constructed in place as the listener, with no body of its
/// own: `new ChatListener(ui)`, Kotlin `ChatListener(ui)`.
static LISTENER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:new\s+)?(?:\w+\.)*([A-Z]\w*)\s*\([^{}]*\)$").unwrap()
});

pub(crate) fn collect(language: &str, src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    if language == "dart" {
        for e in EMIT.find_iter(m) {
            let open = e.end() - 1;
            let Some(close) = matching(m, open) else {
                continue;
            };
            let Some(ev) = split_args(&m[open + 1..close - 1])
                .first()
                .and_then(|(_, a)| literal(a))
            else {
                continue;
            };
            out.extend(src.call("socket.io", "server", &ev, e.start()));
        }
    }
    for o in ON.find_iter(m) {
        let open = o.end() - 1;
        let Some(close) = matching(m, open) else {
            continue;
        };
        let args = split_args(&m[open + 1..close - 1]);
        let Some(ev) = args.first().and_then(|(_, a)| literal(a)) else {
            continue;
        };
        // The handler: the second argument, else a Kotlin trailing lambda.
        let (at, handler) = match args.get(1) {
            Some((off, a)) => {
                (open + 1 + off + (a.len() - a.trim_start().len()), a.trim())
            }
            None => {
                let rest = &m[close..];
                let t = rest.trim_start();
                if !t.starts_with('{') {
                    continue;
                }
                (close + rest.len() - t.len() + 1, "{")
            }
        };
        let name = handler.trim_start_matches("this").trim_start_matches("::");
        let extra = if !name.is_empty()
            && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        {
            format!("{SERVE_EXTRA}\ntarget={name}\nlang={language}")
        } else if let Some(c) = LISTENER.captures(handler) {
            // `new ChatListener()`: its `call` runs. Java's rule enters it
            // (`rules::constructed_methods`); Kotlin's plugin captures no
            // such argument.
            let entry = if language == "java" { "" } else { SERVE_EXTRA };
            format!("{entry}\ntarget={}.call\nlang={language}", &c[1])
                .trim_start()
                .to_string()
        } else {
            SERVE_EXTRA.to_string()
        };
        out.extend(src.serve("socket.io", "client", &ev, at + 1, &extra));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listener_object_is_its_call_method() {
        let detail = |lang: &str, handler: &str| {
            let text = format!("s.on(\"chat\", {handler});");
            let src = Source::new(&text);
            let mut out = Vec::new();
            collect(lang, &src, &mut out);
            out[0].detail.clone()
        };
        let java = detail("java", "new Chat(ui)");
        assert!(java.contains("target=Chat.call") && !java.contains("framework="));
        assert!(detail("kotlin", "Chat(ui)").contains("framework=socket-io"));
        let inline = detail("java", "new Emitter.Listener() { void call() {} }");
        assert!(!inline.contains("target="));
    }

    #[test]
    fn dart_client() {
        let src = Source::new(
            "import 'package:socket_io_client/socket_io_client.dart' as IO;\nclass C {\n  void go(IO.Socket s) {\n    s.emit('chat', 'hi');\n    s.on('welcome', (data) => print(data));\n    s.on('bye', _onBye);\n  }\n  void _onBye(d) {}\n}\n",
        );
        let mut out = Vec::new();
        collect("dart", &src, &mut out);
        let k: Vec<(&str, &str)> = out
            .iter()
            .map(|v| (v.kind.as_str(), v.name.as_str()))
            .collect();
        assert_eq!(
            k,
            vec![
                ("channel-call", "chat"),
                ("channel-bridge-serve", "welcome"),
                ("channel-bridge-serve", "bye")
            ]
        );
        assert!(out[2].detail.contains("target=_onBye"));
    }
}
