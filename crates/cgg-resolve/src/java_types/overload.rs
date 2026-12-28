//! Which of the overloads a call names its arguments fit.

use super::library;
use super::{Args, Eval, Fun, Ty, World, is_primitive, outside};
use cgg_core::java::{JavaClassKind, JavaExpr};

/// How an argument fits a parameter, worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    No,
    /// One of the two types is not known well enough.
    Maybe,
    Boxed,
    Wider,
    Same,
}

/// The numeric primitives, each with those it widens to after it.
const NUMBERS: [&str; 6] = ["byte", "short", "int", "long", "float", "double"];

fn boxed(name: &str) -> Option<&'static str> {
    Some(match name {
        "boolean" => "java.lang.Boolean",
        "byte" => "java.lang.Byte",
        "char" => "java.lang.Character",
        "short" => "java.lang.Short",
        "int" => "java.lang.Integer",
        "long" => "java.lang.Long",
        "float" => "java.lang.Float",
        "double" => "java.lang.Double",
        _ => return None,
    })
}

pub(super) fn unboxed(path: &str) -> Option<&'static str> {
    [
        "boolean", "byte", "char", "short", "int", "long", "float", "double",
    ]
    .into_iter()
    .find(|p| boxed(p) == Some(path))
}

/// Whether a path names a type, not just its package.
fn exact(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_uppercase()))
}

/// Types no other inherits from.
fn is_final(path: &str) -> bool {
    matches!(
        path,
        "java.lang.String" | "java.lang.Class" | "java.util.Optional"
    ) || unboxed(path).is_some()
}

/// Whether the final type `a` is a `p`.
fn is_a(a: &str, p: &str) -> bool {
    match p {
        "java.lang.Object" => true,
        "java.io.Serializable" => a != "java.util.Optional",
        "java.lang.Comparable" => a != "java.util.Optional" && a != "java.lang.Class",
        "java.lang.CharSequence" => a == "java.lang.String",
        "java.lang.Number" => unboxed(a).is_some_and(|n| NUMBERS.contains(&n)),
        _ if p.starts_with("java.lang.constant.") => a != "java.util.Optional",
        _ if p.starts_with("java.lang.reflect.")
            || p.starts_with("java.lang.invoke.") =>
        {
            a == "java.lang.Class"
        }
        _ => false,
    }
}

/// Interfaces that inherit from none but `Iterable`.
fn is_plain_interface(path: &str) -> bool {
    matches!(
        path,
        "java.io.Serializable"
            | "java.lang.AutoCloseable"
            | "java.lang.CharSequence"
            | "java.lang.Cloneable"
            | "java.lang.Comparable"
            | "java.lang.Iterable"
            | "java.lang.Object"
            | "java.lang.Runnable"
            | "java.util.Collection"
            | "java.util.Comparator"
            | "java.util.Iterator"
            | "java.util.Map"
    )
}

/// Whether the JDK container `a` is a `p`.
fn containers(p: &str, a: &str) -> Option<Fit> {
    let a = library::container(a)?;
    let last = |path: &str| path.rsplit('.').next().unwrap_or(path).to_string();
    let fit = match p {
        "java.util.Map" => a.ends_with("Map") || a.ends_with("Hashtable"),
        "java.util.Collection" | "java.lang.Iterable" => {
            !(a.ends_with("Map") || a.ends_with("Hashtable"))
        }
        "java.util.List" => {
            a.ends_with("List") || a.ends_with("Vector") || a.ends_with("Stack")
        }
        "java.util.Set" => a.ends_with("Set"),
        // A `List` is no `ArrayList`.
        _ if library::container(p).is_some()
            && matches!(&*last(a), "Collection" | "List" | "Map" | "Set") =>
        {
            false
        }
        _ => return None,
    };
    Some(if fit { Fit::Wider } else { Fit::No })
}

/// Whether `a` is a kind of the reader, writer or stream `p`:
/// `ByteArrayInputStream` of `InputStream`.
fn stream(p: &str, a: &str) -> Fit {
    let base = matches!(
        p,
        "java.io.InputStream"
            | "java.io.OutputStream"
            | "java.io.Reader"
            | "java.io.Writer"
    );
    let name = p.trim_start_matches("java.io.");
    if base && a.starts_with("java.io.") && a.ends_with(name) {
        Fit::Wider
    } else {
        Fit::Maybe
    }
}

fn primitives(param: &str, arg: &str) -> Fit {
    if param == arg {
        return Fit::Same;
    }
    let at = |n: &str| NUMBERS.iter().position(|m| *m == n);
    let wider = match (at(arg), at(param)) {
        (Some(a), Some(p)) => a < p,
        (None, Some(p)) => arg == "char" && p >= 2,
        _ => false,
    };
    if wider { Fit::Wider } else { Fit::No }
}

/// The type of `a + b`: a string with one, or the wider number.
pub(super) fn sum<'a>(a: &Ty<'a>, b: &Ty<'a>) -> Ty<'a> {
    let string = |t: &Ty| matches!(t, Ty::Outside(p, _) if p == "java.lang.String");
    if string(a) || string(b) {
        return outside("java.lang.String");
    }
    let number = |t: &Ty| match t {
        Ty::Outside(p, _) => match unboxed(p).unwrap_or(p) {
            "char" => Some(2),
            p => NUMBERS.iter().position(|n| *n == p).map(|n| n.max(2)),
        },
        _ => None,
    };
    match (number(a), number(b)) {
        (Some(a), Some(b)) => outside(NUMBERS[a.max(b)]),
        _ => Ty::Unknown,
    }
}

/// Whether the outside type `a` is a `p` as every program has it: an error
/// a `Throwable`; no type of the JDK one of a library.
fn is_known(p: &str, a: &str) -> Option<Fit> {
    let jdk = |t: &str| t.starts_with("java.") || t.starts_with("javax.");
    let raised = a.ends_with("Exception");
    match p {
        "java.lang.Throwable" if jdk(a) && (raised || a.ends_with("Error")) => {
            Some(Fit::Wider)
        }
        "java.lang.Exception" if jdk(a) && raised => Some(Fit::Wider),
        _ if a.starts_with("java.") && !jdk(p) => Some(Fit::No),
        _ => None,
    }
}

impl<'a> World<'a> {
    fn fit(&self, param: &Ty<'a>, arg: &Ty<'a>, depth: u32) -> Fit {
        if depth > 8 {
            return Fit::Maybe;
        }
        match (param, arg) {
            (Ty::Unknown, _) => Fit::Maybe,
            (Ty::Var(f, i), _) => match self.bound(*f, *i) {
                Ty::Var(..) => Fit::Maybe,
                bound => match self.fit(&bound, arg, depth + 1) {
                    Fit::No => Fit::No,
                    _ => Fit::Maybe,
                },
            },
            (Ty::Outside(p, _), Ty::Null) if is_primitive(p) => Fit::No,
            (_, Ty::Null | Ty::Unknown | Ty::Meta(_) | Ty::Package(_)) => Fit::Maybe,
            (_, Ty::Var(f, i)) => match self.bound(*f, *i) {
                Ty::Var(..) => Fit::Maybe,
                bound => match self.fit(param, &bound, depth + 1) {
                    // A bound tells what the value is at least.
                    Fit::No => Fit::Maybe,
                    fit => fit,
                },
            },
            (_, Ty::Super(_)) => Fit::Maybe,
            (Ty::Class(p, _), Ty::Class(a, _)) => {
                if p == a {
                    Fit::Same
                } else if self.is_a(*a, *p) {
                    Fit::Wider
                } else if self.classes[*a].open {
                    Fit::Maybe
                } else {
                    Fit::No
                }
            }
            (Ty::Class(..), Ty::Outside(a, _)) => match exact(a) || is_primitive(a) {
                // A library inherits nothing from the tree.
                true => Fit::No,
                false => Fit::Maybe,
            },
            (Ty::Outside(p, _), Ty::Class(a, _)) => {
                let class = &self.classes[*a];
                if &**p == "java.lang.Object" {
                    Fit::Wider
                } else if is_primitive(p) || is_final(p) {
                    Fit::No
                } else if class.open || !exact(p) {
                    Fit::Maybe
                } else {
                    self.beyond(*a, p)
                }
            }
            (Ty::Outside(p, _), Ty::Outside(a, _)) => self.libraries(p, a),
            (Ty::Array(p), Ty::Array(a)) => match (&**p, &**a) {
                (Ty::Outside(p, _), Ty::Outside(a, _))
                    if is_primitive(p) || is_primitive(a) =>
                {
                    if p == a {
                        Fit::Same
                    } else {
                        Fit::No
                    }
                }
                (p, a) => self.fit(p, a, depth + 1),
            },
            (Ty::Outside(p, _), Ty::Array(_)) => match &**p {
                "java.lang.Object" | "java.lang.Cloneable" | "java.io.Serializable" => {
                    Fit::Wider
                }
                p if exact(p) || is_primitive(p) => Fit::No,
                _ => Fit::Maybe,
            },
            (Ty::Array(_), Ty::Outside(a, _)) if !exact(a) && !is_primitive(a) => {
                Fit::Maybe
            }
            (Ty::Class(..), Ty::Array(_))
            | (Ty::Array(_), Ty::Class(..) | Ty::Outside(..)) => Fit::No,
            (Ty::Null | Ty::Meta(_) | Ty::Super(_) | Ty::Package(_), _) => Fit::Maybe,
        }
    }

    /// Whether a class of the tree is the outside type `p`.
    fn beyond(&self, class: usize, p: &str) -> Fit {
        let (_, bases, _) = self.ancestry(class);
        let mut any = false;
        for b in &bases {
            if let Ty::Outside(b, _) = b {
                if &**b == p {
                    return Fit::Wider;
                }
                any |= !is_plain_interface(b);
            }
        }
        if any { Fit::Maybe } else { Fit::No }
    }

    fn libraries(&self, p: &str, a: &str) -> Fit {
        match (is_primitive(p), is_primitive(a)) {
            (true, true) => primitives(p, a),
            (true, false) => match unboxed(a) {
                Some(a) => match primitives(p, a) {
                    Fit::No => Fit::No,
                    _ => Fit::Boxed,
                },
                // Not unboxed without a cast.
                None if exact(a) => Fit::No,
                None => Fit::Maybe,
            },
            (false, true) => match boxed(a) {
                Some(a) if a == p || is_a(a, p) => Fit::Boxed,
                _ if exact(p) => Fit::No,
                _ => Fit::Maybe,
            },
            (false, false) if !exact(p) || !exact(a) => Fit::Maybe,
            (false, false) if p == a => Fit::Same,
            (false, false) if p == "java.lang.Object" => Fit::Wider,
            (false, false) if is_final(a) => match is_a(a, p) {
                true => Fit::Wider,
                false => Fit::No,
            },
            (false, false) if is_final(p) => Fit::No,
            (false, false) => is_known(p, a)
                .or_else(|| containers(p, a))
                .unwrap_or_else(|| stream(p, a)),
        }
    }
}

impl<'a> Eval<'_, 'a> {
    /// How the argument `a` fits a parameter.
    fn argument_fit(&mut self, param: &Ty<'a>, a: u32) -> Fit {
        let takes = match self.java.exprs[a as usize].1 {
            JavaExpr::Lambda(l) => Some(self.java.lambdas[l as usize].count as usize),
            JavaExpr::MethodRef(..) => None,
            _ => {
                let t = self.eval(a);
                let fit = self.w.fit(param, &t, 0);
                // Groovy chooses by what the argument is, not by its
                // declared type: `f(Circle)` for a `Shape` that is one.
                let exact = matches!(
                    self.java.exprs[a as usize].1,
                    JavaExpr::New { .. } | JavaExpr::Value(_)
                ) || matches!(&t, Ty::Outside(p, _) if is_primitive(p));
                if fit == Fit::No && self.java.groovy && !exact {
                    return match self.w.fit(&t, param, 0) {
                        Fit::Same | Fit::Wider => Fit::Maybe,
                        _ => Fit::No,
                    };
                }
                return fit;
            }
        };
        if self.java.groovy {
            return self.closure_fit(param);
        }
        // A lambda is a value of a functional interface only.
        match param {
            Ty::Outside(p, _) if is_primitive(p) || is_final(p) => return Fit::No,
            Ty::Outside(p, _) if &**p == "java.lang.Object" => return Fit::No,
            Ty::Array(_) => return Fit::No,
            Ty::Outside(p, _) if cgg_core::stdlib::java_takes_no_lambda(p) => {
                return Fit::No;
            }
            Ty::Class(c, _) => {
                let class = &self.w.classes[*c];
                if class.kind != JavaClassKind::Interface {
                    return Fit::No;
                }
            }
            _ => {}
        }
        match (self.functional(param), takes) {
            (Some((params, _)), Some(n)) if params.len() != n => Fit::No,
            _ => Fit::Maybe,
        }
    }

    /// The same for a Groovy closure, which becomes a value of any type with
    /// one method to implement.
    fn closure_fit(&self, param: &Ty<'a>) -> Fit {
        match param {
            Ty::Outside(p, _) if &**p == "groovy.lang.Closure" => Fit::Same,
            Ty::Outside(p, _) if &**p == "java.lang.Object" => Fit::Wider,
            Ty::Outside(p, _) if is_primitive(p) || is_final(p) => Fit::No,
            Ty::Outside(p, _) if library::container(p).is_some() => Fit::No,
            Ty::Array(_) => Fit::No,
            _ => Fit::Maybe,
        }
    }

    /// Leaves the methods found that the arguments fit best: one where their
    /// types settle it.
    pub(super) fn choose(
        &mut self,
        found: Vec<(Fun, Args<'a>)>,
        args: &'a [u32],
    ) -> Vec<(Fun, Args<'a>)> {
        if let ([(f, of)], [first, ..]) = (found.as_slice(), args)
            && self.java.groovy
            && matches!(
                self.java.exprs[*first as usize].1,
                JavaExpr::Map { .. } | JavaExpr::Value(_)
            )
            && matches!(&self.eval(*first), Ty::Outside(p, _) if library::is_map(p))
        {
            // Named arguments are one map: no method that takes none is it.
            let owner = self.w.owner_of(*f);
            let takes = self.w.param(*f, owner, 0, args.len());
            let takes = takes.map(|t| self.w.with(&t, owner, of, &[]));
            let fits = self.w.function(*f).varargs
                || takes.is_none_or(|t| self.argument_fit(&t, *first) != Fit::No);
            return if fits { found } else { Vec::new() };
        }
        if found.len() < 2 || found.len() > 64 {
            return found;
        }
        let mut params: Vec<Vec<Ty>> = Vec::new();
        for (f, of) in &found {
            let owner = self.w.owner_of(*f);
            let of = args.iter().enumerate().take(64).map(|(at, _)| {
                match self.w.param(*f, owner, at, args.len()) {
                    Some(t) => self.w.with(&t, owner, of, &[]),
                    None => Ty::Unknown,
                }
            });
            params.push(of.collect());
        }
        // A list of arguments of any length is tried last.
        let mut fits: Vec<(usize, Fit)> = Vec::new();
        for spread in [false, true] {
            for (i, (f, _)) in found.iter().enumerate() {
                let m = self.w.function(*f);
                if spread && !m.varargs || !spread && m.params.len() != args.len() {
                    continue;
                }
                if spread
                    && m.params.len() == args.len()
                    && let Some(last) = params[i].last_mut()
                    && let Ty::Array(of) = last
                {
                    *last = (**of).clone();
                }
                let mut worst = Fit::Same;
                for (t, a) in params[i].iter().zip(args) {
                    worst = worst.min(self.argument_fit(t, *a));
                }
                if worst != Fit::No {
                    fits.push((i, worst));
                }
            }
            if !fits.is_empty() {
                break;
            }
        }
        // None fits: one of the types is misread.
        let Some(top) = fits.iter().map(|f| f.1).max() else {
            return found;
        };
        let settled = fits.iter().all(|f| f.1 != Fit::Maybe);
        if top == Fit::Same || settled && top == Fit::Wider {
            // Boxing is tried only where nothing else fits.
            fits.retain(|f| {
                f.1 == top
                    || top == Fit::Wider && f.1 == Fit::Same
                    || self.java.groovy && f.1 == Fit::Maybe
            });
        }
        if settled && fits.len() > 1 {
            let most = fits.iter().position(|(i, ..)| {
                fits.iter().all(|(j, ..)| {
                    i == j
                        || params[*i]
                            .iter()
                            .zip(&params[*j])
                            .all(|(a, b)| self.w.fit(b, a, 0) >= Fit::Wider)
                })
            });
            if let Some(one) = most {
                fits = vec![fits[one]];
            }
        }
        let mut keep = vec![false; found.len()];
        for (i, ..) in &fits {
            keep[*i] = true;
        }
        let mut at = keep.iter();
        let mut found = found;
        found.retain(|_| *at.next().unwrap_or(&true));
        found
    }
}

/// What a numeric stream or functional interface has: `long` of
/// `LongStream`.
pub(super) fn number<'a>(name: &str) -> Ty<'a> {
    if name.contains("Long") {
        outside("long")
    } else if name.contains("Double") {
        outside("double")
    } else {
        outside("int")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_wrapper_unboxes() {
        assert_eq!(unboxed("java.lang.Integer"), Some("int"));
        assert_eq!(unboxed("java.lang.Number"), None);
        assert_eq!(unboxed("p.Integer"), None);
    }

    #[test]
    fn sums_are_strings_or_the_wider_number() {
        let (string, int, char) =
            (outside("java.lang.String"), outside("int"), outside("char"));
        assert_eq!(sum(&string, &Ty::Unknown), string);
        assert_eq!(sum(&char, &char), int);
        assert_eq!(sum(&int, &outside("java.lang.Long")), outside("long"));
        assert_eq!(sum(&int, &Ty::Unknown), Ty::Unknown);
    }

    #[test]
    fn a_jdk_type_is_none_of_a_library() {
        assert_eq!(
            is_known("org.x.Marker", "java.io.IOException"),
            Some(Fit::No)
        );
        let throwable = is_known("java.lang.Throwable", "java.io.IOException");
        assert_eq!(throwable, Some(Fit::Wider));
        assert_eq!(is_known("java.lang.Throwable", "org.x.XException"), None);
        assert_eq!(is_known("java.io.IOException", "java.net.X"), None);
    }

    #[test]
    fn a_package_is_no_exact_type() {
        assert!(exact("java.util.List"));
        assert!(!exact("java.util"));
    }
}
