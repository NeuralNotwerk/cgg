//! Stdlib manifests — embedded at compile time.
//!
//! Each manifest is a newline-separated list of known stdlib symbol names
//! for a given language. Used by the external call classifier to identify
//! calls that target stdlib/framework code even when the callee name
//! happens to match a project-defined symbol.

use std::collections::HashSet;
use std::sync::OnceLock;

pub mod csharp_types;
pub mod element_types;
pub mod python_types;
pub mod sql_text;
pub use sql_text::{
    SQL_CONTEXT_VERBS, SQL_DRIVER_CURSOR_NAMES, SQL_DRIVER_HANDOVER_METHODS,
    SQL_DRIVER_OBJECT_METHODS, SQL_ERROR_MODULES, SQL_ERROR_NAME_SUFFIXES,
    SQL_FRAGMENT_KEYWORDS, SQL_IMPORTS_NOT_THE_LIBRARY, SQL_NA, SQL_PENDING,
    SQL_PROSE_KEYWORDS, SQL_STATEMENT_KEYWORDS, SQL_TEXT_APIS, SQL_VERB_GROUPS,
    STORED_PROCEDURE_MARKER, SqlCall, SqlGroup, SqlShape, SqlText, SqlTextApi,
    is_sql_dialect_builtin, sql_text_apis, sql_verb_group,
};

/// Perl: modules whose `use M 'Base', …` names the using package's base
/// classes (the core `parent` / `base` pragmas, and `Mojo::Base`, whose
/// first string argument is the base). Arguments starting with `-` are
/// flags (`-norequire`, `-base`, `-strict`).
pub const PERL_BASE_PRAGMAS: &[&str] = &["parent", "base", "Mojo::Base"];

/// Perl: built-in functions a bare call always means, whatever sub of the
/// calling package has the name (`perldoc perlfunc`; only an imported sub or
/// `&name(…)` takes the call). Not listed: the ones a feature turns on
/// (`say`, `state`, `fc`) and the weak ones (`dump`, `lock`), which a sub
/// of the package may be.
pub const PERL_CORE_FUNCTIONS: &[&str] = &[
    "abs",
    "accept",
    "alarm",
    "atan2",
    "bind",
    "binmode",
    "bless",
    "caller",
    "chdir",
    "chmod",
    "chomp",
    "chop",
    "chown",
    "chr",
    "chroot",
    "close",
    "closedir",
    "connect",
    "cos",
    "defined",
    "delete",
    "die",
    "each",
    "eof",
    "eval",
    "exec",
    "exists",
    "exit",
    "exp",
    "fcntl",
    "fileno",
    "flock",
    "fork",
    "format",
    "getc",
    "glob",
    "gmtime",
    "goto",
    "grep",
    "hex",
    "index",
    "int",
    "ioctl",
    "join",
    "keys",
    "kill",
    "last",
    "lc",
    "lcfirst",
    "length",
    "link",
    "listen",
    "local",
    "localtime",
    "log",
    "lstat",
    "map",
    "mkdir",
    "my",
    "next",
    "no",
    "oct",
    "open",
    "opendir",
    "ord",
    "our",
    "pack",
    "pipe",
    "pop",
    "pos",
    "print",
    "printf",
    "push",
    "quotemeta",
    "rand",
    "read",
    "readdir",
    "readline",
    "readlink",
    "recv",
    "redo",
    "ref",
    "rename",
    "require",
    "reset",
    "return",
    "reverse",
    "rewinddir",
    "rindex",
    "rmdir",
    "scalar",
    "seek",
    "seekdir",
    "select",
    "send",
    "shift",
    "shutdown",
    "sin",
    "sleep",
    "socket",
    "socketpair",
    "sort",
    "splice",
    "split",
    "sprintf",
    "sqrt",
    "srand",
    "stat",
    "study",
    "substr",
    "symlink",
    "syscall",
    "sysopen",
    "sysread",
    "sysseek",
    "system",
    "syswrite",
    "tell",
    "telldir",
    "tie",
    "tied",
    "time",
    "times",
    "truncate",
    "uc",
    "ucfirst",
    "umask",
    "undef",
    "unlink",
    "unpack",
    "unshift",
    "untie",
    "use",
    "utime",
    "values",
    "vec",
    "wait",
    "waitpid",
    "wantarray",
    "warn",
    "write",
];

/// Perl: OO keywords (Moose / Moo / Mouse) whose string arguments name
/// where the package's methods come from: `extends 'Base'` its base
/// classes, `with 'Role'` the roles composed into it.
pub const PERL_BASE_KEYWORDS: &[&str] = &["extends", "with"];

/// Kotlin standard-library scope functions whose lambda runs with the
/// receiver as `this`: `x.run { m() }`, `x.apply { m() }` (extension
/// form, receiver before the dot).
pub const KOTLIN_RECEIVER_SCOPE_EXTENSIONS: &[&str] = &["run", "apply"];

/// Kotlin standard-library functions called through a receiver whose lambda
/// has none of its own.
pub const KOTLIN_PLAIN_LAMBDA_FUNCTIONS: &[&str] = &[
    "all",
    "also",
    "any",
    "associate",
    "associateBy",
    "associateWith",
    "count",
    "distinctBy",
    "filter",
    "filterNot",
    "find",
    "first",
    "firstOrNull",
    "flatMap",
    "fold",
    "forEach",
    "forEachIndexed",
    "getOrElse",
    "getOrPut",
    "groupBy",
    "ifEmpty",
    "indexOfFirst",
    "last",
    "lastOrNull",
    "let",
    "map",
    "mapIndexed",
    "mapNotNull",
    "maxByOrNull",
    "minByOrNull",
    "none",
    "onEach",
    "partition",
    "removeIf",
    "sortedBy",
    "sortedByDescending",
    "sumOf",
    "takeIf",
    "takeUnless",
    "use",
];

/// Kotlin scope functions taking the receiver as their first argument:
/// `with(x) { m() }`.
pub const KOTLIN_RECEIVER_SCOPE_FUNCTIONS: &[&str] = &["with"];

/// Cast operators spelled as a call rather than as syntax: the target
/// type is the call's type argument and the value is what is cast
/// (`static_cast<Foo*>(o)`, Scala `o.asInstanceOf[Foo]`). A receiver
/// written as one of these is an instance of the target type.
pub const CAST_INTRINSICS: &[(&str, &[&str])] = &[
    (
        "cpp",
        &[
            "static_cast",
            "dynamic_cast",
            "reinterpret_cast",
            "const_cast",
        ],
    ),
    ("scala", &["asInstanceOf"]),
];

/// Whether `name` is one of `lang`'s [`CAST_INTRINSICS`].
pub fn is_cast_intrinsic(lang: &str, name: &str) -> bool {
    CAST_INTRINSICS
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&name))
}

/// Macros written alone in a C++ class body that stand for members of it
/// (Unreal Engine's), and annotate none.
pub const CPP_CLASS_BODY_MACROS: &[&str] = &[
    "GENERATED_BODY",
    "GENERATED_BODY_LEGACY",
    "GENERATED_UCLASS_BODY",
    "GENERATED_UINTERFACE_BODY",
    "GENERATED_USTRUCT_BODY",
];

/// The C++ functions that make a smart pointer to what their first template
/// argument names (`std::make_unique<T>(…)`).
pub const CPP_SMART_POINTER_MAKERS: &[&str] = &[
    "make_unique",
    "make_shared",
    "make_unique_for_overwrite",
    "make_shared_for_overwrite",
    "allocate_shared",
    "static_pointer_cast",
    "dynamic_pointer_cast",
    "const_pointer_cast",
    "reinterpret_pointer_cast",
];

/// The members of a C++ smart pointer, span or container that give a raw
/// pointer to what its first template argument names.
pub const CPP_POINTER_ACCESSORS: &[&str] = &["get", "data"];

/// `std::optional<T>::value()` and its kin give the `T`.
pub const CPP_VALUE_ACCESSOR: &str = "value";

/// `std::weak_ptr<T>::lock()` gives a smart pointer to the `T`.
pub const CPP_WEAK_POINTER_LOCK: &str = "lock";

/// What `std::enable_shared_from_this` gives a class: a smart pointer to
/// the object itself.
pub const CPP_SHARED_FROM_THIS: &str = "shared_from_this";

/// Methods the language itself defines to construct an instance of the
/// class they are called on: Ruby's `Foo.new(…)` builds a `Foo`, an
/// Objective-C `[Foo alloc]` an uninitialised `Foo`. A receiver written
/// as one is an instance of that class.
pub const CONSTRUCTING_METHODS: &[(&str, &[&str])] =
    &[("ruby", &["new"]), ("objc", &["alloc"])];

/// Whether `name` is one of `lang`'s [`CONSTRUCTING_METHODS`].
pub fn is_constructing_method(lang: &str, name: &str) -> bool {
    CONSTRUCTING_METHODS
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&name))
}

/// Standard-library modules and namespaces written as a call's qualifier
/// (`POSIX::floor`, `stats::median`, `clojure.string/join`) whose names
/// are not in the language's manifest. Read only by the external-call
/// classifier (`external::module_is_stdlib`), which tests the qualifier
/// and each of its `::`/`.`/`/`-separated prefixes against this table:
/// it never feeds name-based resolution, so a workspace function named
/// like a module (`base`, `stats`) is unaffected.
pub const STDLIB_MODULES: &[(&str, &[&str])] = &[
    (
        "perl",
        &[
            "Benchmark",
            "Carp",
            "Config",
            "Cwd",
            "Data::Dumper",
            "Digest::MD5",
            "Digest::SHA",
            "Encode",
            "Errno",
            "Exporter",
            "Fcntl",
            "File::Basename",
            "File::Compare",
            "File::Copy",
            "File::Find",
            "File::Glob",
            "File::Path",
            "File::Spec",
            "File::Spec::Functions",
            "File::Temp",
            "File::stat",
            "FindBin",
            "Getopt::Long",
            "Getopt::Std",
            "Hash::Util",
            "HTTP::Tiny",
            "I18N::Langinfo",
            "IO::File",
            "IO::Handle",
            "IO::Select",
            "IO::Socket",
            "IO::Socket::INET",
            "IPC::Cmd",
            "IPC::Open2",
            "IPC::Open3",
            "JSON::PP",
            "List::Util",
            "MIME::Base64",
            "Math::BigFloat",
            "Math::BigInt",
            "POSIX",
            "Pod::Usage",
            "Scalar::Util",
            "Socket",
            "Storable",
            "Sys::Hostname",
            "Term::ANSIColor",
            "Text::Abbrev",
            "Text::ParseWords",
            "Text::Wrap",
            "Tie::Hash",
            "Time::HiRes",
            "Time::Local",
            "Time::Piece",
            "UNIVERSAL",
            "Unicode::Normalize",
        ],
    ),
    (
        "r",
        &[
            "base",
            "compiler",
            "datasets",
            "grDevices",
            "graphics",
            "grid",
            "methods",
            "parallel",
            "splines",
            "stats",
            "stats4",
            "tcltk",
            "tools",
            "utils",
        ],
    ),
    (
        "clojure",
        &[
            "clojure.core",
            "clojure.core.protocols",
            "clojure.core.reducers",
            "clojure.core.server",
            "clojure.data",
            "clojure.datafy",
            "clojure.edn",
            "clojure.instant",
            "clojure.java.browse",
            "clojure.java.io",
            "clojure.java.javadoc",
            "clojure.java.shell",
            "clojure.main",
            "clojure.math",
            "clojure.pprint",
            "clojure.reflect",
            "clojure.repl",
            "clojure.set",
            "clojure.stacktrace",
            "clojure.string",
            "clojure.template",
            "clojure.test",
            "clojure.walk",
            "clojure.xml",
            "clojure.zip",
        ],
    ),
];

/// `lang`'s [`STDLIB_MODULES`], empty when it has none.
pub fn stdlib_modules(lang: &str) -> &'static [&'static str] {
    STDLIB_MODULES
        .iter()
        .find(|(l, _)| *l == lang)
        .map_or(&[], |(_, m)| m)
}

/// Scala: packages every file sees without an import, through the
/// implicit `import scala._` / `import java.lang._` — `math.ceil(x)` is
/// `scala.math.ceil`. A receiver headed by one of these that nothing in
/// the file or the tree binds is a call into the standard library.
pub const SCALA_IMPLICIT_PACKAGES: &[&str] = &[
    "scala",
    "java",
    "javax",
    "math",
    "collection",
    "concurrent",
    "util",
    "io",
    "sys",
    "reflect",
    "annotation",
    "runtime",
];

/// Type and annotation names a language makes visible in every file with
/// no import: Java's `java.lang.*`; Kotlin/JVM's default imports (`kotlin.*`,
/// `kotlin.collections.*`, `kotlin.jvm.*`, `java.lang.*`); Swift's standard
/// library module (not Foundation, which a file imports); Rust's prelude
/// (and its derive macros); Go's predeclared `error`; Python's builtins;
/// the JavaScript/TypeScript globals a class extends.
///
/// Framework detection reads this: where evidence is per file
/// (`rules::FILE_SCOPED_EVIDENCE`), a base type or annotation named here
/// is present in every file of the language, so `class Job implements
/// Runnable` needs no import to be `java-concurrent`'s.
pub const IMPLICIT_IMPORTS: &[(&str, &[&str])] = &[
    ("java", JAVA_LANG),
    ("kotlin", KOTLIN_DEFAULT),
    (
        "swift",
        &[
            "Sequence",
            "IteratorProtocol",
            "Collection",
            "BidirectionalCollection",
            "RandomAccessCollection",
            "MutableCollection",
            "RangeReplaceableCollection",
            "Equatable",
            "Hashable",
            "Comparable",
            "Codable",
            "Encodable",
            "Decodable",
            "Error",
            "CustomStringConvertible",
            "CustomDebugStringConvertible",
            "Identifiable",
            "Sendable",
            "AnyObject",
            "CaseIterable",
            "RawRepresentable",
            "AsyncSequence",
            "AsyncIteratorProtocol",
            "Actor",
            "main",
            "MainActor",
            "discardableResult",
            "objc",
            "available",
        ],
    ),
    (
        "rust",
        &[
            "Drop",
            "Iterator",
            "IntoIterator",
            "DoubleEndedIterator",
            "ExactSizeIterator",
            "Extend",
            "FromIterator",
            "Clone",
            "Copy",
            "Default",
            "Eq",
            "PartialEq",
            "Ord",
            "PartialOrd",
            "Hash",
            "Debug",
            "From",
            "Into",
            "TryFrom",
            "TryInto",
            "AsRef",
            "AsMut",
            "ToString",
            "ToOwned",
            "Send",
            "Sync",
            "Sized",
            "Unpin",
            "Fn",
            "FnMut",
            "FnOnce",
            "derive",
            "test",
            "cfg",
        ],
    ),
    ("go", &["error"]),
    (
        "python",
        &[
            "object",
            "type",
            "Exception",
            "BaseException",
            "dict",
            "list",
            "set",
            "tuple",
            "str",
            "int",
            "property",
            "staticmethod",
            "classmethod",
        ],
    ),
    ("javascript", JS_GLOBALS),
    ("typescript", JS_GLOBALS),
];

/// `java.lang`'s public types and annotations, which every Java (and
/// Kotlin/JVM) file sees without an import.
const JAVA_LANG: &[&str] = &[
    "Object",
    "Runnable",
    "Thread",
    "ThreadGroup",
    "ThreadLocal",
    "InheritableThreadLocal",
    "AutoCloseable",
    "Iterable",
    "Comparable",
    "Cloneable",
    "Readable",
    "Appendable",
    "CharSequence",
    "Number",
    "Enum",
    "Record",
    "Throwable",
    "Exception",
    "RuntimeException",
    "Error",
    "ClassLoader",
    "Process",
    "UncaughtExceptionHandler",
    "Override",
    "Deprecated",
    "FunctionalInterface",
    "SafeVarargs",
    "SuppressWarnings",
];

/// Kotlin/JVM default imports: `java.lang.*`, `kotlin.*`,
/// `kotlin.collections.*`, `kotlin.annotation.*`, `kotlin.jvm.*`.
const KOTLIN_DEFAULT: &[&str] = &[
    "Object",
    "Runnable",
    "Thread",
    "ThreadLocal",
    "AutoCloseable",
    "Cloneable",
    "Appendable",
    "CharSequence",
    "Number",
    "Enum",
    "Throwable",
    "Exception",
    "RuntimeException",
    "Error",
    "ClassLoader",
    "UncaughtExceptionHandler",
    "Any",
    "Comparable",
    "Annotation",
    "Lazy",
    "Function",
    "Iterable",
    "Iterator",
    "Collection",
    "List",
    "Set",
    "Map",
    "MutableIterable",
    "MutableIterator",
    "MutableCollection",
    "MutableList",
    "MutableSet",
    "MutableMap",
    "AbstractList",
    "AbstractMap",
    "Deprecated",
    "Suppress",
    "Throws",
    "JvmStatic",
    "JvmOverloads",
    "JvmField",
    "JvmName",
    "Synchronized",
    "Volatile",
    "Transient",
];

/// Globals a JavaScript/TypeScript class extends without importing them.
const JS_GLOBALS: &[&str] = &[
    "Object",
    "Error",
    "Array",
    "Map",
    "Set",
    "Promise",
    "EventTarget",
    "Event",
    "CustomEvent",
    "HTMLElement",
];

/// Kotlin's value types, final or never extended by application code
/// (`kotlin.*`, `kotlin.collections.*`), beside [`KOTLIN_DEFAULT`].
const KOTLIN_VALUE_TYPES: &[&str] = &[
    "String",
    "Char",
    "Boolean",
    "Byte",
    "Short",
    "Int",
    "Long",
    "Float",
    "Double",
    "UByte",
    "UShort",
    "UInt",
    "ULong",
    "Unit",
    "Pair",
    "Triple",
    "Array",
    "ByteArray",
    "ShortArray",
    "IntArray",
    "LongArray",
    "FloatArray",
    "DoubleArray",
    "CharArray",
    "BooleanArray",
];

/// Whether `name` is one of Kotlin's own value classes: no lambda is one.
pub fn kotlin_value_type(name: &str) -> bool {
    KOTLIN_VALUE_TYPES.contains(&name)
}

/// Whether Kotlin's own type `ty` declares the operator or infix member
/// `name`: a member wins over any extension of the name.
pub fn kotlin_builtin_operator(ty: &str, name: &str) -> bool {
    const ARITHMETIC: &[&str] = &[
        "plus",
        "minus",
        "times",
        "div",
        "rem",
        "inc",
        "dec",
        "unaryPlus",
        "unaryMinus",
        "rangeTo",
        "rangeUntil",
        "compareTo",
    ];
    const BITS: &[&str] = &["and", "or", "xor"];
    const SHIFTS: &[&str] = &["shl", "shr", "ushr"];
    match ty {
        "Int" | "Long" => [ARITHMETIC, BITS, SHIFTS].iter().any(|l| l.contains(&name)),
        "UInt" | "ULong" => {
            ARITHMETIC.contains(&name)
                || BITS.contains(&name)
                || matches!(name, "shl" | "shr")
        }
        "UByte" | "UShort" => ARITHMETIC.contains(&name) || BITS.contains(&name),
        "Byte" | "Short" | "Float" | "Double" => ARITHMETIC.contains(&name),
        "Char" => matches!(
            name,
            "plus" | "minus" | "inc" | "dec" | "rangeTo" | "rangeUntil" | "compareTo"
        ),
        "Boolean" => BITS.contains(&name) || matches!(name, "not" | "compareTo"),
        "String" => matches!(name, "plus" | "get" | "compareTo"),
        "Pair" | "Triple" => name.starts_with("component"),
        _ if ty.ends_with("Array") => matches!(name, "get" | "set" | "iterator"),
        _ if ty.ends_with("List") => {
            matches!(name, "get" | "set" | "iterator" | "contains")
        }
        _ if ty.ends_with("Map") => name == "get",
        _ if ty.ends_with("Set") || ty.ends_with("Collection") => {
            matches!(name, "iterator" | "contains")
        }
        _ => name == "iterator" && matches!(ty, "Iterable" | "Sequence"),
    }
}

/// Whether Kotlin's own type `ty` may declare a member `name`, which a
/// call through it prefers to an extension of the name.
pub fn kotlin_builtin_member(ty: &str, name: &str) -> bool {
    const READ: &[&str] = &[
        "contains",
        "containsAll",
        "indexOf",
        "lastIndexOf",
        "isEmpty",
        "iterator",
        "listIterator",
        "subList",
        "containsKey",
        "containsValue",
        "forEach",
        "stream",
    ];
    const WRITE: &[&str] = &[
        "add",
        "addAll",
        "remove",
        "removeAll",
        "removeAt",
        "removeIf",
        "retainAll",
        "clear",
        "set",
        "put",
        "putAll",
        "sort",
        "replaceAll",
    ];
    if matches!(name, "equals" | "hashCode" | "toString") {
        return true;
    }
    let container = ["List", "Set", "Map", "Collection", "Iterable"]
        .iter()
        .any(|c| ty.ends_with(c));
    kotlin_builtin_operator(ty, name)
        || container && READ.contains(&name)
        || container && ty.starts_with("Mutable") && WRITE.contains(&name)
        || matches!(ty, "String" | "CharSequence") && name == "subSequence"
        || name.starts_with("to")
            && matches!(
                &name[2..],
                "Byte" | "Short" | "Int" | "Long" | "Float" | "Double" | "Char"
            )
            && kotlin_builtin_is(ty, "Number") == Some(true)
}

/// The supertypes, however far up, of Kotlin's own type `ty` that are
/// themselves default imports, `Any` left out. `None`: not a type listed.
fn kotlin_supertypes(ty: &str) -> Option<&'static [&'static str]> {
    Some(match ty {
        "Byte" | "Short" | "Int" | "Long" | "Float" | "Double" => {
            &["Number", "Comparable"]
        }
        "UByte" | "UShort" | "UInt" | "ULong" | "Char" | "Boolean" | "Enum" => {
            &["Comparable"]
        }
        "String" => &["CharSequence", "Comparable"],
        "List" | "Set" => &["Collection", "Iterable"],
        "Collection" => &["Iterable"],
        "MutableIterable" => &["Iterable"],
        "MutableIterator" => &["Iterator"],
        "MutableCollection" => &["Collection", "MutableIterable", "Iterable"],
        "MutableList" => &[
            "List",
            "MutableCollection",
            "Collection",
            "MutableIterable",
            "Iterable",
        ],
        "MutableSet" => &[
            "Set",
            "MutableCollection",
            "Collection",
            "MutableIterable",
            "Iterable",
        ],
        "AbstractList" => &["List", "Collection", "Iterable"],
        "MutableMap" | "AbstractMap" => &["Map"],
        "Exception" | "Error" => &["Throwable"],
        "RuntimeException" => &["Exception", "Throwable"],
        "Thread" => &["Runnable"],
        "Any" | "CharSequence" | "Number" | "Comparable" | "Iterable" | "Iterator"
        | "Map" | "Runnable" | "Throwable" => &[],
        _ if KOTLIN_VALUE_TYPES.contains(&ty) => &[],
        _ => return None,
    })
}

/// Whether a value of Kotlin's own type `ty` is a `sup`, another of them:
/// `None` when either is not one whose supertypes are listed.
pub fn kotlin_builtin_is(ty: &str, sup: &str) -> Option<bool> {
    let above = kotlin_supertypes(ty)?;
    kotlin_supertypes(sup)?;
    Some(ty == sup || sup == "Any" || above.contains(&sup))
}

/// Whether `name` is a type every Kotlin file names without an import.
pub fn kotlin_default_type(name: &str) -> bool {
    KOTLIN_VALUE_TYPES.contains(&name)
        || KOTLIN_DEFAULT.contains(&name)
        || matches!(name, "Result" | "Sequence")
}

/// The other classes of Kotlin/JVM's default imports (`kotlin.text.*`,
/// `kotlin.collections.*`, `kotlin.ranges.*`, `java.lang.*`) a project is
/// likely to name one of its own after.
const KOTLIN_DEFAULT_CLASSES: &[&str] = &[
    "ArrayDeque",
    "ArrayList",
    "Character",
    "CharRange",
    "Class",
    "ClosedRange",
    "HashMap",
    "HashSet",
    "IndexedValue",
    "IntProgression",
    "IntRange",
    "Integer",
    "LinkedHashMap",
    "LinkedHashSet",
    "LongRange",
    "MatchGroup",
    "MatchResult",
    "Math",
    "Module",
    "Nothing",
    "Package",
    "Process",
    "ProcessBuilder",
    "Regex",
    "RegexOption",
    "Runtime",
    "StackTraceElement",
    "StringBuffer",
    "StringBuilder",
    "System",
];

/// Whether `name` is a class every Kotlin file names without an import,
/// one of [`kotlin_default_type`] or not.
pub fn kotlin_default_class(name: &str) -> bool {
    kotlin_default_type(name) || KOTLIN_DEFAULT_CLASSES.contains(&name)
}

/// Whether `language` makes `name` (a type or annotation, its last
/// segment) visible in every file without an import: [`IMPLICIT_IMPORTS`].
pub fn implicitly_imported(language: &str, name: &str) -> bool {
    IMPLICIT_IMPORTS
        .iter()
        .any(|(l, names)| *l == language && names.contains(&name))
}

/// The attributes, annotations and decorators a language itself defines
/// (its compiler, runtime or standard library), by language: never a
/// framework's. A consumer reading attributes as framework evidence skips
/// these (`is_language_marker`). Compared by the attribute's name with its
/// sigil, brackets and arguments stripped; a qualified name counts only
/// under the qualifier the language puts it in (`java.lang.Override`,
/// `typing.override`), and the keyword markers plugins add themselves
/// (`override`, `abstract`, `virtual`, `attrs::with_override_marker`) count
/// in every language. A dead-code `OVERRIDE_MARKERS` spelling is a subset.
pub const LANGUAGE_MARKERS: &[(&str, &[&str], &[&str])] = &[
    // (language, names, qualifiers a qualified spelling may carry)
    (
        "java",
        &[
            "Override",
            "Deprecated",
            "SuppressWarnings",
            "SafeVarargs",
            "FunctionalInterface",
        ],
        &["java.lang"],
    ),
    (
        "kotlin",
        &[
            "Deprecated",
            "Suppress",
            "Override",
            "JvmStatic",
            "JvmOverloads",
            "JvmName",
            "JvmField",
            "JvmDefault",
            "Throws",
            "Synchronized",
            "Volatile",
            "Transient",
            "Strictfp",
            "PublishedApi",
            "OptIn",
            "RequiresOptIn",
            "DslMarker",
        ],
        &["kotlin", "kotlin.jvm", "java.lang"],
    ),
    (
        "csharp",
        &[
            "Obsolete",
            "Serializable",
            "NonSerialized",
            "Flags",
            "Conditional",
            "CallerMemberName",
            "CallerFilePath",
            "CallerLineNumber",
            "MethodImpl",
            "DebuggerStepThrough",
            "DebuggerHidden",
            "DebuggerDisplay",
            "DebuggerNonUserCode",
            "ThreadStatic",
            "AttributeUsage",
            "CLSCompliant",
            "SuppressMessage",
            "ExcludeFromCodeCoverage",
            "Pure",
            "AllowNull",
            "DisallowNull",
            "MaybeNull",
            "NotNull",
            "NotNullWhen",
            "MaybeNullWhen",
            "MemberNotNull",
            "DoesNotReturn",
            "SkipLocalsInit",
            "ModuleInitializer",
        ],
        &["System"],
    ),
    (
        "php",
        &[
            "Override",
            "Deprecated",
            "ReturnTypeWillChange",
            "AllowDynamicProperties",
            "SensitiveParameter",
            "Attribute",
        ],
        &[],
    ),
    (
        "python",
        &[
            "staticmethod",
            "classmethod",
            "property",
            "abstractmethod",
            "overload",
            "override",
            "final",
            "dataclass",
            "total_ordering",
            "wraps",
            "cached_property",
            "lru_cache",
            "cache",
            "singledispatch",
            "singledispatchmethod",
            "contextmanager",
            "asynccontextmanager",
        ],
        &[
            "abc",
            "typing",
            "typing_extensions",
            "dataclasses",
            "functools",
            "contextlib",
        ],
    ),
    (
        "rust",
        &[
            "allow",
            "warn",
            "deny",
            "forbid",
            "expect",
            "deprecated",
            "must_use",
            "inline",
            "cold",
            "derive",
            "cfg",
            "cfg_attr",
            "doc",
            "repr",
            "non_exhaustive",
            "track_caller",
            "automatically_derived",
            "macro_export",
            "macro_use",
            "path",
            "diagnostic",
        ],
        // Tool attributes (`#[rustfmt::skip]`, `#[clippy::…]`).
        &["rustfmt", "clippy", "diagnostic"],
    ),
    (
        "cpp",
        &[
            "nodiscard",
            "maybe_unused",
            "deprecated",
            "noreturn",
            "likely",
            "unlikely",
            "fallthrough",
            "no_unique_address",
            "carries_dependency",
            "assume",
        ],
        // Vendor attribute namespaces (`[[gnu::always_inline]]`).
        &["gnu", "clang", "msvc"],
    ),
    (
        "apex",
        &["Deprecated", "SuppressWarnings", "TestVisible"],
        &[],
    ),
    (
        "dart",
        &["override", "deprecated", "Deprecated", "pragma"],
        &[],
    ),
    (
        "scala",
        &[
            "deprecated",
            "tailrec",
            "inline",
            "throws",
            "varargs",
            "unchecked",
        ],
        &["scala", "scala.annotation"],
    ),
    (
        "groovy",
        &[
            "Override",
            "Deprecated",
            "SuppressWarnings",
            "CompileStatic",
            "TypeChecked",
        ],
        &["java.lang", "groovy.transform"],
    ),
];

/// Annotations libraries put on methods that say something about the
/// method to a reader, a checker or the compiler (nullness, thread
/// safety, API status, generated code, meta-annotations), never a
/// framework's mark of a method it calls. Compared by simple name. The
/// dead-code pass skips these when it looks for a detected framework's
/// unrecognised annotation (`Evidence::UnrecognisedFrameworkAnnotation`).
pub const INERT_ANNOTATIONS: &[&str] = &[
    "Nullable",
    "NonNull",
    "Nonnull",
    "NotNull",
    "CheckForNull",
    "ParametersAreNonnullByDefault",
    "NullMarked",
    "NullUnmarked",
    "Generated",
    "VisibleForTesting",
    "Beta",
    "GuardedBy",
    "ThreadSafe",
    "NotThreadSafe",
    "Immutable",
    "CheckReturnValue",
    "CanIgnoreReturnValue",
    "MustBeClosed",
    "Contract",
    "Documented",
    "Inherited",
    "Retention",
    "Target",
    "Repeatable",
    "SneakyThrows",
    "Synchronized",
];

/// .NET base class library attributes that a file opening an outside
/// namespace may still write bare: interop, platform and compiler
/// metadata the runtime or the compiler reads, never a framework's mark
/// of a method it calls. Compared by simple name, with or without the
/// `Attribute` suffix; skipped like [`INERT_ANNOTATIONS`].
pub const CSHARP_PLATFORM_ATTRIBUTES: &[&str] = &[
    "DllImport",
    "DefaultDllImportSearchPaths",
    // C#/WinRT's trimming hint for a cast.
    "DynamicWindowsRuntimeCast",
    "DynamicDependency",
    "GeneratedRegex",
    "LibraryImport",
    "UnmanagedCallersOnly",
    "UnmanagedFunctionPointer",
    "PreserveSig",
    "MarshalAs",
    "ComImport",
    "ComVisible",
    "Guid",
    "InterfaceType",
    "DispId",
    "SuppressUnmanagedCodeSecurity",
    "SecurityCritical",
    "SecuritySafeCritical",
    "MethodImpl",
    "SupportedOSPlatform",
    "UnsupportedOSPlatform",
    "ReliabilityContract",
    "NotNullIfNotNull",
    "NotNullWhen",
    "MaybeNullWhen",
    "MemberNotNull",
    "MemberNotNullWhen",
    "DoesNotReturn",
    "DoesNotReturnIf",
    "DynamicallyAccessedMembers",
    "RequiresUnreferencedCode",
    "RequiresDynamicCode",
    "UnconditionalSuppressMessage",
    "SuppressMessage",
    "ExcludeFromCodeCoverage",
    "Pure",
    "EditorBrowsable",
    "DebuggerNonUserCode",
    "SkipLocalsInit",
    "ModuleInitializer",
    "AsyncStateMachine",
    "IteratorStateMachine",
    "Description",
    "DisplayName",
    "Browsable",
    "Category",
    "DefaultValue",
];

/// Keyword markers plugins record as attributes in every language: the
/// `override` modifier, `abstract` bodiless members, C++ `virtual` and
/// `friend`.
const KEYWORD_MARKERS: &[&str] = &["override", "abstract", "virtual", "friend"];

/// Whether an attribute recorded on a callable of `language` is one of
/// the language's own markers ([`LANGUAGE_MARKERS`]) rather than a
/// framework's or a library's. Reads the attribute as stored (verbatim:
/// `@Override`, `#[\Override]`, `[Obsolete("x")]`, `#[cfg(test)]`,
/// `@functools.wraps(f)`, `[[nodiscard]]`, `@name.setter`); a C# list
/// (`[Serializable, Obsolete]`) is a marker only when every entry is.
pub fn is_language_marker(language: &str, attribute: &str) -> bool {
    let a = attribute.trim();
    if KEYWORD_MARKERS.contains(&a) {
        return true;
    }
    let lang = match language {
        "typescript" | "javascript" => return false,
        "c" | "objc" => "cpp",
        l => l,
    };
    let Some((_, names, quals)) = LANGUAGE_MARKERS.iter().find(|(l, _, _)| *l == lang)
    else {
        return false;
    };
    let inner = a
        .trim_start_matches('@')
        .trim_start_matches("#!")
        .trim_start_matches('#')
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    let entries: Vec<&str> = if lang == "csharp" {
        split_top_level_commas(inner)
    } else {
        vec![inner]
    };
    !entries.is_empty()
        && entries.iter().all(|e| {
            // `Obsolete("x")`, `cfg(test)`, `wraps(f)`: the name only.
            let name = e.split('(').next().unwrap_or("").trim();
            let name = name.strip_prefix('\\').unwrap_or(name);
            let (qual, last) = match name.rfind(['.', ':', '\\']) {
                Some(i) => (name[..i].trim_end_matches([':', '.', '\\']), &name[i + 1..]),
                None => ("", name),
            };
            let last = if lang == "csharp" {
                last.strip_suffix("Attribute").unwrap_or(last)
            } else {
                last
            };
            // Python's property accessors: `@name.setter`.
            if lang == "python"
                && matches!(last, "setter" | "getter" | "deleter")
                && !qual.is_empty()
                && !qual.contains('.')
            {
                return true;
            }
            if qual.is_empty() {
                return names.contains(&last);
            }
            // Tool and vendor namespaces mark whatever they hold.
            if matches!(lang, "rust" | "cpp") {
                return quals.contains(&qual);
            }
            let qual_ok = quals.iter().any(|q| {
                qual == *q
                    || (lang == "csharp"
                        && qual.strip_prefix(q).is_some_and(|r| r.starts_with('.')))
            });
            qual_ok && names.contains(&last)
        })
}

/// Split `s` on the commas outside any brackets or quotes.
pub fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    let mut in_str = false;
    for (i, ch) in s.char_indices() {
        match ch {
            '"' => in_str = !in_str,
            '(' | '[' | '{' if !in_str => depth += 1,
            ')' | ']' | '}' if !in_str => depth -= 1,
            ',' if depth == 0 && !in_str => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out.retain(|e| !e.is_empty());
    out
}

/// Rust `Result` / `Option` adapter methods whose names a workspace type
/// may also declare (a `Stats::ok`). A call of one through a receiver
/// the resolver could not type — overwhelmingly a chain, `s.parse().ok()`
/// — is the standard adapter, never fanned out by name. Kept out of the
/// general name list (`stdlib/rust.txt`) because that list also screens
/// bare calls, and a crate's own `err!` macro is a bare call.
pub const RUST_UNTYPED_ADAPTER_METHODS: &[&str] = &["ok", "err", "as_deref"];

/// Methods of PHP's own classes (`Throwable`, `DateTimeInterface`, `PDO`),
/// of the test doubles PHPUnit and Mockery build, and the verbs nearly
/// every collection, repository and request class answers. A call of one through a receiver
/// the resolver could not type is never bound to a lone in-tree method of
/// that name. Lowercase.
pub const PHP_UNTYPED_BUILTIN_METHODS: &[&str] = &[
    "getmessage",
    "getcode",
    "getprevious",
    "getfile",
    "getline",
    "gettrace",
    "gettraceasstring",
    "format",
    "modify",
    "gettimestamp",
    "fetch",
    "fetchall",
    "fetchcolumn",
    "execute",
    "current",
    "next",
    "valid",
    "rewind",
    "count",
    "method",
    "expects",
    "with",
    "willreturn",
    "shouldreceive",
    "shouldhavereceived",
    "shouldnotreceive",
    "andreturn",
    // Collections, repositories, requests.
    "add",
    "all",
    "clear",
    "each",
    "exists",
    "filter",
    "find",
    "first",
    "get",
    "getitems",
    "getquery",
    "has",
    "is",
    "isempty",
    "keys",
    "last",
    "map",
    "merge",
    "pop",
    "push",
    "random",
    "remove",
    "set",
    "toarray",
    "values",
];

/// Methods that hand back an element of a container or a stream rather
/// than an object of the receiver's own library (`q.get()`, `it.next()`,
/// `rows.first()`). The `--externals` pass follows a receiver back
/// through a call's result only when the call is not one of these: the
/// element is whatever the program put there.
pub const RECEIVER_ELEMENT_ACCESSORS: &[&str] = &[
    "get",
    "get_nowait",
    "getOrDefault",
    "get_or_default",
    "pop",
    "popleft",
    "popitem",
    "peek",
    "poll",
    "take",
    "next",
    "first",
    "last",
    "find",
    "remove",
    "shift",
    "dequeue",
    "recv",
    "receive",
    "item",
    "items",
    "value",
    "values",
    "keys",
    "iter",
    "into_iter",
    "iterator",
    "stream",
    "collect",
    "toList",
    "to_list",
    "toArray",
    "to_vec",
    "asList",
    "elementAt",
    "at",
    "current",
    "element",
    "result",
    "join",
    "wait",
    "read",
    "load",
    "loads",
    "fetchone",
    "fetchall",
    "fetchmany",
    "all",
    "tolist",
    "to_dict",
    "todict",
    "dict",
    "model_dump",
    "asdict",
    "decode",
    "encode",
    "split",
    "splitlines",
    "strip",
    "lower",
    "upper",
    "format",
    "getvalue",
    "readline",
    "readlines",
    "readAll",
    "read_all",
    "bytes",
    "string",
    "toString",
    "to_string",
    "toJSON",
    "to_json",
    "unwrap",
    "expect",
    "clone",
    "copy",
    "deref",
    "borrow",
    "lock",
    "into",
    "as_ref",
    "as_mut",
    // A hash's digest is bytes or a string, not the hash.
    "digest",
    "hexdigest",
];

/// Methods a language gives every value, or every value of a kind a
/// library can hand back (a promise, a string, a number), whatever
/// library made it: a JavaScript promise's `then`, a string's
/// `toUpperCase`, Kotlin's scope functions, Java's final `getClass`.
/// Per language, because the same name is a library's own method
/// elsewhere (Mockito's and Brigadier's `then`, actix's `run`, pandas'
/// `apply`), and never a method a library class overrides (`toString`
/// of a `UUID` is `java.util`'s). The `--externals` pass never names a
/// receiver's library for one of these, nor follows a value through one.
pub const RECEIVER_UNIVERSAL_METHODS: &[(&str, &[&str])] = &[
    ("javascript", JS_UNIVERSAL_METHODS),
    ("typescript", JS_UNIVERSAL_METHODS),
    (
        "kotlin",
        &[
            "let",
            "run",
            "apply",
            "also",
            "takeIf",
            "takeUnless",
            "use",
            "javaClass",
        ],
    ),
    ("java", &["getClass"]),
    ("groovy", &["getClass", "with", "tap"]),
    ("scala", &["getClass"]),
    (
        "python",
        &[
            "__str__",
            "__repr__",
            "__enter__",
            "__exit__",
            "__aenter__",
            "__aexit__",
        ],
    ),
    (
        "rust",
        &[
            "to_owned",
            "fmt",
            // `Option`/`Result` methods: std's, on whatever a library
            // call returned.
            "unwrap",
            "expect",
            "unwrap_or",
            "unwrap_or_else",
            "unwrap_or_default",
            "map_err",
            "ok_or",
            "ok_or_else",
            "is_some",
            "is_none",
            "is_ok",
            "is_err",
        ],
    ),
];

/// Methods of `RECEIVER_UNIVERSAL_METHODS` that hand back the value they
/// ran on (Kotlin's `also`/`apply`/`takeIf`/`takeUnless`, Groovy's
/// `tap`) or the value it wrapped (Rust's `unwrap`): a chain through one
/// is still on that value, so `File(p).apply { mkdirs() }.toPath()` is
/// `java.io`'s `toPath`.
pub const RECEIVER_PASSTHROUGH_METHODS: &[(&str, &[&str])] = &[
    ("kotlin", &["also", "apply", "takeIf", "takeUnless"]),
    ("groovy", &["tap"]),
    // The value a library call wrapped in an `Option`/`Result`:
    // `reqwest::get(u).unwrap().text()` is reqwest's `text`.
    (
        "rust",
        &[
            "unwrap",
            "expect",
            "unwrap_or",
            "unwrap_or_else",
            "unwrap_or_default",
            "map_err",
            "ok_or",
            "ok_or_else",
        ],
    ),
];

/// Whether `name` is one of `RECEIVER_PASSTHROUGH_METHODS` in `lang`.
pub fn is_receiver_passthrough_method(lang: &str, name: &str) -> bool {
    RECEIVER_PASSTHROUGH_METHODS
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&name))
}

/// Methods every JVM object has and any class may override. Called on a
/// value the `--externals` pass followed through a member or a call
/// (`xmlr.getLocalName().equals("x")`, `info.label.toString()`), they are
/// never named after the receiver's library: that value may be a `String`
/// or another library's object. On a declared or constructed value
/// (`path.toString()`, `this.items.equals(o)`) they are.
pub const RECEIVER_OBJECT_METHODS: &[(&str, &[&str])] = &[
    ("java", JVM_OBJECT_METHODS),
    ("kotlin", JVM_OBJECT_METHODS),
    ("scala", JVM_OBJECT_METHODS),
    ("groovy", JVM_OBJECT_METHODS),
];

const JVM_OBJECT_METHODS: &[&str] = &["equals", "hashCode", "toString", "compareTo"];

/// Whether `name` is one of `RECEIVER_OBJECT_METHODS` in `lang`.
pub fn is_receiver_object_method(lang: &str, name: &str) -> bool {
    RECEIVER_OBJECT_METHODS
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&name))
}

/// JavaScript's promise methods and the string and number methods a
/// library's value reaches only once it has become one.
const JS_UNIVERSAL_METHODS: &[&str] = &[
    "then",
    "catch",
    "finally",
    "toUpperCase",
    "toLowerCase",
    "toLocaleUpperCase",
    "toLocaleLowerCase",
    "trimStart",
    "trimEnd",
    "padStart",
    "padEnd",
    "charAt",
    "charCodeAt",
    "codePointAt",
    "substring",
    "substr",
    "toFixed",
    "toPrecision",
    "localeCompare",
    "startsWith",
    "endsWith",
];

/// Calls whose result is plain data in every library that offers them
/// (a hash's `digest`, `toString`, `decode`, a model's `to_dict`): a chain
/// written through one (`h.digest("hex").padStart(8)`) has left the
/// library of its head. Narrower than `RECEIVER_ELEMENT_ACCESSORS`, whose
/// `get`, `first` or `find` are a fluent API's own verbs as often
/// (`request(app).get(u).expect(200)`).
pub const RECEIVER_PLAIN_DATA_METHODS: &[&str] = &[
    "digest",
    "hexdigest",
    "toString",
    "to_string",
    "toJSON",
    "to_json",
    "decode",
    "encode",
    "getvalue",
    "splitlines",
    "tolist",
    "to_dict",
    "todict",
    "model_dump",
    "asdict",
];

/// Whether `name` is one of `RECEIVER_UNIVERSAL_METHODS` in `lang`.
pub fn is_receiver_universal_method(lang: &str, name: &str) -> bool {
    RECEIVER_UNIVERSAL_METHODS
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&name))
}

/// Functions a module offers that return plain data (`json.loads(s)`,
/// `yaml.safe_load(f)`, `os.getenv(k)`): a value one of them returned is
/// not an object of that module.
pub const RECEIVER_DATA_FUNCTIONS: &[&str] = &[
    "load",
    "loads",
    "safe_load",
    "full_load",
    "load_all",
    "dump",
    "dumps",
    "read",
    "decode",
    "encode",
    "literal_eval",
    "getenv",
    "parse_args",
    "readFileSync",
    "readFile",
    "parse",
    "stringify",
];

/// Member names that hold the program's own data rather than an object
/// of the library that returned it (`resp.data`, `req.body`, `r.json`).
/// The `--externals` pass follows a member chain off a library value only
/// through other members.
pub const RECEIVER_PAYLOAD_MEMBERS: &[&str] = &[
    "data", "body", "json", "text", "content", "payload", "result", "results", "items",
    "value", "values", "params", "query", "args", "kwargs", "form", "files", "cookies",
    "state", "user", "session", "extra", "meta", "metadata", "props", "attrs", "fields",
    "rows", "row", "records", "record", "message", "error", "errors", "status", "locals",
    "globals", "context", "ctx", "env", "config", "settings", "options", "opts", "store",
    "cache", "registry", "parent", "children", "target", "source", "detail", "details",
    // Scala's converters: a Java value seen as a Scala collection.
    "asScala", "asJava",
];

/// Functions a library exports that return one of its own objects, by
/// `(language, library, names)`: a function taken out of a library by name
/// (`from sqlalchemy import create_engine`) is otherwise not followed by
/// the `--externals` pass, since such a function may return the
/// program's own value (`verify(mock)`, `deepcopy(x)`). PEP 249 makes a
/// DB-API module's `connect()` return its `Connection`; SQLAlchemy's
/// engine factories return an `Engine`/`AsyncEngine`; asyncpg's
/// `create_pool()` a `Pool`.
pub const RECEIVER_FACTORY_FUNCTIONS: &[(&str, &str, &[&str])] = &[
    (
        "python",
        "sqlalchemy",
        &[
            "create_engine",
            "create_async_engine",
            "engine_from_config",
            "async_engine_from_config",
        ],
    ),
    ("python", "sqlite3", &["connect"]),
    ("python", "psycopg2", &["connect"]),
    ("python", "psycopg", &["connect"]),
    ("python", "pymysql", &["connect"]),
    ("python", "MySQLdb", &["connect"]),
    ("python", "duckdb", &["connect"]),
    ("python", "aiosqlite", &["connect"]),
    ("python", "asyncpg", &["connect", "create_pool"]),
];

/// Methods of a library's objects that return another object of that
/// library although their name is one of `RECEIVER_PAYLOAD_MEMBERS`, by
/// `(language, library, names)`. Called on a value the `--externals` pass
/// follows, a payload-named method is read as handing back data
/// (`resp.json()`, `req.query`); these are not: SQLAlchemy's
/// `Session.query(…)` returns a `Query`, so `db.query(T).filter(c).all()`
/// stays SQLAlchemy's. Only when the receiver is already that library's.
///
/// The Java rows also say which members keep `toString`, `equals`,
/// `hashCode` and `compareTo` the library's: a getter elsewhere may hand
/// back a `String`, `Path.getParent()` never does. Spring's
/// `UriComponents.encode()` returns a `UriComponents`; `build()` is left
/// out, since `build(Object...)` returns a `java.net.URI`.
pub const RECEIVER_LIBRARY_OBJECT_METHODS: &[(&str, &str, &[&str])] = &[
    ("python", "sqlalchemy", &["query"]),
    ("java", "org.springframework.web.util", &["encode"]),
    (
        "java",
        "java.nio.file",
        &[
            "getParent",
            "getRoot",
            "getFileName",
            "resolve",
            "resolveSibling",
            "relativize",
            "normalize",
            "toAbsolutePath",
            "toRealPath",
            "subpath",
        ],
    ),
    (
        "java",
        "java.io",
        &["getParentFile", "getAbsoluteFile", "getCanonicalFile"],
    ),
    (
        "java",
        "java.math",
        &[
            "abs",
            "add",
            "divide",
            "mod",
            "movePointLeft",
            "movePointRight",
            "multiply",
            "negate",
            "pow",
            "remainder",
            "round",
            "setScale",
            "stripTrailingZeros",
            "subtract",
        ],
    ),
    ("java", "java.net", &["toURI", "toURL"]),
    (
        "java",
        "java.time",
        &[
            "atStartOfDay",
            "atZone",
            "minus",
            "minusDays",
            "minusHours",
            "minusMinutes",
            "minusMonths",
            "minusSeconds",
            "minusWeeks",
            "minusYears",
            "plus",
            "plusDays",
            "plusHours",
            "plusMinutes",
            "plusMonths",
            "plusSeconds",
            "plusWeeks",
            "plusYears",
            "toInstant",
            "toLocalDate",
            "toLocalDateTime",
            "toLocalTime",
            "truncatedTo",
        ],
    ),
];

/// Whether `name`, called on a value of `module` (a module or package of
/// `library`) in `lang`, returns another of that library's objects
/// (`RECEIVER_LIBRARY_OBJECT_METHODS`). A row names a library, or one
/// package of it.
pub fn is_receiver_library_object_method(
    lang: &str,
    library: &str,
    module: &str,
    name: &str,
) -> bool {
    RECEIVER_LIBRARY_OBJECT_METHODS
        .iter()
        .any(|(l, lib, names)| {
            *l == lang
                && names.contains(&name)
                && (*lib == library
                    || module.strip_prefix(lib).is_some_and(|r| r.starts_with('.')))
        })
}

/// Methods of one type of a library whose result is that library's own
/// object although the name is one of `RECEIVER_ELEMENT_ACCESSORS`, by
/// `(language, library, types, methods)`: `requests.Session.get` returns a
/// `Response`, while `get` on another `requests` value (`r.headers.get`)
/// returns a string. A type is matched as the value was made or declared
/// (`requests.Session()`, `requests.session()`, `s: Session`).
pub const RECEIVER_TYPED_METHODS: &[(&str, &str, &[&str], &[&str])] = &[
    ("python", "requests", &["Session", "session"], &["get"]),
    ("python", "httpx", &["Client", "AsyncClient"], &["get"]),
    ("python", "aiohttp", &["ClientSession"], &["get"]),
    ("java", "java.nio", &["Paths"], &["get"]),
];

/// Whether `method` of a `ty` of `library` returns the library's own
/// object (`RECEIVER_TYPED_METHODS`).
pub fn is_receiver_typed_method(
    lang: &str,
    library: &str,
    ty: &str,
    method: &str,
) -> bool {
    RECEIVER_TYPED_METHODS
        .iter()
        .any(|(l, lib, types, methods)| {
            *l == lang
                && *lib == library
                && types.contains(&ty)
                && methods.contains(&method)
        })
}

/// JavaScript promise libraries whose promises carry their own `then`,
/// `catch` and `finally`, by `(library, calls that return no promise)`: a
/// call of the library, or of a method of one of its promises, returns a
/// promise of the library's own unless it is one of those.
const JS_PROMISE_LIBRARIES: &[(&str, &[&str])] = &[
    (
        "bluebird",
        &[
            "promisify",
            "promisifyAll",
            "method",
            "defer",
            "pending",
            "value",
            "reason",
            "inspect",
            "isFulfilled",
            "isRejected",
            "isPending",
            "isCancelled",
            "is",
            "noConflict",
            "getNewLibraryCopy",
            "config",
            "done",
            "cancel",
            "toString",
            "toJSON",
        ],
    ),
    (
        "q",
        &[
            "denodeify",
            "nfbind",
            "nbind",
            "fbind",
            "async",
            "promised",
            "defer",
            "inspect",
            "isPromise",
            "isPromiseAlike",
            "isFulfilled",
            "isRejected",
            "isPending",
            "getUnhandledReasons",
            "noConflict",
            "done",
            "nextTick",
            "makeNodeResolver",
            "toString",
        ],
    ),
];

/// The promise methods a `JS_PROMISE_LIBRARIES` library defines itself.
pub fn is_js_promise_method(name: &str) -> bool {
    matches!(name, "then" | "catch" | "finally")
}

/// Whether calling `callee` (a function of `library`, or a method of one
/// of its promises) returns a promise of `library`'s own
/// (`JS_PROMISE_LIBRARIES`).
pub fn returns_js_library_promise(library: &str, callee: &str) -> bool {
    JS_PROMISE_LIBRARIES
        .iter()
        .any(|(lib, other)| *lib == library && !other.contains(&callee))
}

/// Whether `library` is one of `JS_PROMISE_LIBRARIES`.
pub fn is_js_promise_library(library: &str) -> bool {
    JS_PROMISE_LIBRARIES.iter().any(|(lib, _)| *lib == library)
}

/// More of `RECEIVER_ELEMENT_ACCESSORS`, by library: methods whose result
/// is what the program put in the container, or a string.
const RECEIVER_LIBRARY_ELEMENT_ACCESSORS: &[(&str, &str, &[&str])] = &[
    (
        "python",
        "re",
        &[
            "group",
            "groups",
            "groupdict",
            "findall",
            "split",
            "sub",
            "expand",
        ],
    ),
    (
        "java",
        "java.util",
        &[
            "getFirst",
            "getLast",
            "removeFirst",
            "removeLast",
            "pollFirst",
            "pollLast",
            "peekFirst",
            "peekLast",
            "takeFirst",
            "takeLast",
            "firstElement",
            "lastElement",
            "nextElement",
            "previous",
            "push",
            "put",
            "putIfAbsent",
            "computeIfAbsent",
            "computeIfPresent",
            "compute",
            "merge",
            "replace",
            "getKey",
            "getValue",
            "setValue",
            "firstKey",
            "lastKey",
            "ceiling",
            "floor",
            "higher",
            "ceilingKey",
            "floorKey",
            "higherKey",
            "lowerKey",
            "orElse",
            "orElseGet",
            "orElseThrow",
            "getNow",
            "resultNow",
            "reduce",
            "getProperty",
            "setProperty",
            "getString",
            "getObject",
            "group",
            "nextLine",
            "nextToken",
        ],
    ),
];

/// Whether `name` of a value of `library` hands back an element
/// (`RECEIVER_LIBRARY_ELEMENT_ACCESSORS`).
pub fn is_library_element_accessor(lang: &str, library: &str, name: &str) -> bool {
    RECEIVER_LIBRARY_ELEMENT_ACCESSORS
        .iter()
        .any(|(l, lib, names)| *l == lang && *lib == library && names.contains(&name))
}

/// Methods every object of `lang` has, whichever class it extends: Java's
/// `Object`. A class that extends a library's and calls one of them
/// inherits it from the language.
pub fn is_root_object_method(lang: &str, name: &str) -> bool {
    lang == "java"
        && (JVM_OBJECT_METHODS[..3].contains(&name)
            || matches!(
                name,
                "getClass" | "notify" | "notifyAll" | "wait" | "clone" | "finalize"
            ))
}

/// Names a library exports for annotations that say nothing of the class a
/// value has: `Any` may be anything, `Self` is the class around it, a
/// `TypedDict` is a `dict`, and SQLAlchemy's `Mapped[str]` reads as a
/// `str`.
const RECEIVER_OPAQUE_TYPES: &[(&str, &[&str], &[&str])] = &[
    (
        "python",
        &["typing", "typing_extensions"],
        &[
            "Any",
            "Self",
            "ClassVar",
            "Final",
            "Annotated",
            "Literal",
            "LiteralString",
            "TypeVar",
            "Type",
            "Callable",
            "Union",
            "Optional",
            "Required",
            "NotRequired",
            "NoReturn",
            "Never",
            "TypedDict",
        ],
    ),
    (
        "python",
        &["sqlalchemy"],
        &["Mapped", "DynamicMapped", "WriteOnlyMapped"],
    ),
];

/// Whether `ty` of `library` is one of `RECEIVER_OPAQUE_TYPES`.
pub fn is_receiver_opaque_type(lang: &str, library: &str, ty: &str) -> bool {
    RECEIVER_OPAQUE_TYPES.iter().any(|(l, libs, types)| {
        *l == lang && libs.contains(&library) && types.contains(&ty)
    })
}

/// Python: a field declaration whose attribute, read on an object, is the
/// library's own relation manager (Django's `ManyToManyField`).
pub fn is_python_relation_field(callee: &str) -> bool {
    callee.ends_with("ManyToManyField")
}

/// Python: calls that declare a field of the class whose body holds them
/// (`x = field(default_factory=list)`, `attr.ib()`, `Field(…)`,
/// `Column(…)`): an object's attribute of that name is a plain value,
/// never the declaration.
pub fn is_python_field_declaration(callee: &str) -> bool {
    matches!(
        callee,
        "field" | "ib" | "attrib" | "mapped_column" | "relationship"
    ) || ["Field", "Column", "Property"]
        .iter()
        .any(|suffix| callee.ends_with(suffix))
}

static JAVA_PACKAGES: &str = include_str!("stdlib/java_packages.txt");

/// Whether the JDK package `package` declares the public type `name`;
/// `None` for a package `java_packages.txt` does not list.
pub fn java_package_declares(package: &str, name: &str) -> Option<bool> {
    use std::sync::OnceLock;
    static TABLE: OnceLock<
        std::collections::HashMap<&'static str, std::collections::HashSet<&'static str>>,
    > = OnceLock::new();
    TABLE
        .get_or_init(|| {
            JAVA_PACKAGES
                .lines()
                .filter(|l| !l.starts_with('#'))
                .filter_map(|l| {
                    let mut words = l.split_whitespace();
                    Some((words.next()?, words.collect()))
                })
                .collect()
        })
        .get(package)
        .map(|types| types.contains(name))
}

/// Whether the JVM member `name` of a library's object may hand out an object
/// of the program: what it put in, or one of a class it named.
pub fn hands_out_held(name: &str) -> bool {
    const ENDS: &[&str] = &[
        "all",
        "Argument",
        "At",
        "Attachment",
        "Bean",
        "Body",
        "build",
        "call",
        "Content",
        "Context",
        "create",
        "Data",
        "Delegate",
        "Element",
        "Entity",
        "Event",
        "execute",
        "Extension",
        "first",
        "Handler",
        "head",
        "Instance",
        "invoke",
        "Item",
        "join",
        "last",
        "Message",
        "Model",
        "next",
        "Null",
        "Object",
        "one",
        "Owner",
        "Parameter",
        "Payload",
        "peek",
        "pop",
        "poll",
        "Principal",
        "Proxy",
        "Request",
        "Response",
        "Result",
        "Root",
        "run",
        "single",
        "Source",
        "take",
        "Target",
        "User",
        "Value",
    ];
    if matches!(name, "get" | "orNull" | "apply") {
        return true;
    }
    ENDS.iter().any(|e| {
        name.ends_with(e)
            // `body` as `getBody`.
            || name.eq_ignore_ascii_case(e)
    })
}

/// The path of the class a Groovy file knows as `name` without an import,
/// `java.lang`'s aside.
pub fn groovy_default_import(name: &str) -> Option<String> {
    let package = match name {
        "BigDecimal" | "BigInteger" => "java.math",
        "Binding"
        | "Closure"
        | "EmptyRange"
        | "GString"
        | "GroovyClassLoader"
        | "GroovyObject"
        | "GroovyObjectSupport"
        | "GroovyRuntimeException"
        | "GroovyShell"
        | "IntRange"
        | "MetaClass"
        | "MetaMethod"
        | "MetaProperty"
        | "MissingMethodException"
        | "MissingPropertyException"
        | "ObjectRange"
        | "Range"
        | "Reference"
        | "Script"
        | "Tuple"
        | "Tuple1"
        | "Tuple2"
        | "Tuple3"
        | "Writable" => "groovy.lang",
        "BuilderSupport"
        | "ConfigObject"
        | "ConfigSlurper"
        | "Expando"
        | "FactoryBuilderSupport"
        | "GroovyScriptEngine"
        | "Node"
        | "NodeBuilder"
        | "NodeList"
        | "ObservableList"
        | "ObservableMap"
        | "Observable"
        | "ObservableSet" => "groovy.util",
        _ => ["java.util", "java.io", "java.net"]
            .into_iter()
            .find(|p| java_package_declares(p, name) == Some(true))?,
    };
    Some(format!("{package}.{name}"))
}

/// The JDK type a Java library's own type gives its type arguments like:
/// an `ImmutableList<T>` reads as a `List<T>`.
pub fn java_reads_as(path: &str) -> Option<&'static str> {
    Some(match path {
        "com.google.common.collect.ImmutableCollection" => "java.util.Collection",
        "com.google.common.collect.ImmutableList" => "java.util.List",
        "com.google.common.collect.ImmutableSet"
        | "com.google.common.collect.ImmutableSortedSet" => "java.util.Set",
        "com.google.common.collect.ImmutableMap"
        | "com.google.common.collect.ImmutableBiMap"
        | "com.google.common.collect.ImmutableSortedMap" => "java.util.Map",
        "com.google.inject.Provider"
        | "jakarta.inject.Provider"
        | "javax.inject.Provider" => "java.util.function.Supplier",
        _ => return None,
    })
}

/// Whether a static method of a Java library gives a value of the type of
/// its first argument, or of the class that argument names:
/// `verify(service).run()`, `mock(Service.class).run()`.
pub fn java_gives_first(path: &str, name: &str) -> bool {
    match path {
        "org.mockito.Mockito" | "org.mockito.BDDMockito" => {
            matches!(
                name,
                "any" | "eq" | "isA" | "mock" | "same" | "spy" | "verify"
            )
        }
        "org.mockito.ArgumentMatchers" => {
            matches!(name, "any" | "eq" | "isA" | "same")
        }
        "com.google.common.base.Preconditions" => name == "checkNotNull",
        _ => false,
    }
}

/// Whether a type overloads commonly take beside a functional interface is
/// a class, which no lambda is a value of.
pub fn java_takes_no_lambda(path: &str) -> bool {
    matches!(
        path,
        "groovy.lang.Closure" | "java.io.File" | "java.lang.Throwable"
    )
}

/// Java packages whose methods give only types they declare or that the
/// JDK does, whatever the arguments are.
pub const JAVA_OWN_RESULTS: &[&str] = &[
    "java.io.",
    "java.math.",
    "java.net.",
    "java.nio.",
    "java.text.",
    "java.time.",
    "java.util.regex.",
    "org.slf4j.",
];

/// Base types that give a class no method of their own to call, by
/// language: a class naming one inherits nothing through it (Python's
/// typing markers, Java's interfaces with no default method). The
/// `--externals` pass reads an inherited method's library past them.
const METHODLESS_BASES: &[(&str, &[&str])] = &[
    ("python", &["object", "ABC", "Generic", "Protocol"]),
    (
        "java",
        &[
            "Object",
            "Serializable",
            "Cloneable",
            "Comparable",
            "Runnable",
            "Callable",
            "AutoCloseable",
            "Closeable",
            "Flushable",
            "Externalizable",
            "EventListener",
            "RandomAccess",
        ],
    ),
];

/// Whether `base` is one of `METHODLESS_BASES` in `lang`.
pub fn is_methodless_base(lang: &str, base: &str) -> bool {
    METHODLESS_BASES
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&base))
}

/// Members (read, never called) of a library's values that hold another
/// object of that library, by `(language, library, names)`; `*` where
/// every member does (a mock's, a Chai assertion's). The `--externals`
/// pass stops a receiver at any other member of a library value:
/// `Path(p).stem` is a `str`, `c.Request` of a gin context an
/// `http.Request`. Not a database of return types: a row is added only
/// for a member many programs call through.
pub const RECEIVER_LIBRARY_MEMBERS: &[(&str, &str, &[&str])] = &[
    ("python", "unittest", &["*"]),
    ("python", "pytest_mock", &["*"]),
    ("python", "importlib", &["loader"]),
    ("python", "aiohttp", &["router"]),
    ("python", "asyncio", &["stdin", "stdout", "stderr"]),
    ("python", "requests", &["headers", "cookies"]),
    (
        "python",
        "httpx",
        &["headers", "cookies", "url", "request", "params"],
    ),
    (
        "python",
        "starlette",
        &["headers", "cookies", "url", "app", "query_params"],
    ),
    // `Request.app` is the `Litestar`, the rest `litestar.datastructures`.
    (
        "python",
        "litestar",
        &["app", "headers", "url", "query_params", "stores"],
    ),
    (
        "python",
        "django",
        &["objects", "session", "headers", "GET", "POST", "FILES"],
    ),
    ("python", "sqlalchemy", &["c", "columns", "url", "dialect"]),
    ("python", "dagster", &["log", "instance", "dagster_run"]),
    (
        "python",
        "temporalio",
        &["client", "workflow_service", "data_converter"],
    ),
    (
        "python",
        "discord",
        &[
            "response",
            "followup",
            "interaction",
            "channel",
            "guild",
            "message",
            "author",
            "user",
        ],
    ),
    ("python", "aiogram", &["message"]),
    ("python", "openpyxl", &["active"]),
    (
        "python",
        "hvac",
        &["auth", "secrets", "sys", "kv", "v1", "v2"],
    ),
    ("python", "twisted", &["transport"]),
    ("python", "tenacity", &["outcome"]),
    ("python", "janus", &["sync_q", "async_q"]),
    ("python", "locust", &["client"]),
    ("python", "aws_cdk", &["connections", "role"]),
    ("typescript", "aws-cdk-lib", &["connections", "role"]),
    ("python", "openai", OPENAI_RESOURCES),
    ("javascript", "openai", OPENAI_RESOURCES),
    ("typescript", "openai", OPENAI_RESOURCES),
    (
        "javascript",
        "axios",
        &["interceptors", "request", "response"],
    ),
    (
        "typescript",
        "axios",
        &["interceptors", "request", "response"],
    ),
    // A deferred's promise.
    ("javascript", "bluebird", &["promise"]),
    ("typescript", "bluebird", &["promise"]),
    ("javascript", "q", &["promise"]),
    ("typescript", "q", &["promise"]),
    ("javascript", "chai", &["*"]),
    ("typescript", "chai", &["*"]),
    ("javascript", "sinon", SINON_MEMBERS),
    ("typescript", "sinon", SINON_MEMBERS),
    ("javascript", "jscodeshift", &["jscodeshift"]),
    ("typescript", "jscodeshift", &["jscodeshift"]),
    ("javascript", "phaser", PHASER_MEMBERS),
    ("typescript", "phaser", PHASER_MEMBERS),
    ("javascript", "markdown-it", MARKDOWN_IT_MEMBERS),
    ("typescript", "markdown-it", MARKDOWN_IT_MEMBERS),
    ("javascript", "express", &["app"]),
    ("typescript", "express", &["app"]),
    ("typescript", "matrix-js-sdk", &["client", "currentState"]),
    ("typescript", "prosemirror-state", &["tr", "selection"]),
    (
        "typescript",
        "prosemirror-model",
        &["content", "type", "parent", "schema"],
    ),
    ("typescript", "@angular/forms", &["control", "root"]),
    ("typescript", "kysely", &["schema", "fn", "dynamic"]),
    ("go", "net/http", &["Header"]),
    ("go", "github.com/gin-gonic/gin", &["Writer"]),
    ("kotlin", "java.io", JAVA_FILE_MEMBERS),
    ("groovy", "java.io", JAVA_FILE_MEMBERS),
    (
        "kotlin",
        "com.google.gson",
        &["asJsonObject", "asJsonArray", "asJsonPrimitive"],
    ),
    (
        "kotlin",
        "android.content",
        &["applicationContext", "contentResolver"],
    ),
    ("groovy", "com.lesfurets.jenkins", &["helper"]),
];

/// A sandbox's `assert`, and the calls a spy recorded.
const SINON_MEMBERS: &[&str] =
    &["assert", "firstCall", "secondCall", "thirdCall", "lastCall"];

/// What a `Phaser.Scene` holds: its plugins and the game's managers.
const PHASER_MEMBERS: &[&str] = &[
    "add", "anims", "cameras", "events", "game", "input", "keyboard", "load", "main",
    "make", "physics", "scale", "scene", "sound", "textures", "time", "tweens",
];

/// A parser's chains, their rulers and the renderer.
const MARKDOWN_IT_MEMBERS: &[&str] = &["core", "block", "inline", "ruler", "renderer"];

/// The resource objects of an OpenAI client.
const OPENAI_RESOURCES: &[&str] = &[
    "chat",
    "completions",
    "responses",
    "embeddings",
    "audio",
    "transcriptions",
    "speech",
    "images",
    "models",
    "moderations",
    "beta",
    "assistants",
    "threads",
    "runs",
    "messages",
    "vector_stores",
    "vectorStores",
];

/// `java.io.File`'s getters read as properties that return a `File`.
const JAVA_FILE_MEMBERS: &[&str] = &["parentFile", "absoluteFile", "canonicalFile"];

/// Whether member `name` of a `library` value in `lang` holds another of
/// that library's objects (`RECEIVER_LIBRARY_MEMBERS`).
pub fn is_receiver_library_member(lang: &str, library: &str, name: &str) -> bool {
    RECEIVER_LIBRARY_MEMBERS.iter().any(|(l, lib, names)| {
        *l == lang && *lib == library && (names.contains(&name) || names == &["*"])
    })
}

/// Context managers whose `__enter__` (`__aenter__`) hands back an object
/// of the library that made them: a DB-API connection or cursor (PEP 249
/// objects enter as themselves), SQLAlchemy's `engine.begin()` and
/// `connect()` (a `Connection`), a session, an asyncpg or psycopg pool's
/// `acquire()`/`connection()`. The `--externals` pass reads `with E as x`
/// as `x` holding `E`'s library value only when `E`'s last call or
/// construction is one of these; any other context manager may enter as
/// something else entirely (`tempfile.TemporaryDirectory()` enters as a
/// `str`), so its target is left unread.
pub const RECEIVER_CONTEXT_MANAGERS: &[(&str, &[&str])] = &[(
    "python",
    &[
        "connect",
        "cursor",
        "begin",
        "begin_nested",
        "connection",
        "acquire",
        "Session",
        "AsyncSession",
    ],
)];

/// HTTP clients and requests that enter as an object of their own
/// library, by `(language, library, names)`: `requests.Session` and
/// `Response`, `httpx.Client` and `aiohttp.ClientSession` enter as
/// themselves, `httpx.stream(…)` and aiohttp's `session.get(…)` as the
/// response.
const RECEIVER_LIBRARY_CONTEXT_MANAGERS: &[(&str, &str, &[&str])] = &[
    (
        "python",
        "requests",
        &[
            "Session", "session", "get", "post", "put", "patch", "delete", "head",
            "options", "request",
        ],
    ),
    ("python", "httpx", &["Client", "AsyncClient", "stream"]),
    (
        "python",
        "aiohttp",
        &[
            "ClientSession",
            "get",
            "post",
            "put",
            "patch",
            "delete",
            "head",
            "options",
            "request",
            "ws_connect",
        ],
    ),
];

/// Whether `name`, called on `library` in `lang`, is one of
/// `RECEIVER_CONTEXT_MANAGERS` or `RECEIVER_LIBRARY_CONTEXT_MANAGERS`.
pub fn is_receiver_context_manager(lang: &str, library: &str, name: &str) -> bool {
    RECEIVER_CONTEXT_MANAGERS
        .iter()
        .any(|(l, names)| *l == lang && names.contains(&name))
        || RECEIVER_LIBRARY_CONTEXT_MANAGERS
            .iter()
            .any(|(l, lib, names)| *l == lang && *lib == library && names.contains(&name))
}

/// A binary operator a library type defines to return a value of that
/// same type (`Path.cwd() / "x"` is a `Path`; `Instant::now() + d` an
/// `Instant`). The `--externals` pass reads `x = a OP b` as holding the
/// library value `a` holds only through one of these, and only when `a`
/// is known to be such a value: a construction or declaration of one of
/// `types`, or one followed only through `same_type_members` (calls and
/// members of the type that return the type: `Path(p).parent`). An
/// operator on anything else, or one the table does not list for the
/// type, is never read: `a + b` on unknown values says nothing.
#[derive(Debug)]
pub struct TypePreservingOperator {
    pub lang: &'static str,
    /// The library the operand's value must come from, as the externals
    /// pass names it (`pathlib`, `std`, `java.nio`).
    pub library: &'static str,
    pub types: &'static [&'static str],
    /// Operators of one precedence level; every top-level operator of
    /// the expression must be one of them.
    pub operators: &'static [&'static str],
    pub same_type_members: &'static [&'static str],
    /// A name the file must import from a module starting with the
    /// second string, when the operator is an extension function rather
    /// than the type's own (Kotlin's `kotlin.io.path.div`).
    pub needs_import: Option<(&'static str, &'static str)>,
}

/// `TypePreservingOperator` rows. Other `--externals` binding languages
/// have no such operator on a library value the pass follows: JavaScript,
/// TypeScript, Go, Java, PHP and Lua cannot overload one for a library
/// type (Lua metatables are the library's own, unknown statically); C#,
/// Swift, Dart and Groovy define them only on platform types (`DateTime`,
/// `Date`, `Duration`) that no import binds, so the pass never holds
/// their values; Ruby's `Pathname#/` and `#+` apply to a `Pathname`,
/// which `require` binds to no name either; Scala's os-lib `os.Path / x`
/// occurs nowhere in the corpus.
pub const RECEIVER_TYPE_PRESERVING_OPERATORS: &[TypePreservingOperator] = &[
    // `PurePath.__truediv__` returns the same flavour of path.
    TypePreservingOperator {
        lang: "python",
        library: "pathlib",
        types: &[
            "Path",
            "PurePath",
            "PosixPath",
            "WindowsPath",
            "PurePosixPath",
            "PureWindowsPath",
        ],
        operators: &["/"],
        same_type_members: &[
            "cwd",
            "home",
            "parent",
            "resolve",
            "absolute",
            "expanduser",
            "with_name",
            "with_stem",
            "with_suffix",
            "with_segments",
            "joinpath",
            "relative_to",
            "readlink",
        ],
        needs_import: None,
    },
    // `impl Add<Duration> for Instant` (an `Instant - Instant` is a
    // `Duration`, so only `+`).
    TypePreservingOperator {
        lang: "rust",
        library: "std",
        types: &["Instant"],
        operators: &["+"],
        same_type_members: &["now"],
        needs_import: None,
    },
    // `SystemTime ± Duration`; two `SystemTime`s do not subtract.
    TypePreservingOperator {
        lang: "rust",
        library: "std",
        types: &["SystemTime"],
        operators: &["+", "-"],
        same_type_members: &["now"],
        needs_import: None,
    },
    TypePreservingOperator {
        lang: "rust",
        library: "std",
        types: &["Duration"],
        operators: &["+", "-"],
        same_type_members: &[
            "new",
            "from_secs",
            "from_millis",
            "from_micros",
            "from_nanos",
            "from_secs_f32",
            "from_secs_f64",
        ],
        needs_import: None,
    },
    // `operator fun Path.div(other: String): Path`, an extension the file
    // must import.
    TypePreservingOperator {
        lang: "kotlin",
        library: "java.nio",
        types: &["Path"],
        operators: &["/"],
        same_type_members: &[
            "of",
            "resolve",
            "resolveSibling",
            "normalize",
            "toAbsolutePath",
            "toRealPath",
            "relativize",
            "getParent",
            "parent",
            "getRoot",
            "root",
            "getFileName",
            "fileName",
        ],
        needs_import: Some(("div", "kotlin.io.path")),
    },
];

/// Objective-C functions that make a selector from a string
/// (`NSSelectorFromString(@"tap:")`): a literal argument names a method.
pub const OBJC_SELECTOR_FROM_STRING: &[&str] = &["NSSelectorFromString"];

/// Objective-C root classes (and the `NSObject` protocol): a class whose
/// superclasses end here inherits nothing a library calls by name.
pub const OBJC_ROOT_CLASSES: &[&str] = &["NSObject", "NSProxy"];

/// Objective-C macros that define a method of the `@implementation` they
/// sit in (`RCT_EXPORT_METHOD(sel:(T)a b:(U)c) { … }`, React Native's
/// bridge), with the index of the macro argument holding the selector.
/// The grammar cannot parse the invocation, so the plugin reads each one
/// as a method named by the selector's first keyword and tagged with the
/// macro's name.
pub const OBJC_METHOD_DEFINING_MACROS: &[(&str, usize)] = &[
    ("RCT_EXPORT_METHOD", 0),
    ("RCT_REMAP_METHOD", 1),
    ("RCT_EXPORT_BLOCKING_SYNCHRONOUS_METHOD", 0),
    ("RCT_REMAP_BLOCKING_SYNCHRONOUS_METHOD", 2),
    ("RCT_EXPORT_SYNCHRONOUS_TYPED_METHOD", 1),
];

/// Objective-C macros written as items of an `@implementation` that declare
/// no function (React Native's module and view-property exports). The
/// grammar cannot read them, so the parser sees blanks.
pub const OBJC_ITEM_MACROS: &[&str] = &[
    "RCT_EXPORT_MODULE",
    "RCT_EXPORT_MODULE_NO_LOAD",
    "RCT_EXPORT_PRE_REGISTERED_MODULE",
    "RCT_EXPORT_VIEW_PROPERTY",
    "RCT_REMAP_VIEW_PROPERTY",
    "RCT_EXPORT_SHADOW_PROPERTY",
    "RCT_REMAP_SHADOW_PROPERTY",
];

/// Objective-C messages that answer with the receiver, or a new instance of
/// its class, whatever the class.
pub const OBJC_SAME_TYPE_SELECTORS: &[&str] = &[
    "alloc",
    "allocWithZone:",
    "new",
    "self",
    "retain",
    "autorelease",
];

/// Whether the class message `[class selector]` of an Apple framework answers
/// with an instance of the class, its shared or default one.
pub fn objc_shared_instance(class: &str, selector: &str) -> bool {
    SHARED_INSTANCES.binary_search(&(class, selector)).is_ok()
}

const SHARED_INSTANCES: &[(&str, &str)] = &[
    ("NSApplication", "sharedApplication"),
    ("NSBundle", "mainBundle"),
    ("NSCalendar", "autoupdatingCurrentCalendar"),
    ("NSCalendar", "currentCalendar"),
    ("NSColorPanel", "sharedColorPanel"),
    ("NSDistributedNotificationCenter", "defaultCenter"),
    ("NSDocumentController", "sharedDocumentController"),
    ("NSFileManager", "defaultManager"),
    ("NSFontManager", "sharedFontManager"),
    ("NSFontPanel", "sharedFontPanel"),
    ("NSHTTPCookieStorage", "sharedHTTPCookieStorage"),
    ("NSLocale", "autoupdatingCurrentLocale"),
    ("NSLocale", "currentLocale"),
    ("NSNotificationCenter", "defaultCenter"),
    ("NSNotificationQueue", "defaultQueue"),
    ("NSOperationQueue", "currentQueue"),
    ("NSOperationQueue", "mainQueue"),
    ("NSPasteboard", "generalPasteboard"),
    ("NSProcessInfo", "processInfo"),
    ("NSRunLoop", "currentRunLoop"),
    ("NSRunLoop", "mainRunLoop"),
    ("NSScreen", "mainScreen"),
    ("NSSpellChecker", "sharedSpellChecker"),
    ("NSThread", "currentThread"),
    ("NSThread", "mainThread"),
    ("NSTimeZone", "defaultTimeZone"),
    ("NSTimeZone", "localTimeZone"),
    ("NSTimeZone", "systemTimeZone"),
    ("NSURLCache", "sharedURLCache"),
    ("NSURLCredentialStorage", "sharedCredentialStorage"),
    ("NSURLSession", "sharedSession"),
    ("NSURLSessionConfiguration", "defaultSessionConfiguration"),
    ("NSURLSessionConfiguration", "ephemeralSessionConfiguration"),
    ("NSUserDefaults", "standardUserDefaults"),
    ("NSUserNotificationCenter", "defaultUserNotificationCenter"),
    ("NSWorkspace", "sharedWorkspace"),
    ("UIApplication", "sharedApplication"),
    ("UIDevice", "currentDevice"),
    ("UIMenuController", "sharedMenuController"),
    ("UIPasteboard", "generalPasteboard"),
    ("UIScreen", "mainScreen"),
    ("UNUserNotificationCenter", "currentNotificationCenter"),
];

/// The Objective-C name of a class of an Apple framework that Swift calls
/// `swift`: `NSBundle` for `Bundle`.
pub fn objc_class_name(swift: &str) -> String {
    match swift {
        "Process" => "NSTask".to_string(),
        _ if UNPREFIXED_CLASSES.binary_search(&swift).is_ok() => format!("NS{swift}"),
        _ => swift.to_string(),
    }
}

/// Foundation's classes that Swift names without their `NS`.
const UNPREFIXED_CLASSES: &[&str] = &[
    "BlockOperation",
    "Bundle",
    "ByteCountFormatter",
    "CachedURLResponse",
    "DateComponentsFormatter",
    "DateFormatter",
    "DateIntervalFormatter",
    "Dimension",
    "DistributedNotificationCenter",
    "EnergyFormatter",
    "FileHandle",
    "FileManager",
    "FileWrapper",
    "Formatter",
    "HTTPCookie",
    "HTTPCookieStorage",
    "HTTPURLResponse",
    "Host",
    "ISO8601DateFormatter",
    "InputStream",
    "JSONSerialization",
    "LengthFormatter",
    "ListFormatter",
    "MassFormatter",
    "MeasurementFormatter",
    "MessagePort",
    "NetService",
    "NetServiceBrowser",
    "NotificationCenter",
    "NotificationQueue",
    "NumberFormatter",
    "Operation",
    "OperationQueue",
    "OutputStream",
    "PersonNameComponentsFormatter",
    "Pipe",
    "Port",
    "PortMessage",
    "ProcessInfo",
    "Progress",
    "PropertyListSerialization",
    "RelativeDateTimeFormatter",
    "RunLoop",
    "Scanner",
    "SocketPort",
    "Stream",
    "Thread",
    "Timer",
    "URLAuthenticationChallenge",
    "URLCache",
    "URLCredential",
    "URLCredentialStorage",
    "URLProtectionSpace",
    "URLProtocol",
    "URLResponse",
    "URLSession",
    "URLSessionConfiguration",
    "URLSessionDataTask",
    "URLSessionDownloadTask",
    "URLSessionStreamTask",
    "URLSessionTask",
    "URLSessionUploadTask",
    "URLSessionWebSocketTask",
    "UndoManager",
    "Unit",
    "UnitConverter",
    "UserDefaults",
    "ValueTransformer",
    "XMLDTD",
    "XMLDTDNode",
    "XMLDocument",
    "XMLElement",
    "XMLNode",
    "XMLParser",
];

/// Clojure forms whose first argument is a binding vector of
/// `pattern init` pairs (`(let [x (f)] …)`): each pattern binds a local
/// over the form, and each init is a value.
pub const CLOJURE_BINDING_FORMS: &[&str] = &[
    "let",
    "let*",
    "loop",
    "loop*",
    "doseq",
    "for",
    "when-let",
    "if-let",
    "when-some",
    "if-some",
    "when-first",
    "dotimes",
    // Reagent's `let` with a `finally`.
    "with-let",
];

/// Macros that define a named test (`(deftest name …)` of `clojure.test`
/// and `cljs.test`, `(defspec name …)` of test.check).
pub const CLOJURE_TEST_FORMS: &[&str] = &["deftest", "deftest-", "defspec"];

/// The methods every Java class inherits that a subclass may override.
pub const JAVA_OBJECT_METHODS: &[&str] =
    &["toString", "equals", "hashCode", "clone", "finalize"];

/// Clojure forms whose binding vector rebinds vars (`(binding [*out* w]
/// …)`, `(with-redefs [f stub] …)`): each name is the var itself, never a
/// local, so `(f)` inside still calls the var `f`; each init is a value.
pub const CLOJURE_VAR_REBINDING_FORMS: &[&str] = &["binding", "with-redefs"];

/// Name suffixes of Clojure macros that, by the convention `with-redefs`
/// sets, redefine vars in their binding vector (a test library's
/// `with-dynamic-fn-redefs`): like `CLOJURE_VAR_REBINDING_FORMS`.
pub const CLOJURE_VAR_REBINDING_SUFFIXES: &[&str] = &["-redefs"];

/// Prefixes of Clojure macros whose first argument, when it is a vector,
/// binds locals in a shape cgg does not know (`with-open`, a library's
/// `with-temp`): every symbol directly in it is taken as bound and none as
/// a value (`CLOJURE_VAR_REBINDING_FORMS` excepted).
pub const CLOJURE_BINDING_FORM_PREFIXES: &[&str] = &["with-"];

/// Clojure forms that define a function: the parameter vector(s) after
/// the name (`fn` may name itself) bind locals over the form. The number
/// is how many leading arguments to skip before looking for parameters.
pub const CLOJURE_FN_FORMS: &[(&str, usize)] = &[
    ("fn", 0),
    ("fn*", 0),
    ("bound-fn", 0),
    ("defn", 1),
    ("defn-", 1),
    ("defmacro", 1),
    ("defmethod", 2),
];

/// Clojure forms whose body lists are method implementations
/// (`(m [this x] …)`), not calls: their parameter vectors bind locals.
/// `letfn`'s binding vector holds the same shape.
pub const CLOJURE_METHOD_BODY_FORMS: &[&str] = &[
    "letfn",
    "deftype",
    "defrecord",
    "reify",
    "proxy",
    "extend-type",
    "extend-protocol",
    "defprotocol",
    "definterface",
];

/// Clojure forms that declare methods (`(defprotocol P (m [this]))`): each
/// signature is a var of the namespace, implemented elsewhere.
pub const CLOJURE_PROTOCOL_DECL_FORMS: &[&str] = &["defprotocol", "definterface"];

/// Clojure forms whose method lists implement a protocol or interface
/// (`(deftype T [a] P (m [this] …))`): each is a method definition, not a
/// call.
pub const CLOJURE_METHOD_IMPL_FORMS: &[&str] = &[
    "deftype",
    "defrecord",
    "reify",
    "proxy",
    "extend-type",
    "extend-protocol",
];

/// Clojure forms whose second argument is a field vector (`(deftype T
/// [a b] …)`): the fields are locals in every method body.
pub const CLOJURE_TYPE_FIELD_FORMS: &[&str] = &["deftype", "defrecord"];

/// Clojure forms whose arguments are not values: quoted data, constants
/// (`case`), class names (`new`, `catch`), declarations and namespace
/// directives.
pub const CLOJURE_NON_VALUE_FORMS: &[&str] = &[
    "quote",
    "ns",
    "comment",
    "case",
    "catch",
    "new",
    ".",
    "..",
    "set!",
    "import",
    "require",
    "use",
    "refer",
    "declare",
    "in-ns",
    "defprotocol",
    "definterface",
    "deftype",
    "defrecord",
    "defstruct",
    "monitor-enter",
    "monitor-exit",
    "var",
];

/// Clojure forms that define a var from a value (`(def x f)`): the last
/// argument is a value.
pub const CLOJURE_DEF_FORMS: &[&str] = &["def", "defonce", "defmulti"];

/// The module of Erlang's auto-imported BIFs: `erlang:apply(M, F, A)` is
/// `apply(M, F, A)` (`ERLANG_MFA_CALLS` lists the unqualified spelling).
pub const ERLANG_BIF_MODULE: &str = "erlang";

/// Erlang functions that call `M:F(A…)` given the module, function and
/// argument list as separate arguments, keyed by the callee as written
/// (`erlang:` dropped from a BIF) and its argument count, with the
/// position of `M` (`F` and `A` follow): `spawn(M, F, A)`,
/// `spawn(Node, M, F, A)`, `timer:apply_after(T, M, F, A)`.
pub const ERLANG_MFA_CALLS: &[(&str, usize, usize)] = &[
    ("apply", 3, 0),
    ("spawn", 3, 0),
    ("spawn", 4, 1),
    ("spawn_link", 3, 0),
    ("spawn_link", 4, 1),
    ("spawn_monitor", 3, 0),
    ("spawn_monitor", 4, 1),
    ("spawn_opt", 4, 0),
    ("spawn_opt", 5, 1),
    ("proc_lib:spawn", 3, 0),
    ("proc_lib:spawn", 4, 1),
    ("proc_lib:spawn_link", 3, 0),
    ("proc_lib:spawn_link", 4, 1),
    ("proc_lib:spawn_opt", 4, 0),
    ("proc_lib:start", 3, 0),
    ("proc_lib:start", 4, 0),
    ("proc_lib:start", 5, 0),
    ("proc_lib:start_link", 3, 0),
    ("proc_lib:start_link", 4, 0),
    ("proc_lib:start_link", 5, 0),
    ("timer:apply_after", 4, 1),
    ("timer:apply_interval", 4, 1),
    ("timer:apply_repeatedly", 4, 1),
    ("rpc:call", 4, 1),
    ("rpc:call", 5, 1),
    ("rpc:cast", 4, 1),
    ("erpc:call", 4, 1),
    ("erpc:call", 5, 1),
    ("erpc:cast", 4, 1),
];

/// The functions an OTP behaviour calls in a module declaring it, as name
/// and arity: those whose names say nothing on their own (`stop/1` is an
/// `application`'s). `handle_call` and kin are framework rows.
pub const ERLANG_OTP_CALLBACKS: &[(&str, &[(&str, u32)])] = &[
    (
        "application",
        &[
            ("stop", 1),
            ("prep_stop", 1),
            ("start_phase", 3),
            ("config_change", 3),
        ],
    ),
    ("gen_server", &[("format_status", 1), ("format_status", 2)]),
    (
        "gen_statem",
        &[
            ("callback_mode", 0),
            ("format_status", 1),
            ("format_status", 2),
        ],
    ),
    ("gen_event", &[("format_status", 1), ("format_status", 2)]),
    ("gen_fsm", &[("format_status", 2)]),
];

/// Calls whose `?MODULE, name` arguments are data, not a function: `T` in
/// `is_record(X, T, Size)`.
pub const ERLANG_DATA_PAIR_CALLS: &[&str] = &["is_record", "erlang:is_record"];

/// The Nix builtin that loads another file (`import ./lib.nix { … }`):
/// `inherit (import ./f.nix …) x;` is another name for that file's `x`
/// (WS27).
pub const NIX_IMPORT_BUILTIN: &str = "import";

/// What a module or flake file is handed under these names is
/// nixpkgs' or the evaluated configuration, not a set of the tree: a
/// function reached through one is the tree's only where the path names the
/// set or file it is written in.
pub const NIX_OUTSIDE_SETS: &[&str] =
    &["config", "lib", "nixpkgs", "options", "pkgs", "stdenv"];

/// The functions nixpkgs adds to every package.
pub const NIX_PACKAGE_FUNCTIONS: &[&str] = &[
    "override",
    "overrideAttrs",
    "overrideDerivation",
    "overrideScope",
];

/// Members that Lean's own types, Std's and Mathlib's commonly have. That a
/// tree declares the one `T.map` in sight says nothing about `x.map` when the
/// type of `x` is not known. Sorted.
pub const LEAN_COMMON_MEMBERS: &[&str] = &[
    "Nodup",
    "Pairwise",
    "Perm",
    "Sublist",
    "abs",
    "add",
    "ae_eq",
    "all",
    "allM",
    "and",
    "antisymm",
    "any",
    "anyM",
    "app",
    "append",
    "apply",
    "arg",
    "args",
    "asString",
    "assoc",
    "at",
    "back",
    "bijective",
    "bind",
    "bindM",
    "body",
    "bot",
    "byteSize",
    "casesOn",
    "cast",
    "cast_add",
    "ceil",
    "chars",
    "choose",
    "choose_spec",
    "closure",
    "coe",
    "comap",
    "comm",
    "comp",
    "comp_left",
    "comp_right",
    "compare",
    "compl",
    "concat",
    "cond",
    "congr",
    "cons",
    "const",
    "contains",
    "continuous",
    "count",
    "countP",
    "curry",
    "data",
    "dedup",
    "defEq",
    "default",
    "diff",
    "disjoint",
    "div",
    "drop",
    "dropLast",
    "dropWhile",
    "elim",
    "empty",
    "endPos",
    "eq",
    "eq_of_le",
    "erase",
    "eraseP",
    "eval",
    "even",
    "exists",
    "expr",
    "ext",
    "extend",
    "extends",
    "extract",
    "filter",
    "filterMap",
    "filterMapM",
    "find",
    "find?",
    "findIdx",
    "findIdx?",
    "findSome?",
    "finite",
    "finrank",
    "finset",
    "fintype",
    "flatMap",
    "flatten",
    "flip",
    "floor",
    "fn",
    "fold",
    "foldl",
    "foldlM",
    "foldr",
    "foldrM",
    "forIn",
    "forM",
    "forall",
    "fst",
    "functor",
    "ge",
    "get",
    "get!",
    "get?",
    "getD",
    "getElem",
    "getKey",
    "getLast",
    "getLast?",
    "getM",
    "getUserName",
    "graph",
    "group",
    "gt",
    "hasNext",
    "head",
    "head!",
    "head?",
    "headD",
    "iInter",
    "iUnion",
    "id",
    "idx",
    "iff",
    "image",
    "imp",
    "indexOf",
    "induction",
    "inf",
    "inj",
    "injective",
    "inl",
    "inner",
    "inr",
    "insert",
    "insertIdx",
    "insertMany",
    "integrable",
    "integral",
    "inter",
    "intro",
    "inv",
    "invFun",
    "isClosed",
    "isDigit",
    "isEmpty",
    "isInfix",
    "isLt",
    "isNone",
    "isOpen",
    "isPrefix",
    "isPrefixOf",
    "isSome",
    "isSuffix",
    "isSuffixOf",
    "ite",
    "iter",
    "iterate",
    "join",
    "keys",
    "kind",
    "le",
    "left",
    "length",
    "lift",
    "limsup",
    "lower",
    "lowerBound",
    "lt",
    "map",
    "mapIdx",
    "mapM",
    "map_add",
    "map_mul",
    "map_zero",
    "max",
    "meas",
    "measurable",
    "mem",
    "merge",
    "min",
    "mk",
    "modify",
    "mono",
    "mp",
    "mpr",
    "mul",
    "name",
    "ne",
    "neg",
    "next",
    "node",
    "nodup",
    "nonempty",
    "not",
    "ofList",
    "of_le",
    "of_lt",
    "one",
    "op",
    "or",
    "pairwise",
    "perm",
    "pi",
    "pop",
    "pos",
    "pow",
    "pred",
    "prev",
    "prod",
    "prodComm",
    "prodMap",
    "prodMk",
    "prod_mk",
    "product",
    "proj",
    "property",
    "pure",
    "push",
    "pushBack",
    "range",
    "rank",
    "rec",
    "refl",
    "replace",
    "replicate",
    "rest",
    "restrict",
    "reverse",
    "rfl",
    "right",
    "run",
    "run'",
    "sdiff",
    "seq",
    "set",
    "setIfInBounds",
    "setOf",
    "sigma",
    "simp",
    "singleton",
    "size",
    "smul",
    "snd",
    "some",
    "sort",
    "splitOn",
    "start",
    "startsWith",
    "stop",
    "str",
    "sub",
    "sublist",
    "subperm",
    "subset",
    "subtype",
    "sum",
    "sup",
    "surjective",
    "swap",
    "symm",
    "tail",
    "tail?",
    "take",
    "takeWhile",
    "throw",
    "toArray",
    "toByteArray",
    "toFin",
    "toFinite",
    "toFinset",
    "toFloat",
    "toFun",
    "toInt",
    "toList",
    "toLower",
    "toMeasure",
    "toNat",
    "toOption",
    "toReal",
    "toSet",
    "toStream",
    "toString",
    "toSubarray",
    "toUSize",
    "toUpper",
    "top",
    "trans",
    "transGen",
    "trim",
    "tsub",
    "type",
    "uncurry",
    "union",
    "unique",
    "unzip",
    "update",
    "uset",
    "utf8Size",
    "val",
    "value",
    "values",
    "volume",
    "with",
    "xor",
    "zero",
    "zip",
    "zipWith",
];

/// Lua globals a host program installs before any script runs: OpenResty's
/// `ngx` and `ndk`, Kong's `kong`, LÖVE's `love`, Neovim's `vim`. A call
/// through one (`ngx.say()`, `love.graphics.draw()`, `vim.api.nvim_*()`)
/// is the host's, never a same-named function of the tree, unless the tree
/// defines that very member or writes into that part of the table
/// (`kong.db = …`, a `vim/lsp.lua` module): see
/// `cgg_resolve::cross_file`'s Lua host-global step.
pub const LUA_HOST_GLOBALS: &[&str] = &["ngx", "ndk", "kong", "love", "vim"];

/// Lua's global table: `_G.ngx` is `ngx`.
pub const LUA_GLOBAL_TABLE: &str = "_G";

/// R functions called with a function to run and a list of its arguments:
/// `do.call(f, args)` and `do.call("f", args)` are calls of `f`.
pub const R_CALL_FUNCTIONS: &[&str] = &["do.call", "exec"];

/// R functions whose function argument may be written as its name in a
/// string (`apply(m, 1, "f")`), through `match.fun`.
pub const R_FUNCTIONALS: &[&str] = &[
    "Filter",
    "Find",
    "Map",
    "Position",
    "Reduce",
    "aggregate",
    "apply",
    "ave",
    "eapply",
    "lapply",
    "mapply",
    "match.fun",
    "outer",
    "rapply",
    "sapply",
    "sweep",
    "tapply",
    "vapply",
];

/// The pipes of magrittr that call a bare name on their right (`x %>% f`).
/// Not `%$%`, which evaluates its right side among the left's columns.
pub const R_CALLING_PIPES: &[&str] = &["%>%", "%<>%", "%T>%", "%!>%"];

/// Methods the R class systems call themselves, on an object that is made,
/// printed, copied or collected.
pub const R_CLASS_HOOKS: &[&str] = &[
    "initialize",
    "finalize",
    "print",
    "format",
    "show",
    "deep_clone",
];

/// The generics of R's own packages (base, stats, utils, graphics, grid):
/// `print.foo` is the method `print(x)` runs for an `x` of class `foo`.
/// Not the functions that only look it: `is.foo`, `t.test`.
pub const R_S3_GENERICS: &[&str] = &[
    "!",
    "!=",
    "$",
    "$<-",
    "%%",
    "%/%",
    "&",
    "*",
    "+",
    "-",
    "/",
    "<",
    "<=",
    "==",
    ">",
    ">=",
    "AIC",
    "BIC",
    "Math",
    "Ops",
    "Summary",
    "[",
    "[<-",
    "[[",
    "[[<-",
    "^",
    "aggregate",
    "all.equal",
    "anova",
    "anyDuplicated",
    "anyNA",
    "aperm",
    "as.Date",
    "as.POSIXct",
    "as.POSIXlt",
    "as.character",
    "as.data.frame",
    "as.double",
    "as.environment",
    "as.function",
    "as.integer",
    "as.list",
    "as.logical",
    "as.matrix",
    "as.numeric",
    "as.vector",
    "ascentDetails",
    "barplot",
    "boxplot",
    "by",
    "c",
    "cbind",
    "close",
    "coef",
    "conditionCall",
    "conditionMessage",
    "confint",
    "cut",
    "descentDetails",
    "deviance",
    "diff",
    "dim",
    "dim<-",
    "dimnames",
    "dimnames<-",
    "drawDetails",
    "droplevels",
    "duplicated",
    "editDetails",
    "fitted",
    "format",
    "formula",
    "head",
    "heightDetails",
    "hist",
    "image",
    "labels",
    "length",
    "length<-",
    "levels",
    "levels<-",
    "lines",
    "logLik",
    "makeContent",
    "makeContext",
    "max",
    "mean",
    "median",
    "merge",
    "min",
    "model.frame",
    "model.matrix",
    "names",
    "names<-",
    "nobs",
    "open",
    "pairs",
    "plot",
    "points",
    "postDrawDetails",
    "preDrawDetails",
    "predict",
    "print",
    "quantile",
    "range",
    "rbind",
    "reorder",
    "rep",
    "residuals",
    "rev",
    "row.names",
    "scale",
    "seq",
    "simulate",
    "solve",
    "sort",
    "split",
    "str",
    "subset",
    "summary",
    "tail",
    "terms",
    "text",
    "toString",
    "transform",
    "unique",
    "unlist",
    "update",
    "validDetails",
    "vcov",
    "weights",
    "widthDetails",
    "with",
    "within",
    "xDetails",
    "xtfrm",
    "yDetails",
    "|",
];

/// R functions that bind a variable named by a string literal in the
/// calling function's environment (`assign("x", value)`), and the
/// arguments that send the binding elsewhere instead (WS27): with one of
/// those, it is not a local.
pub const R_ASSIGN_FUNCTIONS: &[&str] = &["assign"];
pub const R_ASSIGN_ELSEWHERE_ARGS: &[&str] = &["envir", "pos", "inherits"];

/// PHP core functions that take a callable, with the callable argument's
/// position: `array_map('f', $xs)`, `usort($xs, [$this, 'cmp'])`,
/// `spl_autoload_register([self::class, 'load'])`,
/// `Closure::fromCallable('f')` (a static call is keyed `Class::method`).
/// `call_user_func(_array)` and `is_callable` are left to the reflection
/// screen (`dynuse`): the first calls by name, the second only asks.
pub const PHP_CALLABLE_ARG_FUNCS: &[(&str, usize)] = &[
    ("array_map", 0),
    ("array_filter", 1),
    ("array_walk", 1),
    ("array_walk_recursive", 1),
    ("array_reduce", 1),
    ("usort", 1),
    ("uasort", 1),
    ("uksort", 1),
    ("iterator_apply", 1),
    ("preg_replace_callback", 1),
    ("spl_autoload_register", 0),
    ("register_shutdown_function", 0),
    ("register_tick_function", 0),
    ("set_error_handler", 0),
    ("set_exception_handler", 0),
    ("header_register_callback", 0),
    ("ob_start", 0),
    ("forward_static_call", 0),
    ("forward_static_call_array", 0),
    ("Closure::fromCallable", 0),
    ("call_user_func", 0),
    ("call_user_func_array", 0),
];

/// Haskell quasi-quoters whose text holds Haskell expressions, with what
/// opens one (each closes with `}`): IHP's `hsx` and `typedSql`, and
/// Shakespeare's templates.
pub const HASKELL_SPLICE_QUOTERS: &[(&str, &[&str])] = &[
    ("hsx", &["{"]),
    ("typedSql", &["${"]),
    ("hamlet", &["#{", "^{", "@{"]),
    ("xhamlet", &["#{", "^{", "@{"]),
    ("whamlet", &["#{", "^{", "@{"]),
    ("ihamlet", &["#{", "^{", "@{"]),
    ("shamlet", &["#{", "^{"]),
    ("xshamlet", &["#{", "^{"]),
    ("cassius", &["#{", "^{", "@{"]),
    ("lucius", &["#{", "^{", "@{"]),
    ("julius", &["#{", "^{", "@{"]),
];

/// Ruby core methods whose symbol argument names a method of the
/// receiver (or of `self`), with that argument's position: `method(:m)`,
/// `obj.public_method(:m)`, `Klass.instance_method(:m)`, and the old name
/// of `alias_method :new, :old`. `send`/`public_send` call by name and
/// `respond_to?` only asks; the reflection screen (`dynuse`) reads those.
pub const RUBY_METHOD_NAMING_CALLS: &[(&str, usize)] = &[
    ("method", 0),
    ("public_method", 0),
    ("singleton_method", 0),
    ("instance_method", 0),
    ("public_instance_method", 0),
    ("alias_method", 1),
];

/// Ruby blocks in a class or module body whose `def`s belong to a type the
/// block's call decides: the including class (ActiveSupport's `included do`,
/// `class_methods do`), the type itself (`class_eval do`), or the one around
/// it (ActiveRecord::AssociatedObject's `extension do`). A `def` in any
/// other block of a body has no owner to tell.
pub const RUBY_OWNER_BLOCKS: &[(&str, crate::RubyLevel)] = &[
    ("included", crate::RubyLevel::Instance),
    ("prepended", crate::RubyLevel::Instance),
    ("concerning", crate::RubyLevel::Instance),
    ("class_eval", crate::RubyLevel::Instance),
    ("class_exec", crate::RubyLevel::Instance),
    ("module_eval", crate::RubyLevel::Instance),
    ("class_methods", crate::RubyLevel::IncluderSingleton),
    ("extension", crate::RubyLevel::Outer),
];

/// Ruby methods every object has that return the object itself or a copy.
pub const RUBY_SAME_OBJECT: &[&str] = &["tap", "itself", "dup", "clone", "freeze"];

/// Ruby modules a class mixes in without gaining a method an in-tree name
/// is likely to mean: they answer the names listed only.
pub const RUBY_PLAIN_MIXINS: &[(&str, &[&str])] = &[
    (
        "ActiveSupport::Concern",
        &["included", "prepended", "class_methods", "append_features"],
    ),
    (
        "Forwardable",
        &[
            "def_delegator",
            "def_delegators",
            "instance_delegate",
            "delegate",
        ],
    ),
    ("Singleton", &["instance"]),
    (
        "Comparable",
        &["<", "<=", "==", ">", ">=", "between?", "clamp"],
    ),
];

/// JavaScript/TypeScript `Function.prototype` methods that return the
/// function they are called on, bound: `this.m.bind(this)` passed or
/// stored as a value is a reference to `m`.
pub const JS_FUNCTION_VALUE_ADAPTERS: &[&str] = &["bind"];

/// JavaScript/TypeScript test-harness global objects, each with the
/// library that injects it: Cypress's `cy` and `Cypress` in spec and
/// support files, Jest's `jest`, Vitest's `vi` (`globals: true`), and the
/// `chai`, `sinon` and `jasmine` objects a browser or Karma setup exposes.
/// A receiver headed by one, in a file that neither imports nor declares
/// the name and where no local or parameter binds it at the call
/// (`cgg_core::FileFacts::harness_globals`), is that library's object:
/// the resolver refuses it as `external-module`, never name-matching
/// `cy.intercept()` onto an in-tree `intercept`, and `--externals`
/// attributes it to the library. A Cypress custom command the run
/// registers is the exception ([`CYPRESS_COMMAND_RECEIVER`]). Only names
/// no other common global shares: WebdriverIO's `browser` is also the
/// WebExtensions global, and its `$`/`$$` jQuery's and the console's.
pub const JS_HARNESS_GLOBALS: &[(&str, &str)] = &[
    ("cy", "cypress"),
    ("Cypress", "cypress"),
    ("jest", "jest"),
    ("vi", "vitest"),
    ("chai", "chai"),
    ("sinon", "sinon"),
    ("jasmine", "jasmine"),
];

/// The library a JavaScript/TypeScript harness global (`cy`, `vi`, …)
/// belongs to: [`JS_HARNESS_GLOBALS`].
pub fn js_harness_global(name: &str) -> Option<&'static str> {
    JS_HARNESS_GLOBALS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, lib)| *lib)
}

/// The Cypress global through which custom commands are called:
/// `cy.login()`, or `cy.get(s).login()` chained off it. A call through it
/// naming a command some JavaScript/TypeScript file of the run registers
/// ([`CYPRESS_COMMAND_REGISTRARS`], `cgg_core::FileFacts::cypress_commands`)
/// runs project code, so it keeps the ordinary by-name reading instead
/// of being the library's.
pub const CYPRESS_COMMAND_RECEIVER: &str = "cy";

/// The object and methods that register a new Cypress custom command
/// under the string written as their first argument:
/// `Cypress.Commands.add("login", fn)` and the query form `addQuery`.
/// Never `overwrite`/`overwriteQuery`: they wrap a command that already
/// exists, a built-in (`request`, `visit`, `log`) whose name application
/// code also uses, with a function handed the original, so the by-name
/// reading of `cy.request()` reaches only unrelated `request` methods and
/// the call stays Cypress's.
pub const CYPRESS_COMMANDS_OBJECT: (&str, &str) = ("Cypress", "Commands");
pub const CYPRESS_COMMAND_REGISTRARS: &[&str] = &["add", "addQuery"];

/// The methods of [`CYPRESS_COMMANDS_OBJECT`] that replace an existing
/// command with a wrapper (handed the original): `cy.visit()` runs the
/// wrapper an `overwrite("visit", fn)` registers.
pub const CYPRESS_COMMAND_WRAPPERS: &[&str] = &["overwrite", "overwriteQuery"];

/// The command verb a call written as `callee` registers with
/// (`Cypress.Commands.add` -> `add`), if it is one: a registrar of
/// [`CYPRESS_COMMAND_REGISTRARS`] or a wrapper of
/// [`CYPRESS_COMMAND_WRAPPERS`].
pub fn cypress_command_verb(callee: &str) -> Option<&str> {
    let (object, member) = CYPRESS_COMMANDS_OBJECT;
    let verb = callee
        .strip_prefix(object)?
        .strip_prefix('.')?
        .strip_prefix(member)?
        .strip_prefix('.')?;
    (CYPRESS_COMMAND_REGISTRARS.contains(&verb)
        || CYPRESS_COMMAND_WRAPPERS.contains(&verb))
    .then_some(verb)
}

/// Python's mocking modules. A decorator reached through a name a file
/// binds to one of them (`@patch(...)`, `@mock.patch(...)`,
/// `@patch.object(...)`) replaces an object for a test; it is never a
/// framework's marker, though its last segment reads like an HTTP verb.
pub const PY_MOCK_MODULES: &[&str] = &["unittest.mock", "mock"];

/// The [`SCALA_IMPLICIT_PACKAGES`] that are roots in their own right;
/// every other entry is a child of `scala` (`math` is `scala.math`).
pub const SCALA_ROOT_PACKAGES: &[&str] = &["scala", "java", "javax"];

/// Type constructors that mean "a `T`, or nothing" (or "a `T`, with a
/// qualifier that changes nothing a method call sees"): an annotation
/// written as one of these types its value as the first type argument.
/// Containers (`list[T]`, `Option<T>` in Rust/Scala, Java's
/// `Optional<T>`) are deliberately absent: a method called on one runs
/// the container's own method, never `T`'s.
pub const MAYBE_TYPE_WRAPPERS: &[(&str, &[&str])] = &[
    (
        "python",
        &[
            "Optional",
            "ClassVar",
            "Final",
            "Annotated",
            "InitVar",
            "Required",
            "NotRequired",
            "ReadOnly",
        ],
    ),
    ("csharp", &["Nullable"]),
    ("swift", &["Optional", "ImplicitlyUnwrappedOptional"]),
    ("typescript", &["NonNullable", "Readonly"]),
];

/// Union type constructors written as a subscripted name rather than as
/// `A | B`: Python's `Union[A, B]`. Their arguments are union members.
pub const UNION_TYPE_CONSTRUCTORS: &[(&str, &[&str])] = &[("python", &["Union"])];

/// Union members that hold no object a method could be called on: `Foo |
/// None` is a `Foo` wherever a method is called on it. A language absent
/// here has no union types (or none written with `|`), and only a
/// `?` marker can make one of its annotations nullable.
pub const NULL_TYPE_MEMBERS: &[(&str, &[&str])] = &[
    ("python", &["None", "NoneType"]),
    ("typescript", &["null", "undefined", "void"]),
    ("javascript", &["null", "undefined", "void"]),
    ("php", &["null", "false", "void"]),
    ("scala", &["Null", "Nothing"]),
];

/// Callback types written as a named type constructor: the callback's
/// parameter types are its type arguments (`Action<Foo>`, C#; `void
/// Function(Foo)`, Dart), minus the last one when that is the result
/// (`Func<Foo, R>`). Scala's `Foo => R` is syntax and needs no entry.
pub const CALLBACK_TYPE_CONSTRUCTORS: &[(&str, &str, bool)] = &[
    ("csharp", "Action", false),
    ("csharp", "Func", true),
    ("dart", "Function", false),
];

/// Go's predeclared types: a parameter declared as one is no workspace
/// type, whatever a package of the tree declares under that name.
pub const GO_PREDECLARED_TYPES: &[&str] = &[
    "any",
    "bool",
    "byte",
    "comparable",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
];

/// Go packages of generic functions, whose results are what the caller
/// handed in (`slices.MaxFunc(items, less)` is an item).
pub const GO_GENERIC_PACKAGES: &[&str] = &[
    "cmp",
    "github.com/samber/lo",
    "github.com/samber/lo/parallel",
    "github.com/samber/mo",
    "golang.org/x/exp/maps",
    "golang.org/x/exp/slices",
    "iter",
    "maps",
    "slices",
];

/// Go standard packages that take any value and call, of its methods, only
/// those of the interfaces in [`GO_STDLIB_INTERFACES`] (`fmt.Println(v)`,
/// `json.Marshal(v)`). Any other package may take an interface of its own.
pub const GO_VALUE_PACKAGES: &[&str] = &[
    "bytes",
    "cmp",
    "container/heap",
    "container/list",
    "context",
    "database/sql",
    "encoding/base64",
    "encoding/binary",
    "encoding/csv",
    "encoding/gob",
    "encoding/hex",
    "encoding/json",
    "encoding/xml",
    "errors",
    "fmt",
    "log",
    "log/slog",
    "maps",
    "os",
    "reflect",
    "slices",
    "sort",
    "strings",
    "sync",
    "sync/atomic",
    "testing",
    "unsafe",
];

/// How a value of a generic type gives one of its type arguments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GoGives {
    /// The result of the method.
    Result,
    /// The first and the second variable of `range`.
    First,
    Second,
}

/// Go's standard generic types whose members give a type argument:
/// `(package, type or type.method, how, which argument)`.
pub const GO_GENERIC_MEMBERS: &[(&str, &str, GoGives, usize)] = &[
    ("iter", "Seq", GoGives::First, 0),
    ("iter", "Seq2", GoGives::First, 0),
    ("iter", "Seq2", GoGives::Second, 1),
    ("sync/atomic", "Pointer.Load", GoGives::Result, 0),
    ("sync/atomic", "Pointer.Swap", GoGives::Result, 0),
];

/// Go's predeclared functions: `x := make(…)`, `p := new(T)` call no
/// function of the calling package (WS27).
pub const GO_BUILTIN_FUNCS: &[&str] = &[
    "append", "cap", "clear", "close", "complex", "copy", "delete", "imag", "len",
    "make", "max", "min", "new", "panic", "print", "println", "real", "recover",
];

/// Reflective APIs that enumerate a type's own members, per language
/// (WS28b): written on a type the code names — C# `typeof(T).GetMethods()`
/// and `typeof(T).GetTypeInfo().DeclaredMethods`, Java
/// `T.class.getDeclaredMethods()`, PHP `get_class_methods(T::class)` and
/// `(new ReflectionClass(T::class))->getMethods()`, Ruby
/// `T.instance_methods`, Python `inspect.getmembers(T)` — they hand every
/// method of `T` to code that may call it. Never on a value whose type
/// is not written (`x.GetType()`, `getClass()`).
pub const MEMBER_ENUMERATION_APIS: &[(&str, &[&str])] = &[
    (
        "csharp",
        &[
            "GetMethods",
            "GetMembers",
            "GetRuntimeMethods",
            "DeclaredMethods",
            "DeclaredMembers",
        ],
    ),
    ("java", &["getDeclaredMethods", "getMethods"]),
    ("php", &["get_class_methods", "getMethods"]),
    (
        "ruby",
        &[
            "instance_methods",
            "public_instance_methods",
            "private_instance_methods",
            "protected_instance_methods",
        ],
    ),
    ("python", &["getmembers"]),
];

/// Whether a Go method of an `encoding` appender's name has the
/// appender's result, `(b []byte) ([]byte, error)`: a text buffer's
/// `AppendText(s string)` is its own. Any other name passes.
pub fn go_result_matches(name: &str, signature: &str) -> bool {
    if !matches!(name, "AppendText" | "AppendBinary") {
        return true;
    }
    signature
        .split_once(&format!("{name}("))
        .and_then(|(_, rest)| rest.split_once(')'))
        .is_some_and(|(param, result)| {
            param.ends_with("[]byte")
                && result.contains("[]byte")
                && result.contains("error")
        })
}

/// Go standard-library interfaces a type satisfies by having the methods,
/// with no declaration naming them (WS31): each as written in an embed
/// (`io.Reader`), with its method set as (name, parameter count). The
/// standard library calls these methods (`fmt` calls `String`, `sort`
/// calls `Len`/`Less`/`Swap`, `database/sql` calls `Scan`), so a type
/// whose method set covers one implements a contract outside the tree;
/// an interface of the tree that embeds one has these methods too.
pub const GO_STDLIB_INTERFACES: &[(&str, &[(&str, usize)])] = &[
    ("error", &[("Error", 0)]),
    ("fmt.Stringer", &[("String", 0)]),
    ("fmt.GoStringer", &[("GoString", 0)]),
    ("fmt.Formatter", &[("Format", 2)]),
    ("io.Reader", &[("Read", 1)]),
    ("io.Writer", &[("Write", 1)]),
    ("io.Closer", &[("Close", 0)]),
    ("io.Seeker", &[("Seek", 2)]),
    ("io.ReaderAt", &[("ReadAt", 2)]),
    ("io.WriterAt", &[("WriteAt", 2)]),
    ("io.ReaderFrom", &[("ReadFrom", 1)]),
    ("io.WriterTo", &[("WriteTo", 1)]),
    ("io.ByteReader", &[("ReadByte", 0)]),
    ("io.ByteWriter", &[("WriteByte", 1)]),
    ("io.RuneReader", &[("ReadRune", 0)]),
    ("io.StringWriter", &[("WriteString", 1)]),
    ("io.ReadCloser", &[("Read", 1), ("Close", 0)]),
    ("io.WriteCloser", &[("Write", 1), ("Close", 0)]),
    ("io.ReadWriter", &[("Read", 1), ("Write", 1)]),
    (
        "io.ReadWriteCloser",
        &[("Read", 1), ("Write", 1), ("Close", 0)],
    ),
    ("sort.Interface", &[("Len", 0), ("Less", 2), ("Swap", 2)]),
    (
        "heap.Interface",
        &[
            ("Len", 0),
            ("Less", 2),
            ("Swap", 2),
            ("Push", 1),
            ("Pop", 0),
        ],
    ),
    ("flag.Value", &[("String", 0), ("Set", 1)]),
    ("sql.Scanner", &[("Scan", 1)]),
    ("driver.Valuer", &[("Value", 0)]),
    ("http.Handler", &[("ServeHTTP", 2)]),
    ("http.RoundTripper", &[("RoundTrip", 1)]),
    ("http.Flusher", &[("Flush", 0)]),
    ("json.Marshaler", &[("MarshalJSON", 0)]),
    ("json.Unmarshaler", &[("UnmarshalJSON", 1)]),
    ("encoding.TextAppender", &[("AppendText", 1)]),
    ("encoding.BinaryAppender", &[("AppendBinary", 1)]),
    ("encoding.TextMarshaler", &[("MarshalText", 0)]),
    ("encoding.TextUnmarshaler", &[("UnmarshalText", 1)]),
    ("encoding.BinaryMarshaler", &[("MarshalBinary", 0)]),
    ("encoding.BinaryUnmarshaler", &[("UnmarshalBinary", 1)]),
    ("xml.Marshaler", &[("MarshalXML", 2)]),
    ("xml.Unmarshaler", &[("UnmarshalXML", 2)]),
    (
        "context.Context",
        &[("Deadline", 0), ("Done", 0), ("Err", 0), ("Value", 1)],
    ),
    (
        "hash.Hash",
        &[
            ("Write", 1),
            ("Sum", 1),
            ("Reset", 0),
            ("Size", 0),
            ("BlockSize", 0),
        ],
    ),
    ("net.Addr", &[("Network", 0), ("String", 0)]),
    (
        "slog.Handler",
        &[
            ("Enabled", 2),
            ("Handle", 2),
            ("WithAttrs", 1),
            ("WithGroup", 1),
        ],
    ),
    ("slog.LogValuer", &[("LogValue", 0)]),
];

/// Types a function returns when it is asynchronous: a call on the
/// result reaches the awaitable itself, or (awaited) the type it wraps,
/// so a declared `Task<Foo>` says nothing certain about the receiver.
pub const AWAITABLE_TYPES: &[(&str, &[&str])] = &[
    ("csharp", &["Task", "ValueTask", "IAsyncEnumerable"]),
    ("dart", &["Future", "FutureOr", "Stream"]),
    ("typescript", &["Promise", "PromiseLike"]),
    ("javascript", &["Promise"]),
    ("cpp", &["future", "shared_future", "task"]),
    ("java", &["CompletableFuture", "CompletionStage", "Future"]),
];

/// Whether `name` is one of `lang`'s [`AWAITABLE_TYPES`].
pub fn is_awaitable_type(lang: &str, name: &str) -> bool {
    lang_table(AWAITABLE_TYPES, lang).contains(&name)
}

/// Types every value has: a parameter declared as one says nothing about
/// which class a method called on it belongs to.
pub const TOP_TYPES: &[(&str, &[&str])] = &[
    ("scala", &["Any", "AnyRef", "AnyVal"]),
    ("csharp", &["Object", "Dynamic"]),
    ("dart", &["Object", "Dynamic"]),
    ("java", &["Object"]),
    ("groovy", &["Object"]),
    // `Unit` and `Nothing` name no class a call reaches either.
    ("kotlin", &["Any", "Unit", "Nothing"]),
];

/// Whether `name` is one of `lang`'s [`TOP_TYPES`].
pub fn is_top_type(lang: &str, name: &str) -> bool {
    lang_table(TOP_TYPES, lang).contains(&name)
}

/// Builtin container and string types: a receiver typed as one (a
/// literal, a builtin constructor, an annotation) calls the language's
/// own method, never an in-tree class's method of the same name.
pub const BUILTIN_CONTAINER_TYPES: &[(&str, &[&str])] = &[
    (
        "python",
        &[
            "dict",
            "list",
            "set",
            "str",
            "tuple",
            "frozenset",
            "bytes",
            "bytearray",
        ],
    ),
    ("javascript", &["Array", "String"]),
    ("typescript", &["Array", "String"]),
    ("scala", &["Array", "String"]),
];

/// Python modules whose types name no one concrete object of the module:
/// `Any`, `Self` and type variables, protocols and ABCs
/// (`collections.abc.Mapping`), and attribute bags (`SimpleNamespace`,
/// `argparse.Namespace`, mocks) whose members the program sets itself. A
/// parameter annotated with one of them may hold an in-tree object.
pub const PY_OPEN_TYPE_MODULES: &[&str] = &[
    "typing",
    "typing_extensions",
    "collections.abc",
    "abc",
    "types",
    "argparse",
    "unittest.mock",
    "mock",
];

/// Python web frameworks that pass a handler its request as the first
/// parameter: import root, the parameter's conventional name, and the
/// members of the request object that are the framework's own containers.
/// Members a program puts its own objects behind (`request.user`,
/// `request.state`, `request.auth`) are left out.
pub const PY_REQUEST_PARAMS: &[(&str, &str, &[&str])] = &[
    (
        "django",
        "request",
        &[
            "GET", "POST", "COOKIES", "META", "FILES", "headers", "session", "body",
            "path",
        ],
    ),
    (
        "rest_framework",
        "request",
        &[
            "data",
            "query_params",
            "GET",
            "POST",
            "COOKIES",
            "META",
            "FILES",
            "headers",
            "session",
        ],
    ),
    (
        "starlette",
        "request",
        &[
            "query_params",
            "path_params",
            "headers",
            "cookies",
            "session",
            "url",
        ],
    ),
    (
        "aiohttp",
        "request",
        &[
            "query",
            "match_info",
            "headers",
            "cookies",
            "rel_url",
            "content",
        ],
    ),
    (
        "sanic",
        "request",
        &["args", "form", "files", "headers", "cookies", "json"],
    ),
    (
        "pyramid",
        "request",
        &[
            "params",
            "GET",
            "POST",
            "matchdict",
            "headers",
            "cookies",
            "session",
        ],
    ),
];

/// The methods of Python's builtin containers, by type: what a parameter
/// whose default is one (`opts={}`) can certainly answer itself.
pub const PY_CONTAINER_METHODS: &[(&str, &[&str])] = &[
    (
        "dict",
        &[
            "clear",
            "copy",
            "fromkeys",
            "get",
            "items",
            "keys",
            "pop",
            "popitem",
            "setdefault",
            "update",
            "values",
        ],
    ),
    (
        "list",
        &[
            "append", "clear", "copy", "count", "extend", "index", "insert", "pop",
            "remove", "reverse", "sort",
        ],
    ),
    (
        "set",
        &[
            "add",
            "clear",
            "copy",
            "difference",
            "difference_update",
            "discard",
            "intersection",
            "intersection_update",
            "isdisjoint",
            "issubset",
            "issuperset",
            "pop",
            "remove",
            "symmetric_difference",
            "symmetric_difference_update",
            "union",
            "update",
        ],
    ),
    (
        "frozenset",
        &[
            "copy",
            "difference",
            "intersection",
            "isdisjoint",
            "issubset",
            "issuperset",
            "symmetric_difference",
            "union",
        ],
    ),
    ("tuple", &["count", "index"]),
    (
        "str",
        &[
            "capitalize",
            "casefold",
            "center",
            "count",
            "encode",
            "endswith",
            "expandtabs",
            "find",
            "format",
            "format_map",
            "index",
            "isalnum",
            "isalpha",
            "isascii",
            "isdecimal",
            "isdigit",
            "isidentifier",
            "islower",
            "isnumeric",
            "isprintable",
            "isspace",
            "istitle",
            "isupper",
            "join",
            "ljust",
            "lower",
            "lstrip",
            "partition",
            "removeprefix",
            "removesuffix",
            "replace",
            "rfind",
            "rindex",
            "rjust",
            "rpartition",
            "rsplit",
            "rstrip",
            "split",
            "splitlines",
            "startswith",
            "strip",
            "swapcase",
            "title",
            "translate",
            "upper",
            "zfill",
        ],
    ),
];

/// Whether Python's builtin container `ty` has a method `name`.
pub fn is_py_container_method(ty: &str, name: &str) -> bool {
    lang_table(PY_CONTAINER_METHODS, ty).contains(&name)
}

/// Names those modules' types go by: a field annotated with one says
/// nothing about the object it holds.
pub const PY_OPEN_TYPES: &[&str] = &[
    "Any",
    "Callable",
    "Mock",
    "MagicMock",
    "AsyncMock",
    "Namespace",
    "Optional",
    "Self",
    "SimpleNamespace",
    "Type",
    "Union",
];

/// Whether `module` (a Python import path) is, or is inside, one of
/// [`PY_OPEN_TYPE_MODULES`].
pub fn is_py_open_type_module(module: &str) -> bool {
    PY_OPEN_TYPE_MODULES.iter().any(|m| {
        module == *m
            || module
                .strip_prefix(m)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Whether `name` is one of `lang`'s [`BUILTIN_CONTAINER_TYPES`].
pub fn is_builtin_container_type(lang: &str, name: &str) -> bool {
    lang_table(BUILTIN_CONTAINER_TYPES, lang).contains(&name)
}

fn lang_table<'a>(table: &'a [(&str, &'a [&'a str])], lang: &str) -> &'a [&'a str] {
    table
        .iter()
        .find(|(l, _)| *l == lang)
        .map_or(&[], |(_, names)| names)
}

/// Whether `head` is one of `lang`'s [`MAYBE_TYPE_WRAPPERS`].
pub fn is_maybe_type_wrapper(lang: &str, head: &str) -> bool {
    lang_table(MAYBE_TYPE_WRAPPERS, lang).contains(&head)
}

/// Whether `head` is one of `lang`'s [`UNION_TYPE_CONSTRUCTORS`].
pub fn is_union_type_constructor(lang: &str, head: &str) -> bool {
    lang_table(UNION_TYPE_CONSTRUCTORS, lang).contains(&head)
}

/// Whether `member` is one of `lang`'s [`NULL_TYPE_MEMBERS`].
pub fn is_null_type_member(lang: &str, member: &str) -> bool {
    lang_table(NULL_TYPE_MEMBERS, lang).contains(&member)
}

static RUST: &str = include_str!("stdlib/rust.txt");
/// CMake's built-in commands (`cmake --help-command-list`, 3.28). A
/// project `function(message)` overriding one stays reachable in its
/// own file but is never matched by name from another.
static CMAKE: &str = include_str!("stdlib/cmake.txt");
static PYTHON: &str = include_str!("stdlib/python.txt");
static GO: &str = include_str!("stdlib/go.txt");
static JAVASCRIPT: &str = include_str!("stdlib/javascript.txt");
static TYPESCRIPT: &str = include_str!("stdlib/typescript.txt");
static JAVA: &str = include_str!("stdlib/java.txt");
static KOTLIN: &str = include_str!("stdlib/kotlin.txt");
static C: &str = include_str!("stdlib/c.txt");
static CPP: &str = include_str!("stdlib/cpp.txt");
static CSHARP: &str = include_str!("stdlib/csharp.txt");
static BASH: &str = include_str!("stdlib/bash.txt");
static RUBY: &str = include_str!("stdlib/ruby.txt");
static PHP: &str = include_str!("stdlib/php.txt");
static OBJC: &str = include_str!("stdlib/objc.txt");
static R: &str = include_str!("stdlib/r.txt");
static SWIFT: &str = include_str!("stdlib/swift.txt");
static LUA: &str = include_str!("stdlib/lua.txt");
static DART: &str = include_str!("stdlib/dart.txt");
static SCALA: &str = include_str!("stdlib/scala.txt");
static HCL: &str = include_str!("stdlib/hcl.txt");
static ZIG: &str = include_str!("stdlib/zig.txt");
static GROOVY: &str = include_str!("stdlib/groovy.txt");
static JULIA: &str = include_str!("stdlib/julia.txt");
static PERL: &str = include_str!("stdlib/perl.txt");
static ELIXIR: &str = include_str!("stdlib/elixir.txt");
static ERLANG: &str = include_str!("stdlib/erlang.txt");
static FORTRAN: &str = include_str!("stdlib/fortran.txt");
static CLOJURE: &str = include_str!("stdlib/clojure.txt");
static HASKELL: &str = include_str!("stdlib/haskell.txt");
static OCAML: &str = include_str!("stdlib/ocaml.txt");
static SQL: &str = include_str!("stdlib/sql.txt");
/// QL: the primitive types, whose member predicates (`toString`,
/// `length`, …) are built in, and the `QlBuiltins` module.
static QL: &str = include_str!("stdlib/ql.txt");
// GLSL 4.60 built-in functions (§8), with the Vulkan extensions' subgroup,
// ray-tracing, mesh-shader and cooperative-matrix ones.
static GLSL: &str = include_str!("stdlib/glsl.txt");

fn parse(src: &str) -> HashSet<&str> {
    src.lines().filter(|l| !l.is_empty()).collect()
}

/// The Swift types [`swift_conformances`] lists.
pub const SWIFT_STD_TYPES: &[&str] = &[
    "Array",
    "ArraySlice",
    "Bool",
    "Character",
    "ContiguousArray",
    "Data",
    "Date",
    "Dictionary",
    "Double",
    "Float",
    "Int",
    "Int16",
    "Int32",
    "Int64",
    "Int8",
    "Set",
    "String",
    "Substring",
    "UInt",
    "UInt16",
    "UInt32",
    "UInt64",
    "UInt8",
    "URL",
    "UUID",
];

/// The protocols of the standard library whose extension methods a value of
/// the Swift type `ty` takes (`extension Collection { … }`, called on a
/// `String`); `None` for a type not listed. No type inherits from these.
pub fn swift_conformances(ty: &str) -> Option<&'static [&'static str]> {
    Some(match ty {
        "String" | "Substring" => &[
            "StringProtocol",
            "Collection",
            "Sequence",
            "BidirectionalCollection",
            "RangeReplaceableCollection",
            "Comparable",
            "Equatable",
            "Hashable",
            "Codable",
            "Encodable",
            "Decodable",
            "CustomStringConvertible",
            "LosslessStringConvertible",
        ],
        "Array" | "ArraySlice" | "ContiguousArray" | "Data" => &[
            "Collection",
            "Sequence",
            "BidirectionalCollection",
            "RandomAccessCollection",
            "MutableCollection",
            "RangeReplaceableCollection",
            "DataProtocol",
            "Equatable",
            "Hashable",
            "Codable",
            "Encodable",
            "Decodable",
        ],
        "Dictionary" | "Set" => &[
            "Collection",
            "Sequence",
            "SetAlgebra",
            "Equatable",
            "Hashable",
            "Codable",
            "Encodable",
            "Decodable",
        ],
        "Int" | "Int8" | "Int16" | "Int32" | "Int64" | "UInt" | "UInt8" | "UInt16"
        | "UInt32" | "UInt64" => &[
            "BinaryInteger",
            "FixedWidthInteger",
            "SignedInteger",
            "UnsignedInteger",
            "Numeric",
            "SignedNumeric",
            "AdditiveArithmetic",
            "Strideable",
            "Comparable",
            "Equatable",
            "Hashable",
            "Codable",
            "Encodable",
            "Decodable",
            "CustomStringConvertible",
            "LosslessStringConvertible",
        ],
        "Double" | "Float" => &[
            "BinaryFloatingPoint",
            "FloatingPoint",
            "Numeric",
            "SignedNumeric",
            "AdditiveArithmetic",
            "Strideable",
            "Comparable",
            "Equatable",
            "Hashable",
            "Codable",
            "Encodable",
            "Decodable",
            "CustomStringConvertible",
            "LosslessStringConvertible",
        ],
        "Bool" | "Character" | "Date" | "UUID" | "URL" => &[
            "Comparable",
            "Equatable",
            "Hashable",
            "Codable",
            "Encodable",
            "Decodable",
            "CustomStringConvertible",
            "LosslessStringConvertible",
        ],
        _ => return None,
    })
}

/// The superclass of a UIKit, AppKit or Foundation class, whose Swift
/// extensions its values take too (`extension UIView { … }`, called on a
/// `UILabel`).
pub fn swift_superclass(ty: &str) -> Option<&'static str> {
    Some(match ty {
        "NSMutableArray" => "NSArray",
        "NSMutableAttributedString" => "NSAttributedString",
        "NSPopUpButton" => "NSButton",
        "NSButton" | "NSImageView" | "NSSegmentedControl" | "NSSlider"
        | "NSTableView" | "NSTextField" => "NSControl",
        "NSMutableDictionary" => "NSDictionary",
        "NSApplication" | "NSView" | "NSViewController" | "NSWindow"
        | "NSWindowController" => "NSResponder",
        "NSMutableString" => "NSString",
        "NSOutlineView" => "NSTableView",
        "NSTextView" => "NSText",
        "NSSearchField" => "NSTextField",
        "NSMutableURLRequest" => "NSURLRequest",
        "NSControl" | "NSScrollView" | "NSSplitView" | "NSStackView"
        | "NSTableCellView" | "NSTableRowView" | "NSText" | "NSVisualEffectView" => {
            "NSView"
        }
        "NSPanel" => "NSWindow",
        "UICollectionViewCell" => "UICollectionReusableView",
        "UIButton" | "UIDatePicker" | "UIPageControl" | "UIRefreshControl"
        | "UISegmentedControl" | "UISlider" | "UIStepper" | "UISwitch"
        | "UITextField" => "UIControl",
        "UIApplication" | "UIView" | "UIViewController" => "UIResponder",
        "UICollectionView" | "UITableView" | "UITextView" => "UIScrollView",
        "UIActivityIndicatorView"
        | "UICollectionReusableView"
        | "UIControl"
        | "UIImageView"
        | "UILabel"
        | "UINavigationBar"
        | "UIPickerView"
        | "UIProgressView"
        | "UIScrollView"
        | "UISearchBar"
        | "UIStackView"
        | "UITabBar"
        | "UITableViewCell"
        | "UITableViewHeaderFooterView"
        | "UIToolbar"
        | "UIVisualEffectView"
        | "UIWindow" => "UIView",
        "UIAlertController"
        | "UICollectionViewController"
        | "UINavigationController"
        | "UIPageViewController"
        | "UISplitViewController"
        | "UITabBarController"
        | "UITableViewController" => "UIViewController",
        _ => return None,
    })
}

/// The .NET types an array is or converts to, whose extension methods it
/// takes (`static void Each<T>(this IEnumerable<T> xs)`).
pub const ARRAY_CONVERSIONS_CSHARP: &[&str] = &[
    "Array",
    "IEnumerable",
    "ICollection",
    "IList",
    "IReadOnlyCollection",
    "IReadOnlyList",
    "ReadOnlySpan",
    "Span",
    "object",
];

/// Get the stdlib symbol set for a language id.
/// Returns None for unrecognized languages.
pub fn stdlib_names(lang: &str) -> Option<&'static HashSet<&'static str>> {
    static CACHE: OnceLock<Vec<(&'static str, HashSet<&'static str>)>> = OnceLock::new();
    let all = CACHE.get_or_init(|| {
        vec![
            ("rust", parse(RUST)),
            ("python", parse(PYTHON)),
            ("go", parse(GO)),
            ("javascript", parse(JAVASCRIPT)),
            ("typescript", parse(TYPESCRIPT)),
            ("java", parse(JAVA)),
            ("kotlin", parse(KOTLIN)),
            ("c", parse(C)),
            ("cpp", parse(CPP)),
            ("csharp", parse(CSHARP)),
            ("bash", parse(BASH)),
            ("ruby", parse(RUBY)),
            ("php", parse(PHP)),
            ("objc", parse(OBJC)),
            ("r", parse(R)),
            ("swift", parse(SWIFT)),
            ("lua", parse(LUA)),
            ("dart", parse(DART)),
            ("scala", parse(SCALA)),
            ("hcl", parse(HCL)),
            ("zig", parse(ZIG)),
            ("glsl", parse(GLSL)),
            ("groovy", parse(GROOVY)),
            ("julia", parse(JULIA)),
            ("perl", parse(PERL)),
            ("elixir", parse(ELIXIR)),
            ("erlang", parse(ERLANG)),
            ("sql", parse(SQL)),
            ("ql", parse(QL)),
            ("fortran", parse(FORTRAN)),
            ("clojure", parse(CLOJURE)),
            ("haskell", parse(HASKELL)),
            ("ocaml", parse(OCAML)),
            ("cmake", parse(CMAKE)),
        ]
    });
    all.iter().find(|(id, _)| *id == lang).map(|(_, set)| set)
}

/// How a function-defining macro from outside the tree names the function
/// its body defines (`MACRO(args) { body }`). See
/// [`C_FN_DEFINING_MACROS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnMacroNaming {
    /// The first argument is the function's name: `BPF_KPROBE(name, …)`.
    First,
    /// `MACRO(Class, method)`: the method `method` of `Class`.
    OwnerMethod,
    /// `MACRO(suite, case)`: the test `case`, qualified `suite::case`.
    SuiteCase,
    /// `MACRO(params, suite, case)`: the test's parameters come first.
    ParamsSuiteCase,
    /// `MACRO(suite, case)` beside the test of that name: `suite::case`
    /// with this suffix.
    SuiteCaseSuffix(&'static str),
    /// `MACRO(group)`: the symbol the macro makes of its argument, between
    /// this prefix and suffix (`TEST_SETUP(Led)` is `TEST_Led_SETUP`).
    Symbol(&'static str, &'static str),
    /// `MACRO("description", …)`, the string perhaps after a fixture
    /// class: no identifier names it; the callable is `MACRO_at_<line>`
    /// and the description rides in the attribute.
    Described,
}

/// Macros of C libraries that stand for a function's whole parameter list.
/// A definition written with one carries it as an attribute, so a framework
/// rule can match the calling convention it declares.
pub const C_PARAMETER_MACROS: &[&str] = &[
    // PostgreSQL's version-1 calling convention (`fmgr.h`).
    "PG_FUNCTION_ARGS",
];

/// The attribute of a C function defined under Clang's
/// `__attribute__((overloadable))`: one of several of its name, told apart
/// by their parameters.
pub const C_OVERLOADABLE: &str = "overloadable";

/// Function-defining macros of C libraries and test harnesses whose
/// `#define` is outside the tree (`c_macro` expands in-tree ones). The
/// grammar reads `PHP_METHOD(Redis, get) { … }` as a call followed by a
/// stray block, or as a function named for the macro, so without this
/// table the body belongs to no callable (or to one named `PHP_METHOD`).
/// The callable carries the invocation text (`ZTEST(suite, case)`) as an
/// attribute, so a framework rule can match the macro by name.
///
/// The third field is whether C++ files read it too: `TEST` and `Test` in
/// C++ are gtest's (named for the macro, matched by the `gtest` rule) or
/// an in-class constructor, so they stay C-only; Catch2 and doctest share
/// the string-described `TEST_CASE` shape.
pub const C_FN_DEFINING_MACROS: &[(&str, FnMacroNaming, bool)] = &[
    // PHP / Zend extensions.
    ("PHP_METHOD", FnMacroNaming::OwnerMethod, true),
    ("ZEND_METHOD", FnMacroNaming::OwnerMethod, true),
    // libbpf program macros (bpf_tracing.h, bpf_core_read.h, usdt.bpf.h).
    ("BPF_PROG", FnMacroNaming::First, false),
    ("BPF_PROG2", FnMacroNaming::First, false),
    ("BPF_KPROBE", FnMacroNaming::First, false),
    ("BPF_KRETPROBE", FnMacroNaming::First, false),
    ("BPF_KSYSCALL", FnMacroNaming::First, false),
    ("BPF_KPROBE_SYSCALL", FnMacroNaming::First, false),
    ("BPF_UPROBE", FnMacroNaming::First, false),
    ("BPF_URETPROBE", FnMacroNaming::First, false),
    ("BPF_USDT", FnMacroNaming::First, false),
    // Zephyr ztest.
    ("ZTEST", FnMacroNaming::SuiteCase, true),
    ("ZTEST_F", FnMacroNaming::SuiteCase, true),
    ("ZTEST_USER", FnMacroNaming::SuiteCase, true),
    ("ZTEST_USER_F", FnMacroNaming::SuiteCase, true),
    // Criterion.
    ("Test", FnMacroNaming::SuiteCase, false),
    ("ParameterizedTest", FnMacroNaming::ParamsSuiteCase, false),
    (
        "ParameterizedTestParameters",
        FnMacroNaming::SuiteCaseSuffix("_param"),
        false,
    ),
    ("Theory", FnMacroNaming::ParamsSuiteCase, false),
    // Unity Fixture.
    ("TEST", FnMacroNaming::SuiteCase, false),
    ("IGNORE_TEST", FnMacroNaming::SuiteCase, false),
    (
        "TEST_SETUP",
        FnMacroNaming::Symbol("TEST_", "_SETUP"),
        false,
    ),
    (
        "TEST_TEAR_DOWN",
        FnMacroNaming::Symbol("TEST_", "_TEAR_DOWN"),
        false,
    ),
    (
        "TEST_GROUP_RUNNER",
        FnMacroNaming::Symbol("TEST_", "_GROUP_RUNNER"),
        false,
    ),
    // ESP-IDF / Unity test cases, Catch2 and doctest.
    ("TEST_CASE", FnMacroNaming::Described, true),
    ("TEST_CASE_MULTIPLE_STAGES", FnMacroNaming::Described, false),
    (
        "TEST_CASE_MULTIPLE_DEVICES",
        FnMacroNaming::Described,
        false,
    ),
    ("SCENARIO", FnMacroNaming::Described, true),
    ("TEST_CASE_METHOD", FnMacroNaming::Described, true),
    ("SCENARIO_METHOD", FnMacroNaming::Described, true),
    (
        "TEST_CASE_PERSISTENT_FIXTURE",
        FnMacroNaming::Described,
        true,
    ),
    // Catch2's and doctest's typed cases: type arguments follow the
    // description, which `c_family::parse_rewrite` hides from the grammar.
    ("TEMPLATE_TEST_CASE", FnMacroNaming::Described, true),
    ("TEMPLATE_TEST_CASE_SIG", FnMacroNaming::Described, true),
    ("TEMPLATE_TEST_CASE_METHOD", FnMacroNaming::Described, true),
    (
        "TEMPLATE_TEST_CASE_METHOD_SIG",
        FnMacroNaming::Described,
        true,
    ),
    ("TEMPLATE_PRODUCT_TEST_CASE", FnMacroNaming::Described, true),
    (
        "TEMPLATE_PRODUCT_TEST_CASE_SIG",
        FnMacroNaming::Described,
        true,
    ),
    (
        "TEMPLATE_PRODUCT_TEST_CASE_METHOD",
        FnMacroNaming::Described,
        true,
    ),
    (
        "TEMPLATE_PRODUCT_TEST_CASE_METHOD_SIG",
        FnMacroNaming::Described,
        true,
    ),
    ("TEMPLATE_LIST_TEST_CASE", FnMacroNaming::Described, true),
    (
        "TEMPLATE_LIST_TEST_CASE_METHOD",
        FnMacroNaming::Described,
        true,
    ),
    ("TEST_CASE_TEMPLATE", FnMacroNaming::Described, true),
    ("TEST_CASE_TEMPLATE_DEFINE", FnMacroNaming::Described, true),
    ("SCENARIO_TEMPLATE", FnMacroNaming::Described, true),
    ("SCENARIO_TEMPLATE_DEFINE", FnMacroNaming::Described, true),
    ("TEST_CASE_FIXTURE", FnMacroNaming::Described, true),
    // gMock's actions and matchers: `WillOnce(Act())` calls `Act`.
    ("ACTION", FnMacroNaming::First, true),
    ("ACTION_P", FnMacroNaming::First, true),
    ("ACTION_P2", FnMacroNaming::First, true),
    ("ACTION_P3", FnMacroNaming::First, true),
    ("ACTION_P4", FnMacroNaming::First, true),
    ("ACTION_P5", FnMacroNaming::First, true),
    ("ACTION_P6", FnMacroNaming::First, true),
    ("ACTION_P7", FnMacroNaming::First, true),
    ("ACTION_P8", FnMacroNaming::First, true),
    ("ACTION_P9", FnMacroNaming::First, true),
    ("ACTION_P10", FnMacroNaming::First, true),
    ("ACTION_TEMPLATE", FnMacroNaming::First, true),
    ("MATCHER", FnMacroNaming::First, true),
    ("MATCHER_P", FnMacroNaming::First, true),
    ("MATCHER_P2", FnMacroNaming::First, true),
    ("MATCHER_P3", FnMacroNaming::First, true),
    ("MATCHER_P4", FnMacroNaming::First, true),
    ("MATCHER_P5", FnMacroNaming::First, true),
    ("MATCHER_P6", FnMacroNaming::First, true),
    ("MATCHER_P7", FnMacroNaming::First, true),
    ("MATCHER_P8", FnMacroNaming::First, true),
    ("MATCHER_P9", FnMacroNaming::First, true),
    ("MATCHER_P10", FnMacroNaming::First, true),
];

/// Prefixes under which Catch2 (`CATCH_CONFIG_PREFIX_ALL`) and doctest
/// also spell their string-described macros (`DOCTEST_TEST_CASE("adds")`).
const TEST_MACRO_PREFIXES: &[&str] = &["CATCH_", "DOCTEST_"];

/// Macros whose block holds test cases and is no function body:
/// doctest's `TEST_SUITE("math") { TEST_CASE("adds") { … } }`.
pub const CPP_TEST_SUITE_MACROS: &[&str] = &["TEST_SUITE", "DOCTEST_TEST_SUITE"];

/// The naming rule of a function-defining macro, if `name` is one in
/// `language` (`c`, or `cpp`/`objc` reading the C++-safe entries).
pub fn fn_defining_macro(name: &str, cpp: bool) -> Option<FnMacroNaming> {
    let find = |name: &str| {
        C_FN_DEFINING_MACROS
            .iter()
            .find(|(m, _, in_cpp)| *m == name && (!cpp || *in_cpp))
            .map(|(_, n, _)| *n)
    };
    find(name).or_else(|| {
        TEST_MACRO_PREFIXES
            .iter()
            .filter(|_| cpp)
            .find_map(|p| find(name.strip_prefix(p)?))
            .filter(|n| *n == FnMacroNaming::Described)
    })
}

/// Declarations Zig's standard library looks for on a value's type and
/// calls itself (`std.fmt` with `{f}`, `std.json`), each with the numbers of
/// parameters it is called with.
pub const ZIG_STD_HOOKS: &[(&str, &[usize])] = &[
    ("format", &[2, 4]),
    ("formatNumber", &[3]),
    ("jsonStringify", &[2]),
    ("jsonParse", &[3]),
    ("jsonParseFromValue", &[3]),
];

/// C and C++ type keywords and the standard library's type names: never a
/// value, though a macro argument (`va_arg(ap, int)`, `luaM_newvector(L,
/// n, int)`) puts one where a value stands (WS27).
/// Well-known contracts declared outside every tree: a language's standard
/// library types and the matcher and handler bases of its standard test and
/// logging libraries, as `(language, base type, members)`. A member of a
/// class deriving (directly or through the tree's own classes) from the base
/// is called by the library through the contract, never by a call site of
/// the tree (Dart `Matcher.describe`, Java `Comparable.compareTo`, Python
/// `logging.Handler.emit`). A member ending in `*` is a prefix
/// (`ast.NodeVisitor.visit_*`). Only standard-library and test-library
/// types: framework bases are `rules.rs` base-type rows.
pub const OUTSIDE_CONTRACTS: &[(&str, &str, &[&str])] = &[
    // Dart core and package:matcher (the `test` package's matchers).
    (
        "dart",
        "Matcher",
        &["describe", "matches", "describeMismatch"],
    ),
    (
        "dart",
        "CustomMatcher",
        &["featureValueOf", "describe", "describeMismatch"],
    ),
    (
        "dart",
        "FeatureMatcher",
        &["typedMatches", "describe", "describeTypedMismatch"],
    ),
    ("dart", "Comparable", &["compareTo"]),
    ("dart", "Iterator", &["moveNext", "current"]),
    ("dart", "Iterable", &["iterator"]),
    ("dart", "IterableBase", &["iterator"]),
    ("dart", "ListBase", &["length", "[]", "[]="]),
    ("dart", "MapBase", &["[]", "[]=", "keys", "remove", "clear"]),
    // Apex: the interfaces of the platform's own classes.
    ("apex", "CacheBuilder", &["doLoad"]),
    ("apex", "Callable", &["call"]),
    ("apex", "Comparable", &["compareTo"]),
    ("apex", "Comparator", &["compare"]),
    ("apex", "DeployCallback", &["handleResult"]),
    ("apex", "Finalizer", &["execute"]),
    ("apex", "HttpCalloutMock", &["respond"]),
    ("apex", "InstallHandler", &["onInstall"]),
    ("apex", "Iterable", &["iterator"]),
    ("apex", "Iterator", &["hasNext", "next"]),
    ("apex", "StubProvider", &["handleMethodCall"]),
    ("apex", "UninstallHandler", &["onUninstall"]),
    ("apex", "WebServiceMock", &["doInvoke"]),
    // Java SE and Hamcrest (JUnit's matchers).
    ("java", "Comparable", &["compareTo"]),
    ("java", "Comparator", &["compare"]),
    ("java", "Iterator", &["hasNext", "next", "remove"]),
    ("java", "Iterable", &["iterator"]),
    ("java", "AutoCloseable", &["close"]),
    ("java", "Closeable", &["close"]),
    ("java", "Thread", &["run"]),
    ("java", "ThreadFactory", &["newThread"]),
    ("java", "InvocationHandler", &["invoke"]),
    ("java", "Supplier", &["get"]),
    ("java", "Function", &["apply"]),
    ("java", "BiFunction", &["apply"]),
    ("java", "Consumer", &["accept"]),
    ("java", "BiConsumer", &["accept"]),
    ("java", "Predicate", &["test"]),
    ("java", "UncaughtExceptionHandler", &["uncaughtException"]),
    (
        "java",
        "TypeSafeMatcher",
        &["matchesSafely", "describeTo", "describeMismatchSafely"],
    ),
    (
        "java",
        "BaseMatcher",
        &["matches", "describeTo", "describeMismatch"],
    ),
    (
        "java",
        "Matcher",
        &["matches", "describeTo", "describeMismatch"],
    ),
    (
        "java",
        "AbstractList",
        &["get", "size", "set", "add", "remove"],
    ),
    ("java", "AbstractMap", &["entrySet", "get", "put", "remove"]),
    ("java", "AbstractCollection", &["iterator", "size", "add"]),
    // Kotlin stdlib (and the Java types Kotlin code implements).
    ("kotlin", "Comparable", &["compareTo"]),
    ("kotlin", "Comparator", &["compare"]),
    ("kotlin", "Iterator", &["hasNext", "next"]),
    ("kotlin", "Iterable", &["iterator"]),
    ("kotlin", "AutoCloseable", &["close"]),
    ("kotlin", "Closeable", &["close"]),
    ("kotlin", "Thread", &["run"]),
    ("kotlin", "AbstractList", &["get", "size"]),
    ("kotlin", "AbstractIterator", &["computeNext"]),
    // Scala library.
    ("scala", "Ordered", &["compare"]),
    ("scala", "Ordering", &["compare"]),
    ("scala", "Iterator", &["hasNext", "next"]),
    ("scala", "Iterable", &["iterator"]),
    ("scala", "Runnable", &["run"]),
    ("scala", "AutoCloseable", &["close"]),
    // Groovy runs on the Java library.
    ("groovy", "Comparable", &["compareTo"]),
    ("groovy", "Comparator", &["compare"]),
    ("groovy", "Iterator", &["hasNext", "next", "remove"]),
    ("groovy", "Iterable", &["iterator"]),
    ("groovy", "Closeable", &["close"]),
    ("groovy", "Runnable", &["run"]),
    // .NET base class library.
    ("csharp", "IComparable", &["CompareTo"]),
    ("csharp", "IComparer", &["Compare"]),
    ("csharp", "IEquatable", &["Equals"]),
    ("csharp", "IEqualityComparer", &["Equals", "GetHashCode"]),
    ("csharp", "IEnumerable", &["GetEnumerator"]),
    ("csharp", "IEnumerator", &["MoveNext", "Reset", "Current"]),
    ("csharp", "IAsyncEnumerable", &["GetAsyncEnumerator"]),
    ("csharp", "IAsyncEnumerator", &["MoveNextAsync", "Current"]),
    ("csharp", "IAsyncDisposable", &["DisposeAsync"]),
    ("csharp", "ICloneable", &["Clone"]),
    ("csharp", "IFormattable", &["ToString"]),
    ("csharp", "IConvertible", &["ToType", "ToString"]),
    ("csharp", "IProgress", &["Report"]),
    ("csharp", "IObserver", &["OnNext", "OnError", "OnCompleted"]),
    ("csharp", "IObservable", &["Subscribe"]),
    (
        "csharp",
        "JsonConverter",
        &["Read", "Write", "CanConvert", "ReadJson", "WriteJson"],
    ),
    (
        "csharp",
        "TypeConverter",
        &["CanConvertFrom", "CanConvertTo", "ConvertFrom", "ConvertTo"],
    ),
    // Swift standard library.
    ("swift", "Equatable", &["=="]),
    ("swift", "Hashable", &["hash", "=="]),
    ("swift", "Comparable", &["<"]),
    ("swift", "CustomStringConvertible", &["description"]),
    (
        "swift",
        "CustomDebugStringConvertible",
        &["debugDescription"],
    ),
    ("swift", "Sequence", &["makeIterator"]),
    ("swift", "IteratorProtocol", &["next"]),
    ("swift", "Encodable", &["encode"]),
    ("swift", "Decodable", &["init"]),
    ("swift", "Codable", &["encode", "init"]),
    // TypeScript lib (an `implements` the checker holds to).
    ("typescript", "Iterator", &["next", "return", "throw"]),
    ("typescript", "AsyncIterator", &["next", "return", "throw"]),
    ("typescript", "Iterable", &["[Symbol.iterator]"]),
    // PHP's predefined interfaces.
    (
        "php",
        "ArrayAccess",
        &["offsetGet", "offsetSet", "offsetExists", "offsetUnset"],
    ),
    ("php", "Countable", &["count"]),
    ("php", "IteratorAggregate", &["getIterator"]),
    (
        "php",
        "Iterator",
        &["current", "key", "next", "rewind", "valid"],
    ),
    ("php", "JsonSerializable", &["jsonSerialize"]),
    ("php", "Serializable", &["serialize", "unserialize"]),
    // Ruby core mixins.
    ("ruby", "Comparable", &["<=>"]),
    ("ruby", "Enumerable", &["each"]),
    // Python standard library.
    (
        "python",
        "Handler",
        &["emit", "flush", "close", "handleError"],
    ),
    ("python", "StreamHandler", &["emit", "flush"]),
    (
        "python",
        "Formatter",
        &["format", "formatTime", "formatException"],
    ),
    ("python", "Filter", &["filter"]),
    (
        "python",
        "JSONEncoder",
        &["default", "encode", "iterencode"],
    ),
    ("python", "Thread", &["run"]),
    (
        "python",
        "BaseRequestHandler",
        &["handle", "setup", "finish"],
    ),
    (
        "python",
        "StreamRequestHandler",
        &["handle", "setup", "finish"],
    ),
    (
        "python",
        "BaseHTTPRequestHandler",
        &["do_*", "log_message", "handle"],
    ),
    (
        "python",
        "SimpleHTTPRequestHandler",
        &["do_*", "log_message"],
    ),
    ("python", "HTMLParser", &["handle_*"]),
    ("python", "NodeVisitor", &["visit_*", "generic_visit"]),
    ("python", "NodeTransformer", &["visit_*", "generic_visit"]),
    (
        "python",
        "Cmd",
        &[
            "do_*",
            "help_*",
            "complete_*",
            "default",
            "emptyline",
            "precmd",
            "postcmd",
            "preloop",
            "postloop",
        ],
    ),
];

/// Whether `member` of a class deriving from the outside `base` is a
/// contract member the library calls ([`OUTSIDE_CONTRACTS`]).
pub fn is_outside_contract_member(lang: &str, base: &str, member: &str) -> bool {
    OUTSIDE_CONTRACTS
        .iter()
        .filter(|(l, b, _)| *l == lang && *b == base)
        .any(|(_, _, members)| {
            members.iter().any(|m| match m.strip_suffix('*') {
                Some(prefix) => member.starts_with(prefix) && member.len() > prefix.len(),
                None => *m == member,
            })
        })
}

/// TypeScript utility types whose value has the members of their first
/// type argument (`Partial<Repo>` is read as `Repo`).
pub const TS_MEMBER_PRESERVING_TYPES: &[&str] = &[
    "Partial",
    "Readonly",
    "Required",
    "NonNullable",
    "Pick",
    "Omit",
];

/// TypeScript utility types that compute another type (`ReturnType<typeof
/// f>`, `Record<K, V>`, `Awaited<T>`): no class of that name exists, and
/// the computed type is not written, so a binding annotated with one is
/// untyped.
pub const TS_TYPE_OPERATORS: &[&str] = &[
    "ReturnType",
    "InstanceType",
    "Awaited",
    "Parameters",
    "ConstructorParameters",
    "ThisParameterType",
    "OmitThisParameter",
    "ThisType",
    "Record",
    "Exclude",
    "Extract",
    "Uppercase",
    "Lowercase",
    "Capitalize",
    "Uncapitalize",
    "NoInfer",
];

/// Classes whose instances forward every member to another object, built
/// or found later (werkzeug `LocalProxy`, Django `SimpleLazyObject`,
/// `wrapt.ObjectProxy`, celery's `Proxy`, a JavaScript `new Proxy(…)`): a
/// binding built from one has the members of what it stands for, not of
/// the proxy class, so it is never typed by it.
pub const PROXY_CONSTRUCTORS: &[&str] = &[
    "LocalProxy",
    "SimpleLazyObject",
    "LazyObject",
    "ObjectProxy",
    "CallableObjectProxy",
    "Proxy",
    "PromiseProxy",
    "LazyProxy",
];

/// C# keywords naming a `System` type: a call through one
/// (`string.IsNullOrEmpty`, `int.Parse`) is the standard library's.
pub const CSHARP_TYPE_KEYWORDS: &[&str] = &[
    "string", "object", "bool", "byte", "sbyte", "char", "decimal", "double", "float",
    "int", "uint", "long", "ulong", "short", "ushort", "nint", "nuint",
];

pub const C_TYPE_NAMES: &[&str] = &[
    "auto",
    "bool",
    "char",
    "char8_t",
    "char16_t",
    "char32_t",
    "const",
    "double",
    "float",
    "int",
    "long",
    "short",
    "signed",
    "unsigned",
    "void",
    "volatile",
    "wchar_t",
    "_Bool",
    "_Complex",
    "size_t",
    "ssize_t",
    "ptrdiff_t",
    "intptr_t",
    "uintptr_t",
    "intmax_t",
    "uintmax_t",
    "off_t",
    "int8_t",
    "int16_t",
    "int32_t",
    "int64_t",
    "uint8_t",
    "uint16_t",
    "uint32_t",
    "uint64_t",
    "va_list",
    "FILE",
    "nullptr_t",
];

// ---------------------------------------------------------------------
// `--externals` boundary tables.
//
// Read only by `cgg_resolve::externals` and the `--externals` extraction
// walk (`cgg_lang::externals`). Nothing here changes resolution.
// ---------------------------------------------------------------------

/// Module-path roots that are the language's standard library, as an
/// import or a written qualifier names them. A module equal to a root, or
/// starting with a root followed by a separator, is stdlib. Complements
/// the flat `stdlib/*.txt` vocabularies, which list call names.
pub const STDLIB_ROOTS: &[(&str, &[&str])] = &[
    ("rust", &["std", "core", "alloc", "proc_macro", "test"]),
    ("java", &["java", "javax", "jdk", "sun", "com.sun"]),
    ("kotlin", &["kotlin", "java", "javax"]),
    ("scala", &["scala", "java", "javax"]),
    (
        "groovy",
        &["groovy", "java", "javax", "org.codehaus.groovy"],
    ),
    (
        "clojure",
        &[
            "clojure.core",
            "clojure.string",
            "clojure.set",
            "clojure.java",
            "clojure.walk",
            "clojure.edn",
            "clojure.pprint",
            "clojure.test",
            "clojure.zip",
            "clojure.data",
            "clojure.repl",
            "java",
            "javax",
        ],
    ),
    ("csharp", &["System", "Microsoft.CSharp", "Microsoft.Win32"]),
    ("fsharp", &["System", "FSharp.Core", "Microsoft.FSharp"]),
    ("powershell", &["Microsoft.PowerShell", "System"]),
    ("dart", &["dart:"]),
    ("zig", &["std", "builtin", "root"]),
    ("lean", &["Init", "Lean", "Std"]),
    ("nix", &["builtins", "<nixpkgs/lib>"]),
    (
        "elixir",
        &[
            "Kernel",
            "Enum",
            "String",
            "Map",
            "List",
            "Keyword",
            "Process",
            "GenServer",
            "Supervisor",
            "Agent",
            "Task",
            "Logger",
            "File",
            "Path",
            "IO",
            "System",
            "Application",
            "Code",
            "Module",
            "Registry",
            "Stream",
            "Regex",
            "DateTime",
            "Date",
            "Time",
            "NaiveDateTime",
            "URI",
            "Base",
            "Integer",
            "Float",
            "Tuple",
            "Atom",
            "Access",
            "Exception",
            "ExUnit",
            "Mix",
            "EEx",
            "Port",
            "Node",
            "MapSet",
            "Range",
            "Inspect",
            "Protocol",
            "Calendar",
            "Version",
            "Bitwise",
        ],
    ),
    // `base` (and the GHC boot libraries every install ships), module by
    // module: `Data.Aeson` is a package, `Data.List` is not.
    (
        "haskell",
        &[
            "Prelude",
            "Data.List",
            "Data.Maybe",
            "Data.Char",
            "Data.Either",
            "Data.Function",
            "Data.Foldable",
            "Data.Traversable",
            "Data.IORef",
            "Data.STRef",
            "Data.Monoid",
            "Data.Semigroup",
            "Data.Ord",
            "Data.Bits",
            "Data.Word",
            "Data.Int",
            "Data.Ratio",
            "Data.Complex",
            "Data.Functor",
            "Data.Kind",
            "Data.Proxy",
            "Data.Void",
            "Data.Coerce",
            "Data.Typeable",
            "Data.Dynamic",
            "Data.String",
            "Data.Tuple",
            "Data.Bool",
            "Data.Eq",
            "Data.Fixed",
            "Data.Unique",
            "Data.Version",
            "Data.List.NonEmpty",
            "Data.Bifunctor",
            "Data.Map",
            "Data.Set",
            "Data.IntMap",
            "Data.IntSet",
            "Data.Sequence",
            "Data.Tree",
            "Data.Graph",
            "Data.ByteString",
            "Data.Text",
            "Data.Array",
            "Control.Monad",
            "Control.Applicative",
            "Control.Exception",
            "Control.Concurrent",
            "Control.Arrow",
            "Control.Category",
            "Control.DeepSeq",
            "System.IO",
            "System.Exit",
            "System.Environment",
            "System.Info",
            "System.Mem",
            "System.Timeout",
            "System.CPUTime",
            "System.Directory",
            "System.FilePath",
            "System.Process",
            "System.Posix",
            "Text.Printf",
            "Text.Read",
            "Text.Show",
            "Foreign",
            "GHC",
            "Numeric",
            "Debug.Trace",
            "Unsafe.Coerce",
            "Type.Reflection",
        ],
    ),
    (
        "ocaml",
        &[
            "Stdlib",
            "List",
            "Array",
            "String",
            "Bytes",
            "Char",
            "Printf",
            "Format",
            "Hashtbl",
            "Map",
            "Set",
            "Buffer",
            "Option",
            "Result",
            "Seq",
            "Fun",
            "Int",
            "Float",
            "Sys",
            "Filename",
            "Printexc",
            "Lazy",
            "Queue",
            "Stack",
            "Random",
            "Lexing",
            "Parsing",
            "Scanf",
            "Gc",
            "Arg",
            "In_channel",
            "Out_channel",
            "Unix",
            "Str",
            "Thread",
            "Mutex",
            "Condition",
            "Domain",
            "Atomic",
            "Effect",
        ],
    ),
    (
        "julia",
        &[
            "Base",
            "Core",
            "LinearAlgebra",
            "Statistics",
            "Random",
            "Dates",
            "Printf",
            "Test",
            "Distributed",
            "SparseArrays",
            "Serialization",
            "Sockets",
            "Logging",
            "Markdown",
            "InteractiveUtils",
            "Pkg",
            "SHA",
            "UUIDs",
            "Unicode",
            "DelimitedFiles",
            "Mmap",
            "Libdl",
            "Profile",
            "REPL",
            "TOML",
            "Downloads",
            "Tar",
            "FileWatching",
        ],
    ),
    (
        "r",
        &[
            "base",
            "stats",
            "utils",
            "methods",
            "graphics",
            "grDevices",
            "datasets",
            "tools",
            "parallel",
            "grid",
            "splines",
            "stats4",
            "tcltk",
            "compiler",
        ],
    ),
    (
        "lua",
        &[
            "string",
            "table",
            "os",
            "io",
            "math",
            "coroutine",
            "debug",
            "package",
            "utf8",
            "bit32",
            "jit",
        ],
    ),
    (
        "swift",
        &[
            "Swift",
            "Foundation",
            "Dispatch",
            "XCTest",
            "os",
            "Darwin",
            "Glibc",
            "Combine",
            "Observation",
            "Testing",
        ],
    ),
    ("objc", &["Foundation"]),
    (
        "fortran",
        &[
            "iso_c_binding",
            "iso_fortran_env",
            "ieee_arithmetic",
            "ieee_exceptions",
            "ieee_features",
            "omp_lib",
        ],
    ),
    ("vhdl", &["ieee", "std"]),
    ("proto", &["google/protobuf/"]),
    ("smithy", &["smithy.api"]),
    ("starlark", &["@bazel_tools"]),
    (
        "erlang",
        &[
            "kernel",
            "stdlib",
            "erts",
            "lists",
            "maps",
            "io",
            "io_lib",
            "gen_server",
            "gen_statem",
            "gen_event",
            "supervisor",
            "application",
            "ets",
            "dets",
            "mnesia",
            "file",
            "filename",
            "os",
            "erlang",
            "string",
            "binary",
            "proplists",
            "dict",
            "orddict",
            "sets",
            "ordsets",
            "gb_trees",
            "gb_sets",
            "queue",
            "timer",
            "calendar",
            "crypto",
            "ssl",
            "inets",
            "httpc",
            "logger",
            "rand",
            "unicode",
            "re",
            "math",
            "code",
            "init",
            "net_kernel",
            "rpc",
            "global",
            "pg",
            "persistent_term",
            "atomics",
            "counters",
            "zlib",
            "base64",
            "uri_string",
            "eunit",
            "ct",
            "error_logger",
            "lager",
        ],
    ),
    ("javascript", &["node:"]),
    ("typescript", &["node:"]),
];

/// The library a stdlib call with no import evidence is attributed to.
pub const STDLIB_LIBRARY_NAMES: &[(&str, &str)] = &[
    ("rust", "std"),
    ("python", "builtins"),
    ("kivy", "kivy-builtins"),
    ("javascript", "ecmascript"),
    ("typescript", "ecmascript"),
    ("go", "builtin"),
    ("java", "java.lang"),
    ("kotlin", "kotlin"),
    ("scala", "scala"),
    ("groovy", "groovy"),
    ("c", "libc"),
    ("cpp", "std"),
    ("objc", "Foundation"),
    ("csharp", "System"),
    ("fsharp", "FSharp.Core"),
    ("bash", "shell"),
    ("powershell", "Microsoft.PowerShell"),
    ("ruby", "core"),
    ("swift", "Swift"),
    ("lua", "lua"),
    ("php", "php"),
    ("dart", "dart:core"),
    ("hcl", "terraform"),
    ("zig", "std"),
    ("r", "base"),
    ("julia", "Base"),
    ("perl", "CORE"),
    ("elixir", "Kernel"),
    ("erlang", "erlang"),
    ("fortran", "intrinsic"),
    ("clojure", "clojure.core"),
    ("haskell", "Prelude"),
    ("ocaml", "Stdlib"),
    ("solidity", "solidity"),
    ("starlark", "starlark"),
    ("cmake", "cmake"),
    ("nix", "builtins"),
    ("verilog", "system-tasks"),
    ("vhdl", "std"),
    ("lean", "Init"),
    ("asm", "asm"),
    ("smithy", "smithy.api"),
    ("proto", "google.protobuf"),
    ("graphql", "graphql"),
    ("openapi", "openapi"),
    ("ql", "ql-builtins"),
    ("asyncapi", "asyncapi"),
];

/// Calls that run an external program, per language: a qualified callee
/// suffix (`subprocess.run`, `exec.Command`) or a bare name. The program
/// is a string literal argument (its first word): the first argument
/// unless `PROCESS_PROGRAM_ARGS` names another one. A program that hands
/// a command line to a shell (`sh -c "make all"`, `cmd /c dir`) is read
/// as the program that line runs (`SHELL_COMMAND_FLAGS`), and a command
/// that runs the one after it (`sudo make`) as that one
/// (`COMMAND_WRAPPERS`).
///
/// Calls that only fork the running program, starting no other, are in
/// `PROCESS_FORK_APIS`. Starting the same program's own code in a worker
/// (Python `multiprocessing`, Node `worker_threads`, R `mcparallel`) is
/// neither: the code it runs is the tree's.
pub const PROCESS_SPAWN_APIS: &[(&str, &[&str])] = &[
    (
        "rust",
        &[
            "Command::new",
            "duct::cmd",
            "nix::unistd::execv",
            "nix::unistd::execve",
            "nix::unistd::execvp",
            "nix::unistd::execvpe",
            "nix::unistd::fexecve",
            "libc::system",
            "libc::popen",
            "libc::execl",
            "libc::execle",
            "libc::execlp",
            "libc::execv",
            "libc::execve",
            "libc::execvp",
            "libc::execvpe",
            "libc::posix_spawn",
            "libc::posix_spawnp",
        ],
    ),
    (
        "python",
        &[
            "subprocess.run",
            "subprocess.call",
            "subprocess.check_call",
            "subprocess.check_output",
            "subprocess.Popen",
            "subprocess.getoutput",
            "subprocess.getstatusoutput",
            "commands.getoutput",
            "commands.getstatusoutput",
            "os.system",
            "os.popen",
            "os.popen2",
            "os.popen3",
            "os.popen4",
            "os.execv",
            "os.execvp",
            "os.execve",
            "os.execvpe",
            "os.execl",
            "os.execle",
            "os.execlp",
            "os.execlpe",
            "os.spawnv",
            "os.spawnve",
            "os.spawnvp",
            "os.spawnvpe",
            "os.spawnl",
            "os.spawnle",
            "os.spawnlp",
            "os.spawnlpe",
            "os.posix_spawn",
            "os.posix_spawnp",
            "os.startfile",
            "asyncio.create_subprocess_exec",
            "asyncio.create_subprocess_shell",
            "pty.spawn",
            "pexpect.spawn",
            "pexpect.run",
        ],
    ),
    ("javascript", JS_SPAWNS),
    ("typescript", JS_SPAWNS),
    (
        "go",
        &[
            "exec.Command",
            "exec.CommandContext",
            "exec.Cmd",
            "syscall.Exec",
            "syscall.ForkExec",
            "syscall.StartProcess",
            "unix.Exec",
            "os.StartProcess",
        ],
    ),
    (
        "java",
        &[
            "Runtime.exec",
            "getRuntime().exec",
            "ProcessBuilder",
            "commons.exec.CommandLine.parse",
            "commons.exec.CommandLine",
        ],
    ),
    (
        "kotlin",
        &["Runtime.exec", "getRuntime().exec", "ProcessBuilder"],
    ),
    (
        "scala",
        &[
            "Runtime.exec",
            "getRuntime().exec",
            "ProcessBuilder",
            "Process",
        ],
    ),
    (
        "groovy",
        &["Runtime.exec", "getRuntime().exec", "ProcessBuilder"],
    ),
    (
        "clojure",
        &[
            "sh",
            "clojure.java.shell/sh",
            "ProcessBuilder.",
            "babashka.process/process",
            "babashka.process/shell",
            "babashka.process/sh",
            "babashka.process/exec",
        ],
    ),
    (
        "csharp",
        &[
            "Process.Start",
            "ProcessStartInfo",
            "CliWrap.Cli.Wrap",
            "Cli.Wrap",
        ],
    ),
    ("fsharp", &["Process.Start", "ProcessStartInfo"]),
    (
        "powershell",
        &["Start-Process", "Invoke-Expression", "Invoke-Item", "&"],
    ),
    ("c", C_SPAWNS),
    ("cpp", CPP_SPAWNS),
    ("objc", OBJC_SPAWNS),
    (
        "swift",
        &[
            "Process.run",
            "Process.launch",
            "Process.launchedProcess",
            "posix_spawn",
            "posix_spawnp",
            "system",
            "execv",
            "execvp",
            "execve",
            "NSWorkspace.launchApplication",
            "NSWorkspace.openApplication",
        ],
    ),
    (
        "ruby",
        &[
            "system",
            "spawn",
            "exec",
            "Open3.capture2",
            "Open3.capture2e",
            "Open3.capture3",
            "Open3.popen3",
            "Open3.popen2",
            "Open3.popen2e",
            "Open3.pipeline",
            "Open3.pipeline_r",
            "Open3.pipeline_w",
            "Open3.pipeline_rw",
            "Open3.pipeline_start",
            "IO.popen",
            "Process.spawn",
            "Process.exec",
            "PTY.spawn",
            "Kernel.system",
            "Kernel.spawn",
            "Kernel.exec",
            "Kernel.`",
        ],
    ),
    (
        "php",
        &[
            "exec",
            "shell_exec",
            "system",
            "passthru",
            "proc_open",
            "popen",
            "pcntl_exec",
            "Component.Process.Process",
            "Component.Process.Process.fromShellCommandline",
        ],
    ),
    (
        "perl",
        &[
            "system",
            "exec",
            "qx",
            "readpipe",
            "IPC::Open3::open3",
            "IPC::Open2::open2",
            "open3",
            "open2",
            "IPC::Run::run",
            "IPC::Run::start",
            "IPC::Run3::run3",
            "run3",
            "IPC::Cmd::run",
            "IPC::Cmd::run_forked",
            "IPC::System::Simple::system",
            "IPC::System::Simple::capture",
            "IPC::System::Simple::run",
            "capturex",
            "systemx",
        ],
    ),
    (
        "lua",
        &[
            "os.execute",
            "io.popen",
            "posix.exec",
            "posix.execp",
            "unistd.exec",
            "unistd.execp",
        ],
    ),
    (
        "r",
        &[
            "system",
            "system2",
            "shell",
            "pipe",
            "processx::run",
            "processx::process",
            "sys::exec_wait",
            "sys::exec_background",
            "sys::exec_internal",
        ],
    ),
    (
        "julia",
        &[
            "run",
            "pipeline",
            "open",
            "read",
            "readchomp",
            "readlines",
            "success",
        ],
    ),
    ("dart", &["Process.run", "Process.start", "Process.runSync"]),
    (
        "zig",
        &[
            "std.process.Child.init",
            "std.process.Child.run",
            "Child.init",
            "Child.run",
            "std.process.execv",
            "std.process.execve",
            "process.Child.init",
            "process.Child.run",
            "process.execv",
            "std.posix.execvpeZ",
            "std.os.execvpeZ",
        ],
    ),
    (
        "elixir",
        &["System.cmd", "System.shell", ":os.cmd", "Port.open"],
    ),
    ("erlang", &["os:cmd", "open_port", "erlang:open_port"]),
    (
        "haskell",
        &[
            "System.Process.callCommand",
            "callCommand",
            "callProcess",
            "readProcess",
            "readProcessWithExitCode",
            "readCreateProcess",
            "readCreateProcessWithExitCode",
            "createProcess",
            "spawnProcess",
            "spawnCommand",
            "system",
            "rawSystem",
            "proc",
            "shell",
            "executeFile",
            "System.Posix.Process.executeFile",
            "runProcess",
            "readProcess_",
        ],
    ),
    (
        "ocaml",
        &[
            "Unix.system",
            "Unix.create_process",
            "Unix.create_process_env",
            "Unix.open_process_in",
            "Unix.open_process_out",
            "Unix.open_process",
            "Unix.open_process_full",
            "Unix.open_process_args_in",
            "Unix.open_process_args_out",
            "Unix.open_process_args",
            "Unix.open_process_args_full",
            "Unix.execv",
            "Unix.execve",
            "Unix.execvp",
            "Unix.execvpe",
            "Sys.command",
        ],
    ),
    ("fortran", &["execute_command_line", "system"]),
    (
        "cmake",
        &["execute_process", "add_custom_command", "add_custom_target"],
    ),
    (
        "nix",
        &[
            "runCommand",
            "pkgs.runCommand",
            "runCommandLocal",
            "runCommandCC",
            "runCommandNoCC",
            "writeShellScript",
            "writeShellScriptBin",
            "writeShellApplication",
            "pkgs.runCommandLocal",
            "pkgs.runCommandCC",
            "pkgs.writeShellScript",
            "pkgs.writeShellScriptBin",
            "pkgs.writeShellApplication",
        ],
    ),
    (
        "starlark",
        &[
            "genrule",
            "ctx.actions.run",
            "ctx.actions.run_shell",
            "repository_ctx.execute",
            "rctx.execute",
            "module_ctx.execute",
        ],
    ),
    (
        "lean",
        &["IO.Process.spawn", "IO.Process.output", "IO.Process.run"],
    ),
    ("sql", &["xp_cmdshell"]),
];

/// The JavaScript and TypeScript process APIs. A bare name counts only
/// when one of `JS_SPAWN_MODULES` binds it.
const JS_SPAWNS: &[&str] = &[
    "child_process.exec",
    "child_process.execSync",
    "child_process.execFile",
    "child_process.execFileSync",
    "child_process.spawn",
    "child_process.spawnSync",
    "child_process.fork",
    "execa",
    "execaSync",
    "execaCommand",
    "execaCommandSync",
    "execaNode",
    "execa.command",
    "execa.commandSync",
    "execa.sync",
    "execa.node",
    "execSync",
    "execFileSync",
    "spawnSync",
    "execFile",
    "spawn",
    "exec",
    "fork",
    "$",
    "shelljs.exec",
    "cross-spawn",
    "cross-spawn.sync",
    "Deno.run",
    "Deno.Command",
    "Bun.spawn",
    "Bun.spawnSync",
];

/// JavaScript process modules whose default export is itself the spawn
/// function, so a call of whatever name binds it spawns a process.
pub const JS_CALLABLE_SPAWN_MODULES: &[&str] =
    &["execa", "cross-spawn", "child-process-promise"];

/// The modules a bare JavaScript/TypeScript process API name must be
/// bound to (`const { exec } = require('child_process')`): the same
/// names are everyday method and function names elsewhere.
pub const JS_SPAWN_MODULES: &[&str] = &[
    "child_process",
    "node:child_process",
    "child-process-promise",
    "execa",
    "cross-spawn",
    "shelljs",
    "@actions/exec",
    "zx",
    "bun",
];

const C_SPAWNS: &[&str] = &[
    "system",
    "_wsystem",
    "popen",
    "execl",
    "execlp",
    "execle",
    "execv",
    "execvp",
    "execvpe",
    "execve",
    "execvP",
    "fexecve",
    "posix_spawn",
    "posix_spawnp",
    "CreateProcessA",
    "CreateProcessW",
    "CreateProcessAsUserA",
    "CreateProcessAsUserW",
    "CreateProcessWithLogonW",
    "CreateProcessWithTokenW",
    "ShellExecuteA",
    "ShellExecuteW",
    "ShellExecuteExA",
    "ShellExecuteExW",
    "WinExec",
    "_popen",
    "_wpopen",
    "_execl",
    "_execle",
    "_execlp",
    "_execlpe",
    "_execv",
    "_execve",
    "_execvp",
    "_execvpe",
    "_spawnl",
    "_spawnle",
    "_spawnlp",
    "_spawnlpe",
    "_spawnv",
    "_spawnve",
    "_spawnvp",
    "_spawnvpe",
    "g_spawn_async",
    "g_spawn_sync",
    "g_spawn_command_line_async",
    "g_spawn_command_line_sync",
];

const CPP_SPAWNS: &[&str] = &[
    "system",
    "_wsystem",
    "popen",
    "execl",
    "execlp",
    "execle",
    "execv",
    "execvp",
    "execvpe",
    "execve",
    "fexecve",
    "posix_spawn",
    "posix_spawnp",
    "CreateProcessA",
    "CreateProcessW",
    "CreateProcessAsUserA",
    "CreateProcessAsUserW",
    "CreateProcessWithLogonW",
    "CreateProcessWithTokenW",
    "ShellExecuteA",
    "ShellExecuteW",
    "ShellExecuteExA",
    "ShellExecuteExW",
    "WinExec",
    "_popen",
    "_wpopen",
    "_execl",
    "_execlp",
    "_execv",
    "_execvp",
    "_spawnl",
    "_spawnlp",
    "_spawnv",
    "_spawnvp",
    "boost::process::system",
    "boost::process::child",
    "boost::process::spawn",
    "bp::system",
    "bp::child",
    "bp::spawn",
    "QProcess::start",
    "QProcess::execute",
    "QProcess::startDetached",
    "g_spawn_async",
    "g_spawn_sync",
    "g_spawn_command_line_async",
    "g_spawn_command_line_sync",
];

const OBJC_SPAWNS: &[&str] = &[
    "system",
    "popen",
    "execl",
    "execlp",
    "execv",
    "execvp",
    "execve",
    "posix_spawn",
    "posix_spawnp",
    "NSTask.launchedTaskWithLaunchPath",
    "launchedTaskWithLaunchPath",
    "launchedTaskWithExecutableURL",
    "launchApplication",
    "openApplicationAtURL",
    "NSTask.launch",
    "NSTask.launchAndReturnError",
];

/// Calls that fork the running program without starting another one: a
/// `process` exit whose library is `FORK_LIBRARY`, named by the API.
/// Matched like `PROCESS_SPAWN_APIS`.
pub const PROCESS_FORK_APIS: &[(&str, &[&str])] = &[
    ("c", C_FORKS),
    ("cpp", C_FORKS),
    ("objc", &["fork", "vfork", "daemon", "forkpty"]),
    ("swift", &["fork", "vfork", "daemon"]),
    (
        "rust",
        &[
            "nix::unistd::fork",
            "nix::unistd::daemon",
            "libc::fork",
            "libc::vfork",
            "libc::daemon",
        ],
    ),
    ("python", &["os.fork", "os.forkpty", "pty.fork"]),
    (
        "ruby",
        &["fork", "Process.fork", "Kernel.fork", "Process.daemon"],
    ),
    ("perl", &["fork"]),
    ("php", &["pcntl_fork"]),
    (
        "haskell",
        &["forkProcess", "System.Posix.Process.forkProcess"],
    ),
    ("ocaml", &["Unix.fork"]),
    ("lua", &["posix.fork", "unistd.fork"]),
    ("r", &["parallel::mcfork"]),
    ("zig", &["std.posix.fork", "std.os.fork", "posix.fork"]),
];

const C_FORKS: &[&str] = &[
    "fork", "vfork", "_Fork", "daemon", "forkpty", "clone", "clone3",
];

/// The library of a fork exit (`PROCESS_FORK_APIS`).
pub const FORK_LIBRARY: &str = "<fork>";

/// Where a process API's program is when it is not the first argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgramArg {
    /// The first of these positional arguments that is a literal
    /// (`CreateProcessA(NULL, "cmd …")` reads 0, then 1).
    Positions(&'static [usize]),
    /// A keyword argument or a field of the first argument
    /// (`ctx.actions.run(executable = "gcc")`, `Deno.run({ cmd: [...] })`,
    /// Lean `{ cmd := "git" }`).
    Key(&'static [&'static str]),
}

/// `(language, API entry, where its program is)`, for the APIs of
/// `PROCESS_SPAWN_APIS` whose program is not their first argument.
pub const PROCESS_PROGRAM_ARGS: &[(&str, &str, ProgramArg)] = &[
    ("c", "CreateProcessA", ProgramArg::Positions(&[0, 1])),
    ("c", "CreateProcessW", ProgramArg::Positions(&[0, 1])),
    ("c", "CreateProcessAsUserA", ProgramArg::Positions(&[1, 2])),
    ("c", "CreateProcessAsUserW", ProgramArg::Positions(&[1, 2])),
    (
        "c",
        "CreateProcessWithLogonW",
        ProgramArg::Positions(&[4, 5]),
    ),
    (
        "c",
        "CreateProcessWithTokenW",
        ProgramArg::Positions(&[2, 3]),
    ),
    ("c", "ShellExecuteA", ProgramArg::Positions(&[2])),
    ("c", "ShellExecuteW", ProgramArg::Positions(&[2])),
    ("c", "posix_spawn", ProgramArg::Positions(&[1])),
    ("c", "posix_spawnp", ProgramArg::Positions(&[1])),
    ("c", "_spawnl", ProgramArg::Positions(&[1])),
    ("c", "_spawnle", ProgramArg::Positions(&[1])),
    ("c", "_spawnlp", ProgramArg::Positions(&[1])),
    ("c", "_spawnlpe", ProgramArg::Positions(&[1])),
    ("c", "_spawnv", ProgramArg::Positions(&[1])),
    ("c", "_spawnve", ProgramArg::Positions(&[1])),
    ("c", "_spawnvp", ProgramArg::Positions(&[1])),
    ("c", "_spawnvpe", ProgramArg::Positions(&[1])),
    ("c", "g_spawn_async", ProgramArg::Positions(&[1])),
    ("c", "g_spawn_sync", ProgramArg::Positions(&[1])),
    ("cpp", "CreateProcessA", ProgramArg::Positions(&[0, 1])),
    ("cpp", "CreateProcessW", ProgramArg::Positions(&[0, 1])),
    (
        "cpp",
        "CreateProcessAsUserA",
        ProgramArg::Positions(&[1, 2]),
    ),
    (
        "cpp",
        "CreateProcessAsUserW",
        ProgramArg::Positions(&[1, 2]),
    ),
    (
        "cpp",
        "CreateProcessWithLogonW",
        ProgramArg::Positions(&[4, 5]),
    ),
    (
        "cpp",
        "CreateProcessWithTokenW",
        ProgramArg::Positions(&[2, 3]),
    ),
    ("cpp", "ShellExecuteA", ProgramArg::Positions(&[2])),
    ("cpp", "ShellExecuteW", ProgramArg::Positions(&[2])),
    ("cpp", "posix_spawn", ProgramArg::Positions(&[1])),
    ("cpp", "posix_spawnp", ProgramArg::Positions(&[1])),
    ("cpp", "_spawnl", ProgramArg::Positions(&[1])),
    ("cpp", "_spawnlp", ProgramArg::Positions(&[1])),
    ("cpp", "_spawnv", ProgramArg::Positions(&[1])),
    ("cpp", "_spawnvp", ProgramArg::Positions(&[1])),
    ("cpp", "g_spawn_async", ProgramArg::Positions(&[1])),
    ("cpp", "g_spawn_sync", ProgramArg::Positions(&[1])),
    ("objc", "posix_spawn", ProgramArg::Positions(&[1])),
    ("objc", "posix_spawnp", ProgramArg::Positions(&[1])),
    ("swift", "posix_spawn", ProgramArg::Positions(&[1])),
    ("swift", "posix_spawnp", ProgramArg::Positions(&[1])),
    ("rust", "libc::posix_spawn", ProgramArg::Positions(&[1])),
    ("rust", "libc::posix_spawnp", ProgramArg::Positions(&[1])),
    ("python", "os.spawnv", ProgramArg::Positions(&[1])),
    ("python", "os.spawnve", ProgramArg::Positions(&[1])),
    ("python", "os.spawnvp", ProgramArg::Positions(&[1])),
    ("python", "os.spawnvpe", ProgramArg::Positions(&[1])),
    ("python", "os.spawnl", ProgramArg::Positions(&[1])),
    ("python", "os.spawnle", ProgramArg::Positions(&[1])),
    ("python", "os.spawnlp", ProgramArg::Positions(&[1])),
    ("python", "os.spawnlpe", ProgramArg::Positions(&[1])),
    ("javascript", "Deno.run", ProgramArg::Key(&["cmd"])),
    ("typescript", "Deno.run", ProgramArg::Key(&["cmd"])),
    ("go", "exec.CommandContext", ProgramArg::Positions(&[1])),
    ("go", "exec.Cmd", ProgramArg::Key(&["Path"])),
    ("elixir", "Port.open", ProgramArg::Positions(&[0])),
    ("erlang", "open_port", ProgramArg::Positions(&[0])),
    ("erlang", "erlang:open_port", ProgramArg::Positions(&[0])),
    ("starlark", "genrule", ProgramArg::Key(&["cmd", "cmd_bash"])),
    (
        "starlark",
        "ctx.actions.run",
        ProgramArg::Key(&["executable"]),
    ),
    (
        "starlark",
        "ctx.actions.run_shell",
        ProgramArg::Key(&["command"]),
    ),
    ("lean", "IO.Process.spawn", ProgramArg::Key(&["cmd"])),
    ("lean", "IO.Process.output", ProgramArg::Key(&["cmd"])),
    ("lean", "IO.Process.run", ProgramArg::Key(&["cmd"])),
    ("nix", "runCommand", ProgramArg::Positions(&[2])),
    ("nix", "pkgs.runCommand", ProgramArg::Positions(&[2])),
    ("nix", "runCommandLocal", ProgramArg::Positions(&[2])),
    ("nix", "runCommandCC", ProgramArg::Positions(&[2])),
    ("nix", "runCommandNoCC", ProgramArg::Positions(&[2])),
    ("nix", "writeShellScript", ProgramArg::Positions(&[1])),
    ("nix", "writeShellScriptBin", ProgramArg::Positions(&[1])),
    ("nix", "pkgs.runCommandLocal", ProgramArg::Positions(&[2])),
    ("nix", "pkgs.runCommandCC", ProgramArg::Positions(&[2])),
    ("nix", "pkgs.writeShellScript", ProgramArg::Positions(&[1])),
    (
        "nix",
        "pkgs.writeShellScriptBin",
        ProgramArg::Positions(&[1]),
    ),
    ("zig", "std.process.Child.run", ProgramArg::Key(&["argv"])),
    ("zig", "Child.run", ProgramArg::Key(&["argv"])),
    ("zig", "process.Child.run", ProgramArg::Key(&["argv"])),
    ("zig", "std.process.execv", ProgramArg::Positions(&[1])),
    ("zig", "std.process.execve", ProgramArg::Positions(&[1])),
    ("zig", "process.execv", ProgramArg::Positions(&[1])),
];

/// The program position of a process API entry (first argument unless
/// `PROCESS_PROGRAM_ARGS` says otherwise).
pub fn program_arg(lang: &str, entry: &str) -> ProgramArg {
    let lang = if lang == "kivy" { "python" } else { lang };
    PROCESS_PROGRAM_ARGS
        .iter()
        .find(|(l, e, _)| *l == lang && *e == entry)
        .map_or(ProgramArg::Positions(&[0]), |(_, _, a)| *a)
}

/// Process APIs that run a program only when handed a command literal:
/// Julia's `open`/`read`/… take a file as often as a `` `cmd` ``, so
/// only a call whose argument is a backtick command is a process exit.
pub const PROCESS_APIS_NEEDING_COMMAND_LITERAL: &[(&str, &[&str])] = &[(
    "julia",
    &[
        "pipeline",
        "open",
        "read",
        "readchomp",
        "readlines",
        "success",
    ],
)];

/// Programs that run a command line handed to them, with the flag that
/// introduces it: `sh -c "make all"` runs `make`.
pub const SHELL_COMMAND_FLAGS: &[(&str, &str)] = &[
    ("sh", "-c"),
    ("bash", "-c"),
    ("zsh", "-c"),
    ("dash", "-c"),
    ("ksh", "-c"),
    ("ash", "-c"),
    ("fish", "-c"),
    ("cmd", "/c"),
    ("cmd", "/k"),
    ("cmd.exe", "/c"),
    ("cmd.exe", "/k"),
    ("powershell", "-Command"),
    ("powershell", "-c"),
    ("powershell.exe", "-Command"),
    ("powershell.exe", "-c"),
    ("pwsh", "-Command"),
    ("pwsh", "-c"),
];

/// Commands that run the program written after them (`sudo make`,
/// `env FOO=1 python3 x.py`, `xargs rm`): read as that program when it
/// follows directly (no option in between).
pub const COMMAND_WRAPPERS: &[&str] = &[
    "sudo",
    "doas",
    "env",
    "nohup",
    "command",
    "exec",
    "nice",
    "time",
    "xargs",
    "setsid",
    "eval",
    "builtin",
    "stdbuf",
    "chroot",
    "ionice",
    "caffeinate",
];

/// Calls that build a process's argv or description from their own
/// arguments: a process API handed one reads its program from inside it
/// (`Process.Start(new ProcessStartInfo("git"))`, `createProcess (proc
/// "ls" [])`, `exec(arrayOf("du"))`, `run(shlex.split("ls -l"))`).
pub const PROCESS_ARGV_BUILDERS: &[&str] = &[
    "ProcessStartInfo",
    "proc",
    "shell",
    "arrayOf",
    "listOf",
    "mutableListOf",
    "List.of",
    "Arrays.asList",
    "shlex.split",
    "Seq",
    "List",
    "Array",
    "vec!",
    "CommandLine",
];

/// Calls that load a native library at run time, per language. The
/// library is the first string literal argument.
pub const LIBRARY_LOAD_APIS: &[(&str, &[&str])] = &[
    (
        "rust",
        &["libloading::Library::new", "Library::new", "dlopen"],
    ),
    (
        "python",
        &[
            "ctypes.CDLL",
            "ctypes.cdll.LoadLibrary",
            "ctypes.WinDLL",
            "ctypes.windll.LoadLibrary",
            "ctypes.OleDLL",
            "ctypes.PyDLL",
            "CDLL",
            "WinDLL",
            "cdll.LoadLibrary",
            "windll.LoadLibrary",
            "ffi.dlopen",
            "cffi.FFI",
            "ctypes.util.find_library",
        ],
    ),
    (
        "javascript",
        &[
            "ffi.Library",
            "koffi.load",
            "process.dlopen",
            "Deno.dlopen",
            "dlopen",
        ],
    ),
    (
        "typescript",
        &[
            "ffi.Library",
            "koffi.load",
            "process.dlopen",
            "Deno.dlopen",
            "dlopen",
        ],
    ),
    (
        "go",
        &[
            "syscall.LoadLibrary",
            "syscall.LoadDLL",
            "syscall.NewLazyDLL",
            "syscall.MustLoadDLL",
            "windows.LoadDLL",
            "windows.MustLoadDLL",
            "windows.LoadLibrary",
            "windows.NewLazySystemDLL",
            "windows.NewLazyDLL",
            "plugin.Open",
            "purego.Dlopen",
        ],
    ),
    (
        "java",
        &[
            "System.loadLibrary",
            "System.load",
            "Runtime.loadLibrary",
            "Native.load",
            "Native.loadLibrary",
            "NativeLibrary.getInstance",
            "SymbolLookup.libraryLookup",
        ],
    ),
    (
        "kotlin",
        &[
            "System.loadLibrary",
            "System.load",
            "Native.load",
            "Native.loadLibrary",
        ],
    ),
    (
        "scala",
        &["System.loadLibrary", "System.load", "Native.load"],
    ),
    (
        "groovy",
        &["System.loadLibrary", "System.load", "Native.load"],
    ),
    (
        "clojure",
        &[
            "System/loadLibrary",
            "System/load",
            "clojure.lang.RT/loadLibrary",
        ],
    ),
    (
        "csharp",
        &[
            "NativeLibrary.Load",
            "NativeLibrary.TryLoad",
            "LoadLibrary",
            "LoadLibraryEx",
            "Assembly.LoadFrom",
            "Assembly.LoadFile",
            "Assembly.Load",
        ],
    ),
    (
        "fsharp",
        &[
            "NativeLibrary.Load",
            "NativeLibrary.TryLoad",
            "Assembly.LoadFrom",
        ],
    ),
    (
        "c",
        &[
            "dlopen",
            "dlmopen",
            "LoadLibraryA",
            "LoadLibraryW",
            "LoadLibraryExA",
            "LoadLibraryExW",
            "LoadLibrary",
            "GetModuleHandleA",
            "GetModuleHandleW",
        ],
    ),
    (
        "cpp",
        &[
            "dlopen",
            "dlmopen",
            "LoadLibraryA",
            "LoadLibraryW",
            "LoadLibraryExA",
            "LoadLibraryExW",
            "LoadLibrary",
            "GetModuleHandleA",
            "GetModuleHandleW",
            "QLibrary::load",
            "boost::dll::shared_library",
        ],
    ),
    (
        "objc",
        &["dlopen", "NSBundle.bundleWithPath", "bundleWithPath"],
    ),
    ("swift", &["dlopen", "Bundle.init"]),
    (
        "ruby",
        &[
            "ffi_lib",
            "Fiddle.dlopen",
            "Fiddle::Handle.new",
            "DL.dlopen",
        ],
    ),
    ("php", &["FFI::cdef", "FFI::load", "FFI::scope", "dl"]),
    (
        "perl",
        &[
            "DynaLoader::dl_load_file",
            "XSLoader::load",
            "bootstrap",
            "FFI::Platypus.new",
            "dl_load_file",
        ],
    ),
    ("lua", &["ffi.load", "package.loadlib"]),
    ("r", &["dyn.load", "library.dynam", "useDynLib"]),
    ("julia", &["dlopen", "Libdl.dlopen"]),
    (
        "dart",
        &[
            "DynamicLibrary.open",
            "DynamicLibrary.process",
            "DynamicLibrary.executable",
        ],
    ),
    ("zig", &["std.DynLib.open", "DynLib.open"]),
    ("elixir", &[":erlang.load_nif"]),
    ("erlang", &["erlang:load_nif", "load_nif"]),
    ("haskell", &["dlopen", "System.Posix.DynamicLinker.dlopen"]),
    ("ocaml", &["Dl.dlopen", "Dynlink.loadfile"]),
    ("lean", &["Lean.loadDynlib"]),
    (
        "powershell",
        &[
            "Add-Type",
            "[System.Runtime.InteropServices.NativeLibrary]::Load",
        ],
    ),
];

/// Library loads whose result is a handle whose members are the loaded
/// library's own functions (`lib = ctypes.CDLL("x"); lib.f()`, a JNA
/// interface from `Native.load`, a PHP `FFI` object, LuaJIT
/// `ffi.load`), per language. Read only by `cgg_lang::library_handles`
/// under `--externals`. Deno's handle holds them under `.symbols`.
pub const LIBRARY_HANDLE_MEMBER_SYMBOLS: &[(&str, &[&str])] = &[
    (
        "python",
        &[
            "ctypes.CDLL",
            "ctypes.cdll.LoadLibrary",
            "ctypes.WinDLL",
            "ctypes.windll.LoadLibrary",
            "ctypes.OleDLL",
            "ctypes.PyDLL",
            "CDLL",
            "WinDLL",
            "cdll.LoadLibrary",
            "windll.LoadLibrary",
            "ffi.dlopen",
        ],
    ),
    ("javascript", &["ffi.Library", "Deno.dlopen"]),
    ("typescript", &["ffi.Library", "Deno.dlopen"]),
    ("java", &["Native.load", "Native.loadLibrary"]),
    ("kotlin", &["Native.load", "Native.loadLibrary"]),
    ("scala", &["Native.load"]),
    ("groovy", &["Native.load"]),
    ("php", &["FFI::cdef", "FFI::load", "FFI::scope"]),
    ("lua", &["ffi.load"]),
];

/// Members of such a handle that are the handle object's own methods,
/// never a library function: PHP's `FFI` instance API, and every Python
/// name starting with `_` (checked apart).
pub const LIBRARY_HANDLE_OWN_MEMBERS: &[(&str, &[&str])] = &[
    (
        "php",
        &[
            "new",
            "cast",
            "type",
            "typeof",
            "addr",
            "sizeof",
            "alignof",
            "arrayType",
            "memcpy",
            "memcmp",
            "memset",
            "string",
            "isNull",
            "free",
        ],
    ),
    (
        "java",
        &["getFunction", "getGlobalVariableAddress", "dispose"],
    ),
];

/// One symbol lookup: `(callee, handle, symbol)`, as [`LIBRARY_SYMBOL_LOOKUPS`] reads it.
pub type SymbolLookup = (&'static str, i8, u8);

/// Lookups of a library's symbol by name, per language: `(callee, handle,
/// symbol)`. `handle` is `0` for the receiver (`lib.get(b"f")`), `n` for
/// the n-th argument holding the handle (`dlsym(h, "f")`), or `-n` for the
/// n-th argument naming the library itself as a literal
/// (`package.loadlib("lib", "f")`); `symbol` is the argument holding the
/// symbol's name (1-based). A receiver lookup counts only on a handle
/// traced to a library load. Read only by `cgg_lang::library_handles`.
pub const LIBRARY_SYMBOL_LOOKUPS: &[(&str, &[SymbolLookup])] = &[
    (
        "c",
        &[("dlsym", 1, 2), ("dlvsym", 1, 2), ("GetProcAddress", 1, 2)],
    ),
    (
        "cpp",
        &[
            ("dlsym", 1, 2),
            ("dlvsym", 1, 2),
            ("GetProcAddress", 1, 2),
            ("QLibrary::resolve", -1, 2),
        ],
    ),
    ("objc", &[("dlsym", 1, 2)]),
    ("swift", &[("dlsym", 1, 2)]),
    (
        "haskell",
        &[("dlsym", 1, 2), ("System.Posix.DynamicLinker.dlsym", 1, 2)],
    ),
    (
        "julia",
        &[("dlsym", 1, 2), ("Libdl.dlsym", 1, 2), ("dlsym_e", 1, 2)],
    ),
    (
        "go",
        &[
            ("NewProc", 0, 1),
            ("FindProc", 0, 1),
            ("MustFindProc", 0, 1),
            ("Lookup", 0, 1),
            ("syscall.GetProcAddress", 1, 2),
            ("windows.GetProcAddress", 1, 2),
            ("purego.Dlsym", 1, 2),
            ("purego.RegisterLibFunc", 2, 3),
        ],
    ),
    ("rust", &[("get", 0, 1)]),
    ("python", &[("getattr", 1, 2)]),
    (
        "javascript",
        &[
            ("func", 0, 1),
            ("stdcall", 0, 1),
            ("cdecl", 0, 1),
            ("fastcall", 0, 1),
            ("thiscall", 0, 1),
        ],
    ),
    (
        "typescript",
        &[
            ("func", 0, 1),
            ("stdcall", 0, 1),
            ("cdecl", 0, 1),
            ("fastcall", 0, 1),
            ("thiscall", 0, 1),
        ],
    ),
    (
        "java",
        &[
            ("find", 0, 1),
            ("getFunction", 0, 1),
            ("Function.getFunction", -1, 2),
        ],
    ),
    (
        "kotlin",
        &[
            ("find", 0, 1),
            ("getFunction", 0, 1),
            ("Function.getFunction", -1, 2),
        ],
    ),
    (
        "scala",
        &[
            ("find", 0, 1),
            ("getFunction", 0, 1),
            ("Function.getFunction", -1, 2),
        ],
    ),
    (
        "groovy",
        &[
            ("find", 0, 1),
            ("getFunction", 0, 1),
            ("Function.getFunction", -1, 2),
        ],
    ),
    ("clojure", &[("Function/getFunction", -1, 2)]),
    (
        "csharp",
        &[
            ("NativeLibrary.GetExport", 1, 2),
            ("NativeLibrary.TryGetExport", 1, 2),
            ("GetProcAddress", 1, 2),
        ],
    ),
    (
        "fsharp",
        &[
            ("NativeLibrary.GetExport", 1, 2),
            ("NativeLibrary.TryGetExport", 1, 2),
        ],
    ),
    ("ruby", &[("sym", 0, 1), ("[]", 0, 1)]),
    (
        "perl",
        &[
            ("DynaLoader::dl_find_symbol", 1, 2),
            ("dl_find_symbol", 1, 2),
        ],
    ),
    ("lua", &[("package.loadlib", -1, 2)]),
    ("r", &[("getNativeSymbolInfo", 2, 1)]),
    ("dart", &[("lookup", 0, 1), ("lookupFunction", 0, 1)]),
    ("zig", &[("lookup", 0, 2)]),
];

/// Methods of a looked-up symbol that call it (`proc.Call(…)` in Go, a
/// JNA `Function`'s `invoke…`, a Ruby `Fiddle::Function#call`), per
/// language.
pub const LIBRARY_SYMBOL_INVOKERS: &[(&str, &[&str])] = &[
    // koffi: `fn.async(args, callback)` calls `fn` on a worker thread.
    ("javascript", &["async"]),
    ("typescript", &["async"]),
    ("go", &["Call"]),
    (
        "java",
        &[
            "invoke",
            "invokeInt",
            "invokeLong",
            "invokeVoid",
            "invokePointer",
            "invokeDouble",
            "invokeFloat",
            "invokeString",
            "invokeObject",
        ],
    ),
    (
        "kotlin",
        &[
            "invoke",
            "invokeInt",
            "invokeLong",
            "invokeVoid",
            "invokePointer",
            "invokeDouble",
            "invokeFloat",
            "invokeString",
            "invokeObject",
        ],
    ),
    ("ruby", &["call"]),
];

/// Calls that wrap a looked-up symbol (their first argument) in a value
/// that calls it: C# `Marshal.GetDelegateForFunctionPointer`, Ruby
/// `Fiddle::Function.new`. A binding of one holds the same symbol.
pub const LIBRARY_SYMBOL_ADAPTERS: &[(&str, &[&str])] = &[
    (
        "csharp",
        &[
            "Marshal.GetDelegateForFunctionPointer",
            "GetDelegateForFunctionPointer",
        ],
    ),
    ("ruby", &["Fiddle::Function.new"]),
];

/// Calls that call a looked-up symbol handed as their first argument
/// (Go `syscall.SyscallN(proc.Addr(), …)`, `purego.SyscallN(sym, …)`,
/// Julia `ccall(fptr, …)`), per language: the call is that symbol's.
pub const LIBRARY_SYMBOL_CALLERS: &[(&str, &[&str])] = &[
    (
        "go",
        &[
            "syscall.Syscall",
            "syscall.Syscall6",
            "syscall.Syscall9",
            "syscall.Syscall12",
            "syscall.Syscall15",
            "syscall.Syscall18",
            "syscall.SyscallN",
            "windows.Syscall",
            "windows.Syscall6",
            "windows.Syscall9",
            "windows.Syscall12",
            "windows.Syscall15",
            "windows.Syscall18",
            "windows.SyscallN",
            "purego.SyscallN",
        ],
    ),
    ("julia", &["ccall", "@ccall"]),
];

/// Handles on the running process's own symbols (the executable and the
/// libraries already loaded into it), reported as library `<self>`:
/// LuaJIT `ffi.C`, Dart `DynamicLibrary.process()`/`executable()`, Ruby
/// `Fiddle::Handle::DEFAULT`, Rust `Library::this()`, and the pseudo
/// handles `RTLD_DEFAULT`/`RTLD_NEXT`, per language.
pub const PROCESS_SYMBOL_HANDLES: &[(&str, &[&str])] = &[
    ("lua", &["ffi.C"]),
    (
        "dart",
        &["DynamicLibrary.process", "DynamicLibrary.executable"],
    ),
    ("ruby", &["Fiddle::Handle::DEFAULT", "Fiddle::Handle::NEXT"]),
    ("rust", &["Library::this"]),
    (
        "c",
        &["RTLD_DEFAULT", "RTLD_NEXT", "RTLD_SELF", "NULL", "0"],
    ),
    (
        "cpp",
        &[
            "RTLD_DEFAULT",
            "RTLD_NEXT",
            "RTLD_SELF",
            "NULL",
            "nullptr",
            "0",
        ],
    ),
    (
        "objc",
        &["RTLD_DEFAULT", "RTLD_NEXT", "RTLD_SELF", "NULL", "nil"],
    ),
    ("swift", &["RTLD_DEFAULT", "RTLD_NEXT", "RTLD_SELF"]),
    ("haskell", &["Default", "Next"]),
];

/// Libraries of the operating system and of the C and C++ toolchains, as
/// [`library_stem`] writes them: what one exports is never the tree's own.
pub const SYSTEM_LIBRARIES: &[&str] = &[
    "advapi32",
    "bcrypt",
    "c",
    "c++",
    "cfgmgr32",
    "comctl32",
    "comdlg32",
    "corefoundation",
    "crypt32",
    "d3d11",
    "d3d12",
    "dbghelp",
    "dl",
    "dwmapi",
    "dxgi",
    "gcc_s",
    "gdi32",
    "gdiplus",
    "hid",
    "imm32",
    "iphlpapi",
    "kernel32",
    "kernelbase",
    "m",
    "mpr",
    "msvcrt",
    "netapi32",
    "ntdll",
    "objc",
    "ole32",
    "oleaut32",
    "opengl32",
    "pdh",
    "powrprof",
    "propsys",
    "psapi",
    "pthread",
    "resolv",
    "rpcrt4",
    "rt",
    "secur32",
    "setupapi",
    "shcore",
    "shell32",
    "shlwapi",
    "stdc++",
    "system",
    "ucrtbase",
    "user32",
    "userenv",
    "util",
    "uxtheme",
    "wininet",
    "winhttp",
    "winmm",
    "winspool",
    "ws2_32",
    "wtsapi32",
];

/// A library's name without its directory, `lib` prefix, extension and
/// version, in lower case: `./libFoo.so.6` is `foo`.
pub fn library_stem(library: &str) -> String {
    let file = library.rsplit(['/', '\\']).next().unwrap_or(library);
    let file = file.to_ascii_lowercase();
    let stem = file.split('.').next().unwrap_or("");
    stem.strip_prefix("lib").unwrap_or(stem).to_string()
}

/// Whether the C library or the operating system provides a function of this
/// name: the names glibc and its libm export, and [`SYSTEM_APIS`]. Wider than
/// [`stdlib_names`], which decides what a C call is.
pub fn is_c_library_symbol(name: &str) -> bool {
    static NAMES: OnceLock<HashSet<&'static str>> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let mut names = parse(include_str!("stdlib/c_library_symbols.txt"));
            names.extend(parse(C));
            names.extend(SYSTEM_APIS);
            names
        })
        .contains(name)
}

/// Whether the operating system or the toolchain provides a library.
pub fn is_system_library(library: &str) -> bool {
    let stem = library_stem(library);
    library.starts_with("/System/")
        || stem.starts_with("api-ms-win-")
        || SYSTEM_LIBRARIES.contains(&stem.as_str())
}

/// Python `ctypes` loader objects whose attributes are libraries
/// (`ctypes.windll.user32` is `user32.dll`; `cdll.msvcrt`).
pub const PY_CTYPES_LOADER_ATTRS: &[&str] = &["windll", "cdll", "oledll", "pydll"];

/// Library-load APIs whose result is no handle on the loaded library's
/// symbols: they return nothing (`System.loadLibrary`), a path
/// (`find_library`), an assembly, a bundle, or fill a module object
/// (`process.dlopen`).
pub const LIBRARY_LOAD_NO_HANDLE: &[&str] = &[
    "ctypes.util.find_library",
    "cffi.FFI",
    "process.dlopen",
    "System.loadLibrary",
    "System.load",
    "Runtime.loadLibrary",
    "System/loadLibrary",
    "System/load",
    "clojure.lang.RT/loadLibrary",
    "Assembly.LoadFrom",
    "Assembly.LoadFile",
    "Assembly.Load",
    "NativeLibrary.TryLoad",
    "NSBundle.bundleWithPath",
    "bundleWithPath",
    "Bundle.init",
    "ffi_lib",
    "XSLoader::load",
    "bootstrap",
    "FFI::Platypus.new",
    "package.loadlib",
    "library.dynam",
    "useDynLib",
    ":erlang.load_nif",
    "erlang:load_nif",
    "load_nif",
    "Dynlink.loadfile",
    "Lean.loadDynlib",
    "Add-Type",
    "QLibrary::load",
    "boost::dll::shared_library",
];

/// OS interfaces reached as a module or package, per language: a call
/// attributed to one of these is `system`, not `stdlib`/`third-party`.
pub const OS_BINDING_MODULES: &[(&str, &[&str])] = &[
    (
        "rust",
        &[
            "libc",
            "nix",
            "windows_sys",
            "windows",
            "winapi",
            "rustix",
            "syscalls",
        ],
    ),
    (
        "go",
        &[
            "syscall",
            "golang.org/x/sys/unix",
            "golang.org/x/sys/windows",
            "golang.org/x/sys",
        ],
    ),
    (
        "python",
        &[
            "posix",
            "nt",
            "fcntl",
            "termios",
            "resource",
            "msvcrt",
            "winreg",
            "_winapi",
            "mmap",
            "pwd",
            "grp",
            "ctypes.windll",
        ],
    ),
    ("javascript", &["node:os", "os"]),
    ("typescript", &["node:os", "os"]),
    (
        "zig",
        &["std.os", "std.posix", "std.os.linux", "std.os.windows"],
    ),
    ("swift", &["Darwin", "Glibc", "WinSDK"]),
    ("dart", &["dart:io"]),
    ("haskell", &["System.Posix", "System.Win32"]),
    ("ocaml", &["Unix"]),
    ("julia", &["Base.Libc"]),
    ("perl", &["POSIX"]),
    ("lua", &["os"]),
    ("ruby", &["Etc", "Fcntl", "Win32API"]),
    ("csharp", &["Microsoft.Win32"]),
    ("erlang", &["os"]),
];

/// C-family headers that are the operating system's interface (POSIX,
/// Linux, BSD, Windows), not the ISO C/C++ library. A header listed in
/// neither table, written in angle brackets, is a third-party library.
pub const SYSTEM_HEADERS: &[&str] = &[
    "unistd.h",
    "fcntl.h",
    "dlfcn.h",
    "pthread.h",
    "signal.h",
    "poll.h",
    "termios.h",
    "syslog.h",
    "pwd.h",
    "grp.h",
    "dirent.h",
    "glob.h",
    "fnmatch.h",
    "netdb.h",
    "ifaddrs.h",
    "spawn.h",
    "sched.h",
    "semaphore.h",
    "mqueue.h",
    "aio.h",
    "libgen.h",
    "utmp.h",
    "utmpx.h",
    "elf.h",
    "link.h",
    "err.h",
    "paths.h",
    "sysexits.h",
    "ucontext.h",
    "execinfo.h",
    "malloc.h",
    "alloca.h",
    "endian.h",
    "byteswap.h",
    "getopt.h",
    "pty.h",
    "wordexp.h",
    "ftw.h",
    "iconv.h",
    "langinfo.h",
    "nl_types.h",
    "regex.h",
    "strings.h",
    "ulimit.h",
    "utime.h",
    "windows.h",
    "winsock2.h",
    "ws2tcpip.h",
    "winbase.h",
    "winuser.h",
    "winnt.h",
    "windef.h",
    "winternl.h",
    "shellapi.h",
    "shlobj.h",
    "tlhelp32.h",
    "psapi.h",
    "io.h",
    "direct.h",
    "process.h",
    "conio.h",
    "mach/",
    "sys/",
    "linux/",
    "asm/",
    "netinet/",
    "arpa/",
    "net/",
    "bits/",
    "machine/",
    "libkern/",
    "CoreFoundation/",
    "IOKit/",
    "objbase.h",
    "ole2.h",
    "wincrypt.h",
    // Windows SDK API-set headers.
    "fileapi.h",
    "processenv.h",
    "wtypes.h",
    "shlwapi.h",
    "synchapi.h",
    "handleapi.h",
    "memoryapi.h",
    "libloaderapi.h",
    "sysinfoapi.h",
    "errhandlingapi.h",
    "processthreadsapi.h",
    "timezoneapi.h",
    "consoleapi.h",
    "wincon.h",
    "winerror.h",
    "winreg.h",
    "ntstatus.h",
    "sddl.h",
    "aclapi.h",
    "userenv.h",
    "lmcons.h",
    "iphlpapi.h",
    "winioctl.h",
    "winsvc.h",
    "wtsapi32.h",
    "dbghelp.h",
    "versionhelpers.h",
    "winver.h",
    "commctrl.h",
    "commdlg.h",
    "shellscalingapi.h",
    "dwmapi.h",
    "mmsystem.h",
    "winhttp.h",
    "wininet.h",
    "bcrypt.h",
    "ncrypt.h",
    "ntsecapi.h",
    "securitybaseapi.h",
    "minwindef.h",
    "basetsd.h",
    "intsafe.h",
    "tchar.h",
    "stringapiset.h",
    "heapapi.h",
    "ioapiset.h",
    "namedpipeapi.h",
    "realtimeapiset.h",
    "jobapi.h",
    "wow64apiset.h",
];

/// C-family OS headers of Windows; every other OS header is POSIX/Unix.
pub fn c_system_header_family(header: &str) -> &'static str {
    let h = header
        .trim()
        .trim_matches(['<', '>', '"'])
        .to_ascii_lowercase();
    let win = h.starts_with("win")
        || h.ends_with("api.h")
        || h.ends_with("apiset.h")
        || matches!(
            h.as_str(),
            "ws2tcpip.h"
                | "shellapi.h"
                | "shlobj.h"
                | "tlhelp32.h"
                | "psapi.h"
                | "io.h"
                | "direct.h"
                | "process.h"
                | "conio.h"
                | "objbase.h"
                | "ole2.h"
                | "wtypes.h"
                | "shlwapi.h"
                | "ntstatus.h"
                | "sddl.h"
                | "aclapi.h"
                | "userenv.h"
                | "lmcons.h"
                | "iphlpapi.h"
                | "dbghelp.h"
                | "versionhelpers.h"
                | "commctrl.h"
                | "commdlg.h"
                | "dwmapi.h"
                | "mmsystem.h"
                | "bcrypt.h"
                | "ncrypt.h"
                | "ntsecapi.h"
                | "minwindef.h"
                | "basetsd.h"
                | "intsafe.h"
                | "tchar.h"
                | "wtsapi32.h"
        );
    if win { "win32" } else { "posix" }
}

/// ISO C / C++ standard headers.
pub const ISO_C_HEADERS: &[&str] = &[
    "assert.h",
    "complex.h",
    "ctype.h",
    "errno.h",
    "fenv.h",
    "float.h",
    "inttypes.h",
    "iso646.h",
    "limits.h",
    "locale.h",
    "math.h",
    "setjmp.h",
    "stdalign.h",
    "stdarg.h",
    "stdatomic.h",
    "stdbool.h",
    "stddef.h",
    "stdint.h",
    "stdio.h",
    "stdlib.h",
    "stdnoreturn.h",
    "string.h",
    "tgmath.h",
    "threads.h",
    "time.h",
    "uchar.h",
    "wchar.h",
    "wctype.h",
    "stdbit.h",
    "stdckdint.h",
    "cassert",
    "cctype",
    "cerrno",
    "cfloat",
    "climits",
    "clocale",
    "cmath",
    "csetjmp",
    "csignal",
    "cstdarg",
    "cstddef",
    "cstdint",
    "cstdio",
    "cstdlib",
    "cstring",
    "ctime",
    "cwchar",
    "cwctype",
    "cinttypes",
    "algorithm",
    "any",
    "array",
    "atomic",
    "bit",
    "bitset",
    "charconv",
    "chrono",
    "compare",
    "complex",
    "concepts",
    "condition_variable",
    "coroutine",
    "deque",
    "exception",
    "execution",
    "expected",
    "filesystem",
    "format",
    "forward_list",
    "fstream",
    "functional",
    "future",
    "initializer_list",
    "iomanip",
    "ios",
    "iosfwd",
    "iostream",
    "istream",
    "iterator",
    "latch",
    "limits",
    "list",
    "locale",
    "map",
    "memory",
    "memory_resource",
    "mutex",
    "new",
    "numbers",
    "numeric",
    "optional",
    "ostream",
    "print",
    "queue",
    "random",
    "ranges",
    "ratio",
    "regex",
    "scoped_allocator",
    "semaphore",
    "set",
    "shared_mutex",
    "source_location",
    "span",
    "sstream",
    "stack",
    "stacktrace",
    "stdexcept",
    "stop_token",
    "streambuf",
    "string",
    "string_view",
    "syncstream",
    "system_error",
    "thread",
    "tuple",
    "type_traits",
    "typeindex",
    "typeinfo",
    "unordered_map",
    "unordered_set",
    "utility",
    "valarray",
    "variant",
    "vector",
    "version",
    "mdspan",
    "generator",
    "flat_map",
    "flat_set",
    "spanstream",
    "stdfloat",
];

/// POSIX, Linux and Win32 functions: the OS interface reached from
/// C-family code. A bare external call of one of these names is `system`.
pub const SYSTEM_APIS: &[&str] = &[
    "open",
    "openat",
    "close",
    "read",
    "write",
    "pread",
    "pwrite",
    "readv",
    "writev",
    "lseek",
    "dup",
    "dup2",
    "dup3",
    "pipe",
    "pipe2",
    "fcntl",
    "ioctl",
    "fsync",
    "fdatasync",
    "ftruncate",
    "truncate",
    "stat",
    "fstat",
    "lstat",
    "fstatat",
    "statx",
    "access",
    "faccessat",
    "chmod",
    "fchmod",
    "chown",
    "fchown",
    "lchown",
    "umask",
    "link",
    "symlink",
    "readlink",
    "unlink",
    "unlinkat",
    "rename",
    "renameat",
    "mkdir",
    "mkdirat",
    "rmdir",
    "chdir",
    "fchdir",
    "getcwd",
    "opendir",
    "readdir",
    "closedir",
    "mmap",
    "munmap",
    "mprotect",
    "msync",
    "madvise",
    "mlock",
    "munlock",
    "brk",
    "sbrk",
    "fork",
    "vfork",
    "clone",
    "execve",
    "_exit",
    "wait",
    "waitpid",
    "waitid",
    "kill",
    "raise",
    "sigaction",
    "sigprocmask",
    "sigsuspend",
    "sigaltstack",
    "signal",
    "alarm",
    "pause",
    "sleep",
    "usleep",
    "nanosleep",
    "getpid",
    "getppid",
    "getuid",
    "geteuid",
    "getgid",
    "getegid",
    "setuid",
    "setgid",
    "setsid",
    "getpgid",
    "setpgid",
    "getrlimit",
    "setrlimit",
    "getrusage",
    "prctl",
    "ptrace",
    "socket",
    "socketpair",
    "bind",
    "listen",
    "accept",
    "accept4",
    "connect",
    "send",
    "sendto",
    "sendmsg",
    "recv",
    "recvfrom",
    "recvmsg",
    "shutdown",
    "setsockopt",
    "getsockopt",
    "getsockname",
    "getpeername",
    "getaddrinfo",
    "freeaddrinfo",
    "gethostbyname",
    "select",
    "pselect",
    "poll",
    "ppoll",
    "epoll_create",
    "epoll_create1",
    "epoll_ctl",
    "epoll_wait",
    "kqueue",
    "kevent",
    "inotify_init",
    "inotify_init1",
    "inotify_add_watch",
    "eventfd",
    "timerfd_create",
    "signalfd",
    "syscall",
    "sysconf",
    "pathconf",
    "uname",
    "gethostname",
    "clock_gettime",
    "clock_nanosleep",
    "gettimeofday",
    "pthread_create",
    "pthread_join",
    "pthread_detach",
    "pthread_mutex_lock",
    "pthread_mutex_unlock",
    "pthread_cond_wait",
    "pthread_cond_signal",
    "pthread_kill",
    "sched_yield",
    "sched_setaffinity",
    "sem_open",
    "sem_wait",
    "sem_post",
    "shm_open",
    "shm_unlink",
    "mq_open",
    "dlsym",
    "dlclose",
    "dlerror",
    "dladdr",
    "isatty",
    "ttyname",
    "tcgetattr",
    "tcsetattr",
    "openpty",
    "chroot",
    "mount",
    "umount",
    "sync",
    "reboot",
    "getenv",
    "setenv",
    "unsetenv",
    "putenv",
    "CreateFileA",
    "CreateFileW",
    "ReadFile",
    "WriteFile",
    "CloseHandle",
    "DeviceIoControl",
    "VirtualAlloc",
    "VirtualFree",
    "VirtualProtect",
    "HeapAlloc",
    "HeapFree",
    "GetLastError",
    "SetLastError",
    "CreateThread",
    "ExitThread",
    "WaitForSingleObject",
    "WaitForMultipleObjects",
    "CreateEventA",
    "CreateEventW",
    "SetEvent",
    "ResetEvent",
    "CreateMutexA",
    "CreateMutexW",
    "ReleaseMutex",
    "Sleep",
    "GetTickCount",
    "GetTickCount64",
    "QueryPerformanceCounter",
    "GetProcAddress",
    "FreeLibrary",
    "GetModuleFileNameA",
    "GetModuleFileNameW",
    "RegOpenKeyExA",
    "RegOpenKeyExW",
    "RegQueryValueExA",
    "RegQueryValueExW",
    "RegSetValueExA",
    "RegSetValueExW",
    "RegCloseKey",
    "MessageBoxA",
    "MessageBoxW",
    "GetCurrentProcess",
    "GetCurrentProcessId",
    "TerminateProcess",
    "OpenProcess",
    "GetEnvironmentVariableA",
    "GetEnvironmentVariableW",
    "WSAStartup",
    "WSACleanup",
    "NtQuerySystemInformation",
    "ZwQuerySystemInformation",
];

/// Assembly instructions that enter the kernel.
pub const SYSCALL_MNEMONICS: &[&str] = &[
    "syscall", "sysenter", "svc", "swi", "ecall", "sc", "trap", "int",
];

/// Shell builtins and keywords: a command of one of these names runs in
/// the shell itself. Any other command a shell script runs is a program.
pub const SHELL_BUILTINS: &[&str] = &[
    "alias",
    "bg",
    "bind",
    "break",
    "builtin",
    "caller",
    "cd",
    "command",
    "compgen",
    "complete",
    "compopt",
    "continue",
    "declare",
    "dirs",
    "disown",
    "echo",
    "enable",
    "eval",
    "exec",
    "exit",
    "export",
    "false",
    "fc",
    "fg",
    "getopts",
    "hash",
    "help",
    "history",
    "jobs",
    "kill",
    "let",
    "local",
    "logout",
    "mapfile",
    "popd",
    "printf",
    "pushd",
    "pwd",
    "read",
    "readarray",
    "readonly",
    "return",
    "set",
    "shift",
    "shopt",
    "source",
    "suspend",
    "test",
    "times",
    "trap",
    "true",
    "type",
    "typeset",
    "ulimit",
    "umask",
    "unalias",
    "unset",
    "wait",
    ".",
    ":",
    "[",
    "[[",
    "if",
    "then",
    "else",
    "elif",
    "fi",
    "for",
    "while",
    "until",
    "do",
    "done",
    "case",
    "esac",
    "function",
    "select",
    "time",
    "coproc",
];

/// Markers of a foreign-function declaration, per language: a file
/// spelling none of its language's markers is not read for them
/// (`cgg_lang::externals::ffi`). Each form is parsed there; the marker
/// only admits the file.
pub const FOREIGN_DECL_MARKERS: &[(&str, &[&str])] = &[
    ("csharp", &["DllImport", "LibraryImport"]),
    ("fsharp", &["DllImport"]),
    ("powershell", &["DllImport", "LibraryImport"]),
    ("java", &["Native.load"]),
    ("kotlin", &["Native.load"]),
    ("scala", &["Native.load"]),
    ("groovy", &["Native.load"]),
    ("go", &["//go:linkname"]),
    ("python", &[".cdef("]),
    ("javascript", &["koffi.load(", "ffi.Library(", "dlopen("]),
    ("typescript", &["koffi.load(", "ffi.Library(", "dlopen("]),
    ("dart", &["@Native", "@FfiNative", "DynamicLibrary."]),
    ("swift", &["@_silgen_name(", "@_extern("]),
    ("julia", &["ccall"]),
    ("haskell", &["foreign import"]),
    ("ocaml", &["external "]),
    ("lean", &["@[extern"]),
    ("zig", &["extern "]),
    (
        "fortran",
        &["bind(c", "bind(C", "BIND(C", "Bind(C", "BIND(c"],
    ),
    ("erlang", &["load_nif"]),
    ("elixir", &["load_nif", "use Rustler"]),
    ("ruby", &["attach_function"]),
    ("php", &["FFI::cdef("]),
    ("perl", &["->attach("]),
    ("lua", &["ffi.C", "ffi.cdef"]),
    (
        "r",
        &[".Call(", ".C(", ".External(", ".External2(", ".Fortran("],
    ),
    ("c", &["__declspec(dllimport)"]),
    ("cpp", &["__declspec(dllimport)"]),
    ("objc", &["__declspec(dllimport)"]),
];

/// The per-language entries of one of the tables above.
pub fn externals_table(
    table: &'static [(&'static str, &'static [&'static str])],
    lang: &str,
) -> &'static [&'static str] {
    let lang = if lang == "kivy" { "python" } else { lang };
    table
        .iter()
        .find(|(l, _)| *l == lang)
        .map_or(&[], |(_, v)| v)
}

/// The library a stdlib call with no import evidence belongs to.
pub fn stdlib_library_name(lang: &str) -> &'static str {
    STDLIB_LIBRARY_NAMES
        .iter()
        .find(|(l, _)| *l == lang)
        .map_or("stdlib", |(_, n)| n)
}

/// Whether `module` is under one of the language's [`STDLIB_ROOTS`].
pub fn under_stdlib_root(lang: &str, module: &str) -> bool {
    let module = module.trim().trim_start_matches("::");
    externals_table(STDLIB_ROOTS, lang).iter().any(|root| {
        if root.ends_with([':', '/']) {
            return module.starts_with(root);
        }
        module == *root
            || module
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with(['.', ':', '/', '\\']))
    })
}

/// Directories of ISO C++ technical-specification headers
/// (`<experimental/filesystem>`, `<tr1/memory>`).
pub const ISO_CXX_HEADER_DIRS: &[&str] = &["experimental/", "tr1/"];

/// Whether a C-family header is ISO C/C++ (`Some(false)`), the OS
/// interface (`Some(true)`), or neither (`None`).
pub fn c_header_class(header: &str) -> Option<bool> {
    let h = header.trim().trim_matches(['<', '>', '"']);
    if ISO_C_HEADERS.contains(&h) || ISO_CXX_HEADER_DIRS.iter().any(|d| h.starts_with(d))
    {
        return Some(false);
    }
    if SYSTEM_HEADERS.iter().any(|s| {
        if s.ends_with('/') {
            h.starts_with(s)
        } else {
            h == *s
        }
    }) {
        return Some(true);
    }
    None
}

#[cfg(test)]
mod marker_tests {
    use super::is_language_marker as m;

    #[test]
    fn language_markers_are_the_languages_own() {
        // Markers.
        for (l, a) in [
            ("java", "@Override"),
            ("java", "@java.lang.Deprecated"),
            ("java", "@SuppressWarnings(\"unchecked\")"),
            ("php", "#[\\Override]"),
            ("python", "@staticmethod"),
            ("python", "@property"),
            ("python", "@dataclass(frozen=True)"),
            ("python", "@functools.wraps(f)"),
            ("python", "@value.setter"),
            ("rust", "#[allow(dead_code)]"),
            ("rust", "#[derive(Debug, Clone)]"),
            ("rust", "#[cfg(test)]"),
            ("rust", "#[rustfmt::skip]"),
            ("csharp", "Obsolete(\"x\")"),
            ("csharp", "[Serializable, ObsoleteAttribute]"),
            ("csharp", "System.Diagnostics.DebuggerStepThrough"),
            ("kotlin", "@JvmStatic"),
            ("typescript", "override"),
            ("cpp", "[[nodiscard]]"),
            ("cpp", "virtual"),
        ] {
            assert!(m(l, a), "{l} {a} should be a language marker");
        }
        // Framework or library attributes, and lookalikes through a
        // receiver or an outside qualifier.
        for (l, a) in [
            ("java", "@GetMapping(\"/x\")"),
            ("java", "@com.acme.Override"),
            ("python", "@app.route(\"/x\")"),
            ("python", "@hub.expose(\"/run\")"),
            ("python", "@hub.property"),
            ("python", "@pytest.fixture"),
            ("python", "@a.b.setter"),
            ("rust", "#[tokio::main]"),
            ("rust", "#[test]"),
            ("rust", "#[get(\"/\")]"),
            ("csharp", "HttpGet(\"/x\")"),
            ("csharp", "[Serializable, HttpGet]"),
            ("typescript", "@Get('/a')"),
            ("cpp", "UFUNCTION(BlueprintCallable)"),
            ("cpp", "__global__"),
        ] {
            assert!(!m(l, a), "{l} {a} should not be a language marker");
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn lean_common_members_are_sorted() {
        assert!(super::LEAN_COMMON_MEMBERS.is_sorted());
    }
}
