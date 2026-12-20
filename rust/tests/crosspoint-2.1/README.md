# CrossPoint 2.1 reading logs

This folder holds `/.crosspoint/reading_sessions.jsonl` logs for the
CrossPoint history import. `genuine-1.jsonl` and `genuine-2.jsonl` were
written by the official CrossPoint 2.1.0 release (commit `67cd59b8ee37`, X3
app image SHA-256 `84a98c7ec30b6577f15c9fa8dd83304b46952bff47e941ff794d428dc3021cb0`)
on a Virtual X3 reading `tests/fixtures/the-small-lantern.epub`, one session on each of two
days; the second log appends to the first. The rest are synthetic edge cases
built from those lines and the release's source: torn, overlong, malformed,
out-of-range, future and reordered lines. `crosspoint_import_tests.rs` pins
what Newt counts from each one.
