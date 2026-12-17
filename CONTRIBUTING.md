# Contributing

Read [`AGENTS.md`](AGENTS.md) and [`docs/architecture.md`](docs/architecture.md) first; their rules apply to humans and agents alike.

## Toolchain

`rust-toolchain.toml` pins the exact Rust version; `rustup` installs it on first use.
Install the task runner and cargo plugins once:

```sh
cargo install --locked just cargo-nextest cargo-insta cargo-deny cargo-machete
```

(`cargo binstall` or `brew` work too, as long as the binaries are on `PATH`.)

## Daily loop

| Command             | What it runs                                                                        |
| ------------------- | ----------------------------------------------------------------------------------- |
| `just fmt`          | `cargo fmt --all`                                                                   |
| `just lint`         | Clippy with warnings denied for the workspace and all `sqlws-rs` features           |
| `just docs`         | `cargo doc --locked` with `RUSTDOCFLAGS=-D warnings`                                |
| `just test`         | Snapshot checks, workspace and all-feature `sqlws-rs` tests, and bounded doctests   |
| `just check-law`    | Law isolation against the current branch's base                                     |
| `just check-policy` | Workspace manifests, `CODEOWNERS`, `#[expect]`, comments, errors, IR walks, ADRs    |
| `just policy`       | Law isolation, policy checks, `cargo deny --all-features`, `cargo machete`, hygiene |
| `just check`        | All of the above, cheapest first. This is the definition of done.                   |

CI runs the same `just` recipes, so a green `just check` locally means a green pipeline.

For a focused check of the [Rust library](docs/adr/draft-rust-library.md), run
`INSTA_UPDATE=no cargo nextest run --locked -p sqlws-rs --all-features`. This enables
`schema!` and the three ORM adapters for that package. `just library-isolation`
checks that they stay optional and that the CLI reaches the verifier through
`sqlws-rs`.

## Adding a law

Run `just check-law <name>` as soon as you create the law module. It builds only the
checker and checks the working tree against the merge base, including staged, unstaged
and untracked files. Ignored files are excluded. A new law gets one module and one
registration. Move other production changes into a prerequisite PR.

For example, if `topic/rows` supplies a capability needed by a new law called `one_row`,
check the law against that branch.

```sh
just check-law one_row topic/rows
SQLWS_LAW_BASE=topic/rows just check
```

Without a name, the checker detects new laws automatically. Both `just check` and
`just policy` run it first. The explicit base takes precedence over `SQLWS_LAW_BASE`,
the branch's `gh-merge-base` setting, `origin/main` and local `main`, in that order.
On a PR, CI uses the first parent of the merge commit it tests.

Even without a new law, the checker looks for imports between laws and hardcoded law
names, parameter lookups and evidence keys in Rust consumers and shared generators.
Existing cases in directive help and axiom sampling may remain unchanged. New cases
and copies fail. Review indirect calls and generated code manually. The checker reads
Rust syntax without resolving types or expanding macros.

## Z3

`crates/solver` enables the `prebuilt-z3` feature by default, which makes `z3-sys` download a
prebuilt `libz3` from the Z3 GitHub releases at build time; no system install or C++ build is
needed. For offline or fully static builds, compile Z3 from source instead (slow, needs
`cmake` and a C++ toolchain):

```sh
cargo build -p sqlws-solver --no-default-features --features vendored-z3
```

Do not pass `--all-features` to workspace-wide build or test commands; it would enable
`vendored-z3` and compile Z3 from source. (`just policy` passes `--all-features` only to
`cargo deny`, which inspects metadata without compiling.)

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
