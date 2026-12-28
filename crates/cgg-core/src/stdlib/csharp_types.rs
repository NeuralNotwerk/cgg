//! What the generic types of .NET's base library give, for
//! `cgg_resolve::cs_values`.

/// A type built of a generic type's arguments, or of a sequence's element
/// (argument 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsGives {
    Arg(usize),
    /// `IEnumerable<T>`, `List<T>` and `T[]` of the argument.
    Sequence(usize),
    List(usize),
    Array(usize),
    /// `KeyValuePair<K, V>`
    Pair,
    /// `IGrouping<K, T>`
    Group,
    /// The receiver's own type.
    Same,
    /// A value of no type argument (`Count`).
    Plain,
    /// Of a sequence: what the lambda returns, in a sequence, itself the
    /// sequence.
    Mapped,
    Flattened,
    /// A sequence of the call's type argument (`OfType<T>()`).
    Named,
    /// Groups by what the lambda returns.
    Grouped,
    /// A dictionary by what the first lambda returns, of what the second
    /// does.
    Keyed,
}

/// What `foreach` over a type gives.
pub const CS_ELEMENTS: &[(&str, usize, CsGives)] = &[
    ("ArraySegment", 1, CsGives::Arg(0)),
    ("BlockingCollection", 1, CsGives::Arg(0)),
    ("Collection", 1, CsGives::Arg(0)),
    ("ConcurrentBag", 1, CsGives::Arg(0)),
    ("ConcurrentDictionary", 2, CsGives::Pair),
    ("ConcurrentQueue", 1, CsGives::Arg(0)),
    ("ConcurrentStack", 1, CsGives::Arg(0)),
    ("Dictionary", 2, CsGives::Pair),
    ("FrozenDictionary", 2, CsGives::Pair),
    ("FrozenSet", 1, CsGives::Arg(0)),
    ("HashSet", 1, CsGives::Arg(0)),
    ("IAsyncEnumerable", 1, CsGives::Arg(0)),
    ("ICollection", 1, CsGives::Arg(0)),
    ("IDictionary", 2, CsGives::Pair),
    ("IEnumerable", 1, CsGives::Arg(0)),
    ("IGrouping", 2, CsGives::Arg(1)),
    ("IImmutableDictionary", 2, CsGives::Pair),
    ("IImmutableList", 1, CsGives::Arg(0)),
    ("IImmutableSet", 1, CsGives::Arg(0)),
    ("IList", 1, CsGives::Arg(0)),
    ("ILookup", 2, CsGives::Group),
    ("IOrderedEnumerable", 1, CsGives::Arg(0)),
    ("IOrderedQueryable", 1, CsGives::Arg(0)),
    ("IQueryable", 1, CsGives::Arg(0)),
    ("IReadOnlyCollection", 1, CsGives::Arg(0)),
    ("IReadOnlyDictionary", 2, CsGives::Pair),
    ("IReadOnlyList", 1, CsGives::Arg(0)),
    ("IReadOnlySet", 1, CsGives::Arg(0)),
    ("ISet", 1, CsGives::Arg(0)),
    ("ImmutableArray", 1, CsGives::Arg(0)),
    ("ImmutableDictionary", 2, CsGives::Pair),
    ("ImmutableHashSet", 1, CsGives::Arg(0)),
    ("ImmutableList", 1, CsGives::Arg(0)),
    ("ImmutableQueue", 1, CsGives::Arg(0)),
    ("ImmutableSortedDictionary", 2, CsGives::Pair),
    ("ImmutableSortedSet", 1, CsGives::Arg(0)),
    ("ImmutableStack", 1, CsGives::Arg(0)),
    ("LinkedList", 1, CsGives::Arg(0)),
    ("List", 1, CsGives::Arg(0)),
    ("Lookup", 2, CsGives::Group),
    ("ObservableCollection", 1, CsGives::Arg(0)),
    ("Queue", 1, CsGives::Arg(0)),
    ("ReadOnlyCollection", 1, CsGives::Arg(0)),
    ("ReadOnlyDictionary", 2, CsGives::Pair),
    ("ReadOnlySpan", 1, CsGives::Arg(0)),
    ("SortedDictionary", 2, CsGives::Pair),
    ("SortedList", 2, CsGives::Pair),
    ("SortedSet", 1, CsGives::Arg(0)),
    ("Span", 1, CsGives::Arg(0)),
    ("Stack", 1, CsGives::Arg(0)),
];

/// What `await` gives.
pub const CS_AWAITED: &[(&str, usize, CsGives)] = &[
    ("Task", 1, CsGives::Arg(0)),
    ("ValueTask", 1, CsGives::Arg(0)),
];

/// What a member of a generic type gives: `(type, arguments, member,
/// what)`. A method's `out` argument is `name(out)`.
pub const CS_MEMBERS: &[(&str, usize, &str, CsGives)] = &[
    ("AsyncLocal", 1, "Value", CsGives::Arg(0)),
    ("ConcurrentDictionary", 2, "AddOrUpdate", CsGives::Arg(1)),
    ("ConcurrentDictionary", 2, "GetOrAdd", CsGives::Arg(1)),
    ("ConcurrentDictionary", 2, "TryRemove(out)", CsGives::Arg(1)),
    ("ConcurrentQueue", 1, "TryDequeue(out)", CsGives::Arg(0)),
    ("ConcurrentQueue", 1, "TryPeek(out)", CsGives::Arg(0)),
    ("ConcurrentStack", 1, "TryPeek(out)", CsGives::Arg(0)),
    ("ConcurrentStack", 1, "TryPop(out)", CsGives::Arg(0)),
    ("IGrouping", 2, "Key", CsGives::Arg(0)),
    ("KeyValuePair", 2, "Key", CsGives::Arg(0)),
    ("KeyValuePair", 2, "Value", CsGives::Arg(1)),
    ("Lazy", 1, "Value", CsGives::Arg(0)),
    ("LinkedListNode", 1, "Value", CsGives::Arg(0)),
    ("List", 1, "Find", CsGives::Arg(0)),
    ("List", 1, "FindAll", CsGives::List(0)),
    ("List", 1, "FindLast", CsGives::Arg(0)),
    ("List", 1, "GetRange", CsGives::Same),
    ("Nullable", 1, "Value", CsGives::Arg(0)),
    ("Queue", 1, "Dequeue", CsGives::Arg(0)),
    ("Queue", 1, "Peek", CsGives::Arg(0)),
    ("Queue", 1, "TryDequeue(out)", CsGives::Arg(0)),
    ("Queue", 1, "TryPeek(out)", CsGives::Arg(0)),
    ("Stack", 1, "Peek", CsGives::Arg(0)),
    ("Stack", 1, "Pop", CsGives::Arg(0)),
    ("Stack", 1, "TryPeek(out)", CsGives::Arg(0)),
    ("Stack", 1, "TryPop(out)", CsGives::Arg(0)),
    ("Task", 1, "ConfigureAwait", CsGives::Same),
    ("Task", 1, "Result", CsGives::Arg(0)),
    ("ThreadLocal", 1, "Value", CsGives::Arg(0)),
    ("ValueTask", 1, "ConfigureAwait", CsGives::Same),
    ("ValueTask", 1, "Result", CsGives::Arg(0)),
];

/// The same, of every dictionary: a type [`CS_ELEMENTS`] gives pairs for.
pub const CS_DICTIONARY_MEMBERS: &[(&str, CsGives)] = &[
    ("GetValueOrDefault", CsGives::Arg(1)),
    ("Keys", CsGives::Sequence(0)),
    ("TryGetValue(out)", CsGives::Arg(1)),
    ("Values", CsGives::Sequence(1)),
];

/// Methods of a sequence (LINQ, and `List`'s that take a lambda), whose
/// lambdas take an element first.
pub const CS_SEQUENCE_METHODS: &[(&str, CsGives)] = &[
    ("All", CsGives::Plain),
    ("Any", CsGives::Plain),
    ("Append", CsGives::Sequence(0)),
    ("AsEnumerable", CsGives::Sequence(0)),
    ("Average", CsGives::Plain),
    ("Cast", CsGives::Named),
    ("Concat", CsGives::Sequence(0)),
    ("Count", CsGives::Plain),
    ("Distinct", CsGives::Sequence(0)),
    ("DistinctBy", CsGives::Sequence(0)),
    ("ElementAt", CsGives::Arg(0)),
    ("ElementAtOrDefault", CsGives::Arg(0)),
    ("Except", CsGives::Sequence(0)),
    ("Exists", CsGives::Plain),
    ("Find", CsGives::Arg(0)),
    ("FindAll", CsGives::List(0)),
    ("FindIndex", CsGives::Plain),
    ("FindLast", CsGives::Arg(0)),
    ("First", CsGives::Arg(0)),
    ("FirstOrDefault", CsGives::Arg(0)),
    ("ForEach", CsGives::Plain),
    ("GroupBy", CsGives::Grouped),
    ("Intersect", CsGives::Sequence(0)),
    ("Last", CsGives::Arg(0)),
    ("LastOrDefault", CsGives::Arg(0)),
    ("LongCount", CsGives::Plain),
    ("MaxBy", CsGives::Arg(0)),
    ("MinBy", CsGives::Arg(0)),
    ("OfType", CsGives::Named),
    ("OrderBy", CsGives::Sequence(0)),
    ("OrderByDescending", CsGives::Sequence(0)),
    ("Prepend", CsGives::Sequence(0)),
    ("RemoveAll", CsGives::Plain),
    ("Reverse", CsGives::Sequence(0)),
    ("Select", CsGives::Mapped),
    ("SelectMany", CsGives::Flattened),
    ("Single", CsGives::Arg(0)),
    ("SingleOrDefault", CsGives::Arg(0)),
    ("Skip", CsGives::Sequence(0)),
    ("SkipWhile", CsGives::Sequence(0)),
    ("Sum", CsGives::Plain),
    ("Take", CsGives::Sequence(0)),
    ("TakeWhile", CsGives::Sequence(0)),
    ("ThenBy", CsGives::Sequence(0)),
    ("ThenByDescending", CsGives::Sequence(0)),
    ("ToArray", CsGives::Array(0)),
    ("ToDictionary", CsGives::Keyed),
    ("ToHashSet", CsGives::Sequence(0)),
    ("ToList", CsGives::List(0)),
    ("Union", CsGives::Sequence(0)),
    ("Where", CsGives::Sequence(0)),
];
