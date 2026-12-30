# Session compatibility

A show saved with a published 0.x release stays readable. Opening it does
not rewrite the original files. The loader reports unsupported formats,
unknown manifest fields, invalid bindings and missing plugin state. Check
the setlist before a show to see missing plugins, ports and recordings.

Each directory contains the output of the tagged release's own session
writer. The release sources received a command-line entry point to build
the same patch without a desktop, local plugins or anyone's saved shows.
The original serializer, graph and data types compiled unchanged.

| Session | Release commit |
| --- | --- |
| [v0.1.0](v0.1.0.ksalat/session.json) | [`af04953b42`](https://github.com/ssalentin/kabelsalat/commit/af04953b42ad540300415b12cdfb4d773a5b4b2c) |
| [v0.2.0](v0.2.0.ksalat/session.json) | [`b9934a50da`](https://github.com/ssalentin/kabelsalat/commit/b9934a50dac1d07fac50f23daef6f3702b4e7ef2) |
| [v0.3.0](v0.3.0.ksalat/session.json) | [`4eed4305f1`](https://github.com/ssalentin/kabelsalat/commit/4eed4305f1a0ee9bb5c019f4cc0be07fdb8e1ed1) |
| [v0.3.1](v0.3.1.ksalat/session.json) | [`f001843811`](https://github.com/ssalentin/kabelsalat/commit/f001843811577b313fd1493d93c80554271df718) |
| [v0.4.0](v0.4.0.ksalat/session.json) | [`3dcc0e1239`](https://github.com/ssalentin/kabelsalat/commit/3dcc0e12393ed48a6f895005ff417f9867767693) |

The fixture uses the six-unit demo graph, eight cables, two Surge XT
instruments, delay mix 0.375 and a CC 74 binding on hardware input 2,
channel 6. Starting in 0.2 it also includes the Stage left rack, pan −0.25
and two parts of First song. In 0.2 through 0.4, saving from the app also
wrote the master loudness settings even when disabled. The fixtures include
that field. A session constructed with only the graph would miss it.
The test checks the restored values and a
save/load round trip. A second test exercises every intermediate format,
even if it shipped only in development builds.

```sh
python3 scripts/compat/save-0x.py --check
cargo test --locked --bin kabelsalat released_sessions
cargo test --locked --bin kabelsalat all_intermediate_formats
cargo test --locked --bin kabelsalat session::legacy::
```

After each new 0.x tag, run `python3 scripts/compat/save-0x.py v0.X.Y`
in a development checkout containing the tag and its changelog entry.
Check in the new package and its release commit here. The generator
refuses to overwrite a fixture. Release preparation checks coverage
before it adds the next version to the changelog.
