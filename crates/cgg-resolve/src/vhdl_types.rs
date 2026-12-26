//! The types of VHDL expressions, for the overloads of a call
//! ([`crate::vhdl`]).
//!
//! An expression has a set of possible types: an enumeration literal
//! several types declare, or a call of several overloads, has several. One
//! whose type cannot be read (an aggregate, an object cgg cannot find, an
//! operator the tree defines) has none, and says nothing of the overload.
//! A type is the tree's own, found from where its name is written, or else
//! one of the standard packages', by name. Subtypes are their base type,
//! `std_logic_vector` one of `std_ulogic_vector` as since VHDL-2008.

use cgg_core::ids::FileId;
use cgg_core::{VhdlArg, VhdlExpr, VhdlPart, VhdlText, VhdlTypeDef};

use crate::vhdl::{Lookup, Object, STANDARD_LIBRARIES, VhdlUnits, outward};

/// Declarations and expressions are followed this deep.
const MAX_DEPTH: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ty {
    /// The base of a type of the standard packages.
    Std(&'static str),
    /// A type of the tree, by index.
    Tree(u32),
    /// A literal, of any integer type.
    Integer,
    /// A literal, of any real type.
    Real,
    /// A literal, of any array type with these characters.
    Text(VhdlText),
    /// A string made by `&`: a string, or an array of strings.
    Message,
    Char(char),
}

/// Whether a value can be passed to a parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Fit {
    No,
    Maybe,
    Yes,
}

/// Where a name is written.
#[derive(Clone, Copy)]
pub(crate) struct Place<'u> {
    pub(crate) file: FileId,
    pub(crate) region: &'u str,
    pub(crate) byte: u32,
}

/// The base type of a type the standard packages declare.
fn standard_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "integer" | "natural" | "positive" | "width" => "integer",
        "real" | "positive_real" => "real",
        "time" | "delay_length" => "time",
        "boolean" => "boolean",
        "bit" => "bit",
        "character" => "character",
        "string" => "string",
        "line" => "line",
        "text" => "text",
        "side" => "side",
        "severity_level" => "severity_level",
        "file_open_kind" => "file_open_kind",
        "file_open_status" => "file_open_status",
        "bit_vector" => "bit_vector",
        "boolean_vector" => "boolean_vector",
        "integer_vector" => "integer_vector",
        "real_vector" => "real_vector",
        "time_vector" => "time_vector",
        "std_ulogic" | "std_logic" | "x01" | "x01z" | "ux01" | "ux01z" => "std_ulogic",
        "std_ulogic_vector" | "std_logic_vector" => "std_ulogic_vector",
        "unsigned" | "unresolved_unsigned" | "u_unsigned" => "unsigned",
        "signed" | "unresolved_signed" | "u_signed" => "signed",
        "ufixed" | "unresolved_ufixed" | "u_ufixed" => "ufixed",
        "sfixed" | "unresolved_sfixed" | "u_sfixed" => "sfixed",
        _ => return None,
    })
}

/// The element type of a standard array.
fn standard_element(name: &str) -> Option<&'static str> {
    Some(match name {
        "string" | "line" => "character",
        "bit_vector" => "bit",
        "boolean_vector" => "boolean",
        "integer_vector" => "integer",
        "real_vector" => "real",
        "time_vector" => "time",
        "std_ulogic_vector" | "unsigned" | "signed" | "ufixed" | "sfixed" => "std_ulogic",
        _ => return None,
    })
}

/// What a function of the standard packages returns, when its name alone
/// says so.
pub(crate) fn standard_function(name: &str) -> Option<&'static str> {
    Some(match name {
        "to_string" | "to_hstring" | "to_ostring" | "to_bstring" | "to_hex_string"
        | "to_octal_string" | "to_binary_string" => "string",
        "to_integer" | "conv_integer" => "integer",
        "to_unsigned" | "conv_unsigned" => "unsigned",
        "to_signed" | "conv_signed" => "signed",
        "to_stdlogicvector"
        | "to_stdulogicvector"
        | "to_std_logic_vector"
        | "to_std_ulogic_vector"
        | "to_slv"
        | "to_sulv"
        | "conv_std_logic_vector" => "std_ulogic_vector",
        "to_bitvector" | "to_bit_vector" | "to_bv" => "bit_vector",
        "to_bit" => "bit",
        "to_stdulogic" => "std_ulogic",
        "to_real" | "sqrt" | "log2" | "log10" | "ceil" | "floor" | "round" | "trunc"
        | "sin" | "cos" | "tan" | "exp" | "realmax" | "realmin" => "real",
        "rising_edge" | "falling_edge" | "endfile" | "is_x" => "boolean",
        "now" => "time",
        _ => return None,
    })
}

/// The standard packages that declare `name` as a type, a constant, an
/// enumeration literal or a function that needs no argument, so that a use
/// clause of one and of a package with a function of that name hide each
/// other.
fn standard_packages(name: &str) -> &'static [&'static str] {
    match name {
        "input" | "left" | "line" | "line_vector" | "output" | "right" | "side"
        | "text" | "width" => &["textio"],
        "std_logic" | "std_logic_vector" | "std_ulogic" | "std_ulogic_vector"
        | "ux01" | "ux01z" | "x01" | "x01z" => &["std_logic_1164"],
        "signed"
        | "u_signed"
        | "u_unsigned"
        | "unresolved_signed"
        | "unresolved_unsigned"
        | "unsigned" => &["numeric_std", "numeric_bit", "std_logic_arith"],
        "copyrightnotice" => &["math_real", "math_complex", "numeric_std", "numeric_bit"],
        "complex" | "complex_polar" | "positive_real" | "principal_value" => {
            &["math_complex"]
        }
        "directory" | "directory_items" | "dayofweek" | "dir_separator"
        | "dir_workingdir" | "epoch" | "file_line" | "file_name" | "file_path"
        | "get_call_path" | "gmtime" | "localtime" | "resolution_limit"
        | "time_record" | "tool_edition" | "tool_name" | "tool_type" | "tool_vendor"
        | "tool_version" | "vhdl_version" | "monday" | "tuesday" | "wednesday"
        | "thursday" | "friday" | "saturday" | "sunday" => &["env"],
        n if n.starts_with("math_c") => &["math_complex"],
        n if n.starts_with("math_") => &["math_real"],
        n if n.starts_with("status_")
            || n.starts_with("call_path_")
            || n.starts_with("dir_") && n.contains("_status") =>
        {
            &["env"]
        }
        "fixed_round" | "fixed_saturate" | "fixed_truncate" | "fixed_wrap" | "float"
        | "float128" | "float32" | "float64" | "fphdlsynth_or_real" | "isx" | "nan"
        | "neg_denormal" | "neg_inf" | "neg_normal" | "neg_zero" | "pos_denormal"
        | "pos_inf" | "pos_normal" | "pos_zero" | "quiet_nan" | "round_inf"
        | "round_nearest" | "round_neginf" | "round_type" | "round_zero" | "sfixed"
        | "ufixed" | "valid_fpstate" => &[
            "fixed_float_types",
            "fixed_pkg",
            "fixed_generic_pkg",
            "float_pkg",
            "float_generic_pkg",
        ],
        "now"
        | "false"
        | "true"
        | "error"
        | "failure"
        | "note"
        | "warning"
        | "append_mode"
        | "ascending"
        | "descending"
        | "file_origin_begin"
        | "file_origin_current"
        | "file_origin_end"
        | "mode_error"
        | "name_error"
        | "open_ok"
        | "read_mode"
        | "read_write_mode"
        | "state_closed"
        | "state_open"
        | "write_mode"
        | "bit"
        | "bit_vector"
        | "boolean"
        | "boolean_vector"
        | "character"
        | "delay_length"
        | "file_open_kind"
        | "file_open_state"
        | "file_open_status"
        | "file_origin_kind"
        | "integer"
        | "integer_vector"
        | "natural"
        | "positive"
        | "range_direction"
        | "real"
        | "real_vector"
        | "severity_level"
        | "string"
        | "time"
        | "time_vector"
        | "fs"
        | "ps"
        | "ns"
        | "us"
        | "ms"
        | "sec"
        | "min"
        | "hr"
        | "ack"
        | "bel"
        | "bs"
        | "can"
        | "cr"
        | "dc1"
        | "dc2"
        | "dc3"
        | "dc4"
        | "del"
        | "dle"
        | "em"
        | "enq"
        | "eot"
        | "esc"
        | "etb"
        | "etx"
        | "ff"
        | "fsp"
        | "gsp"
        | "ht"
        | "lf"
        | "nak"
        | "nul"
        | "rsp"
        | "si"
        | "so"
        | "soh"
        | "stx"
        | "sub"
        | "syn"
        | "usp"
        | "vt" => &["standard"],
        _ => &[],
    }
}

/// The type of a literal of the standard packages.
fn standard_literal(name: &str) -> Option<&'static str> {
    Some(match name {
        "true" | "false" => "boolean",
        "note" | "warning" | "error" | "failure" => "severity_level",
        "left" | "right" => "side",
        "fs" | "ps" | "ns" | "us" | "ms" | "sec" | "min" | "hr" => "time",
        "math_pi" | "math_e" | "math_2_pi" => "real",
        _ => return None,
    })
}

fn text_of(c: char) -> VhdlText {
    match c {
        '0' | '1' => VhdlText::Bits,
        'U' | 'X' | 'Z' | 'W' | 'L' | 'H' | '-' => VhdlText::Logic,
        _ => VhdlText::Any,
    }
}

/// The type of an attribute that is the same for every prefix.
fn constant_attribute(name: &str) -> Option<Ty> {
    Some(match name {
        "length" | "pos" => Ty::Integer,
        "image" | "path_name" | "instance_name" | "simple_name" => Ty::Std("string"),
        "event" | "active" | "stable" | "quiet" | "ascending" | "driving" => {
            Ty::Std("boolean")
        }
        "last_event" | "last_active" => Ty::Std("time"),
        _ => return None,
    })
}

/// The one type of a set.
fn one(set: Option<Vec<Ty>>) -> Option<Ty> {
    match set?.as_slice() {
        [t] => Some(*t),
        _ => None,
    }
}

/// A name read so far: a type mark or a value.
struct Read {
    /// `None` when unknown.
    types: Option<Vec<Ty>>,
    mark: bool,
}

impl Read {
    fn value(types: Option<Vec<Ty>>) -> Self {
        Read { types, mark: false }
    }
}

impl<'a> VhdlUnits<'a> {
    fn def(&self, i: u32) -> &'a VhdlTypeDef {
        self.types[i as usize].def
    }

    /// Two copies of one package in two libraries declare types that are
    /// not told apart, which narrows nothing.
    pub(crate) fn same(&self, a: Ty, b: Ty) -> bool {
        match (a, b) {
            (Ty::Tree(a), Ty::Tree(b)) => {
                let (a, b) = (&self.types[a as usize], &self.types[b as usize]);
                a.name == b.name && a.region == b.region
            }
            (a, b) => a == b,
        }
    }

    /// The type `name` a region declares, seen from `file`; `Some(None)`
    /// when it declares one that is not known.
    fn type_in(
        &self,
        file: FileId,
        region: &str,
        name: &str,
        depth: u32,
    ) -> Option<Option<Ty>> {
        let Some(all) = self
            .declared(region, name)
            .map(|d| &d.types)
            .filter(|t| !t.is_empty())
        else {
            // `alias t is p.t;`.
            let o = self.object_in(file, region, name)?;
            let Some(VhdlExpr::Name(parts)) = o.source else {
                return None;
            };
            let path = crate::vhdl::plain_path(parts)?;
            let t = self.find_type(o.file, region, &path, depth + 1)?;
            return Some(Some(t));
        };
        let mut near: Vec<u32> = all.clone();
        if near.len() > 1 {
            let files = near.iter().map(|i| self.types[*i as usize].file).collect();
            let files = self.nearest(file, files);
            near.retain(|i| files.contains(&self.types[*i as usize].file));
            // An incomplete declaration announces the full one.
            if near
                .iter()
                .any(|i| !matches!(self.def(*i), VhdlTypeDef::Open))
            {
                near.retain(|i| !matches!(self.def(*i), VhdlTypeDef::Open));
            }
        }
        let first = *near.first()?;
        if near.iter().any(|i| self.def(*i) != self.def(first)) {
            return Some(None);
        }
        Some(match self.def(first) {
            VhdlTypeDef::Subtype(of) => {
                let t = &self.types[first as usize];
                self.find_type(t.file, t.region, of, depth + 1)
            }
            VhdlTypeDef::Open => None,
            _ => Some(Ty::Tree(first)),
        })
    }

    /// Whether `name`, written at `at`, may also be what a standard package
    /// in use there declares: see [`standard_packages`].
    pub(crate) fn beside_standard(&self, at: &Place<'_>, name: &str) -> bool {
        let packages = standard_packages(name);
        packages.contains(&"standard")
            || !packages.is_empty()
                && self.used(at.file, at.region).any(|u| {
                    u.standard
                        && (u.package.is_empty() || packages.contains(&u.package))
                        && u.name.is_none_or(|n| n == name)
                })
    }

    /// The type `path` names where it is written.
    pub(crate) fn find_type(
        &self,
        file: FileId,
        region: &str,
        path: &str,
        depth: u32,
    ) -> Option<Ty> {
        if path.is_empty() || depth > MAX_DEPTH {
            return None;
        }
        if let Some((owner, name)) = path.rsplit_once('.') {
            let library = owner.split('.').next().unwrap_or(owner);
            if STANDARD_LIBRARIES.contains(&library) {
                return standard_type(name).map(Ty::Std);
            }
            let package = self.package(owner.rsplit('.').next().unwrap_or(owner))?;
            return self.type_in(file, package, name, depth).flatten();
        }
        for r in outward(region) {
            if let Some(t) = self.type_in(file, r, path, depth) {
                return t;
            }
        }
        let mut found: Option<Option<Ty>> = None;
        for package in self.packages_with(file, region, path) {
            let Some(t) = self.type_in(file, package, path, depth) else {
                continue;
            };
            match (found, t) {
                (None, t) => found = Some(t),
                (Some(Some(a)), Some(b)) if self.same(a, b) => {}
                _ => return None,
            }
        }
        match found {
            Some(t) => t,
            None => standard_type(path).map(Ty::Std),
        }
    }

    /// What an object's value is of, and whether the object is itself
    /// another name of a type.
    fn object_type(&self, o: &Object<'a>, region: &str, depth: u32) -> Read {
        if !o.ty.is_empty() {
            let t = self.find_type(o.file, region, o.ty, depth + 1);
            return Read::value(t.map(|t| vec![t]));
        }
        let Some(source) = o.source else {
            return Read::value(None);
        };
        let place = Place {
            file: o.file,
            region,
            byte: o.inside.map_or(0, |b| b.0 + 1),
        };
        let mut read = match source {
            VhdlExpr::Name(parts) => self.name(&place, parts, depth + 1),
            e => Read::value(self.eval(&place, e, depth + 1)),
        };
        // A loop parameter is no literal.
        read.types = match one(read.types) {
            Some(Ty::Integer) => Some(vec![Ty::Std("integer")]),
            Some(t @ (Ty::Std(_) | Ty::Tree(_))) => Some(vec![t]),
            _ => None,
        };
        read
    }

    /// The types `e` can be of; `None` when they are not known.
    pub(crate) fn eval(
        &self,
        at: &Place<'_>,
        e: &VhdlExpr,
        depth: u32,
    ) -> Option<Vec<Ty>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let depth = depth + 1;
        Some(vec![match e {
            // Its type is the context's: see `aggregate_fits`.
            VhdlExpr::Unknown | VhdlExpr::Aggregate(_) => return None,
            VhdlExpr::Integer => Ty::Integer,
            VhdlExpr::Real => Ty::Real,
            VhdlExpr::Time => Ty::Std("time"),
            VhdlExpr::Text(t) => Ty::Text(*t),
            VhdlExpr::Message if self.operators.contains("&") => return None,
            VhdlExpr::Message => Ty::Message,
            VhdlExpr::Char(c) => Ty::Char(*c),
            VhdlExpr::Name(parts) => {
                let read = self.name(at, parts, depth);
                return read.types.filter(|t| !read.mark && !t.is_empty());
            }
            VhdlExpr::Unary(op, _) | VhdlExpr::Binary(op, _)
                if self.operators.contains(op.as_str()) =>
            {
                return None;
            }
            VhdlExpr::Unary(op, x) => match op.as_str() {
                "??" => Ty::Std("boolean"),
                "-" | "+" | "abs" | "not" => return self.eval(at, x, depth),
                _ => return None,
            },
            VhdlExpr::Binary(op, x) => match op.as_str() {
                "=" | "/=" | "<" | "<=" | ">" | ">=" => Ty::Std("boolean"),
                op => {
                    let a = one(self.eval(at, &x.0, depth))?;
                    if matches!(op, "**" | "sll" | "srl" | "sla" | "sra" | "rol" | "ror")
                    {
                        return Some(vec![a]);
                    }
                    let b = one(self.eval(at, &x.1, depth))?;
                    match op {
                        "&" => self.concatenated(a, b)?,
                        _ => self.combined(op, a, b)?,
                    }
                }
            },
        }])
    }

    /// The type of `a & b`. Two arrays of one type may also be the two
    /// elements of an array of arrays, unless they are strings.
    fn concatenated(&self, a: Ty, b: Ty) -> Option<Ty> {
        let string = |t| match t {
            Ty::Std("string") | Ty::Message => true,
            Ty::Text(c) => c == VhdlText::Any,
            Ty::Char(c) => text_of(c) == VhdlText::Any,
            _ => false,
        };
        let literal = |t| {
            matches!(
                t,
                Ty::Std("character" | "string") | Ty::Text(_) | Ty::Char(_)
            )
        };
        if string(a) && (string(b) || literal(b)) || string(b) && literal(a) {
            return Some(Ty::Message);
        }
        let holds = |v: Ty, e: Ty| {
            self.element(v, 1)
                .is_some_and(|of| self.fits(e, Some(of)) == Fit::Yes)
        };
        match (holds(a, b), holds(b, a)) {
            (true, false) => Some(a),
            (false, true) => Some(b),
            _ => None,
        }
    }

    /// The type of an arithmetic or logical expression.
    fn combined(&self, op: &str, a: Ty, b: Ty) -> Option<Ty> {
        let logical = matches!(op, "and" | "or" | "nand" | "nor" | "xor" | "xnor");
        if !logical && !matches!(op, "+" | "-" | "*" | "/" | "mod" | "rem") {
            return None;
        }
        let vector = |t| {
            matches!(
                t,
                Ty::Std(
                    "std_ulogic_vector"
                        | "unsigned"
                        | "signed"
                        | "bit_vector"
                        | "ufixed"
                        | "sfixed"
                )
            )
        };
        let number =
            |t| matches!(t, Ty::Integer | Ty::Real | Ty::Std("integer" | "real"));
        if self.same(a, b) {
            return match a {
                Ty::Std("time") if op == "/" => Some(Ty::Integer),
                Ty::Text(_) | Ty::Message | Ty::Char(_) => None,
                _ => Some(a),
            };
        }
        for (x, y) in [(a, b), (b, a)] {
            // `x` is a literal, or what a vector is combined with.
            let of_y = match x {
                Ty::Integer | Ty::Real | Ty::Char(_) | Ty::Text(_) => {
                    matches!(y, Ty::Std(_) | Ty::Tree(_))
                        && self.fits(x, Some(y)) == Fit::Yes
                }
                _ => false,
            };
            let with = vector(y)
                && (matches!(x, Ty::Std("std_ulogic") | Ty::Char(_))
                    || !logical && matches!(x, Ty::Integer | Ty::Std("integer")));
            let scaled =
                y == Ty::Std("time") && number(x) && (op == "*" || op == "/" && x == b);
            if of_y || with || scaled {
                return Some(y);
            }
        }
        None
    }

    /// The element type of an array with `dims` indices.
    pub(crate) fn element(&self, t: Ty, dims: usize) -> Option<Ty> {
        match t {
            Ty::Std(s) if dims == 1 => standard_element(s).map(Ty::Std),
            Ty::Tree(i) => match self.def(i) {
                VhdlTypeDef::Array(of, indices) if indices.len() == dims => {
                    let t = &self.types[i as usize];
                    self.find_type(t.file, t.region, of, 0)
                }
                VhdlTypeDef::Access(_) => self.element(self.target(t)?, dims),
                _ => None,
            },
            _ => None,
        }
    }

    /// What an access type points to.
    fn target(&self, t: Ty) -> Option<Ty> {
        match t {
            Ty::Std("line") => Some(Ty::Std("string")),
            Ty::Tree(i) => match self.def(i) {
                VhdlTypeDef::Access(of) => {
                    let t = &self.types[i as usize];
                    self.find_type(t.file, t.region, of, 0)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The region of the methods of a protected type.
    pub(crate) fn protected(&self, t: Ty) -> Option<String> {
        let t = match t {
            Ty::Tree(i) if matches!(self.def(i), VhdlTypeDef::Access(_)) => {
                self.target(t)?
            }
            t => t,
        };
        match t {
            Ty::Tree(i) if *self.def(i) == VhdlTypeDef::Protected => {
                let t = &self.types[i as usize];
                Some(format!("{}.{}", t.region, t.name))
            }
            _ => None,
        }
    }

    fn field(&self, t: Ty, name: &str) -> Option<Ty> {
        let Ty::Tree(i) = t else { return None };
        match self.def(i) {
            VhdlTypeDef::Record(fields) => {
                let of = &fields.iter().find(|(f, _)| f == name)?.1;
                let t = &self.types[i as usize];
                self.find_type(t.file, t.region, of, 0)
            }
            VhdlTypeDef::Access(_) => self.field(self.target(t)?, name),
            _ => None,
        }
    }

    /// The one type of `parts`, a value.
    pub(crate) fn value_type(&self, at: &Place<'_>, parts: &[VhdlPart]) -> Option<Ty> {
        let read = self.name(at, parts, 0);
        one(read.types.filter(|_| !read.mark))
    }

    fn name(&self, at: &Place<'_>, parts: &[VhdlPart], depth: u32) -> Read {
        let unknown = Read::value(None);
        let Some(VhdlPart::Id(first)) = parts.first() else {
            return unknown;
        };
        if depth > MAX_DEPTH {
            return unknown;
        }
        let id = |i: usize| match parts.get(i) {
            Some(VhdlPart::Id(s)) => Some(s.as_str()),
            _ => None,
        };
        let (mut name, mut next) = (first.as_str(), 1);
        let mut found = self.lookup(at, name);
        if found.is_empty() {
            if STANDARD_LIBRARIES.contains(&name) {
                let Some(n) = id(2) else { return unknown };
                (name, next) = (n, 3);
            } else if let (Some(p), Some(n)) = (self.package(name), id(1)) {
                (name, next) = (n, 2);
                found = self.lookup_in(at, p, name);
            } else if let (Some(p), Some(n)) =
                (id(1).and_then(|p| self.package(p)), id(2))
            {
                (name, next) = (n, 3);
                found = self.lookup_in(at, p, name);
            }
        }
        let args = match parts.get(next) {
            Some(VhdlPart::Args(a)) => Some(a.as_slice()),
            _ => None,
        };
        let mut read = self.read(at, name, &found, args, &mut next, depth);
        while let Some(part) = parts.get(next) {
            next += 1;
            // `t'(…)` and `t(…)` are values of the type.
            if read.mark && matches!(part, VhdlPart::Qualified | VhdlPart::Args(_)) {
                read.mark = false;
                continue;
            }
            let Some(t) = one(read.types) else {
                // `x'length` is an integer whatever `x` is.
                let Some(t) = (match part {
                    VhdlPart::Attribute(a) => constant_attribute(a),
                    _ => None,
                }) else {
                    return unknown;
                };
                next += usize::from(matches!(parts.get(next), Some(VhdlPart::Args(_))));
                read = Read::value(Some(vec![t]));
                continue;
            };
            let value = match part {
                VhdlPart::Id(s) if s == "all" => self.target(t),
                VhdlPart::Id(s) => match self.protected(t) {
                    Some(region) => {
                        let args = match parts.get(next) {
                            Some(VhdlPart::Args(a)) => Some(a.as_slice()),
                            _ => None,
                        };
                        let found = self.lookup_in(at, &region, s);
                        read = self.read(at, s, &found, args, &mut next, depth);
                        continue;
                    }
                    None => self.field(t, s),
                },
                VhdlPart::Args(a) => self.indexed(at, t, a, depth),
                VhdlPart::Slice => Some(self.target(t).unwrap_or(t)),
                VhdlPart::Qualified => None,
                VhdlPart::Attribute(a) => {
                    let argument = matches!(parts.get(next), Some(VhdlPart::Args(_)));
                    if argument && a != "range" {
                        next += 1;
                    }
                    if matches!(a.as_str(), "base" | "subtype" | "element") {
                        let t = if a == "element" {
                            self.element(t, 1)
                        } else {
                            Some(t)
                        };
                        read = Read {
                            types: t.map(|t| vec![t]),
                            mark: true,
                        };
                        continue;
                    }
                    self.attribute(t, read.mark, a)
                }
            };
            read = Read::value(value.map(|t| vec![t]));
        }
        read
    }

    /// The type of `v(args)` for a `v` of type `t`: an element, or a slice
    /// when the one index is a discrete type (`v(low_byte)`). A name found
    /// nowhere may be such a type.
    fn indexed(&self, at: &Place<'_>, t: Ty, args: &[VhdlArg], depth: u32) -> Option<Ty> {
        if let [
            VhdlArg {
                value: VhdlExpr::Name(parts),
                ..
            },
        ] = args
            && let Some(VhdlPart::Id(first)) = parts.first()
        {
            let index = self.name(at, parts, depth + 1);
            if index.mark {
                return Some(self.target(t).unwrap_or(t));
            }
            if index.types.is_none() && self.lookup(at, first).is_empty() {
                return None;
            }
        }
        self.element(t, args.len())
    }

    /// The type of what `name` alone (with `args`, when a function takes
    /// them) is, given what the scope has under it.
    fn read(
        &self,
        at: &Place<'_>,
        name: &str,
        found: &Lookup<'a, '_>,
        args: Option<&[VhdlArg]>,
        next: &mut usize,
        depth: u32,
    ) -> Read {
        if let Some((o, region)) = found.object {
            if let Some(t) = self
                .declared(region, name)
                .is_some_and(|d| !d.types.is_empty())
                .then(|| self.type_in(o.file, region, name, depth).flatten())
            {
                return Read {
                    types: t.map(|t| vec![t]),
                    mark: true,
                };
            }
            return self.object_type(o, region, depth);
        }
        // A name both the tree and a standard package have is the tree's
        // alone where that package is not used.
        let outside = found.is_empty() || self.beside_standard(at, name);
        let mut types: Vec<Ty> = Vec::new();
        let mut add = |t: Ty| {
            if !types.contains(&t) {
                types.push(t);
            }
        };
        // A literal is no array.
        if args.is_none() {
            found.literals.iter().for_each(|t| add(*t));
            if let Some(t) = standard_literal(name).filter(|_| outside) {
                add(Ty::Std(t));
            }
        }
        let standard = standard_function(name);
        let mut sure = false;
        if !found.subprograms.is_empty() {
            let kept = self.narrow(
                at,
                &found.subprograms,
                args,
                (true, standard.is_some()),
                depth,
            );
            sure = kept.sure;
            for c in &kept.fits {
                let Some(t) = self.signatures[c.of as usize].returns else {
                    return Read::value(None);
                };
                // `f(3)` of a function without parameters.
                let index = args.filter(|a| {
                    !a.is_empty() && self.subprograms[c.of as usize].params.is_empty()
                });
                match index.map_or(Some(t), |a| self.indexed(at, t, a, depth)) {
                    Some(t) => add(t),
                    None => return Read::value(None),
                }
            }
            if args.is_some() && !kept.fits.is_empty() {
                *next += 1;
            }
        } else if args.is_some() && standard.is_some() {
            *next += 1;
        }
        if !sure && let Some(t) = standard {
            add(Ty::Std(t));
        }
        if types.is_empty() {
            if found.is_empty()
                && let Some(t) = standard_type(name)
            {
                return Read {
                    types: Some(vec![Ty::Std(t)]),
                    mark: true,
                };
            }
            return Read::value(None);
        }
        Read::value(Some(types))
    }

    /// The type of `x'a`, of a value or a type of `t`.
    fn attribute(&self, t: Ty, mark: bool, a: &str) -> Option<Ty> {
        if let Some(t) = constant_attribute(a) {
            return Some(t);
        }
        Some(match a {
            "value" | "val" | "succ" | "pred" | "leftof" | "rightof" | "delayed"
            | "last_value" | "driving_value" => t,
            "left" | "right" | "high" | "low" | "range" | "reverse_range" => match t {
                Ty::Std(s) if standard_element(s).is_some() => Ty::Std("integer"),
                Ty::Tree(i) => match self.def(i) {
                    VhdlTypeDef::Array(_, indices) => {
                        let [index] = indices.as_slice() else {
                            return None;
                        };
                        let t = &self.types[i as usize];
                        self.find_type(t.file, t.region, index, 0)?
                    }
                    _ if mark => t,
                    _ => return None,
                },
                _ if mark => t,
                _ => return None,
            },
            _ => return None,
        })
    }

    /// Whether a value of type `t` can be passed for `to`.
    pub(crate) fn fits(&self, t: Ty, to: Option<Ty>) -> Fit {
        let Some(to) = to else { return Fit::Maybe };
        let known = |b: bool| if b { Fit::Yes } else { Fit::No };
        match t {
            Ty::Std(_) | Ty::Tree(_) => known(self.same(t, to)),
            Ty::Integer => match to {
                Ty::Tree(i) => match self.def(i) {
                    VhdlTypeDef::Integer => Fit::Yes,
                    VhdlTypeDef::Numeric => Fit::Maybe,
                    _ => Fit::No,
                },
                to => known(to == Ty::Std("integer")),
            },
            Ty::Real => match to {
                Ty::Tree(i) => match self.def(i) {
                    VhdlTypeDef::Real => Fit::Yes,
                    VhdlTypeDef::Numeric => Fit::Maybe,
                    _ => Fit::No,
                },
                to => known(to == Ty::Std("real")),
            },
            Ty::Char(c) => self.holds(to, text_of(c), Some(c)),
            Ty::Text(class) => self.text_fits(to, class),
            Ty::Message => {
                // An array whose elements are strings takes one too.
                let element = match to {
                    Ty::Tree(i) => match self.def(i) {
                        VhdlTypeDef::Array(..) => self.element(to, 1),
                        _ => return Fit::No,
                    },
                    _ => None,
                };
                match element {
                    Some(Ty::Std("string")) => Fit::Yes,
                    _ => self.text_fits(to, VhdlText::Any),
                }
            }
        }
    }

    /// Whether an aggregate is a value of `to`, by its elements.
    pub(crate) fn aggregate_fits(
        &self,
        at: &Place<'_>,
        items: &[VhdlArg],
        to: Option<Ty>,
        depth: u32,
    ) -> Fit {
        let Some(to) = to.filter(|_| depth <= MAX_DEPTH) else {
            return Fit::Maybe;
        };
        let value = |e: &VhdlExpr, to: Option<Ty>| match e {
            VhdlExpr::Aggregate(items) => self.aggregate_fits(at, items, to, depth + 1),
            e => match self.eval(at, e, depth + 1) {
                Some(types) => {
                    let fit = types.iter().map(|t| self.fits(*t, to)).max();
                    fit.unwrap_or(Fit::Maybe)
                }
                None => Fit::Maybe,
            },
        };
        let def = match to {
            Ty::Tree(i) => Some(self.def(i)),
            _ => None,
        };
        let verdict = match (def, to) {
            (Some(VhdlTypeDef::Record(fields)), Ty::Tree(i)) => {
                let t = &self.types[i as usize];
                items
                    .iter()
                    .enumerate()
                    .map(|(n, a)| {
                        let field = match a.formal.as_deref() {
                            Some("") => return Fit::Maybe,
                            Some(f) => fields.iter().find(|(name, _)| name == f),
                            None => fields.get(n),
                        };
                        match field {
                            Some((_, ty)) => {
                                value(&a.value, self.find_type(t.file, t.region, ty, 0))
                            }
                            None => Fit::No,
                        }
                    })
                    .min()
            }
            (Some(VhdlTypeDef::Array(_, indices)), _) if indices.len() != 1 => None,
            (Some(VhdlTypeDef::Array(..)), _) | (None, Ty::Std(_)) => {
                let element = match to {
                    Ty::Std(s) if s == "line" || standard_element(s).is_none() => {
                        return Fit::No;
                    }
                    to => self.element(to, 1),
                };
                // Since VHDL-2008 a piece of the array may stand among its
                // elements.
                let piece = |e: &VhdlExpr| match e {
                    VhdlExpr::Name(_) => value(e, Some(to)),
                    _ => Fit::No,
                };
                items
                    .iter()
                    .map(|a| value(&a.value, element).max(piece(&a.value)))
                    .min()
            }
            _ => return Fit::No,
        };
        verdict.unwrap_or(Fit::Maybe)
    }

    /// Whether a string literal of these characters is a value of `to`.
    fn text_fits(&self, to: Ty, class: VhdlText) -> Fit {
        match to {
            Ty::Std("line") => Fit::No,
            Ty::Std(s) => match standard_element(s) {
                Some(e) => self.holds(Ty::Std(e), class, None),
                None => Fit::No,
            },
            Ty::Tree(i) => match self.def(i) {
                VhdlTypeDef::Array(_, indices) if indices.len() == 1 => {
                    match self.element(to, 1) {
                        Some(e) => self.holds(e, class, None),
                        None => Fit::Maybe,
                    }
                }
                _ => Fit::No,
            },
            _ => Fit::Maybe,
        }
    }

    /// Whether the characters of a literal are values of `to`.
    fn holds(&self, to: Ty, class: VhdlText, c: Option<char>) -> Fit {
        let known = |b: bool| if b { Fit::Yes } else { Fit::No };
        match to {
            Ty::Std("character") => Fit::Yes,
            Ty::Std("bit") => known(class == VhdlText::Bits),
            Ty::Std("std_ulogic") => known(class <= VhdlText::Logic),
            Ty::Tree(i) => match self.def(i) {
                VhdlTypeDef::Enum(literals) => match c {
                    Some(c) => {
                        let quoted = format!("'{c}'");
                        known(literals.contains(&quoted))
                    }
                    None if literals.iter().any(|l| l.starts_with('\'')) => Fit::Maybe,
                    None => Fit::No,
                },
                _ => Fit::No,
            },
            _ => Fit::No,
        }
    }
}
