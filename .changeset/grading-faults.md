---
default: patch
---

Grading faults end the right way:

- Partial credit from an interactor stands when the solution then fails on its closed pipe.
- A run is tried again when the host cannot read a file of the box, or when an upload replaces a file while it is read.
- A cached package is no longer handed out while its files are being deleted.
- The log names the cause of a run that could not be judged. `run` and `selftest` print it.
