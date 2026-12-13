# cilly-runtime-profile

Defines `DotnetVersion`, the target runtime recorded in cilly assembly artifacts.
The enum is shared by cilly and the rustc_codegen_clr SDK. Its serialized
discriminants are part of the v11 artifact format. Most clients can use the
`cilly::DotnetRuntime` re-export.

Licensed under MIT or Apache-2.0.
