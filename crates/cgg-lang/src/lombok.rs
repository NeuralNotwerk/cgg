//! `lombok.config`: the project-wide defaults Lombok applies before any
//! annotation of a class says otherwise, as far as they change the names
//! of the members it generates.
//!
//! Lombok reads every `lombok.config` from a source file's directory up to
//! the root, or up to one that sets `config.stopBubbling = true`; a nearer
//! file's key wins over a farther one's, and `+=`/`-=` add to and remove
//! from a list. The keys read are `lombok.accessors.fluent`,
//! `lombok.accessors.prefix`, `lombok.getter.noIsPrefix` and
//! `lombok.builder.className`. Everything else is ignored.

/// The naming defaults in force for one source file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LombokConfig {
    /// `lombok.accessors.fluent`: getters and setters named as the field.
    pub fluent: Option<bool>,
    /// `lombok.accessors.prefix`: field prefixes stripped for accessor names.
    pub prefixes: Vec<String>,
    /// `lombok.getter.noIsPrefix`: a boolean getter is `getX`, not `isX`.
    pub no_is_prefix: bool,
    /// `lombok.builder.className`: the builder class name, `*` standing for
    /// the built type (`*Builder` by default).
    pub builder_class: Option<String>,
}

impl LombokConfig {
    /// Whether nothing is configured (every default as Lombok ships it).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The builder class name for `built`.
    pub fn builder_class_for(&self, built: &str) -> String {
        match &self.builder_class {
            Some(p) => p.replace('*', built),
            None => format!("{built}Builder"),
        }
    }
}

/// One file's settings, in order, and whether it stops the bubbling.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigFile {
    entries: Vec<(String, Op, String)>,
    pub stop_bubbling: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Set,
    Add,
    Remove,
    Clear,
}

/// Parse one `lombok.config`.
pub fn parse(text: &str) -> ConfigFile {
    let mut out = ConfigFile::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(key) = line.strip_prefix("clear ") {
            out.entries
                .push((key.trim().to_ascii_lowercase(), Op::Clear, String::new()));
            continue;
        }
        let (key, op, value) = if let Some((k, v)) = line.split_once("+=") {
            (k, Op::Add, v)
        } else if let Some((k, v)) = line.split_once("-=") {
            (k, Op::Remove, v)
        } else if let Some((k, v)) = line.split_once('=') {
            (k, Op::Set, v)
        } else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim().to_string();
        if key == "config.stopbubbling" {
            out.stop_bubbling = value.eq_ignore_ascii_case("true");
        }
        out.entries.push((key, op, value));
    }
    out
}

/// The settings in force under `files`, farthest first (a root's file
/// before its subdirectories').
pub fn resolve(files: &[&ConfigFile]) -> LombokConfig {
    let mut cfg = LombokConfig::default();
    for f in files {
        for (key, op, value) in &f.entries {
            let flag = || value.eq_ignore_ascii_case("true");
            match (key.as_str(), op) {
                ("lombok.accessors.fluent", Op::Set) => cfg.fluent = Some(flag()),
                ("lombok.accessors.fluent", Op::Clear) => cfg.fluent = None,
                ("lombok.getter.noisprefix", Op::Set) => cfg.no_is_prefix = flag(),
                ("lombok.getter.noisprefix", Op::Clear) => cfg.no_is_prefix = false,
                ("lombok.builder.classname", Op::Set) => {
                    cfg.builder_class = Some(value.clone())
                }
                ("lombok.builder.classname", Op::Clear) => cfg.builder_class = None,
                ("lombok.accessors.prefix", Op::Add) => {
                    if !cfg.prefixes.contains(value) {
                        cfg.prefixes.push(value.clone());
                    }
                }
                ("lombok.accessors.prefix", Op::Remove) => {
                    cfg.prefixes.retain(|p| p != value)
                }
                ("lombok.accessors.prefix", Op::Clear) => cfg.prefixes.clear(),
                _ => {}
            }
        }
    }
    cfg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearer_files_win_and_lists_accumulate() {
        let root = parse(
            "# root\nlombok.accessors.prefix += m_\nlombok.getter.noIsPrefix = true\nlombok.builder.className = Make*\n",
        );
        let sub = parse(
            "lombok.accessors.fluent = true\nlombok.accessors.prefix += f\nlombok.accessors.prefix -= m_\nclear lombok.builder.className\n",
        );
        let cfg = resolve(&[&root, &sub]);
        assert_eq!(cfg.fluent, Some(true));
        assert_eq!(cfg.prefixes, vec!["f".to_string()]);
        assert!(cfg.no_is_prefix);
        assert_eq!(cfg.builder_class_for("User"), "UserBuilder");
        assert_eq!(resolve(&[&root]).builder_class_for("User"), "MakeUser");
        assert!(parse("config.stopBubbling = true").stop_bubbling);
    }
}
