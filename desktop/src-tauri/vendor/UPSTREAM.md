# GLib security backport

`glib/` contains the published crates.io `glib` 0.18.5 package, preserving its
license, normalized `Cargo.toml`, original `Cargo.toml.orig` and upstream source.
The cached archive and each cached source file were checked before copying.

- Original crate SHA-256, matching the pre-patch `Cargo.lock` checksum:
  `233daaf6e83ae6a12a52055f568f9d7cf4671dabb78ff9560ab6da230ce00ee5`.
- Original package source commit: `42b9caf98e03ded086362d9653ca58fe94dc8658`
  (`glib/.cargo_vcs_info.json`).
- Backported fix: [gtk-rs-core PR #1343](https://github.com/gtk-rs/gtk-rs-core/pull/1343/files),
  commit `b5a4071e439bef2b5eea76c3aa25e5ae84839e34`.

The only package changes are two lines in `glib/src/variant_iter.rs`: make the
out-pointer `p` mutable and pass `&mut p` to `g_variant_get_child`. This fixes
[RUSTSEC-2024-0429](https://rustsec.org/advisories/RUSTSEC-2024-0429.html): C writes
must not occur through an immutable Rust reference. All five affected iterator
methods (`next`, `nth`, `last`, `next_back`, `nth_back`) use that shared
`VariantStrIter::impl_get` implementation.

The root Cargo manifest replaces only GLib with this local package. Tauri's
Linux GTK branch requires GLib 0.18; adding GLib 0.20 separately would leave the
affected branch intact. The package version remains truthfully 0.18.5, so
version-based advisory scanners may still report it. Do not suppress the
advisory without checking this exact backport and the resolved source.

This changes no wallet format, API or system-library requirement. No affected
iterator caller was found in the earlier application/dependency review. The 2026-10-30 Linux amd64 release build selected this package. All five
iterator methods and exhaustion checks passed against its optimized production
rlib on the x64 Linux verifier, and the packaged application built and ran.
See `desktop/docs/security-review/README.md` in the development checkout for the
run scope and remaining desktop/lifecycle limits. Remove this override when an
upstream-compatible fixed dependency graph is adopted and verified.
