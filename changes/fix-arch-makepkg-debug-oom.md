### Fixed
- **Arch Linux x86_64 package build OOM:** disable `makepkg`'s default `debug` option (`!debug`) in `packaging/PKGBUILD` so `rustc` no longer generates full DWARF debuginfo during fat-LTO release builds (which OOM-killed `rustc` on CI while `strip = true` discarded the symbols anyway).
