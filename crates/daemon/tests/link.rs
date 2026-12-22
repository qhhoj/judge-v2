mod support;
use judge_daemon::config::parse;
use judge_daemon::link::{CLOSE, Connection, LinkContext, SlotPool, SlotsFull, run_link};
use judge_daemon::metrics::Metrics;
use judge_daemon::outbox::{AssignmentRef, Body, OUTBOX_WATERMARK, Outboxes};
use judge_daemon::wire::{Assignment, HelloInfo};
use judge_grader::generate::GenerationPlan;
use judge_proto::v1::{self, BridgeMessage, bridge_message, judge_message};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::fake_bridge::{eventually, start};
use tokio::sync::{RwLock, watch};

/// The sequence number of a run's message; None for one that belongs to no run.
fn seq_of(message: &v1::JudgeMessage) -> Option<u32> {
    use judge_message::Body as J;
    match message.body.as_ref()? {
        J::Accepted(m) => Some(m.seq),
        J::Compiled(m) => Some(m.seq),
        J::Started(m) => Some(m.seq),
        J::Cases(m) => Some(m.seq),
        J::Final(m) => Some(m.seq),
        _ => None,
    }
}

#[derive(Default)]
struct FakePool {
    events: Mutex<Vec<String>>,
    full: bool,
}

impl SlotPool for FakePool {
    fn assign(&self, a: Assignment) -> Result<(), SlotsFull> {
        if self.full {
            return Err(SlotsFull);
        }
        self.events.lock().unwrap().push(format!("assign {}", a.r.submission_id));
        Ok(())
    }
    fn abort(&self, r: &AssignmentRef) {
        self.events.lock().unwrap().push(format!("abort {}", r.submission_id));
    }
    fn generate(&self, plan: GenerationPlan, session_id: String) -> Result<(), SlotsFull> {
        if self.full {
            return Err(SlotsFull);
        }
        self.events.lock().unwrap().push(format!("generate {} in {session_id}", plan.id));
        Ok(())
    }
    fn cancel_generation(&self, generation_id: &str) {
        self.events.lock().unwrap().push(format!("cancel {generation_id}"));
    }
    fn cancel_generations(&self) {
        self.events.lock().unwrap().push("cancel all generations".into());
    }
    fn busy(&self) -> u32 {
        1
    }
    fn slots(&self) -> u32 {
        2
    }
}

struct Harness {
    link: tokio::task::JoinHandle<()>,
    bridge: support::fake_bridge::Shared,
    outboxes: Arc<Outboxes>,
    pool: Arc<FakePool>,
    stop: watch::Sender<bool>,
    drain: watch::Sender<bool>,
    connection: Arc<RwLock<Option<Connection>>>,
    metrics: Arc<Metrics>,
    _key: tempfile::TempDir,
}

async fn harness(full: bool) -> Harness {
    let (url, bridge) = start().await;
    let key = tempfile::tempdir().unwrap();
    std::fs::write(key.path().join("k"), "sekret\n").unwrap();
    let config = parse(&format!(
        "name = 'j1'\nbridge_url = '{url}'\nkey_file = '{}'\nproblem_data_root = '/d'\ncache_dir = '/c'\nlanguages_file = '/l'\ntestlib_dir = '/t'\n[reconnect]\ninitial_ms = 20\nmax_ms = 100\n",
        key.path().join("k").display()
    )).unwrap();
    let outboxes = Arc::new(Outboxes::new(OUTBOX_WATERMARK));
    let pool = Arc::new(FakePool { full, ..Default::default() });
    let (stop, stop_rx) = watch::channel(false);
    let (drain, drain_rx) = watch::channel(false);
    let connection: Arc<RwLock<Option<Connection>>> = Default::default();
    let metrics = Arc::new(Metrics::new());
    let ctx = LinkContext {
        config: Arc::new(config),
        outboxes: outboxes.clone(),
        pool: pool.clone(),
        hello: HelloInfo {
            protocol_minor: judge_proto::PROTOCOL_MINOR,
            build: "test".into(),
            runtimes: vec![],
            features: vec![],
        },
        connection: connection.clone(),
        metrics: metrics.clone(),
        draining: drain_rx,
    };
    let link = tokio::spawn(run_link(ctx, stop_rx));
    Harness { link, bridge, outboxes, pool, stop, drain, connection, metrics, _key: key }
}

fn welcome(resume: Vec<v1::Resume>) -> BridgeMessage {
    BridgeMessage {
        body: Some(bridge_message::Body::Welcome(v1::Welcome {
            session_id: "s".into(),
            resume,
            ping_interval_ms: 10_000,
            ..Default::default()
        })),
    }
}

fn r(id: &str) -> AssignmentRef {
    AssignmentRef { submission_id: id.into(), generation: 1 }
}
fn pref(id: &str) -> Option<v1::AssignmentRef> {
    Some(v1::AssignmentRef { submission_id: id.into(), generation: 1 })
}

#[tokio::test]
async fn hello_first_with_credentials_then_ping_pong() {
    let h = harness(false).await;
    eventually(|| !h.bridge.messages(0).is_empty()).await;
    let Some(judge_message::Body::Hello(hello)) = &h.bridge.messages(0)[0].body else {
        panic!("hello first")
    };
    assert_eq!((hello.protocol_minor, hello.slots), (judge_proto::PROTOCOL_MINOR, 2));
    assert_eq!(h.bridge.credentials.lock().unwrap()[0], ("j1".to_string(), "sekret".to_string()));
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 42 })) });
    eventually(|| {
        h.bridge
            .messages(0)
            .iter()
            .any(|m| matches!(&m.body, Some(judge_message::Body::Pong(p)) if p.nonce == 42 && p.busy == 1))
    })
    .await;
    h.stop.send(true).unwrap();
}

#[tokio::test]
async fn outbox_is_sent_in_order_and_acks_trim_it() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.outboxes.open(&r("a"));
    h.outboxes.push(&r("a"), Body::Accepted);
    h.outboxes.push(&r("a"), Body::Compiled { log: String::new() });
    eventually(|| h.bridge.messages(0).iter().filter_map(seq_of).count() == 2).await;
    let seqs: Vec<u32> = h.bridge.messages(0).iter().filter_map(seq_of).collect();
    assert_eq!(seqs, [1, 2]);
    h.bridge.send(
        0,
        BridgeMessage { body: Some(bridge_message::Body::Ack(v1::ResultAck { r#ref: pref("a"), seq: 2 })) },
    );
    eventually(|| h.outboxes.total_bytes() == 0).await;
}

#[tokio::test]
async fn reconnect_replays_from_the_resume_point() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.outboxes.open(&r("a"));
    for _ in 0..3 {
        h.outboxes.push(&r("a"), Body::Accepted);
    }
    eventually(|| h.bridge.messages(0).iter().filter_map(seq_of).count() == 3).await;
    h.bridge.hang_up(0);
    eventually(|| h.bridge.session_count() == 2 && !h.bridge.messages(1).is_empty()).await;
    let Some(judge_message::Body::Hello(hello)) = &h.bridge.messages(1)[0].body else {
        panic!("hello first")
    };
    assert_eq!(hello.in_flight[0].last_seq_sent, 3);
    h.bridge.send(
        1,
        welcome(vec![v1::Resume {
            r#ref: pref("a"),
            action: v1::resume::Action::Continue as i32,
            from_seq: 2,
        }]),
    );
    eventually(|| h.bridge.messages(1).iter().filter_map(seq_of).count() == 2).await;
    let replayed: Vec<u32> = h.bridge.messages(1).iter().filter_map(seq_of).collect();
    assert_eq!(replayed, [2, 3]);
}

fn graded() -> Body {
    Body::Final { outcome: judge_grader::judge::Outcome::Graded, log: String::new(), data_version_used: 0 }
}

fn finals(messages: &[v1::JudgeMessage], id: &str) -> Vec<(u32, i32)> {
    messages
        .iter()
        .filter_map(|m| match &m.body {
            Some(judge_message::Body::Final(f))
                if f.r#ref.as_ref().is_some_and(|x| x.submission_id == id) =>
            {
                Some((f.seq, f.outcome))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_lost_session_counts_as_a_reconnect_and_a_stop_does_not() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.hang_up(0);
    eventually(|| h.bridge.session_count() == 2).await;
    assert_eq!(h.metrics.reconnects.get(), 1);
    h.stop.send(true).unwrap();
    h.link.await.unwrap();
    assert_eq!(h.metrics.reconnects.get(), 1);
}

#[tokio::test]
async fn a_dropped_ref_ends_with_one_final_aborted_and_leaves_no_outbox() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.outboxes.open(&r("done"));
    h.outboxes.push(&r("done"), Body::Accepted);
    h.outboxes.push(&r("done"), graded());
    h.outboxes.open(&r("live"));
    h.outboxes.push(&r("live"), Body::Accepted);
    h.bridge.hang_up(0);
    eventually(|| h.bridge.session_count() == 2).await;
    h.bridge.send(1, welcome(vec![]));
    eventually(|| h.pool.events.lock().unwrap().contains(&"abort live".to_string())).await;
    // The live run's worker reports once more, then finishes: only its Final goes out, as ABORTED.
    h.outboxes.push(&r("live"), Body::Compiled { log: String::new() });
    h.outboxes.push(&r("live"), graded());
    eventually(|| h.outboxes.refs().is_empty()).await;
    let sent = h.bridge.messages(1);
    assert_eq!(finals(&sent, "done"), [(3, v1::Outcome::Aborted as i32)]);
    assert_eq!(finals(&sent, "live"), [(2, v1::Outcome::Aborted as i32)]);
    assert_eq!(sent.iter().filter_map(seq_of).count(), 2, "nothing but the two Finals");
}

#[tokio::test]
async fn welcome_limits_lower_the_batch_and_the_log_clip() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    let limits = Some(v1::Limits { max_cases_per_message: 8, max_log_bytes: 5, ..Default::default() });
    h.bridge.send(
        0,
        BridgeMessage {
            body: Some(bridge_message::Body::Welcome(v1::Welcome {
                session_id: "s".into(),
                limits,
                ..Default::default()
            })),
        },
    );
    eventually(|| h.outboxes.limits().batch_cases() == 8).await;
    h.outboxes.open(&r("a"));
    h.outboxes.push(&r("a"), Body::Compiled { log: "0123456789".into() });
    eventually(|| {
        h.bridge
            .messages(0)
            .iter()
            .any(|m| matches!(&m.body, Some(judge_message::Body::Compiled(c)) if c.log == "01234"))
    })
    .await;
}

#[tokio::test]
async fn a_first_reply_that_is_not_welcome_reconnects() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 1 })) });
    eventually(|| h.bridge.session_count() == 2).await;
}

fn drainings(messages: &[v1::JudgeMessage]) -> usize {
    messages.iter().filter(|m| matches!(m.body, Some(judge_message::Body::Draining(_)))).count()
}

#[tokio::test]
async fn draining_is_announced_once_per_session_and_again_after_a_reconnect() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.drain.send(true).unwrap();
    eventually(|| drainings(&h.bridge.messages(0)) == 1).await;
    h.drain.send(true).unwrap();
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 7 })) });
    eventually(|| h.bridge.messages(0).iter().any(|m| matches!(&m.body, Some(judge_message::Body::Pong(_)))))
        .await;
    assert_eq!(drainings(&h.bridge.messages(0)), 1, "Draining goes once");
    h.bridge.hang_up(0);
    eventually(|| h.bridge.session_count() == 2).await;
    h.bridge.send(1, welcome(vec![]));
    eventually(|| drainings(&h.bridge.messages(1)) == 1).await;
}

#[tokio::test]
async fn stop_ends_a_live_session() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 1 })) });
    eventually(|| h.bridge.messages(0).iter().any(|m| matches!(&m.body, Some(judge_message::Body::Pong(_)))))
        .await;
    h.stop.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), h.link).await.expect("link stopped").unwrap();
    assert_eq!(h.bridge.session_count(), 1, "no reconnect after stop");
}

/// A bridge that reads our end but never ends the session: the link gives up after `CLOSE`. Time is paused once
/// our end has reached the bridge, so the 15 s pass at once.
#[tokio::test]
async fn stop_gives_up_on_a_bridge_that_never_ends_the_session_after_close() {
    let h = harness(false).await;
    h.bridge.hold_open.store(true, Ordering::SeqCst);
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 1 })) });
    eventually(|| h.bridge.messages(0).iter().any(|m| matches!(&m.body, Some(judge_message::Body::Pong(_)))))
        .await;
    let stopped_at = tokio::time::Instant::now();
    h.stop.send(true).unwrap();
    eventually(|| h.bridge.ended.lock().unwrap().contains(&0)).await;
    tokio::time::pause();
    h.link.await.unwrap();
    let waited = stopped_at.elapsed();
    assert!(waited >= CLOSE, "the link waited for the bridge: {waited:?}");
    // The idle deadline (60 s) would end it later; 5 s covers the real time before the pause.
    assert!(
        waited < CLOSE + Duration::from_secs(5),
        "the CLOSE deadline ended it, not the idle one: {waited:?}"
    );
    assert_eq!(h.bridge.session_count(), 1, "no reconnect after stop");
}

/// Welcomes session 0 and waits for a Pong: the session is live and idle.
async fn live_session(h: &Harness) {
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 1 })) });
    eventually(|| h.bridge.messages(0).iter().any(|m| matches!(&m.body, Some(judge_message::Body::Pong(_)))))
        .await;
}

/// A bridge that stops reading: the session blocks in a send on its full queue, where it does not see the stop.
/// The link still ends `CLOSE` after the stop. The outbox is far more than HTTP/2 and the queue can hold.
#[tokio::test]
async fn stop_ends_a_session_blocked_on_a_bridge_that_stopped_reading() {
    let h = harness(false).await;
    h.bridge.deaf.store(true, Ordering::SeqCst);
    eventually(|| h.bridge.session_count() == 1).await;
    let log = "x".repeat(64 << 10);
    for i in 0..512 {
        let id = r(&format!("big{i}"));
        h.outboxes.open(&id);
        let body = Body::Final {
            outcome: judge_grader::judge::Outcome::Graded,
            log: log.clone(),
            data_version_used: 0,
        };
        h.outboxes.push(&id, body);
    }
    h.bridge.send(0, welcome(vec![]));
    eventually(|| h.connection.try_read().is_ok_and(|c| c.is_some())).await;
    tokio::time::pause();
    let stopped_at = tokio::time::Instant::now();
    h.stop.send(true).unwrap();
    // Well under the HTTP/2 keepalive timeout (10 + 20 s), which would also end the session.
    let ended = tokio::time::timeout(CLOSE + Duration::from_secs(1), h.link).await;
    ended.expect("the link ended within CLOSE of the stop").unwrap();
    assert!(stopped_at.elapsed() >= CLOSE, "the session was blocked until the bound");
}

fn assign_message(id: &str) -> BridgeMessage {
    BridgeMessage {
        body: Some(bridge_message::Body::Assign(v1::Assign {
            r#ref: pref(id),
            problem_code: "p".into(),
            data_version: 1,
            language_key: "PY3".into(),
            source: b"print(1)".to_vec(),
            time_limit_s: 1.0,
            memory_limit_kib: 262_144,
            ..Default::default()
        })),
    }
}

/// After stop the session takes no new work: its result could never be sent. A Welcome that arrives with the stop
/// is the same case, as the session sees the stop before its first bridge message.
#[tokio::test]
async fn after_stop_the_session_starts_no_run_and_no_generation() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    live_session(&h).await;
    h.bridge.send(0, assign_message("late"));
    h.bridge.send(0, generate_message("g-late"));
    // Still handled after stop: its event shows that the two messages before it were read.
    h.bridge.send(0, abort_message("marker"));
    h.stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), h.link).await.expect("link stopped").unwrap();
    assert_eq!(*h.pool.events.lock().unwrap(), ["abort marker", "cancel all generations"]);
}

/// Issue #94: drain and stop at once on an idle session; Draining still reaches the bridge before our end.
#[tokio::test]
async fn drain_then_stop_on_an_idle_session_sends_draining_before_our_end() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    live_session(&h).await;
    h.drain.send(true).unwrap();
    h.stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), h.link).await.expect("link stopped").unwrap();
    assert_eq!(drainings(&h.bridge.messages(0)), 1);
    assert!(h.bridge.ended.lock().unwrap().contains(&0), "the bridge saw our end");
}

fn order_of(messages: &[v1::JudgeMessage]) -> Vec<&'static str> {
    messages
        .iter()
        .filter_map(|m| match m.body {
            Some(judge_message::Body::Draining(_)) => Some("draining"),
            Some(judge_message::Body::Final(_)) => Some("final"),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn draining_goes_before_a_final_that_became_ready_with_it() {
    // Several sessions: without `biased` the select picks a ready branch at random.
    for _ in 0..8 {
        let h = harness(false).await;
        eventually(|| h.bridge.session_count() == 1).await;
        h.bridge.send(0, welcome(vec![]));
        h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 1 })) });
        eventually(|| {
            h.bridge.messages(0).iter().any(|m| matches!(m.body, Some(judge_message::Body::Pong(_))))
        })
        .await;
        // No await between the two: the link sees both ready at its next poll.
        h.outboxes.open(&r("f"));
        h.drain.send(true).unwrap();
        h.outboxes.push(&r("f"), graded());
        eventually(|| order_of(&h.bridge.messages(0)).len() == 2).await;
        assert_eq!(order_of(&h.bridge.messages(0)), ["draining", "final"]);
        h.stop.send(true).unwrap();
    }
}

#[tokio::test]
async fn a_drain_begun_while_disconnected_is_announced_before_the_replay() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.outboxes.open(&r("f"));
    h.outboxes.push(&r("f"), graded());
    h.drain.send(true).unwrap();
    h.bridge.send(0, welcome(vec![]));
    eventually(|| order_of(&h.bridge.messages(0)).len() == 2).await;
    assert_eq!(order_of(&h.bridge.messages(0)), ["draining", "final"]);
}

#[tokio::test]
async fn an_unknown_bridge_message_is_ignored() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, BridgeMessage { body: None });
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::Ping(v1::Ping { nonce: 5 })) });
    let pong = |m: &v1::JudgeMessage| matches!(&m.body, Some(judge_message::Body::Pong(p)) if p.nonce == 5);
    eventually(|| h.bridge.messages(0).iter().any(pong)).await;
    assert_eq!(h.bridge.session_count(), 1, "the session survived");
}

fn generate_message(id: &str) -> BridgeMessage {
    BridgeMessage {
        body: Some(bridge_message::Body::Generate(v1::GenerateTests {
            generation_id: id.into(),
            bundle_size: 10,
            deadline_s: 60,
            ..Default::default()
        })),
    }
}

#[tokio::test]
async fn a_generation_goes_to_the_pool_with_its_session_and_a_cancel_follows() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, generate_message("g1"));
    let cancel = v1::CancelGeneration { generation_id: "g1".into() };
    h.bridge.send(0, BridgeMessage { body: Some(bridge_message::Body::CancelGeneration(cancel)) });
    eventually(|| h.pool.events.lock().unwrap().len() == 2).await;
    assert_eq!(*h.pool.events.lock().unwrap(), ["generate g1 in s", "cancel g1"]);
}

#[tokio::test]
async fn a_generation_without_a_free_slot_is_answered_slots_full_and_the_session_end_cancels_generations() {
    let h = harness(true).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    h.bridge.send(0, generate_message("g2"));
    eventually(|| {
        h.bridge.messages(0).iter().any(|m| match &m.body {
            Some(judge_message::Body::Error(e)) => {
                e.code == v1::ErrorCode::SlotsFull as i32 && e.r#ref.is_none() && e.message.contains("g2")
            }
            _ => false,
        })
    })
    .await;
    eventually(|| {
        h.bridge.messages(0).iter().any(|m| match &m.body {
            Some(judge_message::Body::GenerationDone(done)) => {
                let failure = done.failure.clone().unwrap_or_default();
                done.generation_id == "g2" && !done.ok && failure.detail == "no free slot"
            }
            _ => false,
        })
    })
    .await;
    h.bridge.hang_up(0);
    eventually(|| h.pool.events.lock().unwrap().iter().any(|e| e == "cancel all generations")).await;
}

fn abort_message(id: &str) -> BridgeMessage {
    BridgeMessage { body: Some(bridge_message::Body::Abort(v1::Abort { r#ref: pref(id) })) }
}

/// A run graded before the bridge's Abort for it arrived (rejudge void, accept timeout, stale write): the
/// bridge treats its `Final{GRADED}` as a winding Final and never acks it (judge-session.ts onFinal).
async fn finished_then_aborted(h: &Harness, id: &str) {
    h.outboxes.open(&r(id));
    h.outboxes.push(&r(id), Body::Accepted);
    h.outboxes.push(&r(id), graded());
    eventually(|| finals(&h.bridge.messages(0), id).len() == 1).await;
    h.bridge.send(0, abort_message(id));
    eventually(|| h.pool.events.lock().unwrap().contains(&format!("abort {id}"))).await;
}

/// DW-3: the Final went out and the bridge let the run go; its outbox must not outlive that.
#[tokio::test]
async fn a_final_the_bridge_aborted_after_it_was_sent_leaves_no_outbox() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    finished_then_aborted(&h, "g").await;
    eventually(|| h.outboxes.refs().is_empty()).await;
}

/// DW-3: the leaked outbox is listed in the next Hello next to the live runs: more runs than slots, which the
/// bridge refuses (messages.ts checkHelloBounds), on every reconnect.
#[tokio::test]
async fn the_hello_after_such_a_final_lists_no_more_runs_than_slots() {
    let h = harness(false).await;
    eventually(|| h.bridge.session_count() == 1).await;
    h.bridge.send(0, welcome(vec![]));
    finished_then_aborted(&h, "g").await;
    for live in ["a", "b"] {
        h.outboxes.open(&r(live));
        h.outboxes.push(&r(live), Body::Accepted);
    }
    eventually(|| h.bridge.messages(0).iter().filter_map(seq_of).count() == 4).await;
    h.bridge.hang_up(0);
    eventually(|| h.bridge.session_count() == 2 && !h.bridge.messages(1).is_empty()).await;
    let Some(judge_message::Body::Hello(hello)) = &h.bridge.messages(1)[0].body else {
        panic!("hello first")
    };
    assert!(
        hello.in_flight.len() <= hello.slots as usize,
        "Hello lists {} runs for {} slots",
        hello.in_flight.len(),
        hello.slots
    );
}
