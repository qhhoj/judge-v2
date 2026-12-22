//! Jury files carried out of the helper box: a checker run resets the box, so whatever the jury wrote for it
//! (`tout`) is copied to scratch first.

use crate::error::GradeError;
use judge_sandbox::IsolateBox;
use std::path::Path;

/// Copies the regular box file `name` to `into`. `Ok(false)` when the jury left none; the caller decides what
/// that means.
pub fn save_box_file(helper: &IsolateBox, name: &str, into: &Path) -> Result<bool, GradeError> {
    let Some(mut file) = helper.open_output_if_left(name)? else { return Ok(false) };
    std::io::copy(&mut file, &mut std::fs::File::create(into)?)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::fake_isolate::fake_box;

    #[test]
    fn a_file_the_jury_did_not_leave_is_absent_and_an_unreadable_box_is_a_sandbox_failure() {
        let dir = tempfile::tempdir().unwrap();
        let helper = fake_box(dir.path(), 8);
        let into = dir.path().join("copy");
        assert_eq!(save_box_file(&helper, "tout", &into), Ok(false));
        std::os::unix::fs::symlink("/etc/hostname", helper.dir().join("tout")).unwrap();
        assert_eq!(save_box_file(&helper, "tout", &into), Ok(false), "a link");
        std::fs::remove_dir_all(helper.dir()).unwrap();
        assert!(matches!(save_box_file(&helper, "tout", &into), Err(GradeError::Sandbox(_))));
    }
}
