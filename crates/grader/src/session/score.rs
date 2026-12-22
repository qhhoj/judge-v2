//! Score sources: how a finished manager's run becomes a check outcome. `testlib_score`: testlib exit code plus
//! the message in its result file, as for interactors today. The problem checker and the plain manager exit join with split
//! signature and Communication.

use crate::checkers::CheckOutcome;
use crate::checkers::custom::PartialScale;
use crate::checkers::report_window::Report;
use crate::checkers::testlib::{self, Ended};
use crate::error::GradeError;
use judge_sandbox::IsolateBox;

/// Where a manager's stderr (the testlib message) is captured in the helper box.
pub const MANAGER_STDERR: &str = ".stderr";

pub fn testlib_score(
    helper: &IsolateBox,
    stderr: &Report,
    code: Option<i32>,
    scale: PartialScale,
) -> Result<CheckOutcome, GradeError> {
    let as_interactor = |error| match error {
        GradeError::Checker(message) => GradeError::Checker(format!("interactor: {message}")),
        other => other,
    };
    let message = testlib::read_result(helper).map_err(as_interactor)?;
    testlib::interpret(&Ended { code, stderr, message: &message }, scale).map_err(|e| as_interactor(e.into()))
}
