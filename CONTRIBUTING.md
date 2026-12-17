# Contributing

Read [`AGENTS.md`](AGENTS.md) first; its rules apply to humans and agents alike.

## Toolchain

`rust-toolchain.toml` pins the exact Rust version; `rustup` installs it on first use.
Install the task runner and cargo plugins once:

```sh
cargo install --locked just cargo-nextest cargo-deny cargo-machete
```

(`cargo binstall` or `brew` work too, as long as the binaries are on `PATH`.)

## Daily loop

| Command        | What it runs                                                          |
| -------------- | --------------------------------------------------------------------- |
| `just fmt`     | `cargo fmt --all`                                                     |
| `just lint`    | Clippy with warnings denied for the workspace and all `sqlws-rs` features |
| `just docs`    | `cargo doc` with `RUSTDOCFLAGS=-D warnings`                           |
| `just test`    | Workspace tests, all `sqlws-rs` features and doctests with `INSTA_UPDATE=no` |
| `just policy`  | `cargo deny`, `cargo machete`, source and snapshot hygiene, dependency checks |
| `just check`   | All of the above, cheapest first. This is the definition of done.     |

CI runs the same `just` recipes, so a green `just check` locally means a green pipeline.

For a focused check of the [Rust library](docs/adr/rust-library.md), run
`INSTA_UPDATE=no cargo nextest run -p sqlws-rs --all-features`. This enables
`schema!` and the three ORM adapters for that package. `just library-isolation`
checks that they stay optional and that the CLI reaches the verifier through
`sqlws-rs`.

## Z3

`crates/solver` enables the `prebuilt-z3` feature by default, which makes `z3-sys` download a
prebuilt `libz3` from the Z3 GitHub releases at build time; no system install or C++ build is
needed. For offline or fully static builds, compile Z3 from source instead (slow, needs
`cmake` and a C++ toolchain):

```sh
cargo build -p sqlws-solver --no-default-features --features vendored-z3
```

Do not pass `--all-features` to workspace-wide commands; it would enable `vendored-z3` and
compile Z3 from source.

If linking fails with `Invalid archive terminator` for `libz3.a`, an earlier download was cut
short. The `z3-sys` build script never re-downloads into an existing directory, so run
`cargo clean -p z3-sys` and rebuild.

## Faster local linking (optional, do not commit)

The committed `.cargo/config.toml` is deliberately portable. If you want a faster linker,
configure it in your user-level `~/.cargo/config.toml`, for example on Linux with `mold`:

```toml
[target.x86_64-unknown-linux-gnu]
linker = "clang"
rustflags = ["-C", "link-arg=-fuse-ld=mold"]
```

On macOS the default `ld-prime` linker is already fast; no change is needed.
