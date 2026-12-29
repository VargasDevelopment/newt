# SPDX-License-Identifier: MIT
"""Loopback checks for Sync return faults and setup refusal copy."""
from contextlib import contextmanager
import hashlib
from pathlib import Path
import re
import shutil
import socket
import socketserver
import sqlite3
import ssl
from threading import Event, Thread

from hub_loopback_fixture import HOST, JOIN, SETUP, local_hub, read_http_request, read_http_response, request_boot, stats_id
import page_turn_fixtures
import preview_driver
import rust_preview

CHALLENGE = "/v1/challenge"
ROSTER = "/v1/roster/read"
READ = "/v1/record/read"
CAS = "/v1/record/cas"
REFUSED = "Newt Hub refused Sync. Your place is still here. If this Newt was removed, choose Forget Sync on this Newt in Settings, Sync, then Add this Newt."
UNREACHABLE = "Sync didn't finish. Couldn't reach Newt Hub."
UNCONFIRMED = "Sync couldn't be confirmed. Try again."
STOPPED = "Sync stopped."
SENT = "Your reading is synced."
NEED_FILE = "Copy a new Sync file from Newt Hub to the card."
PAGE = re.compile(r"Reader page: (spine=\d+ page=\d+ count=\d+ character=\d+)")
BOOK = re.compile(r"DIAG .* reader_open=1 .* current_book=([1-9]\d*)")
CREDENTIALS = ("nvs/newt_hub/key", "nvs/newt_hub/public_id", "card/Newt/State/newt-hub.nhj")
NOTICE = "hub-notice.txt"

# Observe exactly the text the page renderer passes to the canvas.
OBSERVE_NOTICE = (
    "reader-ui/src/notice.rs",
    "    if let Some(line) = line {\n        let card_x",
    """    if let Some(line) = line {
        #[cfg(feature = "hub-demo")]
        if hub_line == Some(line) {
            extern crate std;
            let world = std::env::var_os("NEWT_PREVIEW_DIR").unwrap();
            std::fs::write(std::path::Path::new(&world).join("hub-notice.txt"), line).unwrap();
        }
        let card_x""",
)
OBSERVE_SETUP = (
    "hub_bootstrap.rs", "    paint(ui, frame, message, true);",
    '    { use core::fmt::Write; let _ = writeln!(ui.bus.log, "Fixture setup: {}", '
    'core::str::from_utf8(message.text()).unwrap()); }\n'
    '    paint(ui, frame, message, true);',
)
ERASE = (
    "hub_sync.rs",
    "        http.with_frame(|frame| back(ui, view, frame.as_deref(), sdk, events, result))",
    """        http.with_frame(|mut frame| {
            if result == HubSyncResult::UnknownNewt && let Some(scratch) = frame.as_deref_mut() {
                let _ = state.forget_sync(&mut ui.bus.board, sdk, scratch);
            }
            back(ui, view, frame.as_deref(), sdk, events, result)
        })""",
)
BREAK_RESUME = (
    "reader_image_boot.rs",
    "let power_on = power_on || boot.hub_return;",
    "let power_on = power_on;",
)
OLD_COPY = (
    "reader-ui/src/chrome.rs", REFUSED,
    "Sync stopped. Your Hub doesn't know this Newt. Set up sync again in Settings.",
)


def reply(body=b"", status=200, *, close=False, length=None):
    size = len(body) if length is None else length
    connection = b"Connection: close\r\n" if close else b""
    return f"HTTP/1.1 {status} Test\r\nContent-Length: {size}\r\n".encode() + connection + b"\r\n" + body


@contextmanager
def relay(port, ca, db):
    """Relay good replies from the pinned Hub. One chosen route is faulted."""
    context = ssl.create_default_context(cafile=ca)
    context.maximum_version = ssl.TLSVersion.TLSv1_2
    target, fault, occurrence = None, None, None
    events = []
    injected = Event()

    class Pipe(socketserver.BaseRequestHandler):
        def handle(self):
            self.request.settimeout(5)
            with socket.create_connection(("127.0.0.1", port), timeout=5) as raw:
                with context.wrap_socket(raw, server_hostname=HOST) as upstream:
                    matches = 0
                    while request := read_http_request(self.request):
                        packet, path, _ = request
                        fault_here = None
                        if path == target:
                            matches += 1
                            if occurrence is None or occurrence == matches:
                                fault_here = fault
                                injected.set()
                        events.append((path, fault_here if fault_here is not None else "forward"))
                        if fault_here in ("drop", "timeout"):
                            return
                        if fault_here in (401, 403, 503):
                            self.request.sendall(reply(status=fault_here, close=True))
                            return
                        if fault_here == "oversize":
                            self.request.sendall(reply(length=1_048_576, close=True))
                            return
                        if fault_here == "malformed":
                            payload = reply(b"\xff")
                            if path == CAS:
                                # CAS reconciles any well-framed body by reading
                                # again. Break HTTP framing to exercise rejection.
                                payload = reply(length="invalid", close=True)
                            self.request.sendall(payload)
                            return
                        if fault_here == "expired nonce":
                            with sqlite3.connect(db) as conn:
                                conn.execute("UPDATE challenges SET expires = 1")
                        upstream.sendall(packet)
                        response, status = read_http_response(upstream)
                        events.append((path, status))
                        if fault_here in ("failed receipt", "lost commit reply"):
                            assert status == 200
                            if fault_here == "lost commit reply":
                                return
                            response = reply(b"\xff")
                        if not response:
                            return
                        self.request.sendall(response)

    with socketserver.ThreadingTCPServer(("127.0.0.1", 0), Pipe) as proxy:
        thread = Thread(target=proxy.serve_forever, kwargs={"poll_interval": 0.02})
        thread.start()

        def choose(path, kind, nth=None):
            nonlocal target, fault, occurrence
            target, fault, occurrence = path, kind, nth
            events.clear()
            injected.clear()

        try:
            yield proxy.server_address[1], choose, events, injected
        finally:
            proxy.shutdown()
            thread.join()


def log(world):
    return (world / "serial.log").read_text(errors="replace")


def boot(firmware, world, keys, kind, expected):
    assert rust_preview.boot(firmware, world, keys, kind) == (expected, []), log(world)


def page(world):
    pages = PAGE.findall(log(world))
    books = BOOK.findall(log(world))
    assert pages and books, "return did not reopen the selected page"
    return books[-1], pages[-1]


def snapshot(world, paths):
    return {path: (world / path).read_bytes() if (world / path).exists() else None for path in paths}


def setup_world(firmware, world, port, invite=None):
    preview_driver.world(firmware, world, preview_driver.parse([
        "--update", "check-latest", "--library-fixture", "empty", "--telemetry", "sample",
    ]))
    rust_preview.run(firmware, world, [1, 1, 3, 0])  # Save BenchNet via Settings.
    if invite is not None:
        setup = world / "card/Newt/Sync/newt-sync.txt"
        setup.parent.mkdir(exist_ok=True)
        invite(setup)
    preview_driver.write_conf(world, {
        "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 610_001,
    })

def prepare(firmware, world, port, invite):
    setup_world(firmware, world, port, invite)
    request_boot(world, SETUP)
    boot(firmware, world, (), "software", "restart")
    assert all(snapshot(world, CREDENTIALS).values()), log(world)
    folder = world / "card/Newt/Books"
    folder.mkdir(exist_ok=True)
    first = page_turn_fixtures.build_book("l")
    selected = page_turn_fixtures.build_book("s")
    (folder / "book-l.epub").write_bytes(first)
    (folder / "book-s.epub").write_bytes(selected)
    preview_driver.write_conf(world, {"idle.settle_ms": 2000})
    (world / "retained.bin").unlink(missing_ok=True)
    try:
        rust_preview.run(firmware, world, (
            preview_driver.CONFIRM, preview_driver.RIGHT, preview_driver.CONFIRM,
            preview_driver.RIGHT, preview_driver.RIGHT, preview_driver.WAIT_MINUTE,
        ))
    except RuntimeError as error:
        raise RuntimeError(log(world)[-5000:]) from error
    marker = page(world)
    selected_id = int.from_bytes(hashlib.sha256(selected).digest()[:8], "little")
    assert int(marker[0]) == selected_id, "did not select the second book"
    return marker


def check(firmware, base, world, port, marker, target, fault, events, injected,
          sync, turn, expected_notice, *, nth=None, cold_cut=False):
    shutil.copytree(base, world)
    before = snapshot(world, CREDENTIALS)
    progress = [p.relative_to(world) for p in (world / "card/Newt/State").glob("nb*.nrs")]
    assert len(progress) == 1, progress
    reader_nvs = tuple(sorted((world / "nvs/newt_reader").glob("*")))
    durable = (*progress, "card/Newt/State/newt-resume.nrs",
               *(path.relative_to(world) for path in reader_nvs))
    checkpoint = snapshot(world, durable)
    assert all(checkpoint.values()), "the pre-Sync checkpoint was never saved"
    conf = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1000}
    if fault == "timeout":
        conf["hub.stall"] = target
    elif fault == "dns-fail":
        conf["hub.reply"] = fault
    preview_driver.write_conf(world, conf)
    preview_driver.fresh(world)
    boot(firmware, world, sync, "power-on", "restart")
    assert "Newt restarting into Hub sync" in log(world), "the reader never entered Sync"
    assert snapshot(world, durable) == checkpoint, "Sync changed the pre-Sync checkpoint"

    (world / "serial.log").unlink()
    boot(firmware, world, (), "software", "restart")
    online = log(world)
    assert "Newt Hub boot: status active" in online, online
    assert "Newt Hub sync: Ok(" in online, online
    if target is None:
        assert not events and "Link(Connect)" in online, online
    elif fault == "native 403":
        assert (target, 403) in events and "UnknownNewt" in online, (events, online)
    else:
        assert injected.wait(2) and (target, fault) in events, (target, fault, events, online)
    if fault == "timeout":
        assert "Deadline" in online, online
    if fault == "expired nonce":
        assert (target, 403) in events, events
    if fault == "failed receipt":
        assert (CAS, 200) in events and (READ, 200) in events[events.index((CAS, 200)):], events
    if fault == "lost commit reply":
        assert (CAS, 200) in events, events
    if target == CHALLENGE and nth is not None:
        assert (CAS, 200) in events and events.index((CAS, 200)) < events.index((CHALLENGE, 403)), events
    assert snapshot(world, CREDENTIALS) == before, "Sync changed credentials"
    assert snapshot(world, durable) == checkpoint, "the network boot changed the pre-Sync checkpoint"

    if cold_cut:
        cut = world.with_name(world.name + "-cut")
        shutil.copytree(world, cut)
        (cut / "retained.bin").unlink()
        rust_preview.run(firmware, cut, ())
        assert page(cut) == marker, "power loss before the return boot lost the page"
        assert snapshot(cut, CREDENTIALS) == before, "power loss changed credentials"
        assert snapshot(cut, durable) == checkpoint, "power loss changed the checkpoint"

    (world / "serial.log").unlink()
    boot(firmware, world, (), "software", "idle")
    assert page(world) == marker, "return did not reopen the selected page"
    assert (world / NOTICE).exists(), "return painted no notice"
    notice = (world / NOTICE).read_text()
    assert notice == expected_notice, f"wrong notice: expected {expected_notice!r}, got {notice!r}"
    assert snapshot(world, CREDENTIALS) == before, "return changed credentials"

    (world / "retained.bin").unlink(missing_ok=True)
    _, cold = rust_preview.run(firmware, world, ())
    assert page(world) == marker, "cold boot did not reopen the selected page"
    assert "Newt Hub boot:" not in cold, cold
    assert snapshot(world, CREDENTIALS) == before, "cold boot changed credentials"
    assert snapshot(world, durable) == checkpoint, "return or cold boot changed the pre-Sync checkpoint"

    rust_preview.run(firmware, world, turn)
    turned = page(world)
    assert turned[0] == marker[0] and turned[1] != marker[1], "offline page turn failed"
    assert snapshot(world, progress) != {path: checkpoint[path] for path in progress}, "the new page was not saved"
    (world / "retained.bin").unlink(missing_ok=True)
    rust_preview.run(firmware, world, ())
    assert page(world) == turned, "cold boot did not reopen the new page"
    assert snapshot(world, CREDENTIALS) == before, "offline reading changed credentials"


def run(server: Path, scratch, sync, turn):
    with rust_preview.dependency_control_batch() as build:
        run_matrix(server, scratch, sync, turn, build)


def run_matrix(server, scratch, sync, turn, build):
    observed = build([OBSERVE_SETUP], dependencies=[OBSERVE_NOTICE])
    server_dir = scratch / "server"
    with local_hub(server, server_dir) as (upstream, invite, db):
        with relay(upstream, server_dir / "ca.pem", db) as (port, choose, events, injected):
            base = scratch / "enrolled"
            marker = prepare(observed, base, port, invite)
            directory = stats_id(db)
            setup_refusals(observed, scratch, port, invite, choose, events)
            number = 0

            def case(path, fault, notice, *, firmware=observed, use_port=port, nth=None, cold_cut=False):
                nonlocal number
                number += 1
                choose(path, fault, nth)
                try:
                    check(firmware, base, scratch / str(number), use_port, marker, path, fault,
                          events, injected, sync, turn, notice, nth=nth, cold_cut=cold_cut)
                except AssertionError as error:
                    raise AssertionError(f"{path} {fault}: {error}") from error
                print(f"PASS Hub return: {path or 'connect'} {fault}" +
                      (f" (request {nth})" if nth else ""), flush=True)

            with socket.socket() as refused:
                refused.bind(("127.0.0.1", 0))
                case(None, "dns-fail", UNREACHABLE)
                case(None, "tcp-refuse", UNREACHABLE, use_port=refused.getsockname()[1])
            for path in (CHALLENGE, ROSTER, READ, CAS):
                for fault in ("drop", "timeout", 503, 401, 403, "malformed", "oversize"):
                    notice = UNCONFIRMED
                    if path == CHALLENGE and fault == 403:
                        notice = REFUSED
                    elif path != CAS and fault == "malformed":
                        notice = STOPPED
                    case(path, fault, notice, cold_cut=notice == REFUSED)
                if path != CHALLENGE:
                    case(path, "expired nonce", UNCONFIRMED)
            # Sync writes the position first, and losing that reply ends it. The
            # one new record is therefore the position.
            case(CAS, "lost commit reply", UNCONFIRMED, cold_cut=True)
            [position] = record_ids(db) - {directory}
            clear_position(db, position)
            # This Sync goes on to Stats, which adds only the history summary.
            case(CAS, "failed receipt", SENT)
            assert len(record_ids(db) - {directory, position}) == 1
            clear_position(db, position)
            case(CHALLENGE, 403, UNCONFIRMED, nth=4, cold_cut=True)

            with sqlite3.connect(db) as conn:
                result = conn.execute("INSERT INTO retired_devices SELECT collection, scope FROM grants WHERE expires IS NULL")
                assert result.rowcount == 1
            case(CHALLENGE, "native 403", REFUSED)

            controls = (
                ([ERASE], [], "Sync changed credentials"),
                ([BREAK_RESUME], [], "return did not reopen the selected page"),
                ([], [OLD_COPY], "wrong notice"),
            )
            cases = number
            for edits, deps, witness in controls:
                binary = build(edits, dependencies=[OBSERVE_NOTICE, *deps])
                try:
                    case(CHALLENGE, 403, REFUSED, firmware=binary)
                except AssertionError as error:
                    assert witness in str(error), error
                else:
                    raise AssertionError(f"control missed: {witness}")
                print(f"PASS Hub return control: {witness}", flush=True)
            print(f"PASS Hub fault matrix: {cases} cases, {len(controls)} controls")


def record_ids(db):
    with sqlite3.connect(db) as conn:
        return {book for (book,) in conn.execute("SELECT book FROM records")}


def clear_position(db, position):
    """Let the next case send its place again. The Stats records stay."""
    with sqlite3.connect(db) as conn:
        removed = conn.execute("DELETE FROM records WHERE book = ?", (position,))
        assert removed.rowcount == 1
        conn.execute("DELETE FROM receipts")


def setup_refusals(firmware, scratch, port, invite, choose, events):
    file = scratch / "file-join"
    setup_world(firmware, file, port, invite)
    path = "/v1/setup/join"
    choose(path, 403)
    request_boot(file, SETUP)
    boot(firmware, file, (), "software", "restart")
    assert (path, 403) in events and f"Fixture setup: {NEED_FILE}" in log(file), log(file)

    # The invite is still usable. Let the Hub redeem it and refuse the
    # relay, leaving the joiner ready to reconcile on its next setup boot.
    relay_path = "/v1/pairing/relay"
    choose(relay_path, 403)
    (file / "serial.log").unlink()
    request_boot(file, SETUP)
    boot(firmware, file, (), "software", "restart")
    assert (path, 200) in events and (relay_path, 403) in events, (events, log(file))

    # After signed reconciliation, refuse the signed relay request again.
    # This request shares no path with sync-file redemption.
    choose(relay_path, 403)
    (file / "serial.log").unlink()
    request_boot(file, SETUP)
    boot(firmware, file, (), "software", "restart")
    assert ("/v1/setup/reconcile", 200) in events and (relay_path, 403) in events, (events, log(file))
    assert "Fixture setup: Setup couldn't be confirmed." in log(file) and NEED_FILE not in log(file), log(file)

    code = scratch / "code-join"
    setup_world(firmware, code, port)
    path = "/v1/pairing/redeem"
    choose(path, 403)
    request_boot(code, JOIN)
    # Enter the first digit, then accept all six.
    boot(firmware, code, (preview_driver.UP, *[preview_driver.CONFIRM] * 6), "software", "restart")
    assert (path, 403) in events, (events, log(code))
    assert "Fixture setup: Code unavailable." in log(code) and NEED_FILE not in log(code), log(code)

    # A code-based attempt can leave a staged identity. Set up must not ask
    # for a file after the next signed challenge also receives a bare 403.
    choose(CHALLENGE, 403)
    (code / "serial.log").unlink()
    request_boot(code, SETUP)
    boot(firmware, code, (), "software", "restart")
    assert (CHALLENGE, 403) in events, (events, log(code))
    assert "Fixture setup: Sync couldn't be set up." in log(code) and NEED_FILE not in log(code), log(code)
    choose(None, None)
    print("PASS 403 setup copy: file and code journeys", flush=True)
