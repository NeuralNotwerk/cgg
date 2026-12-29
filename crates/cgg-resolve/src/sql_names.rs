//! Binding SQL calls to SQL routines (`plugins/sql.rs`).
//!
//! A database holds one namespace per schema and no imports, so a call
//! names its routine by schema and name, both ignoring case, whatever file
//! creates it. This is the one resolver of SQL call sites: same-file and
//! cross-file calls are read by the same rules, with every routine of the
//! run in view.
//!
//! - A schema the call writes is respected: `other.f` reaches `other.f`, or
//!   an `f` created without a schema (which one it lands in is the
//!   session's, so never `high`), never `one.f`.
//! - A bare call reaches the caller's own schema first, then the default
//!   schema ([`DEFAULT_SCHEMAS`], or none written), then the one routine of
//!   the name in any schema.
//! - An overloaded name is narrowed by argument count; what is left is
//!   bound at `medium`.
//! - A site that binds nothing keeps an audit record that says why.
//!
//! Triggers are never called by name.

use std::collections::HashMap;

use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{CallEdge, Confidence, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{FileFacts, Graph};

use crate::cross_file::{CrossFileOutput, enclosing_callable_id};

/// The schema a name written without one usually means (T-SQL,
/// PostgreSQL): the same place as no schema.
const DEFAULT_SCHEMAS: &[&str] = &["dbo", "public"];

/// How a routine's schema answers the one a call names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SchemaMatch {
    /// The same schema (or both the default one).
    Same,
    /// One of the two names none, so nothing says they differ.
    Unstated,
    /// Two different schemas.
    Different,
}

/// `s.f` split into its schema and name (`db.s.f` into `db.s` and `f`).
pub(crate) fn schema_of(qualified: &str) -> &str {
    qualified.rsplit_once('.').map_or("", |(s, _)| s)
}

fn is_default(schema: &str) -> bool {
    let last = schema.rsplit('.').next().unwrap_or(schema);
    last.is_empty() || DEFAULT_SCHEMAS.iter().any(|d| last.eq_ignore_ascii_case(d))
}

/// Compare the schema a call writes with a routine's, ignoring case. A
/// longer path (`db.s`) agrees with its own tail (`s`).
pub(crate) fn schema_match(call: &str, routine: &str) -> SchemaMatch {
    let tail = |long: &str, short: &str| {
        long.len() >= short.len()
            && long.is_char_boundary(long.len() - short.len())
            && long[long.len() - short.len()..].eq_ignore_ascii_case(short)
            && (long.len() == short.len()
                || long[..long.len() - short.len()].ends_with('.'))
    };
    if is_default(call) && is_default(routine) {
        SchemaMatch::Same
    } else if call.is_empty() || routine.is_empty() {
        SchemaMatch::Unstated
    } else if tail(call, routine) || tail(routine, call) {
        SchemaMatch::Same
    } else {
        SchemaMatch::Different
    }
}

/// Whether a SQL definition can be called: a trigger only fires.
pub(crate) fn is_routine(attributes: &[String]) -> bool {
    !attributes.iter().any(|a| a == cgg_core::SQL_TRIGGER_ATTR)
}

#[derive(Clone, Debug)]
struct Routine {
    id: CallableId,
    file: FileId,
    path: String,
    schema: String,
    /// `f(a int, b int=)` (`DefRecord::declared_signature`).
    signature: String,
}

/// Every SQL routine of the run by name, uppercase.
#[derive(Debug, Default)]
pub(crate) struct SqlRoutines {
    by_name: HashMap<String, Vec<Routine>>,
}

impl SqlRoutines {
    pub(crate) fn build(
        facts: &[FileFacts],
        by_span: &HashMap<(FileId, u32, u32), CallableId>,
    ) -> Self {
        let mut out = Self::default();
        for f in facts.iter().filter(|f| f.language == "sql") {
            let path = f.path.to_string_lossy().replace('\\', "/");
            for d in f.definitions.iter().filter(|d| is_routine(&d.attributes)) {
                let Some(&id) = by_span.get(&(f.file, d.start_byte, d.end_byte)) else {
                    continue;
                };
                out.by_name
                    .entry(d.simple_name.to_ascii_uppercase())
                    .or_default()
                    .push(Routine {
                        id,
                        file: f.file,
                        path: path.clone(),
                        schema: schema_of(&d.qualified_name).to_string(),
                        signature: d.declared_signature.clone(),
                    });
            }
        }
        out
    }
}

/// Where a migration stands in its history, by the number that heads its
/// file or directory name: `2021-03-09-171136_split/up.sql`,
/// `V1_2__add.sql`, `0003_weather.sql`. `None` when no number heads it.
fn migration_order(name: &str) -> Option<Vec<u64>> {
    let digits = name.strip_prefix(['V', 'v']).unwrap_or(name);
    let mut out = Vec::new();
    let mut rest = digits;
    loop {
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            break;
        }
        out.push(rest[..n].parse().ok()?);
        rest = &rest[n..];
        let Some(next) = rest.strip_prefix(['-', '_', '.']) else {
            break;
        };
        rest = next;
    }
    (!out.is_empty()).then_some(out)
}

/// Whether a file reverts a migration (`down.sql`, `0003_x.down.sql`).
fn reverts(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    stem.rsplit(['.', '_', '-'])
        .next()
        .is_some_and(|w| w.eq_ignore_ascii_case("down"))
}

/// The versions in force of a routine that a migration history redefines:
/// those of its last migration. Only when one numbered sequence of files or
/// directories holds every version, so that the names give the order; a
/// `down` migration's are never in force. A script statement (`at`, its
/// file) runs with its own migration, so later ones do not count for it.
/// `None` when nothing says which is last.
pub(crate) fn in_force<T: Copy>(
    versions: &[(T, &str)],
    at: Option<&str>,
) -> Option<Vec<T>> {
    let applied: Vec<(T, Vec<&str>)> = versions
        .iter()
        .filter(|(_, p)| !reverts(p))
        .map(|(v, p)| (*v, p.split('/').collect()))
        .collect();
    let first = &applied.first()?.1;
    let common = (0..first.len())
        .take_while(|&i| applied.iter().all(|(_, p)| p.get(i) == first.get(i)))
        .count();
    // One file holds them all.
    if common == first.len() {
        return Some(applied.iter().map(|(v, _)| *v).collect());
    }
    let orders: Vec<Vec<u64>> = applied
        .iter()
        .map(|(_, p)| migration_order(p.get(common)?))
        .collect::<Option<_>>()?;
    // The statement's own place, when it is part of the same sequence.
    let now = at.and_then(|a| {
        let a: Vec<&str> = a.split('/').collect();
        (a.get(..common)? == &first[..common]).then_some(())?;
        migration_order(a.get(common)?)
    });
    let last = orders
        .iter()
        .filter(|o| now.as_ref().is_none_or(|n| *o <= n))
        .max()?;
    // Two migrations of one number: their order is not written.
    let mut names = applied
        .iter()
        .zip(&orders)
        .filter(|(_, o)| *o == last)
        .map(|((_, p), _)| p[common]);
    let name = names.next()?;
    if names.any(|n| n != name) {
        return None;
    }
    Some(
        applied
            .iter()
            .zip(&orders)
            .filter(|(_, o)| *o == last)
            .map(|((v, _), _)| *v)
            .collect(),
    )
}

/// What a call site names.
enum Binding<'r> {
    To(Vec<&'r Routine>, Confidence, Option<Uncertainty>),
    /// Routines of the name exist and none is the callee for certain.
    Refused(UnresolvedReason),
    /// No routine the call could name.
    None,
}

#[allow(clippy::too_many_arguments)]
fn bind<'r>(
    all: &'r [Routine],
    call_schema: &str,
    caller_schema: &str,
    arity: Option<u32>,
    here: FileId,
    here_path: &str,
    script: bool,
    cap: usize,
) -> Binding<'r> {
    let of = |want: SchemaMatch, schema: &str| -> Vec<&Routine> {
        all.iter()
            .filter(|r| schema_match(schema, &r.schema) == want)
            .collect()
    };
    let bare = call_schema.is_empty();
    // The routines at the nearest place the name is looked up in.
    let mut found = Vec::new();
    let mut stated = true;
    if bare && !is_default(caller_schema) {
        found = of(SchemaMatch::Same, caller_schema);
    }
    if found.is_empty() {
        found = of(SchemaMatch::Same, call_schema);
    }
    if found.is_empty() {
        found = of(SchemaMatch::Unstated, call_schema);
        stated = false;
    }
    let Some(first) = found.first().copied() else {
        return Binding::None;
    };
    // Routines of different schemas: a bare call reaches one of them, by a
    // search path the source does not hold.
    if found
        .iter()
        .any(|r| schema_match(&first.schema, &r.schema) != SchemaMatch::Same)
    {
        let own = found.iter().filter(|r| r.file == here).count() as u32;
        return Binding::Refused(if own as usize == found.len() {
            UnresolvedReason::AmbiguousInFile
        } else {
            UnresolvedReason::CandidatesInOtherFiles {
                candidates: found.len() as u32,
            }
        });
    }
    // The overloads the argument count leaves. When it leaves none (a
    // signature misread), it says nothing.
    if found.len() > 1
        && let Some(n) = arity
    {
        let fits: Vec<&Routine> = found
            .iter()
            .filter(|r| crate::type_hints::accepts_arity(&r.signature, n) != Some(false))
            .copied()
            .collect();
        if !fits.is_empty() {
            found = fits;
        }
    }
    // The caller's own file defines one the call fits: that is the callee,
    // whatever the other migrations' versions of it look like.
    if found.iter().any(|r| r.file == here) {
        found.retain(|r| r.file == here);
    }
    // Copies of one routine (a migration that redefines it, a sample per
    // directory): the nearest of each signature.
    let shared = |r: &Routine| {
        here_path
            .split('/')
            .zip(r.path.split('/'))
            .take_while(|(a, b)| a == b)
            .count()
    };
    let before = found.len();
    let mut nearest: HashMap<&str, usize> = HashMap::new();
    for r in &found {
        let best = nearest.entry(r.signature.as_str()).or_default();
        *best = (*best).max(shared(r));
    }
    found.retain(|r| nearest[r.signature.as_str()] == shared(r));
    if found.len() > 1 && found.len() > cap {
        // More versions than the cap: a migration history names the last.
        // Never `high`: an earlier signature that no migration drops stays
        // callable beside it.
        let versions: Vec<(&Routine, &str)> =
            found.iter().map(|r| (*r, r.path.as_str())).collect();
        if let Some(last) = in_force(&versions, script.then_some(here_path))
            && last.len() <= cap
        {
            return Binding::To(last, Confidence::Medium, Some(Uncertainty::Candidates));
        }
        return Binding::Refused(UnresolvedReason::FanoutCapExceeded {
            candidates: found.len() as u32,
        });
    }
    let own = found.iter().all(|r| r.file == here);
    let overloads = nearest.len() > 1;
    let uncertain = if overloads && found.len() > 1 {
        Some(Uncertainty::Overloads)
    } else if found.len() > 1 || before > 1 && !own {
        Some(Uncertainty::Candidates)
    } else if !(if bare { own } else { stated }) {
        // Found by its name alone: a schema only one side writes, or a
        // bare name another file defines.
        Some(Uncertainty::NameOnly)
    } else {
        None
    };
    let confidence = if uncertain.is_none() {
        Confidence::High
    } else {
        Confidence::Medium
    };
    Binding::To(found, confidence, uncertain)
}

/// Bind every call of a SQL file.
pub(crate) fn resolve_file(
    graph: &Graph,
    facts: &FileFacts,
    routines: &SqlRoutines,
    by_span: &HashMap<(FileId, u32, u32), CallableId>,
    fanout_cap: usize,
) -> CrossFileOutput {
    let mut out = CrossFileOutput::default();
    let here_path = facts.path.to_string_lossy().replace('\\', "/");
    let builtins = cgg_core::stdlib::stdlib_names("sql");
    for r in &facts.references {
        let name = r.name.to_ascii_uppercase();
        let Some(all) = routines.by_name.get(&name) else {
            continue;
        };
        // A builtin's bare name is the database's own unless this file
        // defines it where a bare name is looked up (another dialect's
        // builtin, filled in). `app.count` is never what `count(*)` means:
        // the builtins come before every named schema.
        if r.receiver_hint.is_empty()
            && builtins.is_some_and(|b| b.contains(name.as_str()))
            && !all
                .iter()
                .any(|c| c.file == facts.file && is_default(&c.schema))
        {
            continue;
        }
        let src = enclosing_callable_id(by_span, facts, r.site_byte);
        // Run where it stands, not when something calls it.
        let script = src.and_then(|s| graph.callables.get(&s)).is_none_or(|c| {
            c.attributes
                .iter()
                .any(|a| a == cgg_core::facts::MODULE_SCOPE_ATTR)
        });
        let caller_schema = src
            .and_then(|s| graph.callables.get(&s))
            .map_or("", |c| schema_of(&c.qualified_name));
        let record = |reason| {
            AuditUnresolvedCall::new(
                src,
                facts.file,
                r.site_line,
                r.site_byte,
                r.name.clone(),
                r.receiver_hint.clone(),
                reason,
            )
        };
        match bind(
            all,
            &r.receiver_hint,
            caller_schema,
            r.arity,
            facts.file,
            &here_path,
            script,
            fanout_cap,
        ) {
            // Every routine of the name is in another schema.
            Binding::None => {
                out.unresolved
                    .push(record(UnresolvedReason::CandidatesInOtherFiles {
                        candidates: all.len() as u32,
                    }))
            }
            Binding::Refused(reason) => out.unresolved.push(record(reason)),
            Binding::To(targets, confidence, uncertain) => {
                let Some(src) = src else {
                    // A script statement: no caller to carry the edge.
                    out.top_level.push(crate::factories::TopLevelBinding {
                        file: facts.file,
                        site_byte: r.site_byte,
                        site_line: r.site_line,
                        name: r.name.clone(),
                        targets: targets.iter().map(|t| t.id).collect(),
                        confidence,
                        bound: true,
                        exclusive: false,
                    });
                    out.unresolved
                        .push(record(UnresolvedReason::NoEnclosingCallable));
                    continue;
                };
                for t in targets {
                    out.edges.push(CallEdge {
                        src,
                        dst: t.id,
                        site_line: r.site_line,
                        site_byte: r.site_byte,
                        confidence,
                        via: Via::Direct,
                        resolver: ResolverId::new(if t.file == facts.file {
                            "intra-file"
                        } else {
                            "cross-file:imports"
                        }),
                        weight: 1,
                        uncertain,
                        removed: false,
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_migration_is_in_force() {
        let last = |paths: &[&str]| {
            let v: Vec<(usize, &str)> = paths.iter().copied().enumerate().collect();
            in_force(&v, None)
        };
        // Directories, dated; the `down` of a later one is no version.
        assert_eq!(
            last(&[
                "m/2021-03-09-171136_b/up.sql",
                "m/2019-12-09-171136_a/up.sql",
                "m/2022-01-01-000000_c/down.sql",
            ]),
            Some(vec![0])
        );
        // Numbers compare as numbers; one migration may hold two overloads.
        assert_eq!(
            last(&["db/V9__a.sql", "db/V10__b.sql", "db/V10__b.sql"]),
            Some(vec![1, 2])
        );
        assert_eq!(
            last(&["db/0002_a.up.sql", "db/0003_b.down.sql"]),
            Some(vec![0])
        );
        assert_eq!(last(&["db/V1_2__a.sql", "db/V1_10__b.sql"]), Some(vec![1]));
        // A statement of the second migration runs before the third.
        let v = [(1, "m/01_a.sql"), (2, "m/02_b.sql"), (3, "m/03_c.sql")];
        assert_eq!(in_force(&v, Some("m/02_x.sql")), Some(vec![2]));
        assert_eq!(in_force(&v, Some("app/q.sql")), Some(vec![3]));
        // Nothing orders these: a file without a number, two of one number.
        assert_eq!(last(&["db/0001_a.sql", "db/schema.sql"]), None);
        assert_eq!(last(&["db/0001_a.sql", "db/0001_b.sql"]), None);
        assert_eq!(last(&["db/a.sql", "db/b.sql"]), None);
    }

    #[test]
    fn schemas_compare_ignoring_case_and_database() {
        use SchemaMatch::*;
        for (call, routine, want) in [
            ("", "", Same),
            ("", "dbo", Same),
            ("PUBLIC", "", Same),
            ("one", "ONE", Same),
            ("db.one", "one", Same),
            ("one", "db.one", Same),
            ("xone", "one", Different),
            ("one", "two", Different),
            ("other", "dbo", Different),
            ("", "one", Unstated),
            ("one", "", Unstated),
        ] {
            assert_eq!(schema_match(call, routine), want, "{call:?} {routine:?}");
        }
    }
}
