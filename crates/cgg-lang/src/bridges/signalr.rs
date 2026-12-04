//! SignalR typed hubs: a `Hub<IChatClient>` (or an `IHubContext<H, T>`)
//! calls its clients through a proxy typed by the client interface,
//! `Clients.All.ReceiveMessage(user, text)`, which sends the event
//! `ReceiveMessage` to every client's `connection.on("ReceiveMessage")`.
//! Each call through `Clients.<target>` that is not the untyped
//! `SendAsync`/`SendCoreAsync` (which the generic table reads) is the
//! client-space key of its method name.
//!
//! A .NET client's `connection.On<T>("ev", h)` handler is entered by the
//! `signalr-client` rule when `h` is a method group; an inline lambda is
//! recorded here, as the callable holding it.

use std::sync::LazyLock;

use cgg_core::facts::ViewRef;
use regex::Regex;

use super::{Source, literal, matching, split_args};

pub fn applies(language: &str, text: &str) -> bool {
    language == "csharp" && text.contains("SignalR")
}

static TYPED_CLIENT_CALL: LazyLock<Regex> = LazyLock::new(|| {
    let arg = r"\((?:[^()]|\([^()]*\))*\)";
    Regex::new(&format!(
        r"\bClients\s*\.\s*(?:All|Caller|Others|(?:Client|Clients|Group|Groups|GroupExcept|OthersInGroup|User|Users|AllExcept)\s*{arg})\s*\.\s*(\w+)\s*\("
    ))
    .unwrap()
});

static ON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*On\s*(?:<[^>()]*>)?\s*\(").unwrap());

pub(crate) fn collect(src: &Source, out: &mut Vec<ViewRef>) {
    let m = &src.masked;
    if m.contains("SignalR.Client") {
        for o in ON.find_iter(m) {
            let open = o.end() - 1;
            let Some(close) = matching(m, open) else {
                continue;
            };
            let args = split_args(&m[open + 1..close - 1]);
            let (Some(ev), Some((off, h))) =
                (args.first().and_then(|(_, a)| literal(a)), args.last())
            else {
                continue;
            };
            let lead = h.len() - h.trim_start().len();
            let h = h.trim();
            if args.len() < 2
                || h.chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            {
                continue;
            }
            let at = open + 1 + off + lead + 1;
            out.extend(src.serve(
                "signalr",
                "client",
                &ev,
                at,
                "framework=signalr-client\nkind=network",
            ));
        }
    }
    for c in TYPED_CLIENT_CALL.captures_iter(m) {
        let m = &c[1];
        if matches!(m, "SendAsync" | "SendCoreAsync") {
            continue;
        }
        out.extend(src.call("signalr", "client", m, c.get(0).unwrap().start()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_proxies() {
        let src = Source::new(
            "using Microsoft.AspNetCore.SignalR;\nclass H : Hub<IChat> {\n  Task A() => Clients.All.ReceiveMessage(u, m);\n  Task B() => Clients.Group(Name(g)).Joined(g);\n  Task C() => Clients.All.SendAsync(\"x\");\n}\n",
        );
        let mut out = Vec::new();
        collect(&src, &mut out);
        let k: Vec<&str> = out.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(k, vec!["ReceiveMessage", "Joined"]);
    }
}
