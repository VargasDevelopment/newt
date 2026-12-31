"""The complete host gate's phases, in their serial order.

Order is the serial gate's order exactly; tools/gate_runner.py may overlap
phases only where nothing below orders them. A phase names, in `after`, each
phase whose output it reads, and in `uses`, each fixed path it shares with
another phase: phases sharing a path never overlap and keep this order.
"""
from pathlib import Path
import platform
import sys

import firmware_host_build
from gate_runner import Phase, label
import gate_tier
from host_common import ROOT

from rust_gate_families import (ADAPTER_FAMILIES, FOUNDATION_CAMPAIGNS, FULL_POSITIVE_SOURCES,
                           READER_ATLAS_CAMPAIGNS,
                           owner as rust_owner, positive_owner as rust_positive_owner)

PYTHON = sys.executable
REVIEWED_UI_TEST = "system_ui_contract_test.py"
# Host-gate profiles and the (sys.platform, platform.machine(), host triple) each runs on.
# Every host-gate profile builds the firmware for the host (tools/firmware_host_build.py),
# which currently supports Linux x86_64 only; on a Mac, run tools/check-mac-covers.py.
PROFILES = {"linux": ("linux", "x86_64", "x86_64-unknown-linux-gnu")}
MAC_COVER_NOTE = ("The host gate runs only on Linux x86_64; on a Mac, run "
                  "tools/check-mac-covers.py (docs/CI.md#explicit-cover-coverage-boundary)")

# Arguments that only add a test's negative controls (tools/gate_tier.py).
CONTROL_FLAGS = frozenset(("--negative-controls", "--negative-control", "--baseline-controls",
                           "--uninstrumented-control"))
# Arguments that expand a fast test to its full-tier positive matrix.
FULL_FLAGS = frozenset(("--full",))

# The one native unit binary: the SD bus header the Rust image's board shim links.
UNIT_TESTS = (("sd_shared_bus_test.cpp", "sd-shared-bus-tests"),)

INSTALLER_PARTS = ("1/2", "2/2")
A4_WIFI_KEYBOARD_PARTS = ("1/2", "2/2")
A4_STATS_PARTS = ("1/2", "2/2")
A4_ADD_BOOKS_PARTS = ("1/2", "2/2")
A4_CLOCK_UPDATE_PARTS = ("1/2", "2/2")

# The quick development pre-gate (tools/check.py --suite quick): tooling and
# policy tests, build boundaries, generator checks, the native unit binary and
# the preview contracts, with their prerequisites, in the complete gate's order.
# The Rust families run only in the complete gate.
QUICK = ("device_registry_test.py", "bench_flash_test.py --negative-controls", "bench_flash_layouts_test.py --negative-controls", "bench_handshake_test.py", "x3_slots_test.py", "installer_test.py --cases-only",
         *(f"installer_test.py --controls-only --part={part}" for part in INSTALLER_PARTS),
         "wordmark_stop_test.py", "clean_export_test.py", "history_fixtures_test.py", "repo_files_test.py", "crt_bundle_test.py", "update_publish_test.py", "update_targets_test.py", "release_publish_test.py --negative-controls", "nightly_test.py --negative-controls", "catalog_test.py --negative-controls", "ota_rollout_journey_test.py --negative-controls", "release_tag_test.py", "release_prepare_test.py", "nvs_namespaces_test.py", "reader_startup_test.py", "reader_recovery_test.py", "salamander_board_leaves_test.py", "a4_image_test.py", "a4_i2c_test.py --negative-controls", "a4_power_test.py --negative-controls", "a4_battery_test.py --negative-controls", "a4_sweep_gate_test.py --negative-controls", "wifi_tx_cap_test.py --negative-controls", "a4_display_test.py", "a4_wake_trace_test.py", "a4_touch_journey_test.py --negative-controls", "a4_confirm_row_test.py --negative-controls", "a4_wifi_keyboard_test.py --cases-only",
         *(f"a4_wifi_keyboard_test.py --controls-only --part={part}" for part in A4_WIFI_KEYBOARD_PARTS),
         *(f"{script} --negative-controls" for script in gate_tier.A4_REPAINT_TESTS),
         "a4_books_paging_test.py --negative-controls", "a4_stats_touch_test.py --cases-only",
         *(f"a4_stats_touch_test.py --controls-only --part={part}" for part in A4_STATS_PARTS),
         "a4_add_books_touch_test.py --cases-only",
         *(f"a4_add_books_touch_test.py --controls-only --part={part}" for part in A4_ADD_BOOKS_PARTS),
         "a4_developer_unlock_test.py --negative-controls",
         f"{gate_tier.A4_ACCEPTANCE} --negative-controls", f"{gate_tier.A4_READER_APP} --negative-controls",
         "preview_a4_png_test.py", "a4_vcom_test.py", "a4_reading_wake_test.py", "a4_frontlight_restore_test.py", "a4_frontlight_drawer_test.py", "a4_first_breath_test.py", "a4_clock_update_test.py --cases-only",
         *(f"a4_clock_update_test.py --controls-only --part={part}" for part in A4_CLOCK_UPDATE_PARTS),
         "salamander_update_https_test.py", "gate_scratch_test.py", "native_fixture_roots_test.py", "host_scratch_inputs_test.py", "trusted_host_test.py", "source_fixture_test.py", "code_health_test.py",
         "code_health_resources_test.py", "code_health_capacity_test.py", "code_health_lent_test.py", "code_health_hub_test.py", "code_health_procedure_cache_test.py",
         "python_runtime_test.py", "reading_acceptance_test.py", "reading_latency_test.py",
         "reading_latency_ready_test.py", "host_objects_test.py", "host_object_reuse_test.py",
         "page_entry_fatfs_test.py", "ci_toolchain_test.py", "a4_ci_toolchain_test.py",
         "ci_workflow_test.py", "public_ci_test.py", "docs_lane_test.py", "ci_persist_test.py", "gate_runner_test.py", "gate_tier_test.py", "gate_performance_test.py", "host_wide_jobs_test.py", "gate_stop_test.py", "procedure_closure_test.py",
         "code_health.py", "native_sleep_guard_test.py",
         "native_reader_stack_test.py", "native_rollback_hook_test.py", "native_timer_task_test.py", "native_flash_writers_test.py", "native_crash_output_test.py", "wifi_link_test.py", "rust_copy_test.py", "hub_record_controls_test.py", "hub_workspace_test.py", "next_boot_test.py", "heap_clear_test.py", "build_scope_test.py", "rust_app_build_test.py",
         "freeink_patch_destination_test.py", "toolchain_share_test.py", "rust_preview_control_test.py --negative-controls",
         "native_output_test.py", "make-reader-fixture.py --check", "make-builtin-app.py --check", "newt_package_test.py", "newt_delivery_test.py",
         "record_save_cancel_test.py", "library_preview_test.py", "book_stats_details_test.py --negative-controls", "crosspoint_import_test.py --negative-controls", "stats_archive_rediscovery_test.py --negative-controls", REVIEWED_UI_TEST, "system_ui_rule_test.py", "frozen_raster_test.py",
         "preview_perf_p6_regression_test.py",
         *(name for _, name in UNIT_TESTS), "gate_previews.py")


def validate_profile(profile: str) -> tuple[str, str, str]:
    """Return (sys.platform, machine, host triple) for a supported host-gate profile."""
    spec = PROFILES.get(profile)
    if spec is None:
        supported = ", ".join(PROFILES)
        raise ValueError(f"Unsupported host gate profile {profile!r}; supported profiles: {supported}. "
                         f"{MAC_COVER_NOTE}")
    host_platform, machine, triple = spec
    if triple != firmware_host_build.HOST:
        raise ValueError(f"Host gate profile {profile!r} names {triple}, but firmware_host_build.HOST "
                         f"is {firmware_host_build.HOST}")
    return host_platform, machine, triple


def require_host(profile: str) -> str:
    """Confirm that `profile` is supported and matches the running host."""
    host_platform, machine, _ = validate_profile(profile)
    current = platform.machine()
    if sys.platform != host_platform or current != machine:
        raise RuntimeError(f"Host gate profile {profile!r} requires {host_platform} {machine} "
                           f"(current host: {sys.platform} {current}). {MAC_COVER_NOTE}")
    return profile


def plan(profile: str, fresh_objects: bool, controls=None) -> list[Phase]:
    """controls(script) says whether that test's negative controls run; None
    runs every one (the full tier). Without them a test drops its control
    flags, and a full_only phase does not run: one that only adds evidence
    about its test, its negative controls, an exhaustive matrix or an explicitly
    full-tier positive suite."""
    validate_profile(profile)
    phases, names = [], {}  # names: each complete-plan name to its name here, or None

    def run(*arguments, bytecode=False, after=(), uses=(), alone=False, full_only=False, control_owner=None):
        arguments = tuple(map(str, arguments))
        complete = label((PYTHON, *(() if bytecode else ("-B",)), *arguments))
        script = control_owner or next((Path(argument).name for argument in arguments if argument.endswith(".py")), "")
        if controls is not None:
            arguments = tuple(argument for argument in arguments if argument not in FULL_FLAGS)
            if not controls(script):
                if full_only:
                    names[complete] = None
                    return
                arguments = tuple(argument for argument in arguments if argument not in CONTROL_FLAGS)
        command = (PYTHON, *(() if bytecode else ("-B",)), *arguments)
        names[complete] = label(command)
        after = tuple(names.get(name, name) for name in after if names.get(name, name) is not None)
        phases.append(Phase(names[complete], command, after=after, uses=tuple(uses), alone=alone))

    def test(name, *arguments, **options):
        run(ROOT / "tests" / name, *arguments, **options)

    def unit(source, name, *arguments, after=(), uses=()):
        binary = ROOT / ".build" / name
        phases.append(Phase(f"compile {name}", (PYTHON, "-B", str(ROOT / "tools/host_compile.py"),
                                                str(ROOT / "tests" / source), name),
                            uses=(binary, *uses)))
        phases.append(Phase(label([binary]), (str(binary), *map(str, arguments)),
                            after=(f"compile {name}", *after), uses=(binary, *uses)))

    # The Rust checks are the longest chains; the runner starts them first by
    # their recorded seconds (.build/gate-phase-seconds.json).
    test("device_registry_test.py")
    test("bench_flash_test.py", "--negative-controls")
    test("bench_flash_layouts_test.py", "--negative-controls")
    test("bench_handshake_test.py")
    test("x3_slots_test.py")
    # The controls exceed one phase's CPU budget. Scratch copies share Vite's node_modules cache.
    installer_cache = (ROOT / "installer/node_modules",)
    test("installer_test.py", "--cases-only", uses=installer_cache)
    for part in INSTALLER_PARTS:
        test("installer_test.py", "--controls-only", f"--part={part}", full_only=True, uses=installer_cache)
    test("wordmark_stop_test.py")
    test("slot_vectors_test.py", "--cases-only")
    # Each broken rule recompiles Rust. Together they exceed one phase's CPU budget.
    for part in ("1/3", "2/3", "3/3"):
        test("slot_vectors_test.py", "--controls-only", f"--part={part}", full_only=True)
    test("update_targets_test.py")
    test("app_store_test.py")
    test("activity_reporting_test.py")
    test("dev_put_test.py")
    test("dev_sd_maint_test.py")
    test("wifi_multi_store_test.py")
    test("stats_sync_test.py")
    test("dev_usb_live_capture_test.py")
    test("producer_fill_policy_test.py")
    # Its controls are a phase of their own too: on CI the two together came
    # within 15 of the 360 CPU seconds (#216's gate, 345.4).
    test("producer_fill_policy_test.py", "--negative-controls", full_only=True)
    test("large_epub_corpus_test.py", "--full")
    # The corpus controls alone exceed one phase's CPU budget (#392).
    for part in ("1/2", "2/2"):
        test("large_epub_corpus_test.py", "--negative-controls", f"--part={part}", full_only=True)
    test("update_publish_test.py")
    test("release_publish_test.py", "--negative-controls")
    test("nightly_test.py", "--negative-controls")
    test("catalog_test.py", "--negative-controls")
    test("release_tag_test.py")
    test("release_prepare_test.py")
    test("clean_export_test.py")
    test("history_fixtures_test.py")
    test("repo_files_test.py")
    test("crt_bundle_test.py")
    test("nvs_namespaces_test.py")
    test("gate_scratch_test.py")
    test("trusted_host_test.py")
    test("source_fixture_test.py")
    for script in ("code_health_test.py", "code_health_resources_test.py", "code_health_capacity_test.py", "code_health_lent_test.py",
                   "code_health_hub_test.py", "code_health_procedure_cache_test.py", "python_runtime_test.py", "reading_acceptance_test.py",
                   "reading_latency_test.py", "reading_latency_ready_test.py", "host_objects_test.py", "host_object_reuse_test.py",
                   "ci_toolchain_test.py", "a4_ci_toolchain_test.py", "ci_workflow_test.py", "public_ci_test.py", "docs_lane_test.py", "ci_persist_test.py", "native_fixture_roots_test.py", "host_scratch_inputs_test.py",
                   "gate_runner_test.py", "gate_tier_test.py", "gate_performance_test.py", "host_wide_jobs_test.py", "gate_stop_test.py", "procedure_closure_test.py"):
        test(script)
    run(ROOT / "tools/code_health.py")
    test("native_sleep_guard_test.py")
    test("native_reader_stack_test.py")
    test("native_rollback_hook_test.py")
    test("native_timer_task_test.py")
    test("native_flash_writers_test.py")
    test("native_crash_output_test.py")
    test("wifi_link_test.py")
    test("rust_copy_test.py")
    test("hub_record_controls_test.py")
    test("hub_workspace_test.py")
    test("next_boot_test.py")
    test("heap_clear_test.py")
    test("host_sha256_test.py")
    test("page_entry_fatfs_test.py", uses=(ROOT / ".build/page-entry-fatfs",))
    test("dev_usb_serial_test.py", bytecode=True)
    test("dev_usb_put_test.py", bytecode=True)
    test("dev_usb_sd_maint_test.py", bytecode=True)
    test("build_scope_test.py", bytecode=True)
    test("rust_app_build_test.py")
    run(ROOT / "rust-health/rust_health.py")
    run(ROOT / "rust-health/rust_health_test.py")
    run(ROOT / "rust/tests/family_dispatch_test.py")
    # Rust checks run in parallel, one gate job each: each owns its receipt and
    # temporary folder (rust/check.py, #345) and averages about one CPU (two
    # cargo jobs at most). Landing and the target probes share a Cargo target.
    shared_target = (ROOT / ".build/rust/target",)
    test("reader_startup_test.py")
    # Reader recovery uses the startup graph in its own phase to stay within its CPU budget.
    test("reader_recovery_test.py")
    # Salamander board leaf controls have their own CPU budget.
    test("a4_image_test.py")
    test("a4_i2c_test.py", "--negative-controls")
    test("a4_power_test.py", "--negative-controls")
    test("a4_battery_test.py", "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_sweep_gate_test.py", "--negative-controls")
    test("wifi_tx_cap_test.py", "--negative-controls")
    test("a4_display_test.py")
    test("a4_wake_trace_test.py")
    test("a4_touch_journey_test.py", "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_confirm_row_test.py", "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    # The 15 A4 Wi-Fi keyboard controls together exceed one phase's 360s CPU budget.
    test("a4_wifi_keyboard_test.py", "--cases-only", uses=(ROOT / ".build/rust-preview/a4",))
    for part in A4_WIFI_KEYBOARD_PARTS:
        test("a4_wifi_keyboard_test.py", "--controls-only", f"--part={part}",
             full_only=True, uses=(ROOT / ".build/rust-preview/a4",))
    # The two sets of isolated repaint mutations together exceed one phase's CPU budget.
    for script in gate_tier.A4_REPAINT_TESTS:
        test(script, "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_books_paging_test.py", "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    # The 34 isolated A4 statistics controls together exceed one phase's 360s CPU budget.
    test("a4_stats_touch_test.py", "--cases-only", uses=(ROOT / ".build/rust-preview/a4",))
    for part in A4_STATS_PARTS:
        test("a4_stats_touch_test.py", "--controls-only", f"--part={part}",
             full_only=True, uses=(ROOT / ".build/rust-preview/a4",))
    # The 15 isolated A4 Add books touch and in-process teardown controls together exceed one phase's 360s CPU budget.
    test("a4_add_books_touch_test.py", "--cases-only", uses=(ROOT / ".build/rust-preview/a4",))
    for part in A4_ADD_BOOKS_PARTS:
        test("a4_add_books_touch_test.py", "--controls-only", f"--part={part}",
             full_only=True, uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_developer_unlock_test.py", "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    # Keep all journeys together for the inventory. The eight isolated mutations exceed one phase's CPU budget.
    test(gate_tier.A4_ACCEPTANCE, "--negative-controls", uses=(ROOT / ".build/rust-preview/a4",))
    test(gate_tier.A4_READER_APP, "--negative-controls", full_only=True, uses=(ROOT / ".build/rust-preview/a4",))
    test("preview_a4_png_test.py", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_vcom_test.py", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_reading_wake_test.py", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_frontlight_restore_test.py", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_frontlight_drawer_test.py", uses=(ROOT / ".build/rust-preview/a4",))
    test("a4_first_breath_test.py", uses=(ROOT / ".build/rust-preview/a4",))
    # The 13 isolated A4 clock, update and teardown controls together exceed one phase's 360s CPU budget.
    test("a4_clock_update_test.py", "--cases-only", uses=(ROOT / ".build/rust-preview/a4",))
    for part in A4_CLOCK_UPDATE_PARTS:
        test("a4_clock_update_test.py", "--controls-only", f"--part={part}",
             full_only=True, uses=(ROOT / ".build/rust-preview/a4",))
    test("salamander_board_leaves_test.py")
    # Salamander HTTPS/TLS-frame leaf controls run in their own phase to stay within CPU budget.
    test("salamander_update_https_test.py")
    test("record_save_cancel_test.py")
    test("reading_state_fat_test.py", "--matrix-only")
    # Together the matrix and controls exceeded one phase's CPU budget (#392).
    test("reading_state_fat_test.py", "--controls-only", full_only=True)
    run(ROOT / "rust/check.py", "--landing", uses=shared_target)
    # Landing's contract and source-privacy test, split out to fit the CPU budget (#337).
    run(ROOT / "rust/tests/landing_test.py")
    for campaign in FOUNDATION_CAMPAIGNS:
        run(ROOT / "rust/check.py", f"--foundation-controls={campaign}",
            full_only=True, control_owner=rust_owner('foundation'))
    for family in ADAPTER_FAMILIES:
        selected = controls is None or controls(rust_owner(family))
        if family in FULL_POSITIVE_SOURCES and not selected and not controls(rust_positive_owner(family)):
            continue
        command = (ROOT / "rust/check.py", f"--family={family}", "--tier=fast")
        if family == 'reader_atlas':
            run(*command, "--control-family=none")
            if selected:
                for campaign in READER_ATLAS_CAMPAIGNS:
                    run(*command, "--control-family=reader_atlas", f"--reader-atlas-campaign={campaign}")
        else:
            run(*command, f"--control-family={family if selected else 'none'}")
    run(ROOT / "rust/check.py", "--target-probes", uses=shared_target)
    test("freeink_patch_destination_test.py")
    test("toolchain_share_test.py")
    test("rust_preview_control_test.py", "--negative-controls")
    test("native_output_test.py")
    for tool in ("make-reader-fixture.py", "make-builtin-app.py"):
        run(ROOT / "tools" / tool, "--check", bytecode=True)
    for script in ("newt_package_test.py", "newt_delivery_test.py"):
        test(script, bytecode=True)
    # The real firmware built for the host over C fakes (tools/rust_preview.py).
    preview = ROOT / ".build/newt-preview"
    phases.append(Phase("compile newt-preview", (PYTHON, "-B", str(ROOT / "tools/rust_preview.py")),
                        uses=(preview,)))
    test("home_refresh_regional_test.py", preview, bytecode=True, after=("compile newt-preview",))
    test("library_preview_test.py", preview, bytecode=True, after=("compile newt-preview",))
    test("book_stats_details_test.py", preview, "--negative-controls",
         after=("compile newt-preview",), uses=(ROOT / ".build/rust-preview/a4",))
    test("crosspoint_import_test.py", preview, "--negative-controls", after=("compile newt-preview",))
    test("stats_archive_rediscovery_test.py", preview, "--negative-controls", after=("compile newt-preview",))
    test("preview_library_growth_test.py", preview, after=("compile newt-preview",))
    test("library_cover_prepare_test.py", "--portable-only")
    test(REVIEWED_UI_TEST, preview, after=("compile newt-preview",))
    test("system_ui_rule_test.py", preview, after=("compile newt-preview",))
    test("frozen_raster_test.py")
    test("preview_owners_test.py", preview, after=("compile newt-preview",))
    test("preview_update_test.py", preview, after=("compile newt-preview",))
    test("wifi_multi_select_runtime_test.py", ROOT / ".build/rust-preview/firmware", after=("compile newt-preview",),
         uses=(ROOT / ".build/rust-preview/multi-wifi",))
    test("wifi_multi_ui_test.py", ROOT / ".build/rust-preview/firmware", after=("compile newt-preview",),
         uses=(ROOT / ".build/rust-preview/multi-wifi", ROOT / ".build/rust-preview/a4/multi-wifi"))
    test("ota_rollout_journey_test.py", preview, "--negative-controls",
         after=("compile newt-preview",), uses=(ROOT / ".build/rust-preview/a4",))
    test("preview_reader_wake_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_wake_picture_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_perf_p1_test.py", preview, after=("compile newt-preview",))
    test("preview_perf_p2a_test.py", preview, after=("compile newt-preview",))
    test("preview_perf_p2b_test.py", preview, after=("compile newt-preview",))
    test("preview_perf_p6_regression_test.py", preview, after=("compile newt-preview",))
    test("preview_durable_journeys_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_home_projection_test.py", preview, after=("compile newt-preview",),
         uses=(ROOT / ".build/rust-preview/a4",))
    test("preview_reader_upgrade_home_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_wake_progress_test.py", preview, after=("compile newt-preview",))
    test("preview_deep_wake_card_swap_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_font_test.py", preview, after=("compile newt-preview",))
    test("preview_installer_setup_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_finish_test.py", preview, "--cases-only", after=("compile newt-preview",))
    # Together the cases and 14 compiled controls exceeded one phase's CPU budget.
    for part in ("1/2", "2/2"):
        test("preview_reader_finish_test.py", preview, "--controls-only", f"--part={part}",
             after=("compile newt-preview",), full_only=True)
    test("preview_reader_reimport_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_record_fault_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_title_retry_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_cache_identity_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_chapter_label_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_reflow_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_work_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_work_full_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_cancel_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_power_cut_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_saved_place_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_position_binding_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_position_proof_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_position_counts_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_stale_press_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_timeout_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_exit_budget_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_save_timeout_test.py", preview, "--cases-only", after=("compile newt-preview",))
    # Together the cases and compiled controls exceeded one phase's CPU budget.
    for part in ("1/2", "2/2"):
        test("preview_reader_save_timeout_test.py", preview, "--controls-only", f"--part={part}",
             after=("compile newt-preview",), full_only=True)
    test("preview_reader_accepted_open_test.py", preview, after=("compile newt-preview",))
    test("preview_index_budget_test.py", preview, after=("compile newt-preview",))
    test("preview_index_look_ahead_test.py", preview, after=("compile newt-preview",))
    test("preview_index_damage_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_failed_open_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_inline_ascent_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_small_caps_test.py", preview, after=("compile newt-preview",))
    test("preview_reader_picture_notes_test.py", preview, after=("compile newt-preview",))
    test("preview_holiday_outfits_test.py", preview, after=("compile newt-preview",))
    test("preview_card_app_test.py", preview, after=("compile newt-preview",))
    test("preview_cover_test.py", preview, after=("compile newt-preview",))
    test("preview_cover_status_test.py", preview, after=("compile newt-preview",))
    for source, name in UNIT_TESTS:
        unit(source, name)
    run(ROOT / "tools/gate_previews.py", preview, after=("compile newt-preview",))
    return phases


def host_phases(root, profile: str, fresh_objects: bool, included: str, shard=None):
    """Return the selected host phases, total phase count and shard weights."""
    selected = set(included.split(','))
    phases = plan(profile, fresh_objects, None if included == 'all' else selected.__contains__)
    total = len(phases)
    weights = {}
    if shard is not None:
        weights = gate_tier.phase_seconds(root, gate_tier.SHARD_SECONDS)
        phases = gate_tier.shard(phases, *shard, weights)
    return phases, total, weights


def quick(profile: str, fresh_objects: bool) -> list[Phase]:
    """The complete plan's QUICK phases and everything they run after."""
    phases = plan(profile, fresh_objects)
    by_name = {phase.name: phase for phase in phases}
    wanted = list(QUICK)
    missing = sorted(set(wanted) - set(by_name))
    if missing:
        raise ValueError(f"Quick phases missing from the complete gate: {missing}")
    chosen, pending = set(), wanted
    while pending:
        name = pending.pop()
        if name not in chosen:
            chosen.add(name)
            pending.extend(by_name[name].after)
    return [phase for phase in phases if phase.name in chosen]
