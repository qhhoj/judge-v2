---
default: minor
---

Split signature grading is removed, and the judge no longer advertises `signature.split`. An init.yml that sets `signature_grader.split` or `signature_grader.cores` is refused as unsupported; one-process signature problems are graded as before.
