//! Crystal target settings shared by project configuration and compile-time guards.

use serde_json::Value as Json;

pub const CONSTANTS: &[&str] = &[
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

pub fn predefined(path: &str) -> bool {
    path.strip_prefix("Crystal::")
        .is_some_and(|name| CONSTANTS.contains(&name))
}

// These are analysis inputs. Crystal derives its own platform and version
// when the optional build check runs.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Target {
    pub flags: Vec<String>,
    pub crystal_version: Option<Box<str>>,
    pub libc_target: Option<String>,
    pub triple: Option<String>,
    pub host: Option<String>,
    pub metadata: std::collections::BTreeMap<String, Option<String>>,
    pub macro_env: std::collections::BTreeMap<String, Option<String>>,
    pub arch: Option<&'static str>,
    pub os: Option<&'static str>,
    pub(crate) abi: Option<&'static str>,
}

pub static DEFAULT_TARGET: Target = Target {
    flags: Vec::new(),
    libc_target: None,
    triple: None,
    host: None,
    metadata: std::collections::BTreeMap::new(),
    macro_env: std::collections::BTreeMap::new(),
    arch: None,
    os: None,
    abi: None,
    crystal_version: None,
};

impl Default for Target {
    fn default() -> Self {
        DEFAULT_TARGET.clone()
    }
}

impl Target {
    pub fn version(&self) -> &str {
        // Default language level follows the bundled SDK.
        self.crystal_version.as_deref().unwrap_or("1.22.3")
    }

    pub fn configured(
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

    /// Defaults used before a client supplies explicit target metadata.
    pub fn host_defaults() -> Self {
        Self::detect(&Json::Null, vec![], None)
    }

    pub fn detect(params: &Json, flags: Vec<String>, version: Option<Box<str>>) -> Self {
        Self::configured(params, flags, version, &Json::Null).expect("no metadata")
    }

    fn default_triple(&self) -> Option<String> {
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

    // The same platform drives guard evaluation and CrystalPath's lib_c
    // directory. Never mistake the WASM engine's own target for the user's.
    fn platform(params: &Json, flags: &[String], triple: Option<&str>) -> Self {
        let choices = |key: &str, default: &'static str| {
            triple
                .into_iter()
                .flat_map(|s| s.split('-'))
                .map(|s| match s {
                    s if s.starts_with("macos") || s.starts_with("darwin") => "darwin",
                    s if s.starts_with("freebsd") => "freebsd",
                    s if s.starts_with("openbsd") => "openbsd",
                    s if s.starts_with("netbsd") => "netbsd",
                    "linux" if triple.is_some_and(|t| t.contains("-android")) => "android",
                    _ => s,
                })
                .chain(flags.iter().map(String::as_str))
                .chain(params["microliteHost"][key].as_str())
                .chain((!cfg!(target_arch = "wasm32")).then_some(default))
        };
        let os = choices("platform", std::env::consts::OS).find_map(|name| {
            Some(match name {
                "win32" | "windows" => "windows",
                "macos" | "darwin" => "darwin",
                "linux" => "linux",
                "android" => "android",
                "sunos" | "solaris" => "solaris",
                "freebsd" => "freebsd",
                "openbsd" => "openbsd",
                "netbsd" => "netbsd",
                "dragonfly" => "dragonfly",
                "wasm32" | "wasm" | "wasi" | "wasip1" | "wasip2" => "wasi",
                _ => return None,
            })
        });
        let arch = match os {
            Some("wasi") => Some("wasm32"),
            _ => choices("arch", std::env::consts::ARCH).find_map(|name| {
                Some(match name {
                    "x64" | "x86_64" => "x86_64",
                    "arm64" | "aarch64" => "aarch64",
                    "x86" | "ia32" | "i386" => "i386",
                    "arm" => "arm",
                    _ => return None,
                })
            }),
        };
        let has = |key| {
            triple.map_or_else(
                || flags.iter().any(|f| f == key),
                |s| s.split('-').any(|f| f == key),
            )
        };
        let abi = os.map(|os| match os {
            "linux" if arch == Some("arm") => "gnueabihf",
            "linux" if has("musl") || (cfg!(target_env = "musl") && !has("gnu")) => "musl",
            "linux" => "gnu",
            "windows" if has("gnu") => "gnu",
            "windows" => "msvc",
            "wasi" if has("wasip2") => "wasip2",
            "wasi" => "wasip1",
            _ => "",
        });
        // Windows and Android use canonical directories behind SDK aliases.
        let libc_target = match os {
            Some("wasi") => Some("wasm32-wasi".into()),
            Some("windows") => Some("x86_64-windows-msvc".into()),
            Some("android") => Some("aarch64-linux-android".into()),
            Some("linux") => arch
                .zip(abi)
                .map(|(arch, abi)| format!("{arch}-linux-{abi}")),
            _ => arch.zip(os).map(|(arch, os)| format!("{arch}-{os}")),
        };
        let mut target = Target {
            libc_target,
            os,
            arch,
            abi,
            ..Default::default()
        };
        target.triple = triple
            .map(str::to_owned)
            .or_else(|| target.default_triple());
        target
    }
}
