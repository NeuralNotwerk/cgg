//! Rust type-shape rules shared by the Rust plugin, type propagation and
//! the cross-file resolver, so all three agree on what a hint means.

/// Lazily initialised wrappers that `Deref` to the value they hold
/// (`static CLIENT: Lazy<Client>`, then `CLIENT.get(…)` calls `Client`'s
/// method). `OnceCell`/`OnceLock` are not: they are read through `get()`.
pub const LAZY_DEREF_WRAPPERS: &[&str] = &["Lazy", "LazyLock", "LazyCell"];

/// Generic types whose methods are never their argument's: std containers
/// and smart pointers (handled by their own rules), channels, handles and
/// futures. A hint `Outer<Inner>` with any other external `Outer` — axum's
/// `State<AppState>`, actix's `web::Data<AppState>`, `FederationConfig<Ctx>`
/// — is treated as `Deref`-ing to `Inner` when `Outer` itself has no such
/// method.
const NOT_DEREF_TO_ARG: &[&str] = &[
    "Vec",
    "VecDeque",
    "LinkedList",
    "Option",
    "Result",
    "HashMap",
    "HashSet",
    "BTreeMap",
    "BTreeSet",
    "BinaryHeap",
    "IndexMap",
    "IndexSet",
    "Box",
    "Arc",
    "Rc",
    "Weak",
    "Cow",
    "Cell",
    "RefCell",
    "Mutex",
    "RwLock",
    "OnceCell",
    "OnceLock",
    "PhantomData",
    "Pin",
    "NonNull",
    "Sender",
    "Receiver",
    "SyncSender",
    "UnboundedSender",
    "UnboundedReceiver",
    "Rx",
    "Tx",
    "JoinHandle",
    "JoinSet",
    "Task",
    "Future",
    "Stream",
    "Sink",
    "Iter",
    "IntoIter",
    "Range",
    "Reverse",
    "Wrapping",
    "Saturating",
    "Poll",
    "Ready",
    "Pending",
    "Duration",
];

/// Smart pointers and locks whose contents a method call reaches —
/// through `Deref`, or through the guard `lock()`/`read()`/`borrow()`
/// hands back. A parameter typed as one of these is, for resolving its
/// methods, the type inside. All std except `ArcSwap`, which is a library
/// type (the `arc-swap` crate) listed for the same reason.
pub const SMART_POINTERS_AND_LOCKS: &[&str] = &[
    "Arc", "Rc", "Box", "Pin", "Mutex", "RwLock", "RefCell", "Cell", "ArcSwap",
];

/// Wrappers a value is constructed through (`Arc::new(Inner::new())`)
/// that forward every method call to their contents via `Deref` or a
/// guard, so a local built through one is typed as the contents.
pub const DEREF_TRANSPARENT_WRAPPERS: &[&str] = &[
    "Arc", "Rc", "Box", "RefCell", "Cell", "Mutex", "RwLock", "Pin", "Cow",
];

/// The standard-library types Rust's prelude puts in scope in every file
/// (`std::prelude::v1`): a method call through one is the standard
/// library's (a glob import shadowing one is not read). Read by
/// `--externals`, so `use x::prelude::*` does not claim `Vec::push`.
pub const PRELUDE_TYPES: &[&str] = &["Vec", "String", "Option", "Result", "Box"];

/// The wrappers a `self.<field>` type is seen through: those whose
/// contents a direct method call reaches. `Option`/`Vec` are absent on
/// purpose — `self.opt.m()` is the container's own method or an
/// extension trait implemented for the container.
pub const FIELD_WRAPPERS: &[&str] = &["Arc", "Rc", "Box", "RefCell", "Mutex", "RwLock"];

/// Wrappers whose guard (`lock()`/`write()`/`borrow()`) dereferences to
/// the contents.
pub const LOCK_WRAPPERS: &[&str] = &["Mutex", "RwLock", "RefCell"];

/// Pointers whose contents every method call reaches through `Deref`
/// without a guard: a value returned as one of these is, for the next
/// call in a chain, the type inside.
pub const POINTER_WRAPPERS: &[&str] = &["Arc", "Rc", "Box", "Pin", "Cow"];

/// Methods of [`LOCK_WRAPPERS`] (std, `parking_lot`, `tokio`) that hand
/// back a guard of the contents, perhaps inside a `LockResult` or a
/// future (`lock().unwrap()`, `lock().await`).
pub const GUARD_METHODS: &[&str] = &[
    "lock",
    "read",
    "write",
    "borrow",
    "borrow_mut",
    "try_lock",
    "try_read",
    "try_write",
    "blocking_lock",
    "blocking_read",
    "blocking_write",
];

/// Methods that return a value of their receiver's own type whatever the
/// type (`Clone::clone`, `ToOwned::to_owned` of a sized type).
pub const CLONING_METHODS: &[&str] = &["clone", "to_owned"];

/// Attributes that generate client types from the trait they sit on:
/// zbus's `#[proxy]` (`#[dbus_proxy]` before zbus 4) makes `{Trait}Proxy`
/// (async) and `{Trait}ProxyBlocking`, renamed by `async_name = "…"` /
/// `blocking_name = "…"` and dropped by `gen_async = false` /
/// `gen_blocking = false`. A bare key counts only in a file that names
/// the crate (the second field). Read by [`proxy_owner_names`].
pub const PROXY_TRAIT_ATTRIBUTES: &[(&str, &str)] = &[
    ("zbus::proxy", ""),
    ("zbus::dbus_proxy", ""),
    ("proxy", "zbus"),
    ("dbus_proxy", "zbus"),
];

/// The generated type names of a trait carrying a
/// [`PROXY_TRAIT_ATTRIBUTES`] attribute (`attr` as written, `#[…]`
/// included), or none. `file_mentions` says whether the file names a
/// crate the table requires for a bare key.
pub fn proxy_owner_names(
    trait_name: &str,
    attr: &str,
    file_mentions: &dyn Fn(&str) -> bool,
) -> Vec<String> {
    let a: String = attr.chars().filter(|c| !c.is_whitespace()).collect();
    let a = a.trim_start_matches("#[").trim_end_matches(']');
    let (key, args) = match a.split_once('(') {
        Some((k, r)) => (k, r.strip_suffix(')').unwrap_or(r)),
        None => (a, ""),
    };
    let Some((_, needs)) = PROXY_TRAIT_ATTRIBUTES.iter().find(|(k, _)| *k == key) else {
        return Vec::new();
    };
    if !needs.is_empty() && !file_mentions(needs) {
        return Vec::new();
    }
    let arg = |name: &str| {
        args.split(',').find_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            (k == name).then(|| v.trim_matches('"').to_string())
        })
    };
    let mut out = Vec::new();
    if arg("gen_async").as_deref() != Some("false") {
        out.push(arg("async_name").unwrap_or_else(|| format!("{trait_name}Proxy")));
    }
    if arg("gen_blocking").as_deref() != Some("false") {
        out.push(
            arg("blocking_name").unwrap_or_else(|| format!("{trait_name}ProxyBlocking")),
        );
    }
    out.retain(|n| !n.is_empty());
    out
}

/// Single-argument wrappers a function's declared return type is seen
/// through when asking which type the call produces: `Option<T>`,
/// pointers and locks around `T`. Any type named `…Result` (`Result`,
/// `io::Result`, `anyhow::Result`) is one too, see [`is_return_wrapper`].
pub const RETURN_WRAPPERS: &[&str] = &[
    "Option", "Box", "Arc", "Rc", "Pin", "Cow", "Mutex", "RwLock",
];

/// Std macros whose expansion is always a `String` (`format!(…)`), so a
/// call argument written as one states its type.
pub const STRING_PRODUCING_MACROS: &[&str] = &["format", "std::format", "alloc::format"];

/// Std methods that always return a `String` whatever the receiver
/// (`ToString::to_string`).
pub const STRING_PRODUCING_METHODS: &[&str] = &["to_string"];

/// Whether `name` (a bare type name) wraps the type a function returns:
/// one of [`RETURN_WRAPPERS`] or a `Result` alias.
pub fn is_return_wrapper(name: &str) -> bool {
    name.ends_with("Result") || RETURN_WRAPPERS.contains(&name)
}

/// `Outer<Inner>` -> `(Outer, Inner)` when the hint has exactly one plain
/// type argument (a path whose last segment is capitalised, no lifetimes,
/// no nested generics) and `Outer` is not in [`NOT_DEREF_TO_ARG`]. `Outer`
/// keeps any path prefix (`web::Data`).
pub fn deref_wrapper_split(ty: &str) -> Option<(&str, &str)> {
    let ty = ty.trim();
    let open = ty.find('<')?;
    let inner = ty.strip_suffix('>')?.get(open + 1..)?.trim();
    let outer = ty[..open].trim();
    let outer_last = outer.rsplit("::").next().unwrap_or(outer);
    if outer_last.is_empty()
        || !outer_last.starts_with(char::is_uppercase)
        || NOT_DEREF_TO_ARG.contains(&outer_last)
    {
        return None;
    }
    let plain = !inner.is_empty()
        && inner
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
        && inner
            .rsplit("::")
            .next()
            .is_some_and(|l| l.starts_with(char::is_uppercase));
    plain.then_some((outer, inner))
}

/// `(enum, variant, payload type)` for standard-library enum variants
/// that carry exactly one value of one fixed std type, read by
/// the Rust plugin's pattern typing. Generic payloads (`Some`, `Ok`, `Cow`,
/// `Bound`) are absent: their value may be a project type. Primitive
/// payloads are absent too: a method on one is never a project method.
pub const STD_VARIANT_PAYLOADS: &[(&str, &str, &str)] = &[
    (
        "std::path::Component",
        "Prefix",
        "std::path::PrefixComponent",
    ),
    ("std::path::Component", "Normal", "std::ffi::OsStr"),
    ("std::path::Prefix", "Verbatim", "std::ffi::OsStr"),
    ("std::path::Prefix", "DeviceNS", "std::ffi::OsStr"),
    ("std::net::IpAddr", "V4", "std::net::Ipv4Addr"),
    ("std::net::IpAddr", "V6", "std::net::Ipv6Addr"),
    ("std::net::SocketAddr", "V4", "std::net::SocketAddrV4"),
    ("std::net::SocketAddr", "V6", "std::net::SocketAddrV6"),
    ("std::env::VarError", "NotUnicode", "std::ffi::OsString"),
    (
        "std::collections::hash_map::Entry",
        "Occupied",
        "std::collections::hash_map::OccupiedEntry",
    ),
    (
        "std::collections::hash_map::Entry",
        "Vacant",
        "std::collections::hash_map::VacantEntry",
    ),
    (
        "std::collections::btree_map::Entry",
        "Occupied",
        "std::collections::btree_map::OccupiedEntry",
    ),
    (
        "std::collections::btree_map::Entry",
        "Vacant",
        "std::collections::btree_map::VacantEntry",
    ),
    (
        "std::sync::TryLockError",
        "Poisoned",
        "std::sync::PoisonError",
    ),
];

/// Whether `ty` is a payload type of [`STD_VARIANT_PAYLOADS`]. Such a
/// binding is typed only where its pattern is in scope, never through
/// the file-wide reading of a name (a `p` bound in one function's
/// `match` says nothing about another function's `p`).
pub fn is_std_variant_payload(ty: &str) -> bool {
    STD_VARIANT_PAYLOADS.iter().any(|(_, _, p)| *p == ty)
}

#[cfg(test)]
mod tests {
    use super::deref_wrapper_split as split;

    #[test]
    fn splits_only_single_plain_arguments_of_deref_style_wrappers() {
        assert_eq!(split("State<AppState>"), Some(("State", "AppState")));
        assert_eq!(
            split("web::Data<app::State>"),
            Some(("web::Data", "app::State"))
        );
        assert_eq!(split("Vec<Foo>"), None);
        assert_eq!(split("Sender<Msg>"), None);
        assert_eq!(split("Store<K, V>"), None);
        assert_eq!(split("Ref<'a, Foo>"), None);
        assert_eq!(split("Wrap<u32>"), None);
        assert_eq!(split("Plain"), None);
    }
}
