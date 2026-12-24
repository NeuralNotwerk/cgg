//! What the Objective-C plugin reads off a file for
//! `cgg_resolve::objc_calls`: the members and methods classes declare, and
//! every message with its whole selector and its receiver as an expression.

/// A type as a declaration writes it, as far as a message needs it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ObjcType {
    /// `Foo *`: an instance of the class (or a typedef's name).
    Named(String),
    /// `id<P, Q>`, `NSObject<P> *`: whatever adopts the protocols. The class
    /// is empty for `id`.
    Adopts(String, Vec<String>),
    /// `instancetype`: the receiver's own type.
    Instance,
    /// `typeof(self)`.
    SelfType,
    /// `id`, `Class`, a scalar, a block, or nothing readable.
    #[default]
    Unknown,
}

/// A receiver as written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ObjcExpr {
    SelfObject,
    Super,
    /// A value of a declared type: a local, a parameter, a cast.
    Typed(ObjcType),
    /// A name no local binds: an instance variable or a class.
    Name(String),
    /// `[receiver selector…]`.
    Send(Box<ObjcExpr>, String),
    /// `receiver.name`.
    Dot(Box<ObjcExpr>, String),
    #[default]
    Unknown,
}

/// One message expression.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjcSend {
    pub site_line: u32,
    pub site_byte: u32,
    /// The whole selector (`setObject:forKey:`).
    pub selector: String,
    pub receiver: ObjcExpr,
    /// The class whose method holds the site; empty in a C function.
    pub class: String,
    /// The site is in a class (`+`) method: `self` is the class.
    pub class_side: bool,
}

/// An instance variable or a property.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjcMember {
    /// The class or protocol declaring it.
    pub owner: String,
    pub name: String,
    pub ty: ObjcType,
    /// Set for a `@property`, whose accessors the compiler writes.
    pub property: bool,
    /// `@property (class)`.
    pub class_side: bool,
    /// `getter=isOn`; empty when the name is the getter.
    pub getter: String,
}

/// A method an `@interface`, `@implementation` or `@protocol` writes.
#[derive(Clone, Debug, PartialEq)]
pub struct ObjcMethod {
    pub owner: String,
    /// The owner is a protocol.
    pub protocol: bool,
    pub class_side: bool,
    pub selector: String,
    pub returns: ObjcType,
    /// The start byte of the method's definition record.
    pub start_byte: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ObjcFacts {
    pub sends: Vec<ObjcSend>,
    pub members: Vec<ObjcMember>,
    pub methods: Vec<ObjcMethod>,
    /// `@synthesize store = _st;`: `(class, ivar, property)`.
    pub synthesized: Vec<(String, String, String)>,
    /// Classes with a main `@implementation` (not a category's), with the
    /// superclass it names, if any.
    pub implemented: Vec<(String, String)>,
    /// Names that stand for something written elsewhere: typedefs, the type
    /// parameters of generic classes, object-like macros.
    pub aliases: Vec<String>,
    /// The file's own variables.
    pub globals: Vec<(String, ObjcType)>,
    /// Selector values (`@selector(a:b:)`) by start byte, whole.
    pub selectors: Vec<(u32, String)>,
}

/// An Objective-C method's selector with its `-`/`+` kind, read from its
/// signature (`- (id)tableView:(id)t cellAt:(id)p` is
/// `-tableView:cellAt:`). The plugin names a method by its first keyword,
/// so two methods of one name may be different selectors.
pub fn selector_of(sig: &str) -> Option<String> {
    let sig = sig.trim_start();
    let kind = sig.chars().next().filter(|c| matches!(c, '-' | '+'))?;
    let b = &sig.as_bytes()[1..];
    let mut out = String::from(kind);
    let mut depth = 0i32;
    let mut i = 0;
    let mut word = String::new();
    let mut keywords = 0;
    let mut first = String::new();
    while i < b.len() {
        let c = b[i] as char;
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            '{' | ';' if depth == 0 => break,
            ':' if depth == 0 => {
                out.push_str(&word);
                out.push(':');
                keywords += 1;
                word.clear();
            }
            c if depth == 0 && (c.is_alphanumeric() || c == '_') => word.push(c),
            _ if depth == 0 => {
                if first.is_empty() && !word.is_empty() {
                    first = word.clone();
                }
                word.clear();
            }
            _ => {}
        }
        i += 1;
    }
    if keywords == 0 {
        if first.is_empty() {
            first = word;
        }
        if first.is_empty() {
            return None;
        }
        out.push_str(&first);
    }
    Some(out)
}

/// Whether two Objective-C signatures may declare one selector of one kind
/// (instance or class method); an unreadable signature may.
pub fn same_selector(a: &str, b: &str) -> bool {
    match (selector_of(a), selector_of(b)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}
