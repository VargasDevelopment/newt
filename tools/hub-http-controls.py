#!/usr/bin/env python3
"""Private Hub pass test: the real hub_http.rs under its host tests, then each
control with one check removed, which must fail the named test. Run this
command under the build lock."""
import argparse
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
CORE = ROOT / "rust/core/src"
SOURCE = CORE / "hub_http.rs"
TEST = ROOT / "rust/core/tests/hub_http.rs"
RUSTC = ROOT / ".toolchain/rust/toolchain/bin/rustc"
(CIVIL,) = re.findall(
    r"^pub\(crate\) (?:const )?fn days_from_civil\b.*?^}", (CORE / "stats_clock.rs").read_text(), re.M | re.S
)
(CLOCK_TIME,) = re.findall(
    r"^#\[derive[^\n]+\]\npub struct ClockTime\b.*?^}", (CORE / "time_zone.rs").read_text(), re.M | re.S
)
(FROM_MINUTES,) = re.findall(
    r"^pub\(crate\) fn civil_from_minutes\b.*?^}", (CORE / "time_zone.rs").read_text(), re.M | re.S
)
DATE_OK = "valid_date_is_captured_with_head_arrival_time_and_latest_valid_wins"
DATE_BAD = "malformed_truncated_duplicate_or_incomplete_dates_are_ignored"

ONE, KEPT = "one_connection_carries_every_request", "a_connection_is_kept_only_after_a_well_framed_reply"
PARTIAL, BETWEEN = "a_partial_reply_is_neither_used_nor_continued", "a_close_or_early_bytes_between_requests_end_the_pass"
UNKNOWN, REFUSED = "a_request_whose_outcome_is_unknown_is_not_sent_again", "a_refused_endpoint_gets_no_byte_and_ends_the_pass"
TRICKLE, STALL = "a_trickle_cannot_extend_the_deadline", "a_stalled_handshake_or_write_ends_at_the_deadline"
CROSSED, PATH = "a_deadline_between_requests_sends_nothing_more", "only_a_plain_path_is_sent"
HANDSHAKE, DROPPED = "a_handshake_that_ends_at_the_deadline_sends_nothing", "dropping_the_pass_closes_its_connection"
NO_HUB = "no_hub_is_one_attempt"
BUSY, COUNT = "a_busy_connection_is_offered_the_same_bytes_again", "a_count_the_connection_cannot_mean_ends_the_pass"
TLS, SWEPT = "a_refused_tls_is_not_a_missing_hub", "past_the_deadline_a_lost_connection_is_the_deadline"
PACED = "a_long_body_leaves_one_record_at_a_time"

# Remove one check; the named test must fail.
CONTROLS = [
    ("self.post_inner(path, body, reply, true)", "self.post_inner(path, body, reply, false)", "response_call_exposes_complete_refusal_bodies"),
    ("&& !read_refusal", "&& true", "response_call_exposes_complete_refusal_bodies"),

    ("if !self.open { self.connect()?; }\n        else if", "self.wire.close(); self.connect()?;\n        if", ONE),
    ("if !keep { self.end(Failure::Closed); }", "", KEPT),
    ("                self.end(match failure", "                let _ = (match failure", PARTIAL),
    ("        self.ended = Some(failure);\n        self.wire.close();", "        self.wire.close(); let _ = failure;", NO_HUB),
    ("        self.ended = Some(failure);\n        self.wire.close();", "        self.ended = Some(failure);", PARTIAL),
    # A reconnect.
    ("        self.ended = Some(failure);\n        self.wire.close();", "        self.open = false; let _ = failure;\n        self.wire.close();", REFUSED),
    ("else if !self.wire.quiet() { return Err(Failure::Closed); }", "", BETWEEN),
    ("self.send(path, body)?;\n        self.reply(reply, read_refusal)",
     "self.send(path, body)?;\n        self.reply(reply, read_refusal).or_else(|failure| {\n            if failure != Failure::Transport { return Err(failure); }\n"
     "            self.wire.close(); self.connect()?; self.send(path, body)?; self.reply(reply, read_refusal)\n        })", UNKNOWN),
    ("if !self.wire.verified() { return Err(Failure::Unverified); }", "", REFUSED),
    ("    fn drop(&mut self) { self.wire.close(); }", "    fn drop(&mut self) {}", DROPPED),
    ("            let left = self.time()?;\n            match step", "            let left = self.wire.left().max(1);\n            match step", TRICKLE),
    ("self.wire.wait(want, left);", "self.wire.wait(want, left + 1);", STALL),
    ("        self.time()?;\n        self.requests += 1;", "        self.requests += 1;", HANDSHAKE),
    ("if !path_fits(path) { return Err(Failure::Url); }", "", PATH),
    ("head.keep && extra.len() <= length", "head.keep", KEPT),
    ("Ok((head.status, length, head.keep &&", "Ok((head.status, length, true ||", KEPT),
    ("if head.status != 200 && !read_refusal => return Ok((head.status, 0, false))", "if head.status != 200 && !read_refusal => return Ok((head.status, 0, true))", KEPT),
    ("reply.get_mut(..length).ok_or(Failure::Oversize)?", "reply.get_mut(..length.min(16)).ok_or(Failure::Oversize)?", KEPT),
    ("None => return Err(Failure::Transport),\n        };", "None => 0,\n        };", KEPT),
    ("if long || self.length.is_some() { return None; }", "if long { return None; }", KEPT),
    ("b.is_ascii_digit().then(|| sum * 10 + usize::from(b - b'0'))", "Some(if b.is_ascii_digit() { sum * 10 + usize::from(b - b'0') } else { sum })", KEPT),
    ('if name.eq_ignore_ascii_case(b"transfer-encoding") { return None; }', "", KEPT),
    ("if name.is_empty() { return None; }", "", KEPT),
    ("if !self.named { return None; }", "", KEPT),
    ("if byte != b':' && !token(byte) { return None; }", "", KEPT),
    ("(self.size, self.named) = (0, false);", "self.size = 0;", KEPT),
    ("self.time()?;\n        self.requests += 1;", "if self.requests == 0 { self.time()?; }\n        self.requests += 1;", CROSSED),
    ("let part = &bytes[..bytes.len().min(MAX_WRITE)];\n            let wrote = self.run(|wire, _| wire.write(part))?;",
     "let mut sent = 0;\n            let part = &bytes[..bytes.len().min(MAX_WRITE)];\n"
     "            let wrote = self.run(|wire, _| { sent += 1; wire.write(&part[(sent - 1).min(part.len() - 1)..]) })?;", BUSY),
    ("            self.wire.pace(left);\n", "", PACED),
    ("for part in rest.chunks(MAX_WRITE) {", "for part in [rest].into_iter().filter(|rest| !rest.is_empty()) {", PACED),
    ("bytes = &bytes[wrote..];", "bytes = &bytes[part.len()..]; let _ = wrote;", BUSY),
    ("if wrote == 0 || wrote > part.len() { return Err(Failure::Transport); }", "if wrote > part.len() { return Err(Failure::Transport); }", COUNT),
    ("if wrote == 0 || wrote > part.len() { return Err(Failure::Transport); }", "if wrote == 0 { return Err(Failure::Transport); }\n            let wrote = wrote.min(part.len());", COUNT),
    ("            got if got > bytes.len() => Err(Failure::Transport),\n", "", COUNT),
    ("Step::Unverified => return Err(Failure::Unverified),", "Step::Unverified => return Err(Failure::Transport),", TLS),
    ("if lost && self.wire.left() == 0", "if false && lost", SWEPT),
    ("Failure::Connect | Failure::Closed | Failure::Transport);", "Failure::Closed | Failure::Transport);", SWEPT),
    ("Failure::Connect | Failure::Closed | Failure::Transport);", "Failure::Connect | Failure::Transport);", SWEPT),
    ("Failure::Connect | Failure::Closed | Failure::Transport);", "Failure::Connect | Failure::Closed);", SWEPT),
    ("Failure::Connect | Failure::Closed | Failure::Transport);", "Failure::Connect | Failure::Closed | Failure::Unverified | Failure::Transport);", SWEPT),
    ("            _ => return None,\n        }\n        Some(())", "            _ => {}\n        }\n        Some(())", KEPT),
    ('line.strip_prefix(b"HTTP/1.1 ")?', 'line.get(9..)?', KEPT),
    ("(200..600).contains(code)", "(100..600).contains(code)", KEPT),
    ("if self.total > MAX_HEAD { return None; }", "", KEPT),
    ("else { return Some(()) };\n        let (name", "else { return None };\n        let (name", KEPT),
    ("long || !value.eq_ignore_ascii_case", "long || value.eq_ignore_ascii_case", KEPT),
    ("let parsed = if long { 0 } else { parse_http_date_bytes(value) };", "let parsed = parse_http_date_bytes(value);", DATE_BAD),
    ("self.date = if self.date_seen { 0 } else { parsed };", "self.date = parsed;", DATE_BAD),
    ("if head.date != 0 {\n            self.network_time = NetworkTime { seconds: head.date, at_ms: arrived };\n        }", "", DATE_OK),
    ("        let extra = &chunk[start..end];",
     "        if head.date != 0 { self.network_time = NetworkTime { seconds: head.date, at_ms: arrived }; }\n        let extra = &chunk[start..end];", DATE_BAD),
    ("                if head.date != prev_date && head.date != 0 {\n                    arrived = self.wire.now();\n                }",
     "                let _ = prev_date;", DATE_OK),
]


def build_and_run(directory, source):
    (directory / "hub_http.rs").write_text(source)
    (directory / "lib.rs").write_text(f"""#![no_std]
pub mod hub_http;
#[path = "{CORE}/network_clock.rs"] pub mod network_clock;
mod stats_clock {{ {CIVIL} }}
pub mod time_zone {{ {CLOCK_TIME}\n{FROM_MINUTES} }}
""")
    common = [RUSTC, "--edition=2024", "-Adead_code", "-Aunused"]
    subprocess.run([*common, "--crate-name=newt_core", "--crate-type=rlib", directory / "lib.rs", "--out-dir", directory], check=True)
    subprocess.run([*common, "--test", "--cfg", 'feature="hub"', "--extern", f"newt_core={directory}/libnewt_core.rlib",
                    TEST, "-o", directory / "test"], check=True)
    try:
        return subprocess.run([directory / "test"], capture_output=True, text=True, timeout=20)
    except subprocess.TimeoutExpired as hung:
        # A test that never ends was still running when the others finished.
        done = set(re.findall(r"^test (\S+) \.\.\. ", (hung.stdout or b"").decode(), re.M))
        missing = set(re.findall(r"#\[test\]\nfn (\w+)", TEST.read_text())) - done
        return subprocess.CompletedProcess(hung.cmd, 1, "".join(f"test {name} ... FAILED\n" for name in missing), "")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    good = SOURCE.read_text()
    with tempfile.TemporaryDirectory(prefix="hub-http-controls-", dir=args.scratch_root) as name:
        directory = Path(name)
        result = build_and_run(directory, good)
        assert result.returncode == 0, result.stdout + result.stderr
        print("PASS Hub pass:", re.search(r"(\d+) passed", result.stdout)[0])
        for before, after, case in CONTROLS:
            assert good.count(before) == 1, f"control text moved: {before}"
            result = build_and_run(directory, good.replace(before, after))
            failed = re.findall(r"^test (\S+) \.\.\. FAILED", result.stdout, re.M)
            assert case in failed, (before, failed, result.stdout, result.stderr)
            print(f"PASS control {(after.strip() or 'without ' + before.strip())[:70]!r}: fails {case}")


if __name__ == "__main__":
    main()
