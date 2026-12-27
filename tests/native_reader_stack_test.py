"""Fault controls for the actual C3 loop-task creation instruction contract."""
import importlib.util
import re
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
spec = importlib.util.spec_from_file_location("native_guard", ROOT / "tools/verify-nvs-guard.py")
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)
import rust_open_stack
from rust_open_stack import OPEN_PROFILE, PAINT_SYSTEM_READY

SYMBOL = "42000100 g     F .flash.text 00000004 getArduinoLoopTaskStackSize()"
CODE = """42000100 <getArduinoLoopTaskStackSize()>:
42000100: 6511 lui a0,0x4
42000102: 8082 ret
420001f0 <app_main>:
420001f0: 000000ef jal 42000300 <setCpuFrequencyMhz>
420001f4: 000000ef jal 42000400 <initArduino>
42000200: 000000ef jal 42000100 <getArduinoLoopTaskStackSize()>
42000204: 862a mv a2,a0
42000206: 4203b537 lui a0,0x4203b
4200020a: f4450513 addi a0,a0,-188 # 4203af44 <loopTask(void*)>
4200020e: 808fc06f j 42036fe8 <xTaskCreateUniversal>
"""


class ReaderStackGuard(unittest.TestCase):
    def reject(self, code=CODE, symbol=SYMBOL, message=""):
        with self.assertRaisesRegex(RuntimeError, message):
            guard.validate_reader_stack(guard.parse_functions(code), symbol)

    def test_owned_capacity_reaches_real_loop_task_argument(self):
        result = guard.validate_reader_stack(guard.parse_functions(CODE), SYMBOL)
        self.assertEqual(result["stack_bytes"], 16384)
        self.assertEqual(result["additional_dynamic_bytes"], 8192)

    def test_default_weak_definition_is_rejected(self):
        self.reject(symbol=SYMBOL.replace(" g ", " w "), message="strong")

    def test_duplicate_definition_is_rejected(self):
        self.reject(symbol=SYMBOL + "\n" + SYMBOL, message="one strong")

    def test_old_eight_kib_return_is_rejected(self):
        self.reject(CODE.replace("a0,0x4", "a0,0x2"), message="16384")

    def test_unknown_return_body_is_rejected(self):
        self.reject(CODE.replace("42000102: 8082 ret", "42000102: 000000ef jal 42000300 <decoy>\n42000106: 8082 ret"), message="16384")

    def test_default_literal_does_not_replace_owned_stack(self):
        self.reject(CODE.replace("mv a2,a0", "li a2,8192"), message="not passed")

    def test_later_size_argument_clobber_is_rejected(self):
        self.reject(CODE.replace("4200020e:", "4200020c: 00000613 li a2,1\n4200020e:"), message="not passed")

    def test_missing_stack_call_is_rejected(self):
        self.reject(CODE.replace("jal 42000100 <getArduinoLoopTaskStackSize()>", "jal 42000300 <decoy>"), message="occur once")

    def test_missing_task_creation_is_rejected(self):
        self.reject(CODE.replace("<xTaskCreateUniversal>", "<decoy>"), message="occur once")

    def test_wrong_task_entry_is_rejected(self):
        self.reject(CODE.replace("<loopTask(void*)>", "<anotherTask(void*)>"), message="not passed")

    def test_task_entry_clobber_is_rejected(self):
        self.reject(CODE.replace("4200020e:", "4200020c: 00000513 li a0,0\n4200020e:"), message="not passed")

    def test_branch_bypass_is_rejected(self):
        self.reject(CODE.replace("42000204:", "42000202: 00000063 beq a0,zero,4200020e\n42000204:"), message="control transfer")

    def test_pre_provider_branch_cannot_create_default_task(self):
        bypass = "420001f0: 00000613 li a2,8192\n420001f4: 00000513 addi a0,a0,0 # 4203af44 <loopTask(void*)>\n420001f8: 00000063 beq a1,zero,4200020e\n"
        self.reject(CODE.replace("42000200: 000000ef", bypass + "42000200: 000000ef"), message="bypass")

    def test_pre_provider_jump_cannot_create_default_task(self):
        self.reject(CODE.replace("42000200: 000000ef", "420001f8: 0000006f j 4200020e <app_main+0xe>\n42000200: 000000ef"), message="bypass")

    def test_tail_jump_to_provider_cannot_replace_a_call(self):
        self.reject(CODE.replace("jal 42000100", "j 42000100"), message="bypass")

    def test_pre_provider_call_cannot_enter_creator_inside_app_main(self):
        bypass = "420001f8: 00000637 lui a2,0x2\n420001fc: 000000ef jal 4200020e <app_main+0x1e>\n"
        self.reject(CODE.replace("42000200: 000000ef", bypass + "42000200: 000000ef"), message="entrypoints")

    def test_provider_offset_cannot_skip_constant(self):
        self.reject(CODE.replace("jal 42000100 <getArduinoLoopTaskStackSize()>", "jal 42000102 <getArduinoLoopTaskStackSize()+0x2>"), message="entrypoints")

    def test_creator_offset_cannot_skip_task_setup(self):
        self.reject(CODE.replace("<xTaskCreateUniversal>", "<xTaskCreateUniversal+0x2>"), message="entrypoints")

    def test_startup_offset_cannot_skip_preservation_guard(self):
        self.reject(CODE.replace("<initArduino>", "<initArduino+0x2>"), message="entrypoints")

    def test_intervening_call_cannot_clobber_stack_argument(self):
        self.reject(CODE.replace("42000206:", "42000205: 000000ef jal 42000300 <decoy>\n42000206:"), message="control transfer")


class RustOpenFrames(unittest.TestCase):
    def frames(self, sizes):
        return {OPEN_PROFILE + suffix: [
            f"42000100: 00010113 addi sp,sp,-{size}",
            f"42000104: 00010113 addi sp,sp,{size}",
            "42000108: 8082 ret",
        ] for suffix, size in sizes.items()}

    def test_original_profile_fits(self):
        self.assertEqual(guard.validate_open_frames(self.frames({"": 672}))["reserved_bytes"], 672)

    def test_split_profile_includes_retained_closure(self):
        result = guard.validate_open_frames(self.frames({"": 112, "::{{closure}}": 560}))
        self.assertEqual(result["reserved_bytes"], 672)

    def test_small_wrapper_cannot_hide_large_feature_frame(self):
        with self.assertRaisesRegex(RuntimeError, "2144.*672"):
            guard.validate_open_frames(self.frames({"": 112, "::{{closure}}": 2032}))

    def test_nested_profile_helper_cannot_escape_ceiling(self):
        with self.assertRaisesRegex(RuntimeError, "688.*672"):
            guard.validate_open_frames(self.frames({"": 112, "::{{closure}}": 560,
                                                     "::{{closure}}::{{closure}}": 16}))

    def test_unknown_stack_write_is_rejected(self):
        functions = self.frames({"": 112})
        next(iter(functions.values())).insert(1, "42000102: 40c10133 sub sp,sp,a2")
        with self.assertRaisesRegex(RuntimeError, "Unresolved.*SP adjustment"):
            guard.validate_open_frames(functions)

    def test_missing_profile_is_rejected(self):
        with self.assertRaisesRegex(RuntimeError, "Missing selected"):
            guard.validate_open_frames({})

    def test_bit_instruction_cannot_masquerade_as_a_branch(self):
        functions = self.frames({"": 112})
        next(iter(functions.values())).insert(1, "42000102: 00010113 bset sp,sp,a2")
        with self.assertRaisesRegex(RuntimeError, "Unresolved.*SP adjustment"):
            guard.validate_open_frames(functions)


class RustPaintFrames(unittest.TestCase):
    # The X3 prologue reserves the frame in three steps. Restores don't
    # cancel the reservation when measuring peak local stack use.
    PAINT = f"""420ee394 <{PAINT_SYSTEM_READY}>:
420ee394: 81010113 addi sp,sp,-2032
420ee398: 7e112623 sw ra,2028(sp)
420ee3cc: 80010113 addi sp,sp,-2048
420ee3d0: 8f010113 addi sp,sp,-1808
420ef8fe: 7f010113 addi sp,sp,2032
420ef902: 72010113 addi sp,sp,1824
420ef93a: 7f010113 addi sp,sp,2032
"""

    def test_in_place_paint_fits(self):
        result = guard.validate_paint_frames(guard.parse_functions(self.PAINT))
        self.assertEqual(result["reserved_bytes"], 5888)
        self.assertEqual(result["ceiling_bytes"], 5904)

    def test_larger_paint_fails(self):
        larger = self.PAINT.replace("8f010113 addi sp,sp,-1808", "8d010113 addi sp,sp,-1840")
        with self.assertRaisesRegex(RuntimeError, "paint_system_ready.*5920.*5904"):
            guard.validate_paint_frames(guard.parse_functions(larger))

    def test_split_paint_cannot_escape_ceiling(self):
        split = self.PAINT + f"420f0000 <{PAINT_SYSTEM_READY}_to>:\n420f0000: 1101 addi sp,sp,-32"
        with self.assertRaisesRegex(RuntimeError, "paint_system_ready.*5920.*5904"):
            guard.validate_paint_frames(guard.parse_functions(split))

    def test_old_register_sized_reservation_fails_closed(self):
        old = ["420ee394: 7111 addi sp,sp,-256", "420ee3b0: 429d li t0,7",
               "420ee3b2: 02aa slli t0,t0,0xa", "420ee3b4: 40510133 sub sp,sp,t0"]
        with self.assertRaisesRegex(RuntimeError, "Unresolved.*SP adjustment.*paint_system_ready"):
            guard.validate_paint_frames({PAINT_SYSTEM_READY: old})

    def test_missing_or_unmeasured_paint_fails_closed(self):
        for functions in ({}, {PAINT_SYSTEM_READY: []}):
            with self.assertRaisesRegex(RuntimeError, "paint_system_ready"):
                guard.validate_paint_frames(functions)


class HubStatsFrames(unittest.TestCase):
    def sample(self, overrides=None, multi_sizes=None, paint_extra="", extra=""):
        overrides = overrides or {}
        multi_sizes = multi_sizes or {}
        chunks = [f"420ee394 <{PAINT_SYSTEM_READY}>:\n420ee394: 1101 addi sp,sp,-32\n{paint_extra}420ee398: 8082 ret\n"]
        addr = 0x42100000
        for name, ceiling in rust_open_stack.HUB_STATS_CEILINGS.items():
            size = overrides.get(name, ceiling)
            chunks.append(f"{addr:08x} <{name}>:\n{addr:08x}: 00010113 addi sp,sp,-{size}\n{addr + 4:08x}: 8082 ret\n")
            addr += 16
        for name, ceiling in rust_open_stack.HUB_STATS_MULTI_CEILINGS.items():
            for size in multi_sizes.get(name, [ceiling, ceiling]):
                chunks.append(f"{addr:08x} <{name}>:\n{addr:08x}: 00010113 addi sp,sp,-{size}\n{addr + 4:08x}: 8082 ret\n")
                addr += 16
        if extra:
            chunks.append(extra)
        return "\n".join(chunks)

    def test_exact_ceilings_pass(self):
        result = rust_open_stack.validate_hub_stats_frames(self.sample())
        expected = set(rust_open_stack.HUB_STATS_CEILINGS) | set(rust_open_stack.HUB_STATS_MULTI_CEILINGS)
        self.assertEqual(set(result), expected)
        for name, ceiling in rust_open_stack.HUB_STATS_CEILINGS.items():
            self.assertEqual(result[name]["reserved_bytes"], ceiling)

    def test_over_ceiling_frame_fails(self):
        target = "newt_native_storage::hub_stats::view::load_view"
        with self.assertRaisesRegex(RuntimeError, r"load_view.*304.*288"):
            rust_open_stack.validate_hub_stats_frames(self.sample({target: 304}))

    def test_duplicate_callback_and_unlisted_helper_ceilings_fail(self):
        cb_name = next(iter(rust_open_stack.HUB_STATS_MULTI_CEILINGS))
        with self.assertRaisesRegex(RuntimeError, r"with_sync_stats::\{\{closure\}\}.*256.*128"):
            rust_open_stack.validate_hub_stats_frames(self.sample(multi_sizes={cb_name: [80, 256]}))
        unlisted = ("4218f000 <newt_native_storage::hub_stats::unlisted_helper>:\n"
                    "4218f000: 00010113 addi sp,sp,-512\n")
        with self.assertRaisesRegex(RuntimeError, r"unlisted_helper.*512.*432"):
            rust_open_stack.validate_hub_stats_frames(self.sample(extra=unlisted))

    def test_sync_stats_call_inside_paint_system_ready_fails(self):
        call = "420ee396: 000000e7 jalr 0(ra) # 42100000 <newt_app_image::with_sync_stats_dyn>\n"
        with self.assertRaisesRegex(RuntimeError, "with_sync_stats.*reachable from paint"):
            rust_open_stack.validate_hub_stats_frames(self.sample(paint_extra=call))
        roster_call = "420ee396: 000000e7 jalr 0(ra) # 42100050 <newt_native_storage::hub_stats::view::open_roster_head>\n"
        with self.assertRaisesRegex(RuntimeError, "hub_stats::.*open_roster_head"):
            rust_open_stack.validate_hub_stats_frames(self.sample(paint_extra=roster_call))

    def test_two_hop_and_callback_sync_stats_calls_fail(self):
        hop1 = "420ee396: 000000ef jal ra, 42180000 <helper::read_stats_bridge>\n"
        hop2 = ("42180000 <helper::read_stats_bridge>:\n"
                "42180000: 000000e7 jalr 0(ra) # 42100010 <newt_app_image::with_sync_stats_dyn>\n")
        with self.assertRaisesRegex(RuntimeError, "with_sync_stats.*helper::read_stats_bridge"):
            rust_open_stack.validate_hub_stats_frames(self.sample(paint_extra=hop1, extra=hop2))
        tail_hop2 = ("42180000 <helper::read_stats_bridge>:\n"
                     "42180000: 00000317 auipc t1,0x0\n"
                     "42180004: 00030067 jr t1 # 42100010 <newt_app_image::with_sync_stats_dyn>\n")
        with self.assertRaisesRegex(RuntimeError, "with_sync_stats.*helper::read_stats_bridge"):
            rust_open_stack.validate_hub_stats_frames(self.sample(paint_extra=hop1, extra=tail_hop2))
        cb = ("42180100 <newt_app_image::app_image::Application::paint_system::{{closure}}>:\n"
              "42180100: 000000e7 jalr 0(ra) # 42100000 <newt_app_image::synced_all_time_view>\n")
        with self.assertRaisesRegex(RuntimeError, "synced_all_time_view.*paint_system::\\{\\{closure\\}\\}"):
            rust_open_stack.validate_hub_stats_frames(self.sample(extra=cb))

    def test_pure_view_apply_inside_paint_system_ready_is_allowed(self):
        pure = "420ee396: 000000e7 jalr 0(ra) # 42180200 <newt_native_storage::hub_stats::view::View::apply>\n"
        result = rust_open_stack.validate_hub_stats_frames(self.sample(paint_extra=pure))
        expected = set(rust_open_stack.HUB_STATS_CEILINGS) | set(rust_open_stack.HUB_STATS_MULTI_CEILINGS)
        self.assertEqual(set(result), expected)
        collision = "420ee396: 000000e7 jalr 0(ra) # 42180210 <newt_native_storage::hub_stats::view::View::apply_cached>\n"
        with self.assertRaisesRegex(RuntimeError, "hub_stats::.*View::apply_cached"):
            rust_open_stack.validate_hub_stats_frames(self.sample(paint_extra=collision))

    def test_forbidden_stack_scratch_helper_fails(self):
        bad = ("42190000 <newt_app_image::app_image::statistics::active_collection>:\n"
               "42190000: 00010113 addi sp,sp,-1072\n")
        with self.assertRaisesRegex(RuntimeError, "Forbidden.*active_collection"):
            rust_open_stack.validate_hub_stats_frames(self.sample(extra=bad))

    def test_outlined_or_missing_frame_fails_closed(self):
        outlined = self.sample().replace(
            "42100000: 00010113 addi sp,sp,-64\n",
            "42100000: 000000e7 jal ra, 42199999 <OUTLINED_FUNCTION_1>\n",
        )
        with self.assertRaisesRegex(RuntimeError, "Unresolved outline"):
            rust_open_stack.validate_hub_stats_frames(outlined)
        missing = self.sample().replace("newt_native_storage::hub_stats::load_in", "other::fn")
        with self.assertRaisesRegex(RuntimeError, "Expected one Hub stats frame.*load_in"):
            rust_open_stack.validate_hub_stats_frames(missing)


class HubAddFrames(unittest.TestCase):
    """Each Hub add guard rejects the regression it exists for."""
    BUILD, READ, STAGE, SEAL = (rust_open_stack.HUB_ADD_BUILD, rust_open_stack.HUB_ADD_READ,
                                rust_open_stack.HUB_ADD_STAGE, rust_open_stack.HUB_ADD_SEAL)
    CHAIN = rust_open_stack.HUB_ADD_WRAP_CHAIN
    MEASURED = {**rust_open_stack.HUB_ADD_CEILINGS, CHAIN[2]: 48, CHAIN[3]: 2016, CHAIN[4]: 864,
                CHAIN[5]: 864, CHAIN[6]: 32}

    def sample(self, sizes=None, build_calls=None, extra=""):
        sizes = {**self.MEASURED, **(sizes or {})}
        calls = {name: [callee] for name, callee in zip(self.CHAIN, self.CHAIN[1:])}
        calls[self.BUILD] = build_calls if build_calls is not None else [self.READ, self.SEAL, self.STAGE]
        chunks, addr = [], 0x42100000
        for name in dict.fromkeys((*self.CHAIN, self.READ, self.STAGE)):
            if sizes[name] is None:
                continue
            lines = [f"{addr:08x} <{name}>:", f"{addr:08x}: 00010113 addi sp,sp,-{sizes[name]}"]
            lines += [f"{addr + 4:08x}: 000000e7 jalr 0(ra) # 42000000 <{callee}>" for callee in calls.get(name, [])]
            chunks.append("\n".join(lines) + "\n")
            addr += 0x100
        return "\n".join(chunks) + extra

    def reject(self, message, **sample):
        with self.assertRaisesRegex(RuntimeError, message):
            rust_open_stack.validate_hub_add_frames(self.sample(**sample))

    def test_measured_split_passes(self):
        result = rust_open_stack.validate_hub_add_frames(self.sample())
        self.assertEqual(result[self.BUILD]["reserved_bytes"], 624)
        self.assertEqual(result["wrap_chain"]["reserved_bytes"], rust_open_stack.HUB_ADD_WRAP_CEILING)

    def test_each_role_frame_over_ceiling_fails(self):
        for name, ceiling in rust_open_stack.HUB_ADD_CEILINGS.items():
            with self.subTest(name=name):
                self.reject(rf"{re.escape(name)}@.*{ceiling + 16}.*over {ceiling}", sizes={name: ceiling + 16})

    def test_wrap_chain_over_ceiling_fails(self):
        self.reject(r"wrap chain reserves 9664 bytes, over 9648", sizes={self.CHAIN[3]: 2032})

    def test_missing_symbol_fails(self):
        for name in (self.READ, self.STAGE, self.SEAL, self.CHAIN[-1]):
            with self.subTest(name=name):
                self.reject(f"Missing Hub add frame: {re.escape(name)}", sizes={name: None})

    def test_helper_inlined_back_into_build_fails(self):
        read = "newt_core::hub_roster_state::read"
        self.reject(f"SD access inlined.*{re.escape(read)}", build_calls=[read, self.READ, self.SEAL, self.STAGE])
        write = "<newt_native_storage::hub_records::RecordFile<N> as newt_core::hub_slots::SlotFile>::write"
        self.reject("SD access inlined.*SlotFile", build_calls=[self.READ, self.SEAL, write, self.STAGE])
        self.reject(f"does not call {re.escape(self.STAGE)}", build_calls=[self.READ, self.SEAL])

    def test_helpers_out_of_order_around_sealing_fail(self):
        self.reject("before sealing and stage after", build_calls=[self.SEAL, self.READ, self.STAGE])
        self.reject("before sealing and stage after", build_calls=[self.READ, self.SEAL, self.STAGE, self.SEAL])
        self.reject("before sealing and stage after", build_calls=[self.READ, self.SEAL, self.READ, self.STAGE])
        self.reject(f"Cross-function offset transfer.*{re.escape(self.SEAL)}\\+0x2",
                    build_calls=[self.READ, self.SEAL, self.STAGE, self.SEAL + "+0x2"])

    def test_unresolved_wrap_chain_edge_fails(self):
        self.reject("wrap chain unresolved.*does not call.*seal_issued_wrap_for_suite", build_calls=[self.READ, self.STAGE])
        self.reject(f"Cross-function offset transfer.*{re.escape(self.SEAL)}\\+0x2",
                    build_calls=[self.READ, self.SEAL + "+0x2", self.STAGE])
        # Intra-function offset jump inside a trait-impl symbol stays allowed;
        # cross-function offset jump into that trait-impl symbol is rejected.
        intra = (f"42200000 <{self.CHAIN[3]}>:\n"
                 f"42200000: 0000006f j 42200010 <{self.CHAIN[3]}+0x10>\n"
                 f"42200010: 000000e7 jalr 0(ra) # 42000000 <{self.CHAIN[4]}>\n"
                 "42200014: 8082 ret\n")
        rust_open_stack.validate_hub_add_frames(self.sample(extra=intra))
        cross_trait = (f"42200100 <{self.CHAIN[2]}>:\n"
                       f"42200100: 000000e7 jalr 0(ra) # 42000000 <{self.CHAIN[3]}+0x2>\n")
        self.reject(f"Cross-function offset transfer.*{re.escape(self.CHAIN[3])}\\+0x2", extra=cross_trait)
        # Same-name cross-instance jump into another read_parent_roster instance's interior fails.
        cross_inst = (f"42200200 <{self.READ}>:\n"
                      f"42200200: 0000006f j 42100704 <{self.READ}+0x4>\n")
        self.reject(f"Cross-function offset transfer.*{re.escape(self.READ)}\\+0x4", extra=cross_inst)

    def test_duplicate_instance_over_budget_fails(self):
        dup = f"42200000 <{self.BUILD}>:\n42200000: 00010113 addi sp,sp,-1392\n"
        self.reject(r"build_and_stage@42200000 reserves 1392 bytes, over 624", extra=dup)

    def test_unknown_sp_write_or_outline_fails_closed(self):
        unknown = f"42200000 <{self.STAGE}>:\n42200000: 00050113 mv sp,a0\n"
        self.reject("Unresolved selected Rust SP adjustment", extra=unknown)
        outlined = f"42200000 <{self.READ}>:\n42200000: 000002ef jal t0,42199999 <OUTLINED_FUNCTION_1>\n"
        self.reject("Unresolved outline", extra=outlined)
        indirect = f"42200000 <{self.SEAL}>:\n42200000: 000780e7 jalr a5\n"
        self.reject("Unresolved indirect call.*seal_issued_wrap_for_suite", extra=indirect)
        loaded_ra = f"42200000 <{self.SEAL}>:\n42200000: 01c5a083 lw ra,28(a1)\n42200004: 000080e7 jalr ra\n"
        self.reject("Unresolved indirect call.*seal_issued_wrap_for_suite", extra=loaded_ra)
        returns = (f"42200000 <{self.SEAL}>:\n"
                   f"42200000: 000000e7 jalr 0(ra) # 42000000 <{self.CHAIN[2]}>\n"
                   "42200004: 00008067 jr ra\n42200008: 8082 ret\n")
        rust_open_stack.validate_hub_add_frames(self.sample(extra=returns))


class HubReaderTurnFrames(unittest.TestCase):
    """Each Hub reader-turn guard rejects the regression it exists for."""
    DECIDE, SAMPLE, SLOW, MARK, OPERATE = (
        rust_open_stack.HUB_TURN_DECIDE,
        rust_open_stack.HUB_TURN_SAMPLE,
        rust_open_stack.HUB_TURN_SLOW,
        rust_open_stack.HUB_TURN_MARK,
        rust_open_stack.HUB_TURN_OPERATE,
    )
    # Pin expected ceilings, required edges and resolved roles independently of
    # rust_open_stack's tables so weakening production constants fails tests.
    EXPECTED_CEILINGS = {
        DECIDE: 576,
        SAMPLE: 1120,
        SLOW: 368,
        MARK: 384,
        OPERATE: 32,
    }
    EXPECTED_REQUIRED = (SAMPLE, OPERATE, SLOW, MARK)
    EXPECTED_RESOLVED = (DECIDE, SLOW, MARK, OPERATE)

    def sample(self, sizes=None, decide_calls=None, extra="", sample_extra=""):
        sizes = {**self.EXPECTED_CEILINGS, **(sizes or {})}
        calls = {self.DECIDE: decide_calls if decide_calls is not None else list(self.EXPECTED_REQUIRED)}
        chunks, addr = [], 0x42120000
        for name in self.EXPECTED_CEILINGS:
            if sizes[name] is None:
                continue
            lines = [f"{addr:08x} <{name}>:", f"{addr:08x}: 00010113 addi sp,sp,-{sizes[name]}"]
            lines += [f"{addr + 4:08x}: 000000e7 jalr 0(ra) # 42000000 <{callee}>" for callee in calls.get(name, [])]
            if name == self.SAMPLE and sample_extra:
                lines.append(sample_extra)
            lines.append(f"{addr + 12:08x}: 8082 ret")
            chunks.append("\n".join(lines) + "\n")
            addr += 0x100
        return "\n".join(chunks) + extra

    def reject(self, message, **sample):
        with self.assertRaisesRegex(RuntimeError, message):
            rust_open_stack.validate_hub_reader_turn_frames(self.sample(**sample))

    def test_measured_split_passes(self):
        # sample_action_image carries XmlStream vtable calls; decide/slow/mark/operate have none.
        sample_vtable = "42120108: 9582 jalr a1"
        result = rust_open_stack.validate_hub_reader_turn_frames(self.sample(sample_extra=sample_vtable))
        self.assertEqual(set(result), set(self.EXPECTED_CEILINGS))
        for name, ceiling in self.EXPECTED_CEILINGS.items():
            self.assertEqual(result[name]["reserved_bytes"], ceiling)
            self.assertEqual(result[name]["ceiling_bytes"], ceiling)

    def test_each_role_frame_over_ceiling_fails(self):
        for name, ceiling in self.EXPECTED_CEILINGS.items():
            with self.subTest(name=name):
                self.reject(rf"{re.escape(name)}@.*{ceiling + 16}.*over {ceiling}", sizes={name: ceiling + 16})

    def test_missing_symbol_fails(self):
        for name in self.EXPECTED_CEILINGS:
            with self.subTest(name=name):
                self.reject(f"Missing Hub reader-turn frame: {re.escape(name)}", sizes={name: None})

    def test_helper_inlined_back_into_decide_fails(self):
        for inlined in (
            "newt_reader_ui::sample_owner::SampleOperation::paint_ui",
            "newt_c3_board::sample_memory::SampleMemory::view",
            "newt_c3_board::Board::frame",
            "newt_core::tracker::ReadingTracker::navigate",
            "<newt_target_expat::Expat as newt_core::xml_session::ParserBackend>::feed",
            "newt_core::zip_container::Reader<S>::read",
            "newt_reader_ui::owner::ReaderOwnerState::position_info",
            "newt_app_image::reader_book::checkpoint::ReaderCheckpoint::acknowledged_for",
            "newt_app_image::reader_image::verification::<impl newt_app_image::reader_image::Runtime>::finish_verification_image",
            "newt_app_image::reader_image::verification::<impl newt_app_image::reader_image::Runtime>::finish_verification_core",
            "newt_app_image::reader_image::operation::<impl newt_app_image::reader_image::Runtime>::operate_image",
            "newt_app_image::reader_image::Runtime::keeps_saved_place",
        ):
            with self.subTest(inlined=inlined):
                self.reject(
                    f"helper inlined.*{re.escape(inlined)}",
                    decide_calls=[*self.EXPECTED_REQUIRED, inlined],
                )
        for missing in self.EXPECTED_REQUIRED:
            with self.subTest(missing=missing):
                remaining = [c for c in self.EXPECTED_REQUIRED if c != missing]
                self.reject(f"does not call {re.escape(missing)}", decide_calls=remaining)
            with self.subTest(offset=missing):
                offset_calls = [c + "+0x2" if c == missing else c for c in self.EXPECTED_REQUIRED]
                self.reject(f"Cross-function offset transfer.*{re.escape(missing)}\\+0x2", decide_calls=offset_calls)
        # Every checked helper rejects cross-function offset jumps/branches (including retry -> operate+0x2).
        retry_offset = (f"42200200 <{self.SLOW}>:\n"
                        f"42200200: 000000e7 jalr 0(ra) # 42000000 <{self.OPERATE}+0x2>\n")
        self.reject(f"Cross-function offset transfer.*{re.escape(self.OPERATE)}\\+0x2", extra=retry_offset)
        branch_offset = (f"42200300 <{self.MARK}>:\n"
                         f"42200300: 00051463 bnez a0,42000002 <{self.OPERATE}+0x2>\n")
        self.reject(f"Cross-function offset transfer.*{re.escape(self.OPERATE)}\\+0x2", extra=branch_offset)
        # Same-name cross-instance jump into another finish_slow_turn_image instance's interior fails.
        cross_inst = (f"42200380 <{self.SLOW}>:\n"
                      f"42200380: 0000006f j 42120202 <{self.SLOW}+0x2>\n")
        self.reject(f"Cross-function offset transfer.*{re.escape(self.SLOW)}\\+0x2", extra=cross_inst)
        # Negative offset lands before this instance's entry and fails closed.
        neg_offset = (f"422003c0 <{self.SLOW}>:\n"
                      f"422003c0: 0000006f j 422003bc <{self.SLOW}-0x4>\n")
        self.reject(f"Cross-function offset transfer.*{re.escape(self.SLOW)}-0x4", extra=neg_offset)
        # Intra-instance offset jumps and branches stay allowed.
        intra = (f"42200400 <{self.DECIDE}>:\n"
                 f"42200400: 00050463 beqz a0,42200420 <{self.DECIDE}+0x20>\n"
                 + "\n".join(f"422004{4 + i*4:02x}: 000000e7 jalr 0(ra) # 42000000 <{c}>"
                             for i, c in enumerate(self.EXPECTED_REQUIRED))
                 + f"\n42200418: 0000006f j 42200420 <{self.DECIDE}+0x20>\n42200420: 8082 ret\n")
        rust_open_stack.validate_hub_reader_turn_frames(self.sample(extra=intra))

    def test_duplicate_instance_over_budget_fails(self):
        dup = (f"42200000 <{self.DECIDE}>:\n42200000: 00010113 addi sp,sp,-1248\n")
        self.reject(r"decide_reader_action@42200000 reserves 1248 bytes, over 576", extra=dup)
        dup_slow = (f"42200100 <{self.SLOW}>:\n42200100: 00010113 addi sp,sp,-384\n")
        self.reject(r"finish_slow_turn_image@42200100 reserves 384 bytes, over 368", extra=dup_slow)

    def test_unknown_sp_write_outline_or_unresolved_transfer_fails_closed(self):
        for target in (self.DECIDE, self.SAMPLE):
            unknown = f"42200000 <{target}>:\n42200000: 00050113 mv sp,a0\n"
            self.reject("Unresolved selected Rust SP adjustment", extra=unknown)
            outlined = f"42200000 <{target}>:\n42200000: 000002ef jal t0,42199999 <OUTLINED_FUNCTION_1>\n"
            self.reject("Unresolved outline", extra=outlined)
        for target in self.EXPECTED_RESOLVED:
            with self.subTest(target=target):
                indirect = f"42200000 <{target}>:\n42200000: 000780e7 jalr a5\n"
                self.reject(f"Unresolved indirect call.*{re.escape(target)}", extra=indirect)
                loaded_ra = f"42200000 <{target}>:\n42200000: 01c5a083 lw ra,28(a1)\n42200004: 000080e7 jalr ra\n"
                self.reject(f"Unresolved indirect call.*{re.escape(target)}", extra=loaded_ra)
                jump_reg = f"42200000 <{target}>:\n42200000: 8502 jr a0\n"
                self.reject(f"Unresolved indirect call.*{re.escape(target)}", extra=jump_reg)
        returns = (f"42200000 <{self.DECIDE}>:\n"
                   + "\n".join(f"422000{i*4:02x}: 000000e7 jalr 0(ra) # 42000000 <{c}>"
                               for i, c in enumerate(self.EXPECTED_REQUIRED))
                   + "\n42200020: 00008067 jr ra\n42200024: 8082 ret\n")
        rust_open_stack.validate_hub_reader_turn_frames(self.sample(extra=returns))


class HubReaderIdleFrames(unittest.TestCase):
    # Pin the split independently of the verifier's ceilings and call table.
    IDLE = rust_open_stack.HUB_IDLE
    COVERS = rust_open_stack.HUB_IDLE_COVERS
    NOTICE = rust_open_stack.HUB_IDLE_NOTICE
    SNAPSHOT = rust_open_stack.HUB_IDLE_SNAPSHOT
    CHANGED = rust_open_stack.HUB_IDLE_CHANGED
    OFFER = rust_open_stack.HUB_IDLE_OFFER
    PROMPT = rust_open_stack.HUB_IDLE_PROMPT
    SETTLED = rust_open_stack.HUB_IDLE_SETTLED
    HOLDING = rust_open_stack.HUB_IDLE_HOLDING
    OPERATE = rust_open_stack.HUB_IDLE_OPERATE
    CORE = rust_open_stack.HUB_IDLE_CORE
    METADATA = rust_open_stack.HUB_IDLE_METADATA
    TITLE = rust_open_stack.HUB_IDLE_TITLE
    CHECKPOINT = rust_open_stack.HUB_IDLE_CHECKPOINT
    SIZES = {
        IDLE: 320, COVERS: 240, NOTICE: 96, SNAPSHOT: 208, CHANGED: 128,
        OFFER: 656, PROMPT: 416, SETTLED: 576, HOLDING: 208, OPERATE: 0,
        CORE: 2304, METADATA: 400, TITLE: 400, CHECKPOINT: 368,
    }
    EDGES = {
        IDLE: (COVERS, NOTICE, SNAPSHOT, CHANGED, OFFER, OPERATE, METADATA, TITLE),
        CHANGED: (SNAPSHOT,),
        OFFER: (SETTLED, PROMPT, OPERATE),
        SETTLED: (HOLDING,),
        PROMPT: (HOLDING,),
        HOLDING: (OPERATE,),
        OPERATE: (CORE,),
    }

    def frame(self, name, addr, *, growth=0, omit=None, extra=""):
        lines = [f"{addr:x} <{name}>:"]
        size = self.SIZES[name] + growth
        while size:
            step = min(size, 2032)
            lines.append(f"{addr:x}: 00010113 addi sp,sp,-{step}")
            size -= step
            addr += 4
        for callee in self.EDGES.get(name, ()):
            if callee != omit:
                lines.append(f"{addr:x}: 000000e7 jalr 0(ra) # 42000000 <{callee}>")
                addr += 4
        if extra:
            lines.append(f"{addr:x}: {extra}")
        return "\n".join(lines) + "\n"

    def sample(self, missing=None):
        return "".join(self.frame(name, 0x42000000 + index * 256)
                       for index, name in enumerate(self.SIZES) if name != missing)

    def reject_duplicate(self, name, message, **kwargs):
        with self.assertRaisesRegex(RuntimeError, message):
            rust_open_stack.validate_hub_reader_idle_frames(self.sample() + self.frame(name, 0x42100000, **kwargs))

    def test_measured_split_and_internal_branch_pass(self):
        duplicate = self.frame(self.IDLE, 0x42100000, extra=f"00051463 bnez a0,42100004 <{self.IDLE}+0x4>")
        result = rust_open_stack.validate_hub_reader_idle_frames(self.sample() + duplicate)
        self.assertEqual({name: data["reserved_bytes"] for name, data in result.items()}, self.SIZES)
        self.assertEqual(result[self.IDLE]["instances"], [320, 320])

    def test_every_role_is_required_and_bounded_per_instance(self):
        for name, size in self.SIZES.items():
            with self.subTest(name=name):
                with self.assertRaisesRegex(RuntimeError, "Missing Hub reader-idle frame"):
                    rust_open_stack.validate_hub_reader_idle_frames(self.sample(missing=name))
                self.reject_duplicate(name, f"reserves {size + 16} bytes, over {size}", growth=16)
                self.reject_duplicate(name, "Unresolved indirect", extra="9582 jalr a1")
                self.reject_duplicate(name, "Cross-function offset", extra=f"0000006f j 42000002 <{name}+0x2>")

    def test_every_required_call_is_checked_in_each_caller(self):
        for caller, targets in self.EDGES.items():
            for callee in targets:
                with self.subTest(caller=caller, callee=callee):
                    self.reject_duplicate(caller, f"does not call {re.escape(callee)}", omit=callee)

    def test_partial_inlining_fails_even_when_the_helper_is_still_called(self):
        for marker in ("newt_app_image::reader_image::cover_producer::run_step",
                       "newt_app_image::reader_image::Runtime::book",
                       "newt_app_image::reader_image::work::Runtime::save_restoration_ack"):
            with self.subTest(marker=marker):
                self.reject_duplicate(self.IDLE, "helper inlined", extra=f"000000ef jal 42000000 <{marker}>")

    def test_sibling_work_cannot_wrap_the_operation(self):
        for caller, target in ((self.COVERS, self.OPERATE), (self.CHANGED, self.CORE),
                               (self.OPERATE, self.SNAPSHOT), (self.SETTLED, self.PROMPT)):
            with self.subTest(caller=caller, target=target):
                self.reject_duplicate(caller, "Unexpected Hub reader-idle call", extra=f"000000ef jal 42000000 <{target}>")

    def test_unmeasurable_stack_adjustments_fail(self):
        self.reject_duplicate(self.IDLE, "Unresolved selected Rust SP", extra="00010133 add sp,sp,a0")
        self.reject_duplicate(self.COVERS, "Unresolved outline", extra="000000ef jal 42000000 <OUTLINED_FUNCTION_1>")


if __name__ == "__main__":
    unittest.main()
