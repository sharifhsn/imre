//! Target profile serialized in the cilly assembly artifact.

use serde::{Deserialize, Serialize};

/// Managed runtime/API profile emitted by rustc_codegen_clr.
///
/// Keep the variant order stable: this enum is serialized inside the cilly artifact ABI
/// envelope. Adding or reordering variants requires an artifact schema bump.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize,
)]
pub enum DotnetVersion {
    #[default]
    Net11,
    /// Unity's managed `netstandard2.1` profile (not a CoreCLR runtime).
    UnityNetStandard21,
}
impl DotnetVersion {
    pub fn tfm(self) -> &'static str {
        match self {
            Self::Net11 => "net11.0",
            Self::UnityNetStandard21 => "netstandard2.1",
        }
    }
    pub fn as_env(self) -> &'static str {
        match self {
            Self::Net11 => "11",
            Self::UnityNetStandard21 => "unity-netstandard2.1",
        }
    }
    /// The `.ver` triplet for a BCL assembly reference.
    pub const fn assembly_ver(self) -> &'static str {
        match self {
            Self::Net11 => "11:0:0:0",
            Self::UnityNetStandard21 => "4:0:0:0",
        }
    }

    /// The parsed `.ver` tuple used by direct PE assembly-reference rows.
    pub const fn assembly_ver_tuple(self) -> (u16, u16, u16, u16) {
        match self {
            Self::Net11 => (11, 0, 0, 0),
            Self::UnityNetStandard21 => (4, 0, 0, 0),
        }
    }

    /// `Microsoft.NETCore.App` framework-version floor for runtime configuration.
    pub const fn framework_version(self) -> &'static str {
        match self {
            Self::Net11 => "11.0.0",
            Self::UnityNetStandard21 => "2.1.0",
        }
    }

    /// Runtime major version, or zero for Unity's netstandard profile.
    pub const fn major(self) -> u32 {
        match self {
            Self::Net11 => 11,
            Self::UnityNetStandard21 => 0,
        }
    }

    /// Whether this runtime exposes native subword `Interlocked` overloads.
    pub const fn supports_subword_interlocked(self) -> bool {
        self.major() >= 9
    }
}

impl std::fmt::Display for DotnetVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Net11 => f.write_str(".NET 11"),
            Self::UnityNetStandard21 => f.write_str("Unity netstandard2.1"),
        }
    }
}
impl std::str::FromStr for DotnetVersion {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "11" | "net11" | "net11.0" => Ok(Self::Net11),
            "unity" | "unity-netstandard2.1" | "netstandard2.1" => Ok(Self::UnityNetStandard21),
            other => Err(format!(
                "--dotnet: unsupported value {other:?}; rust-dotnet 0.0.2 supports .NET 11 or Unity netstandard2.1"
            )),
        }
    }
}
