---
name: sqlws-reeval
description: Use when a maintainer asks to reassess iankressin/sqlws, repeat its nine-area scorecard, compare developer or coding-agent experience across revisions, or check whether usability improvements changed the grades.
---

# Re-evaluate sqlws

Run `$sqlws-reeval` from an iankressin/sqlws checkout. For example, ask `$sqlws-reeval Regrade this checkout and show which checks changed since the original review.`

Evaluate the current checkout, including local changes, unless the user names another target. For a branch, tag or PR, resolve its commit and use an isolated copy. For a comparison against a second revision, apply the same checks there too. Keep this an audit. Preserve the user's files, branch, installed tools and snapshots. Do not publish, push, trigger the factory or post a review.

## Scoring contract

Use rubric `sqlws-2ea7074-v1`. The original review covered commit `2ea70744995175eae969656def76922289dfcd1f`. Its reference answers appear in the calculator below. They total **61/90 = 6.78/10**. Score the target from evidence before looking at changes from that baseline.

- Each area has five criteria with two independent checks each. Read across each row in order, `1a 1b 2a 2b 3a 3b 4a 4b 5a 5b`. For example, `I4b` asks whether the first mixed command explains exit 1.
- Start with ten `?` per area. Mark `1` for demonstrated support, `0` for a reproduced failure or confirmed absence, `?` for missing, inconclusive or inaccessible evidence. A check with multiple requirements earns one point only when all hold. Keep uncertainty if the rest is unverified and none has failed.
- For each check, record a command and observation, a revision-specific `path:line`, or a stable run or release link. Group IDs only when the evidence covers each. Inspect source for structural claims. For runtime claims, prefer direct runs or matching CI logs. Distinguish project failures from a missing tool, network block or unsupported host.
- With `p` passes and `u` unknowns, the area spans `[p, p + u]/10`. Across all nine areas, divide each total endpoint by nine. Coverage is `(90 − total unknowns)/90`. Keep the denominator fixed. For two ranges, delta is `[new low − old high, new high − old low]`. Round only the final overall endpoints and deltas to two decimals.
- Keep weights, checks and baseline fixed across runs. Call out incorrect proofs, release failures and other material risks separately with reproduction steps and impact. A high score can coexist with a serious defect.

## Collect evidence

Read `AGENTS.md` and applicable local instructions. Record date, `git rev-parse HEAD`, `git status --short`, OS, architecture, available CPUs, memory, `rustc -Vv`, tool versions, caches and native-library overrides. Label the tested source and the separately installed registry binary. When working from GitHub alone, inspect the requested revision and its runs, then show the unresolved runtime checks.

### Architecture, tests and contributor workflow

Inspect workspace manifests, `crates/{ir,laws,frontend,solver,cli}`, `justfile`, `CONTRIBUTING.md`, `.github/workflows`, `.config/nextest.toml` and policy files. Trace a directive through preparation, binding, verification and rendering. Check whether the public API can mix claims and plans from different queries. Follow one ordinary law through its registry, tests and fixtures.

```sh
export INSTA_UPDATE=no
cargo tree --workspace --locked -e normal,build
cargo build --locked --bin sqlws
cargo nextest list --workspace -E 'test(preserves_sum)'
cargo nextest run --workspace -E 'test(dump_smt2_left_join_unique) | test(dump_smt2_grouped_sum)'
time cargo nextest run --workspace --profile ci -E 'package(=sqlws-laws) | package(=sqlws-frontend)'
time just check
```

Verify that filters actually select the intended behaviors. Inspect the solver oracle, per-law concrete checks, CI test matrix and regression seeds. For R3, warm each command first and measure another successful run using elapsed wall time on an idle comparable machine. The reference used x86-64 Linux, 4 CPUs, 16 GiB and Rust 1.93.0. Record times and differences. Mark incomparable measurements `?`. For R5b inspect how each isolation recipe propagates errors or simulate `cargo tree` exiting 101 using a temporary command wrapper scoped to that recipe.

### SQL, CLI and agent probes

Use the current documented syntax. Start with the checkout binary and `crates/cli/tests/fixtures`. Capture exit code, stdout and stderr independently, including expected nonzero exits. Repeat key checks using text and JSON.

```sh
cli="$PWD/target/debug/sqlws"
f=crates/cli/tests/fixtures
"$cli" --version
"$cli" --help
"$cli" check --help
"$cli" check "$f/cli/reports/failing_left_join_fanout.sql" --schema "$f/schemas/schema.toml" --format json "$f/cli/reports/passing_order_totals.sql"
```

- Check bound precedence, file order, stdin via `-`, single-file success, counterexamples, invalid input and discovery of supported laws. Try two independent invalid files, a typo in an axiom column, and a one-table violation with 100 unused tables. Parse the JSON and check its fields. Preserve examples of output that require a human to interpret.
- Re-run `unique(order_id)` on `SELECT order_id FROM orders` with and without the uniqueness axiom in disposable schemas. Inspect what each proof reports about dependencies. Add `WHERE 1 = 0` to test vacuity. Compare global and per-key `preserves_count` on `SELECT 0 AS order_id FROM orders`. Check the documentation separately for worked examples.
- Inspect result identity with this single file against the fixture schema. The first directive names one column containing a comma. The second names two columns.

```sql
-- @law unique("a, b")
-- @law unique(a, b)
SELECT 0 AS "a, b", order_id AS a, amount AS b FROM orders
```

### Installation and PostgreSQL

Compare the latest intended release, workspace versions, release workflow results and registry versions for each publishable crate. In a disposable install root, follow the README with a fresh registry install. Check the installed version and run the tutorial outside the checkout using exactly the printed steps. Probe a law specific to the release series, for example `-- @law finite(x)` above `SELECT amount + 0.0 AS x FROM orders`. Separately attempt the documented source build without manual overrides in a clean environment.

Review `skills/sqlws-schema/introspect.sql` and its tests. When Docker and PostgreSQL tooling are available, use a disposable instance and the project's harness from the repo root.

```sh
SQLWS="$PWD/target/debug/sqlws" bash skills/sqlws-schema/tests/run.sh postgres:16
```

For soundness, compare real SQL results with the generated schema and verifier for a view shadowing a table on the search path and a text index with different equality semantics. Record exact database settings, query, bound and observed rows for any false proof. Never run probes against a live user database.

### Coding agents and autonomous factory

Compare `AGENTS.md`, `CODEOWNERS`, instruction files, CI and automated path checks. Trace the edits required to add a law, including duplicate lists, both fixtures and diagnostic snapshots. Inspect `.claude/skills/factory/`, `.claude/agents/` and `scripts/plan-pr.sh` or their successors. Walk through overlapping edits, a registration missing fixtures, a task interrupted after a commit and a revised plan on resume. Distinguish documented instructions from checks a coordinator actually performs. Use recorded runs when available.

## Checks

### A · Core architecture

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| A1 | Boundaries | The IR builds without SQL parser or Z3 dependencies. | Frontend and solver have no production dependency on each other. |
| A2 | Determinism | The project enforces ordered maps and sets in Rust. | Repeated SMT dumps match for the join and grouped sum fixtures. |
| A3 | Extensibility | The registry declares which forms each law supports. | A new law built with existing operators can ship without editing the solver engine. |
| A4 | Error handling | The frontend and solver expose typed errors. | The CLI owns diagnostic rendering and process exit codes. |
| A5 | API safety | Query preparation returns the plan and bound claims together. | The public verifier prevents or rejects a plan paired with another query’s bound claims. |

### T · Testing strategy

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| T1 | SQL semantics | Tests cover NULLs and empty aggregates. | Tests cover duplicate rows and left join fanout. |
| T2 | Independent checks | Supported counterexamples are replayed in DuckDB in the oracle suite. | A separate Rust implementation checks each law on concrete rows. |
| T3 | Regression tests | CI checks SQL lowering and SMT snapshots without accepting updates. | Property tests replay tracked regression seeds. |
| T4 | Test coverage | Linux and macOS CI run the verification tests. | A PostgreSQL integration suite compares verifier outcomes with real database rows. |
| T5 | Focused tests | The test runner can select a named solver behavior independently. | A law name filter includes its SQL fixtures and examples without running the whole registry. |

### S · SQL authoring ergonomics

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| S1 | Annotations | A law can be declared directly in an SQL comment. | Multiple laws can be checked against one SELECT. |
| S2 | Expressiveness | Both row counts and monetary totals can be checked. | Results can be compared by key even when the input and output key names differ. |
| S3 | Scope | A query can specify its own row bound. | A count law can distinguish an intentional input filter from downstream row loss. |
| S4 | Law selection | The reference defines the meaning and options of every directive law. | A worked example shows why total row count can pass while per-key preservation fails. |
| S5 | Proof context | Successful proofs identify the schema axioms supporting the result. | An impossible WHERE condition produces a vacuity warning for a uniqueness proof. |

### C · CLI experience

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| C1 | Discovery | Check help lists the required inputs and output formats. | Check help explains the row bound and gives a runnable example. |
| C2 | Invocation | Flags can be interleaved with multiple query paths. | A single query can be supplied through stdin using a dash. |
| C3 | Diagnostics | A misspelled law highlights the directive in its SQL file. | A misspelled column in a valid TOML axiom identifies the offending source line. |
| C4 | Batch behavior | The CLI distinguishes proof, violation and input error by exit code. | A mixed batch preserves the order of the supplied files. |
| C5 | Counterexamples | A violation explains the broken law and shows the input and output rows. | A one-table violation can be read without printing 100 unrelated tables. |

### I · Installation and onboarding

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| I1 | Publication | The latest intended release publishes every workspace crate successfully. | A fresh registry install accepts a law introduced by that release series, such as finite. |
| I2 | Installation | Cargo can install a runnable CLI from the registry. | The installed-binary tutorial works outside a source checkout with the commands as printed. |
| I3 | Source build | The checkout pins Rust and the required toolchain components. | The documented CLI build succeeds on the reference machine without a manual native-library override. |
| I4 | First run | The README supplies a complete example schema, query and expected outcome. | The first mixed sample command explains why exit 1 is expected. |
| I5 | Troubleshooting | The contributor guide documents recovery from an incomplete Z3 download. | The contributor guide documents the DuckDB download and a local-library fallback. |

### R · Rust contributor experience

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| R1 | Setup | The contributor guide lists the required Cargo tools. | A preflight command identifies missing native libraries before the full build. |
| R2 | Navigation | The crate map identifies where to change parsing, laws, solving and rendering. | A task guide maps common changes to their implementation files and focused checks. |
| R3 | Feedback time | A warm frontend and laws test run finishes in 10 seconds or less on the reference machine. | A warm full check finishes in 60 seconds or less on the same machine. |
| R4 | Verification | One command checks formatting, lints, docs, tests and dependency policy. | The contributor guide lists commands for running each stage separately. |
| R5 | Enforcement | Dependency policy restricts direct access to the parser and solver dependencies. | The dependency isolation recipes fail when cargo tree exits with an error. |

### U · Agents using sqlws

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| U1 | Discovery | The CLI reports its installed version. | The CLI can enumerate supported laws and parameters in a machine-readable format. |
| U2 | Execution | Exit codes distinguish a counterexample from invalid input. | A mixed valid batch emits one parseable JSON report in file order. |
| U3 | Error recovery | Invalid input yields structured diagnostic codes and source locations in JSON mode. | A single validation run reports independent errors in multiple query files. |
| U4 | Result identity | A violation includes structured input and output rows. | The JSON labels distinguish unique("a, b") from unique(a, b). |
| U5 | Proof provenance | Every JSON file result reports the effective verification bound. | A proof depending on a unique axiom distinguishes that dependency from an assumption-free proof. |

### D · Agents developing sqlws

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| D1 | Orientation | Repository instructions map internal dependencies by crate. | The instructions specify the edge cases required for SQL changes. |
| D2 | Guardrails | Compiler or lint rules reject unsafe code and panic shortcuts in production. | Tests require both passing and failing fixtures for every directive law. |
| D3 | Edit scope | An ordinary law has a dedicated implementation module. | Adding a registry entry requires no hand-edited name inventories in unrelated frontend tests. |
| D4 | Snapshot review | Normal test runs preserve snapshots for explicit human review. | Adding one law name alone can pass without owner updates to diagnostic list snapshots. |
| D5 | Ownership | Human-owned paths are explicitly listed before development begins. | Agent instructions, ownership rules and automation agree on which paths require owner approval. |

### F · Autonomous factory

| ID | Criterion | Check a | Check b |
| --- | --- | --- | --- |
| F1 | Plan intake | The coordinator verifies the plan author and repository before implementation. | An offline plan check validates task IDs, dependencies and protected paths before a push. |
| F2 | Isolation | Implementation tasks use isolated worktrees. | The coordinator limits simultaneous workers and orders tasks that write the same files. |
| F3 | Integration | The coordinator verifies the combined work after each wave. | Registration and its minimum fixtures land together so the combined wave can pass its checks. |
| F4 | Recovery | A later run can identify finished tasks using recorded commits. | Before skipping a task, a resumed run validates the plan revision and the current integrated result. |
| F5 | Review | An independent reviewer examines the diff against the plan. | The coordinator checks final CI and reserves merging for the owner. |

## Calculate and report

Use this Python 3 function with the nine exact area names and the newly collected strings. The default comparison is the original review. For a second run of this rubric, pass its answers as `previous`. A single changed check from 0 to 1 raises its area by 1 and the overall rating by 1/9.

```python
reference = {
    "Core architecture": "1111111110",
    "Testing strategy": "1111111110",
    "SQL authoring ergonomics": "1111111000",
    "CLI experience": "1010101110",
    "Installation and onboarding": "0010101010",
    "Rust contributor experience": "1010111110",
    "Agents using sqlws": "1011001010",
    "Agents developing sqlws": "1111101010",
    "Autonomous factory": "1011101011",
}

def compare(answers, previous=reference):
    def bounds(rows):
        if set(rows) != set(reference):
            raise ValueError("Expected the nine rubric areas")
        result = {}
        for name in reference:
            bits = rows[name]
            if not isinstance(bits, str) or len(bits) != 10 or set(bits) - set("01?"):
                raise ValueError(name)
            low = bits.count("1")
            result[name] = (low, low + bits.count("?"))
        return result

    current, old = bounds(answers), bounds(previous)
    def row(new, prior, divisor=1):
        lo, hi = new
        a, b = prior
        return tuple(round(x / divisor, 2) for x in (lo, hi, lo - b, hi - a))

    def total(rows):
        return tuple(map(sum, zip(*rows.values())))

    for name in reference:
        print(name, answers[name], row(current[name], old[name]))
    low, high = total(current)
    print("Overall", row((low, high), total(old), 9))
    print("Coverage", 90 - (high - low), "of 90")
```

The four values in each tuple are the low and high ratings, then the low and high deltas. For example, `101010111?` in CLI experience is 6–7/10, a change of 0 to +1 from 6. With every other area matching the verified reference, that gives 6.78–6.89/10 and coverage of 89/90.

1. Lead with material risks, the target and comparison revisions, overall rating or interval, delta and coverage.
2. Give a nine-row table in rubric order with area, previous grade, current grade, delta, answers and main opportunity. Keep the ten-character strings intact so the report can be reused.
3. Give a compact evidence list keyed by check ID. Explain changed answers, unresolved checks and the smallest test that would resolve each. A change from `?` to a known result is a change in evidence until a behavior change is established.
4. Rank the three most useful improvements by user impact and effort. Include affected checks, likely files, an acceptance test and any owner decisions. Keep recommendations separate from observed facts.
5. Confirm the checkout is unchanged by the audit. Disclose any generated files or incomplete runs.

## Common scoring mistakes

| Situation | Treatment |
| --- | --- |
| A local build passes and the registry ships an older CLI | Grade source, installability and release parity independently. |
| Grouped totals have unique IDs | Test revenue with `preserves_sum`. ID checks alone say nothing about duplicated amounts. |
| Only the previous grade or a stale run is available | Leave the affected answers `?` and show the interval. |
| A renamed test filter selects zero cases | Locate the successor and verify what ran before scoring. |
