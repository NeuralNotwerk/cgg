//! What the JDK's collections, streams, optionals and functional interfaces
//! give of their type arguments, and what an outside type's method may give
//! at all.

use super::overload::number;
use super::{
    Args, Eval, Ty, args_of, argument, object_method, outside, package_of, plain,
};
use cgg_core::java::{JavaExpr, NONE};
use cgg_core::stdlib::{JAVA_OWN_RESULTS, java_gives_first, java_reads_as};
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Collection,
    Map,
    Entry,
    Iterator,
    Optional,
    Stream,
    /// `IntStream` and its like.
    Numbers,
    /// Holds or makes one value of its argument.
    Holder,
}

pub(super) fn kind(path: &str) -> Option<Kind> {
    let path = java_reads_as(path).unwrap_or(path);
    let name = path.strip_prefix("java.")?;
    Some(match name {
        "lang.Iterable" => Kind::Collection,
        "util.Map.Entry"
        | "util.AbstractMap.SimpleEntry"
        | "util.AbstractMap.SimpleImmutableEntry" => Kind::Entry,
        "util.Iterator" | "util.ListIterator" | "util.Enumeration" => Kind::Iterator,
        "util.Optional" => Kind::Optional,
        "util.stream.Stream" => Kind::Stream,
        "util.stream.IntStream"
        | "util.stream.LongStream"
        | "util.stream.DoubleStream" => Kind::Numbers,
        "util.function.Supplier"
        | "util.concurrent.Callable"
        | "util.concurrent.Future"
        | "util.concurrent.CompletableFuture"
        | "util.concurrent.atomic.AtomicReference"
        | "lang.ThreadLocal"
        | "lang.Class"
        | "lang.ref.Reference"
        | "lang.ref.WeakReference"
        | "lang.ref.SoftReference" => Kind::Holder,
        _ => {
            let name = name.strip_prefix("util.")?;
            let name = name.strip_prefix("concurrent.").unwrap_or(name);
            match name {
                "Collection"
                | "List"
                | "ArrayList"
                | "LinkedList"
                | "AbstractList"
                | "AbstractCollection"
                | "AbstractSequentialList"
                | "Vector"
                | "Stack"
                | "Set"
                | "HashSet"
                | "LinkedHashSet"
                | "TreeSet"
                | "SortedSet"
                | "NavigableSet"
                | "AbstractSet"
                | "EnumSet"
                | "Queue"
                | "Deque"
                | "ArrayDeque"
                | "PriorityQueue"
                | "AbstractQueue"
                | "SequencedCollection"
                | "SequencedSet"
                | "CopyOnWriteArrayList"
                | "CopyOnWriteArraySet"
                | "BlockingQueue"
                | "BlockingDeque"
                | "TransferQueue"
                | "LinkedBlockingQueue"
                | "LinkedBlockingDeque"
                | "ArrayBlockingQueue"
                | "PriorityBlockingQueue"
                | "DelayQueue"
                | "SynchronousQueue"
                | "ConcurrentLinkedQueue"
                | "ConcurrentLinkedDeque"
                | "ConcurrentSkipListSet" => Kind::Collection,
                "Map"
                | "HashMap"
                | "LinkedHashMap"
                | "TreeMap"
                | "SortedMap"
                | "NavigableMap"
                | "AbstractMap"
                | "EnumMap"
                | "WeakHashMap"
                | "IdentityHashMap"
                | "Hashtable"
                | "SequencedMap"
                | "ConcurrentMap"
                | "ConcurrentHashMap"
                | "ConcurrentNavigableMap"
                | "ConcurrentSkipListMap" => Kind::Map,
                _ => return None,
            }
        }
    })
}

/// Whether a value of the type holds elements of its one type argument.
pub(super) fn is_iterable(path: &str) -> bool {
    kind(path) == Some(Kind::Collection)
}

pub(super) fn is_map(path: &str) -> bool {
    kind(path) == Some(Kind::Map)
}

fn of<'a>(path: &'static str, args: Vec<Ty<'a>>) -> Ty<'a> {
    Ty::Outside(Cow::Borrowed(path), args_of(args))
}

/// The JDK type a type reads as, where it is one of its containers.
pub(super) fn container(path: &str) -> Option<&str> {
    let path = java_reads_as(path).unwrap_or(path);
    matches!(kind(path), Some(Kind::Collection | Kind::Map)).then_some(path)
}

/// Whether the table below says what `name` gives on `on`.
pub(super) fn settles(on: &Ty, name: &str) -> bool {
    match on {
        Ty::Outside(p, args) => {
            kind(p).is_some_and(|k| of_kind(k, on, args, name).is_some())
        }
        _ => false,
    }
}

/// What a method gives that depends on nothing but the type arguments.
fn of_kind<'a>(k: Kind, on: &Ty<'a>, args: &Args<'a>, name: &str) -> Option<Ty<'a>> {
    let at = |i: usize| argument(args, i);
    let entry = || of("java.util.Map.Entry", vec![at(0), at(1)]);
    Some(match (k, name) {
        (
            Kind::Collection,
            "get" | "getFirst" | "getLast" | "remove" | "removeFirst" | "removeLast"
            | "poll" | "pollFirst" | "pollLast" | "peek" | "peekFirst" | "peekLast"
            | "pop" | "push" | "element" | "take" | "takeFirst" | "takeLast" | "first"
            | "last" | "elementAt" | "firstElement" | "lastElement" | "floor" | "ceiling"
            | "higher" | "lower" | "set",
        ) => at(0),
        (
            Kind::Collection,
            "subList" | "headSet" | "tailSet" | "subSet" | "descendingSet" | "reversed"
            | "clone" | "asList",
        ) => on.clone(),
        (
            Kind::Collection,
            "iterator" | "listIterator" | "descendingIterator" | "elements",
        ) => of("java.util.Iterator", vec![at(0)]),
        (Kind::Collection, "stream" | "parallelStream") => {
            of("java.util.stream.Stream", vec![at(0)])
        }
        (Kind::Collection | Kind::Map, "size" | "indexOf") => outside("int"),
        (
            Kind::Collection | Kind::Map,
            "isEmpty" | "contains" | "containsKey" | "containsValue",
        ) => outside("boolean"),
        (
            Kind::Map,
            "get" | "put" | "remove" | "getOrDefault" | "putIfAbsent" | "computeIfAbsent"
            | "computeIfPresent" | "compute" | "merge" | "replace",
        ) => at(1),
        (Kind::Map, "values") => of("java.util.Collection", vec![at(1)]),
        (Kind::Map, "keySet" | "navigableKeySet" | "descendingKeySet") => {
            of("java.util.Set", vec![at(0)])
        }
        (Kind::Map, "entrySet") => of("java.util.Set", vec![entry()]),
        (
            Kind::Map,
            "firstKey" | "lastKey" | "floorKey" | "ceilingKey" | "higherKey" | "lowerKey",
        ) => at(0),
        (
            Kind::Map,
            "firstEntry" | "lastEntry" | "floorEntry" | "ceilingEntry" | "higherEntry"
            | "lowerEntry" | "pollFirstEntry" | "pollLastEntry",
        ) => entry(),
        (Kind::Map, "headMap" | "tailMap" | "subMap" | "descendingMap") => on.clone(),
        (Kind::Entry, "getKey") => at(0),
        (Kind::Entry, "getValue" | "setValue") => at(1),
        (Kind::Iterator, "next" | "previous" | "nextElement") => at(0),
        (Kind::Optional, "get" | "orElseThrow" | "orElse" | "orElseGet") => at(0),
        (Kind::Optional, "filter" | "or") => on.clone(),
        (Kind::Optional, "stream") => of("java.util.stream.Stream", vec![at(0)]),
        (
            Kind::Stream,
            "filter" | "sorted" | "distinct" | "limit" | "skip" | "peek" | "parallel"
            | "sequential" | "unordered" | "onClose" | "takeWhile" | "dropWhile",
        ) => on.clone(),
        (Kind::Stream, "findFirst" | "findAny" | "min" | "max") => {
            of("java.util.Optional", vec![at(0)])
        }
        (Kind::Stream, "toList") => of("java.util.List", vec![at(0)]),
        (Kind::Stream, "iterator") => of("java.util.Iterator", vec![at(0)]),
        (
            Kind::Holder,
            "get" | "call" | "join" | "getNow" | "resultNow" | "getAndSet"
            | "getAndUpdate" | "updateAndGet" | "newInstance" | "cast",
        ) => at(0),
        (Kind::Holder, "getName" | "getSimpleName" | "getCanonicalName") => {
            outside("java.lang.String")
        }
        _ => return None,
    })
}

/// What `on.name(args)` gives, `on` a value of an outside type.
pub(super) fn result<'a>(
    e: &mut Eval<'_, 'a>,
    on: &Ty<'a>,
    name: &'a str,
    args: &'a [u32],
) -> Ty<'a> {
    let Ty::Outside(path, targs) = on else {
        return Ty::Unknown;
    };
    let Some(k) = kind(path) else {
        let functional = functional(path, targs);
        if let Some((_, gives)) = functional
            && matches!(name, "apply" | "test" | "accept")
        {
            return gives;
        }
        return opaque(e, path, targs, name, args);
    };
    let at = |i: usize| argument(targs, i);
    // `reduce(a, f)` gives an `a`, `reduce(f)` may give none.
    if k == Kind::Stream && name == "reduce" {
        return match args.len() {
            1 => of("java.util.Optional", vec![at(0)]),
            2 => at(0),
            _ => Ty::Unknown,
        };
    }
    if let Some(t) = of_kind(k, on, targs, name) {
        return t;
    }
    let lambda = |e: &mut Eval<'_, 'a>, first: Ty<'a>| match args.first() {
        Some(a) => e.given(*a, Some(&first)),
        None => Ty::Unknown,
    };
    match (k, name) {
        (Kind::Stream | Kind::Numbers, "mapToInt" | "asIntStream") => {
            outside("java.util.stream.IntStream")
        }
        (Kind::Stream | Kind::Numbers, "mapToLong" | "asLongStream") => {
            outside("java.util.stream.LongStream")
        }
        (Kind::Stream | Kind::Numbers, "mapToDouble" | "asDoubleStream") => {
            outside("java.util.stream.DoubleStream")
        }
        (Kind::Stream, "map") => {
            let to = lambda(e, at(0));
            of("java.util.stream.Stream", vec![to])
        }
        (Kind::Optional, "map") => {
            let to = lambda(e, at(0));
            of("java.util.Optional", vec![to])
        }
        (Kind::Stream | Kind::Optional, "flatMap") => lambda(e, at(0)),
        (Kind::Numbers, "mapToObj") => {
            let to = lambda(e, number(path));
            of("java.util.stream.Stream", vec![to])
        }
        (Kind::Numbers, "boxed") => of("java.util.stream.Stream", vec![boxed(path)]),
        (Kind::Numbers, "filter" | "map" | "sorted" | "distinct" | "limit" | "peek") => {
            on.clone()
        }
        (Kind::Stream, "collect") => match args {
            [c] => collected(e, *c, at(0), 0),
            _ => Ty::Unknown,
        },
        // `toArray(new T[0])`, `toArray(T[]::new)`.
        (Kind::Collection | Kind::Stream, "toArray") => match args {
            [a] => match e.eval(*a) {
                t @ Ty::Array(_) => t,
                _ => match e.given(*a, None) {
                    t @ Ty::Array(_) => t,
                    _ => Ty::Unknown,
                },
            },
            _ => Ty::Unknown,
        },
        _ => object_method(name).unwrap_or_else(|| opaque(e, path, targs, name, args)),
    }
}

/// What `collect(…)` gives on a stream of `item`.
fn collected<'a>(e: &mut Eval<'_, 'a>, c: u32, item: Ty<'a>, depth: u32) -> Ty<'a> {
    let JavaExpr::Call {
        on,
        name,
        args,
        count,
    } = e.java.exprs[c as usize].1
    else {
        return Ty::Unknown;
    };
    if depth > 8 || !from_collectors(e, on, name) {
        return Ty::Unknown;
    }
    let args = e.java.args_of(args, count);
    match (e.java.name(name), args) {
        ("toList" | "toUnmodifiableList", _) => of("java.util.List", vec![item]),
        ("toSet" | "toUnmodifiableSet", _) => of("java.util.Set", vec![item]),
        ("toCollection", _) => of("java.util.Collection", vec![item]),
        ("minBy" | "maxBy", _) => of("java.util.Optional", vec![item]),
        ("joining", _) => outside("java.lang.String"),
        ("toMap" | "toUnmodifiableMap" | "toConcurrentMap", [k, v, ..]) => {
            let k = e.given(*k, Some(&item));
            let v = e.given(*v, Some(&item));
            of("java.util.Map", vec![k, v])
        }
        ("groupingBy" | "groupingByConcurrent" | "partitioningBy", [k, rest @ ..]) => {
            let to = match rest.last() {
                None => of("java.util.List", vec![item.clone()]),
                Some(c) => collected(e, *c, item.clone(), depth + 1),
            };
            let k = e.given(*k, Some(&item));
            of("java.util.Map", vec![k, to])
        }
        ("mapping", [f, c]) => {
            let item = e.given(*f, Some(&item));
            collected(e, *c, item, depth + 1)
        }
        ("filtering", [_, c]) => collected(e, *c, item, depth + 1),
        ("collectingAndThen", [c, f]) => {
            let first = collected(e, *c, item, depth + 1);
            e.given(*f, Some(&first))
        }
        _ => Ty::Unknown,
    }
}

const COLLECTORS: &str = "java.util.stream.Collectors";

/// Whether a call `on.name(…)` is one of `Collectors`' methods.
fn from_collectors(e: &mut Eval, on: u32, name: u32) -> bool {
    if on != NONE {
        return matches!(e.eval(on), Ty::Meta(t)
            if matches!(&*t, Ty::Outside(p, _) if p == COLLECTORS));
    }
    let name = e.java.name(name);
    e.w.brings(e.file, name).any(|(of, _)| of == COLLECTORS)
}

/// What a method of an outside type that no table lists gives: another
/// outside value, where nothing handed to it is of the tree. A generic
/// method may give back what it is given.
fn opaque<'a>(
    e: &mut Eval<'_, 'a>,
    path: &str,
    targs: &Args<'a>,
    name: &str,
    args: &'a [u32],
) -> Ty<'a> {
    if let Some(t) = object_method(name) {
        return t;
    }
    let given = || Ty::Outside(Cow::Owned(package_of(path).to_string()), None);
    if gives_own(path) {
        return match (path, name) {
            ("java.lang.String", "length" | "indexOf" | "lastIndexOf" | "compareTo") => {
                outside("int")
            }
            (
                "java.lang.String",
                "contains" | "endsWith" | "equalsIgnoreCase" | "isBlank" | "isEmpty"
                | "matches" | "startsWith",
            ) => outside("boolean"),
            (
                "java.lang.String",
                "concat" | "copyValueOf" | "format" | "formatted" | "intern" | "join"
                | "repeat" | "replace" | "replaceAll" | "replaceFirst" | "strip"
                | "stripIndent" | "substring" | "toLowerCase" | "toUpperCase" | "trim"
                | "valueOf",
            ) => outside("java.lang.String"),
            (
                "java.lang.StringBuilder" | "java.lang.StringBuffer",
                "append" | "insert" | "reverse",
            ) => Ty::Outside(Cow::Owned(path.into()), None),
            _ => given(),
        };
    }
    if targs.iter().flat_map(|a| a.iter()).any(|t| !plain(t)) {
        return Ty::Unknown;
    }
    for a in args {
        let t = e.eval(*a);
        if !plain(&t) {
            return Ty::Unknown;
        }
    }
    given()
}

/// A constant of the wrapper classes and of `Math`.
pub(super) fn constant<'a>(path: &str, name: &str) -> Option<Ty<'a>> {
    let of = path.strip_prefix("java.lang.")?;
    if of == "Math" {
        return matches!(name, "E" | "PI").then(|| outside("double"));
    }
    let of = super::overload::unboxed(path)?;
    match name {
        "MAX_VALUE" | "MIN_VALUE" | "MIN_NORMAL" | "NaN" | "NEGATIVE_INFINITY"
        | "POSITIVE_INFINITY" => Some(outside(of)),
        "BYTES" | "MAX_EXPONENT" | "MIN_EXPONENT" | "SIZE" => Some(outside("int")),
        _ => None,
    }
}

/// Types whose methods give only what the library declares, whatever they
/// are given.
pub(super) fn gives_own(path: &str) -> bool {
    const TYPES: &[&str] = &[
        "Boolean",
        "Byte",
        "Character",
        "Double",
        "Float",
        "Integer",
        "Long",
        "Math",
        "Number",
        "Short",
        "String",
        "StringBuffer",
        "StringBuilder",
        "System",
    ];
    JAVA_OWN_RESULTS.iter().any(|p| path.starts_with(p))
        || path
            .strip_prefix("java.lang.")
            .is_some_and(|n| TYPES.contains(&n))
}

/// What `T.name(args)` gives, `T` an outside type.
pub(super) fn static_result<'a>(
    e: &mut Eval<'_, 'a>,
    path: &str,
    name: &'a str,
    args: &'a [u32],
) -> Ty<'a> {
    let mut first = || args.first().map_or(Ty::Unknown, |a| e.eval(*a));
    match (path, name) {
        (
            "java.util.Objects",
            "requireNonNull" | "requireNonNullElse" | "requireNonNullElseGet",
        )
        | (
            "java.util.Collections",
            "unmodifiableList"
            | "unmodifiableSet"
            | "unmodifiableMap"
            | "unmodifiableCollection"
            | "unmodifiableSortedSet"
            | "unmodifiableSortedMap"
            | "synchronizedList"
            | "synchronizedSet"
            | "synchronizedMap"
            | "synchronizedCollection",
        )
        | ("java.util.List" | "java.util.Set" | "java.util.Map", "copyOf")
        | ("java.util.stream.Stream", "concat") => first(),
        ("java.util.Collections", "max" | "min") => {
            let t = first();
            e.element(&t)
        }
        (
            "java.util.Arrays"
            | "java.util.List"
            | "java.util.Set"
            | "java.util.stream.Stream",
            "asList" | "of" | "stream",
        ) => {
            let item = match (args, first()) {
                // An array given alone is the elements.
                ([_], Ty::Array(t)) => (*t).clone(),
                (_, t) => {
                    let mut t = t;
                    for a in args.iter().skip(1).take(64) {
                        let next = e.eval(*a);
                        t = e.either(t, next);
                    }
                    t
                }
            };
            if name == "stream" || path == "java.util.stream.Stream" {
                match item {
                    Ty::Outside(p, _) if matches!(&*p, "int" | "long" | "double") => {
                        outside(match &*p {
                            "int" => "java.util.stream.IntStream",
                            "long" => "java.util.stream.LongStream",
                            _ => "java.util.stream.DoubleStream",
                        })
                    }
                    t => of("java.util.stream.Stream", vec![t]),
                }
            } else {
                let to = match path {
                    "java.util.Set" => "java.util.Set",
                    _ => "java.util.List",
                };
                of(to, vec![item])
            }
        }
        ("java.util.Collections", "singleton") => of("java.util.Set", vec![first()]),
        ("java.util.Collections", "singletonList") => of("java.util.List", vec![first()]),
        ("java.util.Optional", "of" | "ofNullable") => {
            of("java.util.Optional", vec![first()])
        }
        ("java.util.Map", "entry") => match args {
            [k, v] => {
                let (k, v) = (e.eval(*k), e.eval(*v));
                of("java.util.Map.Entry", vec![k, v])
            }
            _ => Ty::Unknown,
        },
        ("java.util.Map", "of") | ("java.util.Collections", "singletonMap")
            if args.len() >= 2 && args.len() % 2 == 0 =>
        {
            let (mut k, mut v) = (e.eval(args[0]), e.eval(args[1]));
            for pair in args[2..].chunks(2).take(16) {
                let (a, b) = (e.eval(pair[0]), e.eval(pair[1]));
                (k, v) = (e.either(k, a), e.either(v, b));
            }
            of("java.util.Map", vec![k, v])
        }
        ("java.util.Map", "of" | "ofEntries") | ("java.util.Collections", "emptyMap") => {
            outside("java.util.Map")
        }
        ("java.util.Collections", "emptyList" | "nCopies") => outside("java.util.List"),
        ("java.util.Collections", "emptySet") => outside("java.util.Set"),
        ("java.util.Optional", "empty") => outside("java.util.Optional"),
        ("java.util.stream.IntStream", "range" | "rangeClosed" | "of") => {
            outside("java.util.stream.IntStream")
        }
        ("java.nio.file.Paths", "get") => outside("java.nio.file.Path"),
        // `LocalDate.of(…)`, `BigDecimal.valueOf(…)`.
        (_, "of" | "now" | "parse" | "valueOf" | "create" | "getInstance")
            if gives_own(path) && path != "java.lang.Character" =>
        {
            Ty::Outside(Cow::Owned(path.to_string()), None)
        }
        _ if java_gives_first(path, name) => match first() {
            Ty::Outside(p, of) if p == "java.lang.Class" => argument(&of, 0),
            t => t,
        },
        _ => opaque(e, path, &None, name, args),
    }
}

/// What a value of a functional interface of the JDK takes and gives.
pub(super) fn functional<'a>(
    path: &str,
    args: &Args<'a>,
) -> Option<(Vec<Ty<'a>>, Ty<'a>)> {
    let at = |i: usize| argument(args, i);
    let name = match path {
        "java.util.Comparator" => "Comparator",
        "java.util.concurrent.Callable" => "Supplier",
        _ => path.strip_prefix("java.util.function.")?,
    };
    let truth = || outside("boolean");
    let number = || number(name);
    Some(match name {
        "Function" => (vec![at(0)], at(1)),
        "BiFunction" => (vec![at(0), at(1)], at(2)),
        "UnaryOperator" => (vec![at(0)], at(0)),
        "BinaryOperator" => (vec![at(0), at(0)], at(0)),
        "Supplier" => (Vec::new(), at(0)),
        "Consumer" => (vec![at(0)], Ty::Unknown),
        "BiConsumer" => (vec![at(0), at(1)], Ty::Unknown),
        "Predicate" => (vec![at(0)], truth()),
        "BiPredicate" => (vec![at(0), at(1)], truth()),
        "ToIntFunction" | "ToLongFunction" | "ToDoubleFunction" => {
            (vec![at(0)], number())
        }
        "ToIntBiFunction" | "ToLongBiFunction" | "ToDoubleBiFunction" => {
            (vec![at(0), at(1)], number())
        }
        "IntFunction" | "LongFunction" | "DoubleFunction" => (vec![number()], at(0)),
        "ObjIntConsumer" | "ObjLongConsumer" => (vec![at(0), number()], Ty::Unknown),
        "Comparator" => (vec![at(0), at(0)], number()),
        _ => return None,
    })
}

/// The type of the parameter at `at` of a lambda given to `on.name(…)` as
/// the argument at `place` of `count`.
pub(super) fn lambda<'a>(
    path: &str,
    args: &Args<'a>,
    name: &str,
    count: usize,
    place: usize,
    at: usize,
) -> Ty<'a> {
    let of = |i: usize| argument(args, i);
    let Some(k) = kind(path) else {
        return Ty::Unknown;
    };
    match (k, name, place, at) {
        (Kind::Collection, "forEach" | "removeIf" | "replaceAll", 0, 0)
        | (Kind::Collection, "sort", 0, 0 | 1)
        | (Kind::Iterator, "forEachRemaining", 0, 0)
        | (
            Kind::Optional,
            "map" | "flatMap" | "filter" | "ifPresent" | "ifPresentOrElse",
            0,
            0,
        )
        | (
            Kind::Stream,
            "filter" | "map" | "mapToInt" | "mapToLong" | "mapToDouble" | "flatMap"
            | "flatMapToInt" | "flatMapToLong" | "mapMulti" | "forEach"
            | "forEachOrdered" | "anyMatch" | "allMatch" | "noneMatch" | "peek"
            | "takeWhile" | "dropWhile",
            0,
            0,
        )
        | (Kind::Stream, "sorted" | "min" | "max", 0, 0 | 1) => of(0),
        (Kind::Stream, "reduce", _, 0 | 1) if count < 3 => of(0),
        (Kind::Map, "forEach" | "replaceAll", 0, 0 | 1) => of(at),
        (Kind::Map, "computeIfAbsent", 1, 0) => of(0),
        (Kind::Map, "computeIfPresent" | "compute", 1, 0 | 1) => of(at),
        (Kind::Map, "merge", 2, 0 | 1) => of(1),
        (
            Kind::Holder,
            "thenApply" | "thenAccept" | "thenCompose" | "thenApplyAsync"
            | "thenAcceptAsync" | "thenComposeAsync" | "whenComplete" | "updateAndGet"
            | "getAndUpdate",
            0,
            0,
        ) => of(0),
        (Kind::Numbers, ..) => number(path),
        _ => Ty::Unknown,
    }
}

/// The same for the first parameter of a lambda given to `T.name(…)`: what
/// flows into a collector or a comparator is what the stream has.
pub(super) fn static_lambda<'a>(
    e: &mut Eval<'_, 'a>,
    call: u32,
    path: &str,
    name: &str,
    place: usize,
) -> Ty<'a> {
    let reads_item = match path {
        COLLECTORS => match name {
            "toMap" | "toUnmodifiableMap" | "toConcurrentMap" => place < 2,
            "collectingAndThen" | "reducing" | "teeing" | "toCollection" => false,
            _ => place == 0,
        },
        "java.util.Comparator" => name.starts_with("comparing") && place == 0,
        _ => false,
    };
    if reads_item {
        item_of(e, call, 0)
    } else {
        Ty::Unknown
    }
}

/// What the collector or comparator `call` makes is given.
fn item_of<'a>(e: &mut Eval<'_, 'a>, call: u32, depth: u32) -> Ty<'a> {
    let nested = &e.java.nested;
    let at = nested.partition_point(|n| n.0 < call);
    let Some((_, outer, place)) = nested.get(at).filter(|n| n.0 == call) else {
        return Ty::Unknown;
    };
    let JavaExpr::Call {
        on,
        name,
        args,
        count,
    } = e.java.exprs[*outer as usize].1
    else {
        return Ty::Unknown;
    };
    if depth > 8 {
        return Ty::Unknown;
    }
    let method = e.java.name(name);
    if from_collectors(e, on, name) {
        let item = item_of(e, *outer, depth + 1);
        let args = e.java.args_of(args, count);
        return match (method, place) {
            ("mapping", 1) => e.given(args[0], Some(&item)),
            ("groupingBy" | "partitioningBy" | "filtering", 1 | 2)
            | ("collectingAndThen" | "minBy" | "maxBy", 0) => item,
            _ => Ty::Unknown,
        };
    }
    if on == NONE {
        return Ty::Unknown;
    }
    match e.eval(on) {
        Ty::Outside(p, args) => match (kind(&p), method) {
            (Some(Kind::Stream), "collect" | "sorted" | "min" | "max")
            | (Some(Kind::Collection), "sort") => argument(&args, 0),
            _ => Ty::Unknown,
        },
        _ => Ty::Unknown,
    }
}

/// The element of a numeric stream as an object.
fn boxed<'a>(path: &str) -> Ty<'a> {
    match path {
        "java.util.stream.LongStream" => outside("java.lang.Long"),
        "java.util.stream.DoubleStream" => outside("java.lang.Double"),
        _ => outside("java.lang.Integer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_go_by_the_whole_path() {
        assert!(is_iterable("java.util.List"));
        assert!(!is_iterable("p.List"));
        assert!(!is_iterable("java.util.Map"));
        assert_eq!(container("java.util.Map"), Some("java.util.Map"));
        assert_eq!(container("java.util.Optional"), None);
    }

    #[test]
    fn constants_are_of_the_wrappers_type() {
        assert_eq!(constant("java.lang.Math", "PI"), Some(outside("double")));
        assert_eq!(constant("p.Math", "PI"), None);
    }
}
