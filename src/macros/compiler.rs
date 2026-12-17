//! Crystal::Program#define_crystal_constants and flags_for_target. No process
//! or environment access. Unknown build metadata is distinct from known nil.
use super::Value;
use crate::{
    document::Document,
    target::{Target, predefined},
};
use tree_sitter::Node;

// The desktop hosts strip target selection flags before constructing -D.
const PLATFORM: &str = "unix darwin linux win32 windows android solaris bsd freebsd netbsd openbsd dragonfly wasm wasi wasip1 wasip2 x86_64 i386 aarch64 arm armhf wasm32 avr bits16 bits32 bits64 msvc gnu musl apple";

// Keep the target independent of macro values, syntax and evaluation.
pub(crate) trait CompilerTarget {
    fn predefined(&self, path: &str) -> bool;
    fn flags_for(&self, host: bool) -> Option<Vec<&str>>;
    fn flag_value(&self, key: &str, host: bool) -> Option<Value>;
    fn compiler_constant(&self, path: &str) -> Option<Value>;
    fn selected_arm<'a>(&self, doc: &Document, n: Node<'a>) -> Option<Option<Node<'a>>>;
    fn condition(&self, doc: &Document, node: Node<'_>) -> Option<bool>;
}

impl CompilerTarget for Target {
    fn predefined(&self, path: &str) -> bool {
        if !predefined(path) {
            return false;
        }
        let version = || super::version(self.version()).map(|v| (v.major, v.minor));
        match path {
            "Crystal::USER_FLAGS" | "Crystal::ALL_FLAGS" => version() >= Some((1, 22)),
            "Crystal::TARGET_TRIPLE" | "Crystal::HOST_TRIPLE" => version() >= Some((1, 11)),
            "Crystal::LIBRARY_RPATH" => (Some((1, 9))..Some((1, 13))).contains(&version()),
            _ => true,
        }
    }

    // Preserve the compiler's insertion order, including the first position
    // of repeated identical flags. Lookup visits distinct flags in reverse.
    fn flags_for(&self, host: bool) -> Option<Vec<&str>> {
        let triple = if host {
            self.host.as_deref()?
        } else {
            self.triple.as_deref()?
        };
        let mut flags = triple.split('-').collect::<Vec<_>>();
        let arch = flags[0];
        let os = *flags.get(2)?;
        let mut add = |flag| {
            if !flags.contains(&flag) {
                flags.push(flag)
            }
        };
        add(match arch {
            "aarch64" | "x86_64" => "bits64",
            "arm" | "i386" | "wasm32" => "bits32",
            "avr" => "bits16",
            _ => return None,
        });
        if triple.ends_with("eabihf") {
            add("armhf")
        }
        let mac = os.starts_with("macos") || os.starts_with("darwin");
        let bsd = ["freebsd", "netbsd", "openbsd", "dragonfly"]
            .iter()
            .find(|s| os.starts_with(**s));
        if mac
            || bsd.is_some()
            || os.starts_with("linux")
            || os.starts_with("solaris")
            || os.starts_with("wasi")
        {
            add("unix");
        }
        if os.starts_with("windows") || os.starts_with("win32") {
            add("win32")
        }
        if mac {
            add("darwin")
        }
        if let Some(bsd) = bsd {
            add(bsd);
            if *bsd == "freebsd" {
                add(os.split('.').next()?)
            }
            if *bsd == "openbsd" {
                match arch {
                    "aarch64" => add("branch-protection=bti"),
                    "i386" | "x86_64" => add("cf-protection=branch"),
                    _ => {}
                }
            }
            add("bsd");
        }
        if os.starts_with("solaris") {
            add("solaris")
        }
        if triple.contains("-android") {
            add("android")
        }
        if arch == "wasm32" {
            add("wasm")
        }
        if os.starts_with("wasi") {
            add("wasi")
        }
        if !host {
            add("debug");
            for flag in &self.flags {
                add(flag);
            }
        }
        Some(flags)
    }

    fn flag_value(&self, key: &str, host: bool) -> Option<Value> {
        let mut flags = self.flags_for(host);
        if flags.is_none() && !host {
            let mut explicit = Vec::new();
            for flag in &self.flags {
                if !explicit.contains(&flag.as_str()) {
                    explicit.push(flag.as_str());
                }
            }
            flags = Some(explicit);
        }
        for flag in flags.unwrap_or_default().into_iter().rev() {
            if flag == key {
                return Some(Value::Bool(true));
            }
            if let Some((name, val)) = flag.split_once('=')
                && name == key
            {
                return Some(Value::Str(val.into()));
            }
        }
        // A browser may have no architecture or only a target, without a host.
        if (if host {
            self.host.is_none()
        } else {
            self.triple.is_none()
        }) && PLATFORM.split_ascii_whitespace().any(|s| s == key)
        {
            return None;
        }
        Some(Value::Bool(false))
    }

    fn compiler_constant(&self, path: &str) -> Option<Value> {
        use Value::*;
        let list = |items: Vec<&str>| {
            let array = Array(items.into_iter().map(|s| Str(s.to_owned())).collect());
            if matches!(&array, Array(items) if items.is_empty()) {
                Typed(Box::new(array), vec![Ast("Path".into(), "::String".into())])
            } else {
                array
            }
        };
        Some(match path.strip_prefix("Crystal::")? {
            "VERSION" => Str(self.version().into()),
            "USER_FLAGS" => list(
                self.flags
                    .iter()
                    .map(String::as_str)
                    .filter(|key| !PLATFORM.split_ascii_whitespace().any(|s| s == *key))
                    .collect(),
            ),
            "ALL_FLAGS" => list(self.flags_for(false)?),
            "TARGET_TRIPLE" => Str(self.triple.clone()?),
            "HOST_TRIPLE" => Str(self.host.clone()?),
            name => self.metadata.get(name)?.clone().map_or(Nil, Str),
        })
    }

    // Unknown conditions and known empty branches have different semantics.
    fn selected_arm<'a>(&self, doc: &Document, mut n: Node<'a>) -> Option<Option<Node<'a>>> {
        if !matches!(n.kind(), "macro_if" | "macro_unless") {
            return None;
        }
        if n.has_error() {
            return None;
        }
        Some(loop {
            if n.kind() == "macro_else" {
                break n.child_by_field_name("body");
            }
            let cond = n.child_by_field_name("cond")?;
            if self.condition(doc, cond)? != (n.kind() == "macro_unless") {
                break n.child_by_field_name("then");
            }
            let Some(next) = n.child_by_field_name("else") else {
                break None;
            };
            n = next;
        })
    }

    // The skipped side of a short circuit may refer to an unavailable
    // platform-specific constant, so don't validate it ahead of time.
    fn condition(&self, doc: &Document, node: Node<'_>) -> Option<bool> {
        enum Step<'a> {
            Test(Node<'a>),
            Negate,
            If(bool, Node<'a>),
        }
        let mut pending = vec![Step::Test(node)];
        let mut result = false;
        while let Some(step) = pending.pop() {
            match step {
                Step::Negate => result = !result,
                Step::If(expected, right) => {
                    if result == expected {
                        pending.push(Step::Test(right));
                    }
                }
                Step::Test(n) => match (n.kind(), n.named_child_count()) {
                    ("expressions", 1) => pending.push(Step::Test(n.named_child(0)?)),
                    ("not", 2) => {
                        pending.push(Step::Negate);
                        pending.push(Step::Test(n.named_child(1)?));
                    }
                    ("and" | "or", 3) => {
                        pending.push(Step::If(n.kind() == "and", n.named_child(2)?));
                        pending.push(Step::Test(n.named_child(0)?));
                    }
                    _ => result = super::target_guard(self, doc, n)?,
                },
            }
        }
        Some(result)
    }
}
