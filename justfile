set shell := ["bash", "-euo", "pipefail", "-c"]

default: check

fmt:
    cargo fmt --all

fmt-check:
    cargo fmt --all -- --check

lint:
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p sqlws-rs --all-features --all-targets -- -D warnings

docs:
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items

test profile="default":
    INSTA_UPDATE=no cargo nextest run --workspace --profile {{profile}}
    INSTA_UPDATE=no cargo nextest run -p sqlws-rs --all-features --profile {{profile}}
    INSTA_UPDATE=no cargo test --workspace --doc

check-law name="" base="":
    @cargo run --locked --quiet -p check-law -- {{quote(name)}} {{quote(base)}}

policy: check-law
    cargo deny check --deny warnings --allow unused-wrapper
    cargo machete
    just source-hygiene
    just snapshot-hygiene
    just oracle-isolation
    just laws-isolation
    just library-isolation
    just lsp-isolation

source-hygiene:
    #!/usr/bin/env bash
    set -euo pipefail
    lint_bypass="$(grep -rnE '#!?\[[[:space:]]*(cfg_attr\(.*)?allow\(' crates --include='*.rs' || true)"
    if [[ -n "$lint_bypass" ]]; then
        echo "#[allow]/#![allow] is banned; use #[expect(lint, reason = \"...\")] on the narrowest item:" >&2
        echo "$lint_bypass" >&2
        exit 1
    fi
    process_exit="$(grep -rn 'process::exit' crates --include='*.rs' || true)"
    if [[ -n "$process_exit" ]]; then
        echo "std::process::exit skips destructors; return std::process::ExitCode from main instead:" >&2
        echo "$process_exit" >&2
        exit 1
    fi

snapshot-hygiene:
    #!/usr/bin/env bash
    set -euo pipefail
    tracked="$(git ls-files '*.snap.new' '*.pending-snap')"
    if [[ -n "$tracked" ]]; then
        echo "Unreviewed snapshots are tracked by git:" >&2
        echo "$tracked" >&2
        exit 1
    fi

oracle-isolation:
    #!/usr/bin/env bash
    set -euo pipefail
    leaked="$(cargo tree -p sqlws -e normal,build --prefix none --format '{p}' | grep -E '^(rusqlite|libsqlite3-sys|duckdb|libduckdb-sys) ' || true)"
    if [[ -n "$leaked" ]]; then
        echo "SQL oracle crates must stay in [dev-dependencies]; found in the cli runtime graph:" >&2
        echo "$leaked" >&2
        exit 1
    fi

laws-isolation:
    #!/usr/bin/env bash
    set -euo pipefail
    leaked="$(cargo tree -p sqlws-solver -e normal,build --prefix none --format '{p}' | grep -E '^sqlws-laws ' || true)"
    if [[ -n "$leaked" ]]; then
        echo "sqlws-laws must stay in the solver's [dev-dependencies]; found in its shipped graph:" >&2
        echo "$leaked" >&2
        exit 1
    fi

library-isolation:
    #!/usr/bin/env bash
    set -euo pipefail
    tree="$(cargo tree -p sqlws-rs -e normal,build --prefix none --format '{p}')"
    if grep -E '^(sqlws|sqlws-lsp|clap|comfy-table|miette|sqlws-macros|sqlws-node|napi|napi-build|napi-derive|sqlx|sea-orm|diesel|duckdb) ' <<< "$tree" >&2; then
        echo "The default library build must exclude the CLI, Node binding, editor, schema macro, ORM adapters and test oracle." >&2
        exit 1
    fi
    tree="$(cargo tree -p sqlws-node -e normal,build --prefix none --format '{p}')"
    if grep -E '^(sqlws|sqlws-lsp|clap|comfy-table|miette|sqlws-macros|sqlx|sea-orm|diesel|duckdb) ' <<< "$tree" >&2; then
        echo "The Node binding must exclude the CLI, editor, schema macro, ORM adapters and test oracle." >&2
        exit 1
    fi
    for package in sqlws sqlws-node; do
        internal="$(cargo tree -p "$package" -e normal,build --depth 1 --prefix none --format '{p}' | awk '$1 ~ /^sqlws-/ && NR > 1 {print $1}')"
        if [[ "$internal" != sqlws-rs ]]; then
            echo "$package must use sqlws-rs as its only direct workspace dependency. Found: $internal" >&2
            exit 1
        fi
    done

lsp-isolation:
    #!/usr/bin/env bash
    set -euo pipefail
    check_tree() {
        local package="$1" edges="$2" forbidden="$3" tree
        tree="$(cargo tree -p "$package" -e "$edges" --prefix none --format '{p}')"
        if grep -E "^($forbidden) " <<< "$tree" >&2; then
            echo "Forbidden dependencies in the $package graph ($edges)" >&2
            exit 1
        fi
    }
    check_tree sqlws-lsp normal,build,dev 'sqlws|sqlws-rs|sqlws-solver|z3|z3-sys|duckdb|comfy-table|clap|miette'
    check_tree sqlws normal,build 'sqlws-lsp|lsp-server|ls-types'

check: check-law fmt-check lint docs test policy
