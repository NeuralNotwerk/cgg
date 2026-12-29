//! What the collections, futures and streams of Dart's and Swift's standard
//! libraries give of their type arguments, for `cgg_resolve::element_values`.

/// What a built-in generic type holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    /// Elements of its one argument.
    Elements,
    /// Values by keys.
    Pairs,
    /// Dart's `MapEntry`.
    Entry,
    Future,
    /// Elements that come one by one: a Dart `Stream`, a Swift
    /// `AsyncStream`.
    Stream,
    Iterator,
}

/// What a member of such a type gives, called or read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gives {
    Element,
    /// A collection of the same elements.
    Same,
    Key,
    Value,
    Keys,
    Values,
    /// The entries of a Dart map.
    Entries,
    /// `(0, a)`, in Dart `indexed`; Swift's `enumerated()`.
    Numbered,
    /// A future of an element.
    FutureElement,
    /// A future of a list of the elements.
    FutureList,
    /// Collections of what the closure returns, and of what the collections
    /// it returns hold.
    Mapped,
    Flattened,
    /// The values the closure makes of a dictionary's.
    MappedValues,
    /// A collection of the call's type argument.
    Named,
    /// What the closure returns, in a future.
    Then,
    Iterator,
}

/// The built-in type `name` with its number of arguments.
pub fn holds(lang: &str, name: &str) -> Option<(Holds, usize)> {
    use Holds::*;
    Some(match (lang, name) {
        (
            "dart",
            "List"
            | "Iterable"
            | "Set"
            | "Queue"
            | "ListQueue"
            | "DoubleLinkedQueue"
            | "HashSet"
            | "LinkedHashSet"
            | "SplayTreeSet"
            | "ListBase"
            | "ListMixin"
            | "SetBase"
            | "SetMixin"
            | "IterableBase"
            | "IterableMixin"
            | "UnmodifiableListView"
            | "UnmodifiableSetView",
        ) => (Elements, 1),
        (
            "dart",
            "Map"
            | "HashMap"
            | "LinkedHashMap"
            | "SplayTreeMap"
            | "MapBase"
            | "MapMixin"
            | "MapView"
            | "UnmodifiableMapView",
        ) => (Pairs, 2),
        ("dart", "MapEntry") => (Entry, 2),
        ("dart", "Future" | "FutureOr") => (Future, 1),
        ("dart", "Stream") => (Stream, 1),
        ("dart", "Iterator") => (Iterator, 1),
        (
            "swift",
            "Array"
            | "ArraySlice"
            | "ContiguousArray"
            | "Set"
            | "AnySequence"
            | "AnyCollection"
            | "AnyBidirectionalCollection"
            | "AnyRandomAccessCollection"
            | "CollectionOfOne"
            | "ReversedCollection"
            | "LazySequence"
            | "Sequence"
            | "Collection"
            | "BidirectionalCollection"
            | "RandomAccessCollection"
            | "MutableCollection"
            | "RangeReplaceableCollection",
        ) => (Elements, 1),
        ("swift", "Dictionary") => (Pairs, 2),
        ("swift", "AsyncStream") => (Stream, 1),
        ("swift", "AsyncThrowingStream") => (Stream, 2),
        ("swift", "AnyIterator") => (Iterator, 1),
        _ => return None,
    })
}

/// What the member `name` of a built-in type that `holds` gives.
pub fn gives(lang: &str, holds: Holds, name: &str) -> Option<Gives> {
    use Gives::*;
    Some(match (lang, holds, name) {
        (
            "dart",
            Holds::Elements,
            "first" | "last" | "single" | "firstOrNull" | "lastOrNull" | "singleOrNull"
            | "elementAt" | "elementAtOrNull" | "removeAt" | "removeLast" | "removeFirst"
            | "firstWhere" | "lastWhere" | "singleWhere" | "firstWhereOrNull"
            | "lastWhereOrNull" | "singleWhereOrNull" | "reduce" | "lookup",
        ) => Element,
        (
            "dart",
            Holds::Elements,
            "reversed" | "where" | "skip" | "take" | "skipWhile" | "takeWhile"
            | "followedBy" | "toList" | "toSet" | "sublist" | "getRange" | "union"
            | "intersection" | "difference" | "nonNulls" | "whereNotNull" | "sorted"
            | "sortedBy" | "sortedByCompare" | "whereNot" | "whereIndexed",
        ) => Same,
        ("dart", Holds::Elements | Holds::Stream, "map" | "mapIndexed") => Mapped,
        ("dart", Holds::Stream, "asyncMap") => Mapped,
        ("dart", Holds::Elements | Holds::Stream, "expand") => Flattened,
        ("dart", Holds::Elements | Holds::Stream, "cast") => Named,
        ("dart", Holds::Elements, "whereType") => Named,
        ("dart", Holds::Elements, "indexed") => Numbered,
        ("dart", Holds::Elements, "iterator") => Iterator,
        ("dart", Holds::Iterator, "current") => Element,
        ("dart", Holds::Pairs, "remove" | "putIfAbsent" | "update") => Value,
        ("dart", Holds::Pairs, "keys") => Keys,
        ("dart", Holds::Pairs, "values") => Values,
        ("dart", Holds::Pairs, "entries") => Entries,
        ("dart", Holds::Entry, "key") => Key,
        ("dart", Holds::Entry, "value") => Value,
        ("dart", Holds::Future, "then") => Then,
        ("dart", Holds::Future, "whenComplete" | "timeout" | "catchError") => Same,
        ("dart", Holds::Stream, "first" | "last" | "single" | "firstWhere") => {
            FutureElement
        }
        ("dart", Holds::Stream, "toList") => FutureList,
        (
            "dart",
            Holds::Stream,
            "where" | "skip" | "take" | "distinct" | "asBroadcastStream" | "takeWhile"
            | "skipWhile" | "handleError",
        ) => Same,
        (
            "swift",
            Holds::Elements,
            "first" | "last" | "randomElement" | "popLast" | "popFirst" | "removeFirst"
            | "removeLast" | "remove" | "min" | "max",
        ) => Element,
        (
            "swift",
            Holds::Elements | Holds::Pairs,
            "filter"
            | "sorted"
            | "reversed"
            | "shuffled"
            | "prefix"
            | "suffix"
            | "dropFirst"
            | "dropLast"
            | "drop"
            | "lazy"
            | "union"
            | "intersection"
            | "subtracting"
            | "symmetricDifference",
        ) => Same,
        ("swift", Holds::Elements | Holds::Pairs, "enumerated") => Numbered,
        ("swift", Holds::Pairs, "first" | "randomElement" | "min" | "max") => Element,
        (
            "swift",
            Holds::Elements | Holds::Pairs | Holds::Stream,
            "map" | "compactMap",
        ) => Mapped,
        ("swift", Holds::Elements | Holds::Pairs, "flatMap") => Flattened,
        ("swift", Holds::Pairs, "mapValues" | "compactMapValues") => MappedValues,
        ("swift", Holds::Pairs, "keys") => Keys,
        ("swift", Holds::Pairs, "values") => Values,
        ("swift", Holds::Pairs, "removeValue" | "updateValue") => Value,
        ("swift", Holds::Elements | Holds::Pairs, "makeIterator") => Iterator,
        ("swift", Holds::Iterator, "next") => Element,
        ("swift", Holds::Stream, "filter") => Same,
        _ => return None,
    })
}

/// What a closure handed to the method `name` of a type that `holds` is
/// called with, by the place of the parameter; `Element` of a dictionary is
/// its pair.
pub fn takes(lang: &str, holds: Holds, name: &str, at: u32) -> Option<Gives> {
    use Gives::*;
    Some(match (lang, holds, name, at) {
        (
            "dart",
            Holds::Elements,
            "forEach" | "map" | "where" | "any" | "every" | "firstWhere" | "lastWhere"
            | "singleWhere" | "firstWhereOrNull" | "lastWhereOrNull"
            | "singleWhereOrNull" | "expand" | "skipWhile" | "takeWhile" | "removeWhere"
            | "retainWhere" | "indexWhere" | "lastIndexWhere" | "sort" | "reduce"
            | "sorted" | "sortedBy" | "whereNot" | "none" | "groupListsBy" | "sumBy",
            0,
        )
        | ("dart", Holds::Elements, "sort" | "reduce" | "sorted", 1)
        | (
            "dart",
            Holds::Elements,
            "fold" | "forEachIndexed" | "mapIndexed" | "whereIndexed",
            1,
        )
        | (
            "dart",
            Holds::Stream,
            "listen" | "forEach" | "map" | "asyncMap" | "where" | "any" | "every"
            | "firstWhere" | "expand" | "takeWhile" | "skipWhile",
            0,
        )
        | ("dart", Holds::Future, "then", 0) => Element,
        ("dart", Holds::Pairs, "forEach" | "map" | "removeWhere" | "updateAll", 0) => Key,
        ("dart", Holds::Pairs, "forEach" | "map" | "removeWhere" | "updateAll", 1)
        | ("dart", Holds::Pairs, "update", 0) => Value,
        ("swift", Holds::Pairs, "mapValues" | "compactMapValues", 0) => Value,
        (
            "swift",
            Holds::Elements | Holds::Pairs,
            "forEach" | "map" | "compactMap" | "flatMap" | "filter" | "contains"
            | "first" | "last" | "allSatisfy" | "firstIndex" | "lastIndex" | "removeAll"
            | "drop" | "prefix" | "partition" | "count" | "sorted" | "sort" | "min"
            | "max",
            0,
        )
        | (
            "swift",
            Holds::Elements | Holds::Pairs,
            "sorted" | "sort" | "min" | "max",
            1,
        )
        | ("swift", Holds::Elements | Holds::Pairs, "reduce", 1)
        | (
            "swift",
            Holds::Stream,
            "map" | "compactMap" | "filter" | "first" | "contains",
            0,
        ) => Element,
        _ => return None,
    })
}

/// Whether the method `name` hands its closure two elements of a Swift
/// sequence, not one that two names take apart.
pub fn swift_takes_two(name: &str) -> bool {
    matches!(name, "sorted" | "sort" | "min" | "max" | "reduce")
}

/// Whether a member of the name takes a value out of some built-in type.
pub fn may_hand_out(lang: &str, name: &str) -> bool {
    use Holds::*;
    [Elements, Pairs, Entry, Future, Stream, Iterator]
        .iter()
        .any(|h| {
            gives(lang, *h, name).is_some_and(|g| {
                matches!(
                    g,
                    Gives::Element
                        | Gives::Key
                        | Gives::Value
                        | Gives::FutureElement
                        | Gives::Then
                )
            })
        })
}

/// Whether the member `name` of a built-in Dart type is read, not called:
/// brackets after it call what it holds.
pub fn dart_property(name: &str) -> bool {
    matches!(
        name,
        "first"
            | "last"
            | "single"
            | "firstOrNull"
            | "lastOrNull"
            | "singleOrNull"
            | "current"
            | "key"
            | "value"
    )
}

/// The built-in types whose extensions a container of the kind takes, beside
/// those of its own name.
pub fn extended_as(lang: &str, holds: Holds) -> &'static [&'static str] {
    match (lang, holds) {
        ("dart", Holds::Elements) => &["Iterable"],
        ("swift", Holds::Elements | Holds::Pairs) => {
            &["Collection", "Sequence", "RandomAccessCollection"]
        }
        _ => &[],
    }
}
