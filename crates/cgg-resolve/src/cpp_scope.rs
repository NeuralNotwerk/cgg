//! C++ scope paths.

/// `path` without its last segment, template arguments skipped:
/// `a::Box<b::T>::m` → `a::Box<b::T>`.
fn scope_of(path: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut cut = None;
    let b = path.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && b.get(i + 1) == Some(&b':') => cut = Some(i),
            _ => {}
        }
    }
    cut.map(|i| &path[..i])
}

/// A scope path without template arguments: `a::Box<b::T>` → `a::Box`.
pub(crate) fn without_template_args(path: &str) -> String {
    segments(path).join("::")
}

/// The scopes of a path, outermost first, without template arguments.
fn segments(path: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut rest = Some(path);
    while let Some(p) = rest {
        let outer = scope_of(p);
        let last = outer.map_or(p, |o| &p[o.len() + 2..]);
        let last = last.split('<').next().unwrap_or(last).trim();
        if !last.is_empty() {
            out.push(last);
        }
        rest = outer;
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_skip_template_arguments() {
        assert_eq!(scope_of("a::Box<b::T>::m"), Some("a::Box<b::T>"));
        assert_eq!(scope_of("Box<b::T>"), None);
        assert_eq!(without_template_args("a::Box<b::T>::In"), "a::Box::In");
    }
}
