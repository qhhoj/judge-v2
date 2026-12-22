# The judge-bridge protocol

`qhhoj/judge/v1/judge.proto` is the contract (package `qhhoj.judge.v1`); its field comments are the reference. The rules that
both sides keep are below.

## Read scenario 11 first

[`conformance/scenarios/11-grade.yaml`](conformance/scenarios/11-grade.yaml) is one Judging from `Hello` to the stored
Verdict, with every acknowledgement. Every other scenario is a variation on it.

## Lifecycle

```
judge                                   bridge
  Hello {slots, runtimes, in_flight} ->
                                        <- Welcome {session_id, resume[], limits}
                                        <- Assign {ref, problem_code, data_version, language_key, ...}
  Accepted      (seq 1) ->              <- ResultAck {seq 1}
  Compiled      (seq 2) ->              <- ResultAck {seq 2}
  GradingStarted(seq 3) ->              <- ResultAck {seq 3}
  CaseResults*  (seq 4..) ->            <- ResultAck
  Final         (seq n) ->              <- ResultAck {seq n}
```

- Every per-assignment judge message carries `{ref, seq}`; the ack is cumulative. A duplicate is re-acked, a gap closes the
  stream.
- `Abort`, `Ping`/`Pong`, `Draining`, `Disconnect` and the error messages sit around that line.
- Reconnect: the judge sends the same `Hello` with `in_flight` set; `Welcome.resume` answers `CONTINUE(from_seq)` or `DROP`
  per assignment. Scenarios 18 to 20, 24 and 31 show it.
- A source too large for `Assign` (an OUTPUT zip) comes through `FetchSource` (scenario 32).
- Test generation (`GenerateTests` and its calls) holds one slot like a run, but ends with its session: it is never resumed.

## Rules that both sides keep

- **Connect:** the judge dials the bridge over TLS and sends its name and key as `x-judge-name` and `x-judge-key`. `Hello` comes
  first, within 15 seconds. A second connection with the same name replaces the first.
- **Credit:** the bridge never has more assignments open than the judge has slots. One more is refused with `SLOTS_FULL`.
- **Delivery:** the judge keeps each message until it is acknowledged and sends it again after a reconnect. The bridge writes a
  message only when its `generation` is current and its `seq` is the next one, so each message counts once.
- **Final:** it is acknowledged only after the result and the follow-up job are stored.
- **Lost connection:** the judge keeps grading, and the bridge holds the assignment for 30 seconds. After that, the submission
  goes back to the queue once. A second loss is an internal error.
- **Stopped run:** every run that the judge stops ends with `Final{ABORTED}`. Its slot counts as busy until then.
- **Refused run:** `Final{RETRY}` puts the submission back. `UNSUPPORTED` means that this judge cannot grade the problem;
  `DATA_UNAVAILABLE`, `RUNTIME_MISSING` and `SANDBOX_FAILURE` are tried again later; no reason counts as a failure, and the third
  failure is an internal error.
- **Limits:** `Welcome.limits` can lower the judge's own limits, never raise them.

## Scenarios

`conformance/scenarios/*.yaml` are scripted exchanges: setup (judges, problems, submissions), steps (messages in each
direction, API calls, dropped connections, quiet periods) and the expected end state. Each says in `applies_to` whether it plays against the
bridge, the judge or both. The judge runs them in `crates/daemon/tests/conformance.rs` against a scripted fake bridge
(`crates/conformance`), with grading replaced by what the transcript says it produced. The backend vendors this
directory and runs the same files against the real bridge.

## Versions and the files next to the proto

- `version.json`: the package and its current minor. Additive changes bump the minor; a breaking change is a new package.
- `compat/v1.shape.json`: the field numbers and types of every message. CI regenerates it (`bless_shape`) and fails on a
  diff, and fails if the shape breaks against the latest released `proto-v1.*` tag (`check_shape`).
- `golden/*.bin` and `*.json`: one encoded example per message, in both forms. CI regenerates them (`write_golden`) and fails
  on a diff, so an accidental wire change shows up in review.
- `conformance/matcher-cases.json`: the cases for the scenario matcher's wildcards.
