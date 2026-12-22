//! Interactive problems: two isolate runs joined by two pipes (docs/grading.md#checkers).
//!
//! The solution runs in its box and the interactor, which is problem-author code, in the helper box.
//! The daemon only creates the pipes and hands one end of each to a child as its stdio; it never reads or
//! writes them (it only drains a kept stderr of the solution, `session::run::ChannelPlan::StdioPipes`). The parent's copies are closed as soon as both children are spawned, so a side that exits
//! gives the other EOF. A pair that blocks on each other is ended by the sandbox wall-time limits; a host
//! deadline on top of that kills both isolate processes if a limit does not fire.
//!
//! Built on `crate::session`: this module only says how an interactive pair is laid out and how its testlib
//! rules compose.

use crate::checkers::CheckOutcome;
use crate::checkers::custom::{PartialPoints, PartialScale, checker_limits, finished_code, helper_argv};
use crate::checkers::report_window::{End, REPORT_WINDOW, read_report};
use crate::checkers::testlib;
use crate::error::GradeError;
use crate::languages::{Placeholders, expand};
use crate::program::Program;
use crate::run_case::{
    Runnable, STDERR_KEEP, contestant_dirs, contestant_room, keeps_stderr, refine, reported_memory,
    solution_limits,
};
use crate::session::files::save_box_file;
use crate::session::run::{
    ChannelPlan, MemberSpec, host_deadline, ignoring_sigpipe, spawn_session, wait_all,
};
use crate::session::score::{MANAGER_STDERR, testlib_score};
use crate::session::verdict::{MemberRun, interactor_failed, solution_wins, stalled_by_jury};
use judge_sandbox::classify::{OutputUse, RunVerdict, classify};
use judge_sandbox::drain::Drained;
use judge_sandbox::error::SandboxError;
use judge_sandbox::meta::MemoryCount;
use judge_sandbox::spec::{Limits, RunSpec, Stdio};
use judge_sandbox::{IsolateBox, Room};
use std::path::Path;

pub use crate::session::Boxes;

/// stdout of the solution is a pipe, not a file, so this only sizes `--fsize` for its other files.
const SOLUTION_FILE_CAP: u64 = 64 << 20;
/// testlib's `tout`: what the interactor wrote for the checker (Polygon's interactive checker reads it as the
/// contestant's output).
const TOUT: &str = "tout";

pub struct Interaction<'a> {
    pub solution: &'a Runnable<'a>,
    pub interactor: &'a Program,
    pub input: &'a Path,
    pub answer: &'a Path,
    /// What the case is worth: testlib's `points N` is N points of it, as for checkers.
    pub points: f64,
    /// Whether `points N` is N percent of the case instead.
    pub partial: PartialPoints,
}

#[derive(Debug)]
pub struct Interactive {
    pub verdict: RunVerdict,
    pub time_s: f64,
    /// The interactor's own CPU seconds.
    pub jury_time_s: f64,
    pub memory_kib: u64,
    /// `None` when the solution's own verdict wins.
    pub check: Option<CheckOutcome>,
}

/// Wall = solution wall + 2 s, CPU = max(10 s, 2 x TL), 1 GiB, one process.
pub fn interactor_limits(solution: &Limits) -> Limits {
    let mut limits = checker_limits(solution.time_s);
    limits.wall_s = solution.wall_s + 2.0;
    limits
}

fn solution_spec(x: &Interaction) -> RunSpec {
    let (program, limits) = (x.solution.program, x.solution.limits);
    // A kept stderr is drained (`session::run::ChannelPlan::StdioPipes`)
    let stderr = (!keeps_stderr(program)).then(|| "/dev/null".to_string());
    RunSpec {
        argv: expand(&program.run, &Placeholders { memory_kib: limits.memory_kib, class: None }),
        limits: solution_limits(x.solution, SOLUTION_FILE_CAP),
        stdio: Stdio { stdin: None, stdout: None, stderr },
        env: program.env.clone(),
        dirs: contestant_dirs(program),
        preload: program.preload.clone(),
        inherit_fds: false,
    }
}

fn interactor_spec(x: &Interaction, solution: &Limits) -> RunSpec {
    let mut limits = interactor_limits(solution);
    limits.processes = x.interactor.processes.max(1);
    let mut argv = ignoring_sigpipe(helper_argv(x.interactor, &limits));
    argv.extend(["input", TOUT, "answer", testlib::RESULT_FILE].map(String::from));
    RunSpec {
        argv,
        limits,
        stdio: Stdio { stdin: None, stdout: None, stderr: Some(MANAGER_STDERR.into()) },
        env: x.interactor.env.clone(),
        dirs: x.interactor.dirs.clone(),
        preload: x.interactor.preload.clone(),
        inherit_fds: false,
    }
}

fn prepare(boxes: &mut Boxes, x: &Interaction) -> Result<(), GradeError> {
    let limits = solution_limits(x.solution, SOLUTION_FILE_CAP);
    boxes.solution.reset_for_contestant(contestant_room(x.solution.program, Room::default(), &limits)?)?;
    boxes.solution.put_tree(&x.solution.program.dir)?;
    let room = Room::for_files(&[&x.interactor.dir, x.input, x.answer])?.plus_file(REPORT_WINDOW);
    boxes.helper.reset_with_room(room)?;
    boxes.helper.put_tree(&x.interactor.dir)?;
    boxes.helper.put("input", x.input, false)?;
    boxes.helper.put("answer", x.answer, false)?;
    testlib::create_result_file(boxes.helper)
}

pub fn interact(mut boxes: Boxes, x: &Interaction) -> Result<Interactive, GradeError> {
    prepare(&mut boxes, x)?;
    let solution = solution_spec(x);
    let interactor = interactor_spec(x, &solution.limits);
    let manager = MemberSpec { sandbox: &*boxes.helper, run: &interactor };
    let contestant = MemberSpec { sandbox: &*boxes.solution, run: &solution };
    let contestant_stderr = keeps_stderr(x.solution.program).then_some(STDERR_KEEP);
    let mut session = spawn_session(&manager, &contestant, ChannelPlan::StdioPipes { contestant_stderr })?;
    wait_all(&mut session, host_deadline(&interactor.limits))?;
    let stderr = session.contestant_stderr()?;
    decide(&boxes, x, &stderr, (&solution.limits, &interactor.limits))
}

/// The solution's stdin, stdout and kept stderr are all pipes: its memory is its cgroup peak.
fn solution_result(
    boxes: &Boxes,
    x: &Interaction,
    stderr: &Drained,
    limits: &Limits,
) -> Result<MemberRun, GradeError> {
    let meta = boxes.solution.read_meta()?;
    let usage = OutputUse { cut: stderr.cut, memory: MemoryCount::CgroupPeak, ..OutputUse::UNMEASURED };
    let verdict = classify(&meta, usage, limits);
    if let RunVerdict::Internal(message) = &verdict {
        return Err(SandboxError::Isolate(message.clone()).into());
    }
    let verdict = refine(verdict, x.solution.program, stderr);
    let memory_kib = reported_memory(&meta, &verdict);
    Ok(MemberRun { verdict, time_s: meta.time_s, memory_kib })
}

/// Copies the interactor's `tout` out of the helper box to `into`, before a checker run resets the box. An
/// interactor that left none is a problem fault (IE), not a sandbox failure to retry.
pub fn save_tout(helper: &IsolateBox, into: &Path) -> Result<(), GradeError> {
    if save_box_file(helper, TOUT, into)? {
        return Ok(());
    }
    Err(GradeError::Checker(format!("the interactor left no `{TOUT}` file for the checker")))
}

fn decide(
    boxes: &Boxes,
    x: &Interaction,
    stderr: &Drained,
    (limits, interactor_limits): (&Limits, &Limits),
) -> Result<Interactive, GradeError> {
    let result = solution_result(boxes, x, stderr, limits)?;
    let interactor = boxes.helper.read_meta()?;
    if stalled_by_jury(&result, interactor.time_s, limits) {
        let used = interactor.time_s;
        return Err(GradeError::Checker(format!(
            "interactor used {used:.1} s of CPU; the solution timed out waiting"
        )));
    }
    let interactor_verdict = classify(&interactor, OutputUse::UNMEASURED, interactor_limits);
    let own = Interactive {
        verdict: result.verdict,
        time_s: result.time_s,
        jury_time_s: interactor.time_s,
        memory_kib: result.memory_kib,
        check: None,
    };
    let report = read_report(boxes.helper, MANAGER_STDERR, End::Tail)?;
    if solution_wins(&own.verdict, &interactor_verdict, &report) && !interactor_failed(&interactor_verdict) {
        return Ok(own);
    }
    let code = finished_code(&interactor_verdict, interactor.exit_code, "interactor")?;
    let scale = PartialScale { mode: x.partial, case_points: x.points };
    let check = testlib_score(boxes.helper, &report, code, scale)?;
    Ok(Interactive { check: Some(check), ..own })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_java_interactor_gets_a_heap_below_its_box_memory() {
        use crate::run_case::CaseLimits;
        let registry =
            crate::languages::LanguageRegistry::from_toml(include_str!("../../../languages.toml")).unwrap();
        let java = registry.get("JAVA8").unwrap();
        let cpp = registry.get("CPP17").unwrap();
        let interactor = crate::compile::program_for(java, Path::new("/i"), b"public class Interactor {}");
        let solution = crate::compile::program_for(cpp, Path::new("/s"), b"");
        let limits = CaseLimits { time_limit_s: 1.0, memory_kib: 262_144, jvm_reserve_kib: 0 };
        let runnable = Runnable { program: &solution, limits: &limits };
        let x = Interaction {
            solution: &runnable,
            interactor: &interactor,
            input: Path::new("/x/input"),
            answer: Path::new("/x/answer"),
            points: 1.0,
            partial: PartialPoints::Absolute,
        };
        let spec = interactor_spec(&x, &solution_limits(&runnable, SOLUTION_FILE_CAP));
        assert!(spec.argv.iter().all(|a| !a.contains('{')), "unexpanded placeholder: {:?}", spec.argv);
        let heap = crate::checkers::testing::heap_kib(&spec.argv);
        assert!(
            heap > 0 && heap < spec.limits.memory_kib,
            "heap {heap} KiB in a {} KiB box",
            spec.limits.memory_kib
        );
    }
}
