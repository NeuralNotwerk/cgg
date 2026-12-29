//! What Python's built-in and `typing` types stand for, for
//! `cgg_resolve::py_values`.

/// What an annotation's name means, by its type arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PyMeans {
    /// A built-in type of one argument, or a value of it.
    One(&'static str),
    /// A mapping of its two arguments.
    Pair(&'static str),
    Tuple,
    /// `X` of `Optional[X]` and of `Annotated[X, …]`.
    First,
    Union,
    /// `type[X]`
    Type,
    /// What `await` gives.
    Awaited,
    /// What `with` gives.
    Entered,
    /// The class of the object the method is called on.
    Own,
    /// A value of the language that no method of a program is called on.
    Plain(&'static str),
}

/// Names of `typing`, `collections`, `collections.abc` and `contextlib`,
/// and the built-in types.
pub const PY_MEANS: &[(&str, PyMeans)] = &[
    ("AbstractAsyncContextManager", PyMeans::Entered),
    ("AbstractContextManager", PyMeans::Entered),
    ("AbstractSet", PyMeans::One("collection")),
    ("Annotated", PyMeans::First),
    ("AsyncContextManager", PyMeans::Entered),
    ("AsyncGenerator", PyMeans::One("iterator")),
    ("AsyncIterable", PyMeans::One("iterator")),
    ("AsyncIterator", PyMeans::One("iterator")),
    ("Awaitable", PyMeans::Awaited),
    ("ClassVar", PyMeans::First),
    ("Collection", PyMeans::One("collection")),
    ("ContextManager", PyMeans::Entered),
    ("Coroutine", PyMeans::Awaited),
    ("DefaultDict", PyMeans::Pair("dict")),
    ("Deque", PyMeans::One("list")),
    ("Dict", PyMeans::Pair("dict")),
    ("Final", PyMeans::First),
    ("FrozenSet", PyMeans::One("set")),
    ("Generator", PyMeans::One("iterator")),
    ("Iterable", PyMeans::One("iterator")),
    ("Iterator", PyMeans::One("iterator")),
    ("List", PyMeans::One("list")),
    ("Mapping", PyMeans::Pair("mapping")),
    ("MutableMapping", PyMeans::Pair("mapping")),
    ("MutableSequence", PyMeans::One("collection")),
    ("MutableSet", PyMeans::One("collection")),
    ("NotRequired", PyMeans::First),
    ("Optional", PyMeans::First),
    ("OrderedDict", PyMeans::Pair("dict")),
    ("ReadOnly", PyMeans::First),
    ("Required", PyMeans::First),
    ("Reversible", PyMeans::One("iterator")),
    ("Self", PyMeans::Own),
    ("Sequence", PyMeans::One("collection")),
    ("Set", PyMeans::One("set")),
    ("Text", PyMeans::Plain("str")),
    ("Tuple", PyMeans::Tuple),
    ("Type", PyMeans::Type),
    ("Union", PyMeans::Union),
    ("bool", PyMeans::Plain("bool")),
    ("bytearray", PyMeans::Plain("bytes")),
    ("bytes", PyMeans::Plain("bytes")),
    ("complex", PyMeans::Plain("float")),
    ("defaultdict", PyMeans::Pair("dict")),
    ("deque", PyMeans::One("list")),
    ("dict", PyMeans::Pair("dict")),
    ("float", PyMeans::Plain("float")),
    ("frozenset", PyMeans::One("set")),
    ("int", PyMeans::Plain("int")),
    ("list", PyMeans::One("list")),
    ("set", PyMeans::One("set")),
    ("str", PyMeans::Plain("str")),
    ("tuple", PyMeans::Tuple),
    ("type", PyMeans::Type),
];

/// Modules [`PY_MEANS`] lists names of.
pub const PY_MEANS_MODULES: &[&str] = &[
    "typing",
    "typing_extensions",
    "collections",
    "collections.abc",
    "contextlib",
    "builtins",
];

/// Generic types of a library an attribute of which is the type written in
/// them: SQLAlchemy's `x: Mapped[A]`.
pub const PY_ATTRIBUTE_WRAPPERS: &[&str] = &["sqlalchemy.orm.Mapped"];

/// Bases that lend a class no method a program calls by name.
pub const PY_INERT_BASES: &[&str] = &["ABC", "Enum", "Generic", "object"];

/// Bases that make the fields of a class objects of it.
pub const PY_ENUMS: &[&str] = &["Enum", "Flag", "IntEnum", "IntFlag", "StrEnum"];

/// What the methods of the built-in types give: `(types, method, what)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PyGives {
    /// An element; a value of a mapping.
    Element,
    /// The same, or the default passed.
    ElementOr,
    Same,
    Keys,
    Values,
    Items,
    Item,
}

pub const PY_METHODS: &[(&[&str], &str, PyGives)] = &[
    (&["list", "set", "collection"], "pop", PyGives::Element),
    (&["list"], "popleft", PyGives::Element),
    (&["list", "set", "dict", "mapping"], "copy", PyGives::Same),
    (&["set"], "difference", PyGives::Same),
    (&["set"], "intersection", PyGives::Same),
    (&["dict", "mapping"], "get", PyGives::ElementOr),
    (&["dict", "mapping"], "pop", PyGives::ElementOr),
    (&["dict", "mapping"], "setdefault", PyGives::ElementOr),
    (&["dict", "mapping"], "keys", PyGives::Keys),
    (&["dict", "mapping"], "values", PyGives::Values),
    (&["dict", "mapping"], "items", PyGives::Items),
    (&["dict", "mapping"], "popitem", PyGives::Item),
];

/// What the built-in functions give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PyBuiltin {
    Plain(&'static str),
    /// A collection of the elements of the first argument.
    Of(&'static str),
    Enumerate,
    Zip,
    /// Elements of the second argument.
    Filter,
    /// An element of the first argument, or the default passed.
    Next,
    /// An element of the one argument, or one of several.
    Best,
}

pub const PY_BUILTINS: &[(&str, PyBuiltin)] = &[
    ("aiter", PyBuiltin::Of("iterator")),
    ("all", PyBuiltin::Plain("bool")),
    ("any", PyBuiltin::Plain("bool")),
    ("bool", PyBuiltin::Plain("bool")),
    ("bytes", PyBuiltin::Plain("bytes")),
    ("chr", PyBuiltin::Plain("str")),
    ("enumerate", PyBuiltin::Enumerate),
    ("filter", PyBuiltin::Filter),
    ("float", PyBuiltin::Plain("float")),
    ("format", PyBuiltin::Plain("str")),
    ("frozenset", PyBuiltin::Of("set")),
    ("hash", PyBuiltin::Plain("int")),
    ("hex", PyBuiltin::Plain("str")),
    ("id", PyBuiltin::Plain("int")),
    ("input", PyBuiltin::Plain("str")),
    ("int", PyBuiltin::Plain("int")),
    ("iter", PyBuiltin::Of("iterator")),
    ("len", PyBuiltin::Plain("int")),
    ("list", PyBuiltin::Of("list")),
    ("max", PyBuiltin::Best),
    ("min", PyBuiltin::Best),
    ("next", PyBuiltin::Next),
    ("ord", PyBuiltin::Plain("int")),
    ("repr", PyBuiltin::Plain("str")),
    ("reversed", PyBuiltin::Of("iterator")),
    ("set", PyBuiltin::Of("set")),
    ("sorted", PyBuiltin::Of("list")),
    ("str", PyBuiltin::Plain("str")),
    ("tuple", PyBuiltin::Of("tuple")),
    ("zip", PyBuiltin::Zip),
];

/// Decorators that leave what a function returns as written.
pub const PY_PLAIN_DECORATORS: &[&str] = &[
    "abstractmethod",
    "abstractproperty",
    "cache",
    "cached_property",
    "classmethod",
    "final",
    "lru_cache",
    "overload",
    "override",
    "property",
    "staticmethod",
];

/// Functions that return a value of the type they are passed.
pub const PY_COPIES: &[&str] = &["copy.copy", "copy.deepcopy", "dataclasses.replace"];

/// Modules that keep, load, wrap or call the program's own objects: what
/// they return may be one of them.
pub const PY_HOLDER_MODULES: &[&str] = &[
    "_pytest",
    "argparse",
    "asyncio",
    "cachetools",
    "celery",
    "click",
    "cloudpickle",
    "collections",
    "concurrent",
    "contextvars",
    "copy",
    "copyreg",
    "ctypes",
    "dataclasses",
    "dependency_injector",
    "dill",
    "diskcache",
    "factory",
    "functools",
    "gc",
    "graphene",
    "heapq",
    "hydra",
    "hypothesis",
    "importlib",
    "injector",
    "inspect",
    "itertools",
    "joblib",
    "jsonpickle",
    "logging",
    "mock",
    "multiprocessing",
    "operator",
    "optparse",
    "pickle",
    "pkgutil",
    "pluggy",
    "promise",
    "pydantic_ai",
    "pytest",
    "pytest_mock",
    "queue",
    "ray",
    "runpy",
    "sched",
    "shelve",
    "sys",
    "temporalio",
    "threading",
    "typer",
    "types",
    "typing",
    "typing_extensions",
    "unittest",
    "weakref",
];

/// Attributes of a library's object that a program puts its own behind
/// (`info.context`, `request.state`).
pub const PY_SLOTS: &[&str] = &[
    "app", "bot", "client", "context", "ctx", "data", "deps", "extra", "func", "handler",
    "instance", "item", "model", "obj", "object", "owner", "param", "payload", "plugin",
    "result", "root", "sender", "state", "target", "user", "value", "view",
];

/// Methods of a library's object that hand out what the program put in it.
pub const PY_HANDS_OUT: &[&str] = &[
    "get",
    "get_instance",
    "get_nowait",
    "get_or_set",
    "load",
    "loads",
    "lookup",
    "peek",
    "pop",
    "recv",
    "receive",
    "resolve",
    "result",
    "unwrap",
];
