# Working in this repository

Read `README.md` for the parts and the commands. This file holds what the code does not show.

## Checks

- `cargo fmt --all --check`, `cargo clippy --locked --all-targets -- -D warnings` and
  `.github/scripts/only-stdio.sh cargo test --locked --all` must pass.
- The isolate suite does not run on a pull request. Say so when your change touches a sandbox run.
- Every pull request adds a `.changeset/*.md`, also for docs.
- This repository is public. Describe a security fix by its behaviour, not by how to abuse the old code.

## Grading rules that look like bugs

They match DMOJ, the judge that this one replaced. Changing one changes old verdicts at the next rejudge.

- A full run grades the pretests first, worth 0 points.
- A failed case or batch that is worth 0 points stops every later case, also without `short_circuit`.
- A case with some points counts as `AC`, so it does not end its batch.
- The built-in checkers split on the whitespace of C `isspace`, not of Unicode.
- `TLE` is not final at first: a run slightly over the limit is run again alone.

## Shared with backend-v2

- `proto/` is owned here. Bump `proto/version.json` and `PROTOCOL_MINOR`, regenerate with
  `cargo run -p judge-proto --example write_golden` and `--example bless_shape`, tag `proto-v1.x`, then run
  `npm run judge-proto:sync` there. It is copied byte for byte, `proto/README.md` too.
- `tests/fixtures/judge-contract` is a copy from there. Never edit it here.
- The bridge picks a judge by the feature names in its `Hello`. A new `init.yml` key needs a name in both repositories, or old
  judges receive problems that they cannot grade.
- A new refusal or limit also belongs in `judge-refusals.ts` there, so that an author sees it when they save.
- Uploads create `.data-version.writing` first and remove it last. Read the marker before the stamp, or half an upload gets
  graded.

## Traps

- No file descriptor except 0, 1 and 2 may reach a sandboxed program. Lock with `flock -o`, and run tests through
  `only-stdio.sh`.
- `drain_timeout_s` plus 15 seconds must stay below `TimeoutStopSec` in `packaging/qhhoj-judge.service`. Nothing checks it.
- The versions of isolate, its patch, Kotlin and protoc are written in `ci.yml`, `packaging/Containerfile` and `DEPLOY.md`. Change
  them together.
- The firewall drops outgoing traffic by default. A new connection needs a rule in `packaging/nftables-judge.conf`.
- A release needs a signed, annotated tag `vX.Y.Z` on `main` (`git tag -s`). The version comes from `knope release`.

## Style

- Clippy limits a function to 40 lines, 4 arguments and a complexity of 10. Split by meaning, not to please the limit.
- A comment gives the reason that the code cannot show, in two short lines at most. No history, no issue numbers, no links to
  docs.

## Words

- **Slot:** one worker, one CPU core and two boxes. The second box runs the checker or the interactor (the "jury").
- **Generation:** the number of one judging of a submission. Building tests from a Polygon package is "test generation", which
  is unrelated.
- **`IR` and `RTE`:** a non-zero exit code, and a signal or an uncaught exception.
- **`SC`:** a case that was skipped because an earlier one decided the result.
