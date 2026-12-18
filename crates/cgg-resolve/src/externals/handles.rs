//! Calls into a library loaded at run time, read off the
//! [`ExternalUseKind::HandleCall`] records `cgg_lang` writes under
//! `--externals` (`lib = ctypes.CDLL("x"); lib.f()`, `dlsym(h, "f")`,
//! `proc.Call()` after `dll.NewProc("f")`). The call is the loaded
//! library's symbol, kind `native`.

use std::collections::HashSet;

use cgg_core::audit::AuditUnresolvedCall;
use cgg_core::externals::{ExternalEvidence, ExternalUse, ExternalUseKind};

use super::FileCtx;

/// A library no literal names.
const DYNAMIC: &str = "<dynamic>";

fn unify(s: &str) -> String {
    s.replace("::", ".")
        .replace("->", ".")
        .replace(['/', ':', '\\'], ".")
}

/// Whether a handle record belongs to the call `name` (as the audit names
/// it): the callee written ends with the call's own last segment.
fn names_call(u: &ExternalUse, name: &str) -> bool {
    let tail = name.rsplit(['.', ':', '/']).next().unwrap_or(name);
    let form = unify(&u.form);
    !tail.is_empty()
        && (form == tail
            || form.ends_with(&format!(".{tail}"))
            || form.ends_with(&unify(name)))
}

/// The handle record of a bucket site, if any.
pub(super) fn site_use<'a>(
    ctx: &FileCtx<'a>,
    c: &AuditUnresolvedCall,
) -> Option<&'a ExternalUse> {
    let pick = |v: &Vec<&'a ExternalUse>| {
        v.iter()
            .copied()
            .find(|u| u.kind == ExternalUseKind::HandleCall && names_call(u, &c.name))
    };
    ctx.uses_at
        .get(&c.site_byte)
        .and_then(pick)
        .or_else(|| ctx.uses_by_line.get(&c.site_line).and_then(pick))
}

/// `(library, symbol, evidence)` of a handle record.
pub(super) fn attribution(u: &ExternalUse) -> (String, String, ExternalEvidence) {
    if u.module.is_empty() {
        (DYNAMIC.into(), u.symbol.clone(), ExternalEvidence::None)
    } else if u.alias.is_empty() {
        // `package.loadlib("lib", "f")`: both names are written.
        (
            u.module.clone(),
            u.symbol.clone(),
            ExternalEvidence::LiteralArgument,
        )
    } else {
        (
            u.module.clone(),
            u.symbol.clone(),
            ExternalEvidence::LoadedLibraryReceiver,
        )
    }
}

/// Handle records no bucket site claimed, and that are calls through a
/// handle the tree traced (never a lookup through an unknown handle):
/// listed as sites of their own. `claimed` holds the `site_byte`s of the
/// records bucket sites used.
pub(super) fn unclaimed<'a>(
    uses: &'a [ExternalUse],
    claimed: &HashSet<u32>,
) -> impl Iterator<Item = &'a ExternalUse> {
    uses.iter().filter(move |u| {
        u.kind == ExternalUseKind::HandleCall
            && !u.module.is_empty()
            && !claimed.contains(&u.site_byte)
    })
}
