//! Crystal::Program#define_crystal_constants and flags_for_target. No process
//! or environment access. Unknown build metadata is distinct from known nil.
use super::Target;
use crate::macros::Value;
use serde_json::Value as Json;

pub(crate) const CONSTANTS: &[&str] = &[
    "BUILD_COMMIT",
    "BUILD_DATE",
    "CACHE_DIR",
    "DEFAULT_PATH",
    "DESCRIPTION",
    "PATH",
    "LIBRARY_PATH",
    "LIBRARY_RPATH",
    "VERSION",
    "LLVM_VERSION",
    "HOST_TRIPLE",
    "TARGET_TRIPLE",
    "USER_FLAGS",
    "ALL_FLAGS",
];

pub(crate) fn predefined(path: &str) -> bool {
    path.strip_prefix("Crystal::")
        .is_some_and(|name| CONSTANTS.contains(&name))
}

// The desktop hosts strip target selection flags before constructing -D.
const PLATFORM: &str = "unix darwin linux win32 windows android solaris bsd freebsd netbsd openbsd dragonfly wasm wasi wasip1 wasip2 x86_64 i386 aarch64 arm armhf wasm32 avr bits16 bits32 bits64 msvc gnu musl apple";

impl Target {
    pub(crate) fn predefined(&self, path: &str) -> bool {
        if !predefined(path) {
            return false;
        }
        let version = || crate::macros::version(self.version()).map(|v| (v.major, v.minor));
        match path {
            "Crystal::USER_FLAGS" | "Crystal::ALL_FLAGS" => version() >= Some((1, 22)),
            "Crystal::TARGET_TRIPLE" | "Crystal::HOST_TRIPLE" => version() >= Some((1, 11)),
            "Crystal::LIBRARY_RPATH" => (Some((1, 9))..Some((1, 13))).contains(&version()),
            _ => true,
        }
    }

    pub(super) fn configured(
        params: &Json,
        flags: Vec<String>,
        version: Option<Box<str>>,
        entry: &Json,
    ) -> Option<Self> {
        let mut metadata = std::collections::BTreeMap::new();
        if let Some(values) = entry.get("compilerConstants") {
            for (name, value) in values.as_object()? {
                if !CONSTANTS.contains(&name.as_str())
                    || matches!(name.as_str(), "VERSION" | "USER_FLAGS" | "ALL_FLAGS")
                {
                    return None;
                }
                let text = if name == "BUILD_COMMIT" && value.is_null() {
                    None
                } else {
                    Some(value.as_str()?.to_owned())
                };
                if name.ends_with("_TRIPLE")
                    && text.as_ref()?.split('-').filter(|s| !s.is_empty()).count() < 3
                {
                    return None;
                }
                metadata.insert(name.clone(), text);
            }
        }
        let triple = |name: &str| metadata.get(name).and_then(Option::as_deref);
        let mut target = Self::platform(params, &flags, triple("TARGET_TRIPLE"));
        let host = Self::platform(params, &[], triple("HOST_TRIPLE"));
        target.host = host.triple;
        target.flags = flags;
        target.crystal_version = version;
        target.metadata = metadata;
        // Never consult the host environment. An omitted key remains
        // unknown, while an explicit null models a known absent variable.
        if let Some(vars) = entry.get("macroEnv") {
            for (key, value) in vars.as_object()? {
                if key.is_empty() || key.contains(['=', '\0']) {
                    return None;
                }
                let value = if value.is_null() {
                    None
                } else {
                    Some(value.as_str()?.to_owned())
                };
                target.macro_env.insert(key.clone(), value);
            }
        }
        Some(target)
    }

    pub(crate) fn detect(params: &Json, flags: Vec<String>, version: Option<Box<str>>) -> Self {
        Self::configured(params, flags, version, &Json::Null).expect("no metadata")
    }

    pub(super) fn default_triple(&self) -> Option<String> {
        let arch = self.arch?;
        let os = self.os?;
        let abi = self.abi?;
        Some(match os {
            "darwin" => format!("{arch}-apple-darwin"),
            "android" => format!("{arch}-unknown-linux-android"),
            "windows" => format!("{arch}-pc-windows-{abi}"),
            "wasi" => format!("{arch}-unknown-{abi}"),
            "linux" => format!("{arch}-unknown-linux-{abi}"),
            _ => format!("{arch}-unknown-{os}"),
        })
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

    pub(crate) fn flag_value(&self, key: &str, host: bool) -> Option<Value> {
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

    pub(crate) fn compiler_constant(&self, path: &str) -> Option<Value> {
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
}
