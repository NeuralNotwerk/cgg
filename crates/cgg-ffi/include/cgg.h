/*
 * cgg.h — C ABI for the cgg call-graph generator.
 *
 * Offline, deterministic call graphs for 50 languages. One shared library
 * serves every language with an FFI, so a binding is source rather than
 * another native artifact per target.
 *
 * Link against libcgg.so / libcgg.dylib / cgg.dll (cdylib), or libcgg.a
 * (staticlib) to keep your program a single binary.
 *
 * THE SHAPE
 *   Options go in as a JSON document; results come out as strings. Adding
 *   a cgg feature adds a JSON key, not an entry point, so this header does
 *   not change when cgg gains a flag and your binding keeps working.
 *
 *   cgg_analyze() returns an opaque handle, not a rendered string, so
 *   asking for mermaid AND json AND the metrics costs one analysis.
 *
 * MEMORY
 *   Every char* returned here is released with cgg_string_free(), and
 *   every cgg_graph* with cgg_graph_free(). They come from this library's
 *   allocator — calling free(3) on them is wrong. Passing NULL to either
 *   is a no-op.
 *
 * ERRORS
 *   Functions returning a pointer return NULL on failure and set *err to
 *   an owned message when err is non-NULL (free it with
 *   cgg_string_free). Pass NULL for err if you do not want the detail.
 *   Rust panics are caught at the boundary, never unwound into your
 *   program: one during the analysis is reported through *err, one
 *   anywhere else returns NULL (or -1) with *err left NULL.
 *
 * THREADS
 *   cgg_analyze() may be called concurrently. A cgg_graph is immutable
 *   once returned and may be rendered from several threads at once.
 *
 * Licensed Apache-2.0 OR MIT. https://github.com/NeuralNotwerk/cgg
 */

#ifndef CGG_H
#define CGG_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Status codes. Reserved for future use by functions that return int32_t;
 * the pointer-returning functions below signal failure with NULL.
 */
/** Success. */
#define CGG_OK                0
/** A pointer argument was NULL, or a string was not valid UTF-8. */
#define CGG_ERR_INVALID_ARG   1
/** The options JSON did not parse, or named a key cgg does not have. */
#define CGG_ERR_BAD_OPTIONS   2
/** The analysis itself failed: a missing path, an unparsable filter. */
#define CGG_ERR_ANALYSIS      3
/** A panic was caught at the boundary. A bug in cgg; please report it. */
#define CGG_ERR_PANIC         4

/**
 * An analyzed call graph. Opaque.
 *
 * Returned by cgg_analyze(), released with cgg_graph_free(). Immutable
 * once returned: render it as often as you like, from several threads at
 * once.
 */
typedef struct cgg_graph cgg_graph;

/**
 * Library version, e.g. "0.6.0".
 *
 * @return A NUL-terminated string in static storage. Never NULL. Do not
 *         free it.
 */
const char *cgg_version(void);

/**
 * Analyze a source tree.
 *
 * options_json is a JSON object; NULL or "{}" means defaults. "paths" is
 * the only required key. Unknown keys are an ERROR, not ignored, so a
 * typo is reported rather than silently doing nothing. The keys are the
 * fields of cgg::RunOptions (crates/cgg/src/options.rs); the common ones:
 *
 *   {
 *     "paths":             ["./src"],          // required
 *     "filter":            ["^auth::"],        // regex on qualified names
 *     "hops":              2,                  // -1 = whole graph, 0 = full paths
 *     "max_paths":         1000,
 *     "path_from": null, "path_to": null,      // one call path, instead of filter/hops
 *     "lang":              ["rust", "python"],
 *     "jobs":              0,                  // 0 = half the physical cores
 *     "exclude_partial":   [], "exclude_glob": [], "exclude_regex": [],
 *     "include_external":  false, "include_stdlib":  false,
 *     "dynamic_dispatch":  false, "reference_edges": false,
 *     "no_entry_nodes":    false, "include_tests":   false,
 *     "no_test_entries":   false,
 *     "dead_code":         false, "dead_code_confidence": "high",
 *     "since":             "main..HEAD",
 *     "timeout_ms":        null,               // stop with an error after this long
 *     "ignore_file": null, "roots": null,
 *     "ignore_names": [], "ignore_attributes": [],
 *     "externals":         true,               // or "all", or ["process", "native"]
 *     "fanout_cap":        5,                  // 0 = never guess by name
 *     "report_unreferenced": false             // render "unreferenced-text"/"-json"
 *   }
 *
 * @param options_json NUL-terminated UTF-8 JSON, or NULL for defaults.
 *                     Borrowed; cgg keeps no reference to it.
 * @param err          NULL, or where to store an error message. Set to
 *                     NULL on entry; on failure it receives an owned
 *                     string you free with cgg_string_free().
 * @return An owned graph, freed with cgg_graph_free(); NULL on failure
 *         (bad UTF-8, bad or unknown option, failed analysis).
 */
cgg_graph *cgg_analyze(const char *options_json, char **err);

/**
 * Render a graph.
 *
 * Does not consume the handle: every format is available from one
 * analysis.
 *
 * @param graph  A graph from cgg_analyze(), not yet freed. NULL fails.
 * @param format "mermaid", "json", "dot" or "graphml"; or
 *               "externals-json" / "externals-text" for the inventory of a
 *               run whose options set "externals" (true, "all", or a list
 *               of kinds); or "unreferenced-text" / "unreferenced-json"
 *               for the callables nothing points at, from a run whose
 *               options set "report_unreferenced": true (the text is the
 *               report the CLI writes in place of the graph, the JSON the
 *               same findings as a "cgg.unreferenced.v1" document with
 *               "unreferenced" and "explained" arrays). Any other name,
 *               or NULL, fails, as does an externals or unreferenced
 *               format on a run that did not ask for it.
 * @param err    NULL, or where to store an error message, as for
 *               cgg_analyze().
 * @return An owned NUL-terminated UTF-8 string, freed with
 *         cgg_string_free(); NULL on failure.
 */
char *cgg_graph_render(const cgg_graph *graph, const char *format, char **err);

/**
 * Everything about the run that is not the graph, as one JSON object:
 * callables, edges, cross_file_edges, jobs, dead_code_marked, metrics,
 * notices. One call rather than an accessor per field, so a new counter
 * does not need a new symbol.
 *
 * @param graph A graph from cgg_analyze(), not yet freed. NULL fails.
 * @param err   NULL, or where to store an error message, as for
 *              cgg_analyze().
 * @return An owned JSON string, freed with cgg_string_free(); NULL on
 *         failure.
 */
char *cgg_graph_meta(const cgg_graph *graph, char **err);

/**
 * Callables in the graph.
 *
 * @param graph A graph from cgg_analyze(), not yet freed.
 * @return The count, or -1 if graph is NULL.
 */
int64_t cgg_graph_callable_count(const cgg_graph *graph);

/**
 * Release a graph from cgg_analyze().
 *
 * @param graph The graph to free, which must not be used again. NULL is a
 *              no-op.
 */
void cgg_graph_free(cgg_graph *graph);

/**
 * Release a string from this library: a render, the metadata or an error
 * message. Never call free(3) on them.
 *
 * @param s The string to free, which must not be used again. NULL is a
 *          no-op. Never pass cgg_version()'s result.
 */
void cgg_string_free(char *s);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* CGG_H */
