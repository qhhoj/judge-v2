# QHHOJ judge

The grader of [qhhoj.com](https://qhhoj.com). `qhhoj-judge` is a daemon that runs on a judge machine: it takes submissions from
the site, compiles and runs them in a sandbox, and reports a verdict for each test case.

The site itself is [backend-v2](https://github.com/qhhoj/backend-v2) and [frontend-v2](https://github.com/qhhoj/frontend-v2).

## How it fits together

```mermaid
flowchart LR
  bridge[Bridge in backend-v2] ---|gRPC| daemon
  subgraph machine[Judge machine]
    daemon --> grader
    grader --> sandbox
    sandbox --> isolate[ioi/isolate box]
    grader --> problem
    problem --> data[(Problem data)]
  end
```

| Crate | What it does |
| --- | --- |
| `cli` | The `qhhoj-judge` binary: the daemon, plus `run`, `generate`, `selftest` and `check-config` |
| `daemon` | The connection to the bridge, one worker for each CPU core, and results that survive a reconnect |
| `grader` | Grades one submission: compile, run, check, score. Also builds the tests of a Polygon package |
| `sandbox` | One run inside an isolate box, and what its outcome means |
| `problem` | Reads `init.yml` and the test files, and plans the cases |
| `interface` | Splits a "write this function" problem into two processes |
| `judge-proto` | The protocol, generated from `proto/` |
| `conformance` | Scripted conversations that pin the protocol for both sides |

**One submission:** `daemon/src/link.rs` receives it, `daemon/src/worker.rs` runs it, `grader/src/judge.rs` plans and builds it,
and `grader/src/grade.rs` grades the cases. The result goes through `daemon/src/outbox.rs`, which keeps it until the bridge
confirms it.

## Build and test

You need `protoc`. `rust-toolchain.toml` picks the Rust version.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
.github/scripts/only-stdio.sh cargo test --locked --all
```

Tests that run real programs need a machine with isolate set up ([DEPLOY.md](DEPLOY.md)), and one run at a time:

```sh
flock -o /tmp/isolate.lock .github/scripts/only-stdio.sh cargo test --locked \
  -p judge-sandbox -p judge-grader -p judge-daemon -p judge-cli --features isolate -- --test-threads=1
```

## Grade one file by hand

On a machine with isolate:

```sh
qhhoj-judge run --problem path/to/problem --lang CPP17 --languages languages.toml --testlib assets/testlib solution.cpp
```

The problem folder holds `init.yml` and its case files. The command prints the compiler output and one line for each case.

## Add a language

1. Add a `[[language]]` entry to `languages.toml`. Its header explains the fields.
2. Add sample programs to `tests/programs/<KEY>/` and their expected results to `tests/programs/manifest.toml`.
3. Install the compiler in `packaging/Containerfile`, in the `isolate-suite` job of `.github/workflows/ci.yml` and in the
   "Languages" part of [DEPLOY.md](DEPLOY.md).
4. Add the key to the list in backend-v2, or no problem will allow it.

`qhhoj-judge selftest` then checks the language on each host.

## Checkers and interactors

These programs of problem authors are compiled and run inside the sandbox too.

- Each gets 1 GiB, one process, and 10 seconds of CPU or twice the time limit, whichever is longer.
- `assets/testlib` holds testlib 0.9.41, and the 0.9.37 variant for Themis that old checkers include. Both are unmodified. A
  package's own `testlib.h` comes first.
- `points N` gives N points of the case, or N percent with `treat_checker_points_as_percentage: true`. Zero or less is a wrong
  answer.

## Release

Every pull request adds a change file (`knope document-change`). [DEPLOY.md](DEPLOY.md) says how to install a release on a host.

## License

See [LICENSE](LICENSE). testlib has its own in `assets/testlib/LICENSE`.
