"""Selected Rust frame ceilings for the linked-image guards."""
import re

from linked_code import native_instructions, ordered_calls, parse_functions

OPEN_PROFILE = ("newt_app_image::reader_image::open::<impl "
                "newt_app_image::reader_image::Runtime>::open_selected_profile")
OPEN_FRAME_CEILING = 672
PAINT_SYSTEM_READY = ("newt_app_image::app_runtime::paint::<impl "
                      "newt_app_image::app_runtime::AppRuntime>::paint_system_ready")
# One 16-byte alignment step above the 5,888-byte in-place Stats paint.
PAINT_FRAME_CEILING = 5904
BRANCHES = {"beq", "bne", "blt", "bge", "bltu", "bgeu", "beqz", "bnez",
            "blez", "bgez", "bltz", "bgtz", "bgt", "ble", "bgtu", "bleu"}


def frame_bytes(name, body):
    """Conservative local reservation, shared by the linked-image measurements."""
    reserved = 0
    for opcode, operands, _ in native_instructions(body):
        if opcode in {'sw', 'sh', 'sb', 'sd', 'fsw', 'fsd'} or opcode in BRANCHES:
            continue
        if operands.split(',', 1)[0] not in {'sp', 'x2'}:
            continue
        adjust = re.fullmatch(r'sp,sp,(-?\d+)', operands) if opcode == 'addi' else None
        if adjust is None:
            raise RuntimeError(f'Unresolved selected Rust SP adjustment: {name}')
        reserved += max(0, -int(adjust[1]))
    return reserved


def validate_frames(functions, root, ceiling, *helpers):
    """Count retained helpers and closures so a small wrapper cannot hide them.

    This conservative local-frame ceiling is not a whole-chain stack proof.
    Unknown SP writes fail closed rather than acquiring an assumed size.
    """
    if root not in functions:
        raise RuntimeError(f"Missing selected Rust frame: {root}")
    names = (root, *helpers)
    prefixes = tuple(name + "::" for name in names)
    frames = {name: frame_bytes(name, body) for name, body in functions.items()
              if name in names or name.startswith(prefixes)}
    total = sum(frames.values())
    if not total:
        raise RuntimeError(f"No stack reservation found for {root}")
    if total > ceiling:
        raise RuntimeError(f"{root} frames reserve {total} bytes, over {ceiling}")
    return {"frames": frames, "reserved_bytes": total, "ceiling_bytes": ceiling,
            "limits": "Selected local frames only; native-inclusive chains and device watermark remain separate."}


def validate_open_frames(functions):
    return validate_frames(functions, OPEN_PROFILE, OPEN_FRAME_CEILING)


def validate_paint_frames(functions):
    return validate_frames(functions, PAINT_SYSTEM_READY, PAINT_FRAME_CEILING, PAINT_SYSTEM_READY + "_to")


def _parse_instances(disassembly):
    """Keep every linked function instance by address so duplicate demangled names stay separate."""
    instances = []
    current = None
    for line in disassembly.splitlines():
        label = re.match(r"^([0-9a-fA-F]+) <(.+)>:$", line)
        if label:
            current = (label[1], label[2], [])
            instances.append(current)
        elif current is not None:
            current[2].append(line)
    return instances


def _check_instance(name, body, ceiling, kind):
    # Hub-on disables machine outlining. An out-of-line prologue could
    # move the stack pointer without appearing in the caller's frame.
    if any("OUTLINED_FUNCTION_" in line for line in body):
        raise RuntimeError(f"Unresolved outline in {kind} frame {name}")
    reserved = frame_bytes(name, body)
    if reserved > ceiling:
        raise RuntimeError(f"{kind} frame {name} reserves {reserved} bytes, over {ceiling}")
    return reserved


def _validate_exact_frames(disassembly, functions, ceilings, kind):
    """Bound exact single-definition Hub frames; fail closed on outlines or duplicates."""
    frames = {}
    for name, ceiling in ceilings.items():
        labels = re.findall(rf"^[0-9a-f]+ <{re.escape(name)}>:$", disassembly, re.MULTILINE)
        if len(labels) != 1:
            raise RuntimeError(f"Expected one {kind} frame for {name}, found {len(labels)}")
        reserved = _check_instance(name, functions[name], ceiling, kind)
        frames[name] = {"reserved_bytes": reserved, "ceiling_bytes": ceiling}
    return frames


def validate_hub_batch_frames(disassembly):
    """Bound the two live staging frames while the first batch is signed."""
    ceilings = {
        "newt_native_storage::hub_cutover::observations_file::SortedObservations::with_local_at": 352,
        "newt_native_storage::hub_one_book::removal::merkle::drive_pass": 1328,
    }
    return _validate_exact_frames(disassembly, parse_functions(disassembly), ceilings, "Hub batch")


HUB_ADD = "newt_app_image::hub_bootstrap::add::"
HUB_ADD_BUILD = HUB_ADD + "build_and_stage"
HUB_ADD_READ = HUB_ADD + "read_parent_roster"
HUB_ADD_STAGE = HUB_ADD + "stage_signed_successor"
HUB_ADD_SEAL = ("newt_hub_protocol::roster::add::<impl newt_hub_protocol::roster::VerifiedRoster>"
                "::seal_issued_wrap_for_suite")
# The roster read and the staging keep their SD locals in their own frames, so
# neither sits under the wrap's sealing. Measured X3 Founder frames.
HUB_ADD_CEILINGS = {HUB_ADD_BUILD: 624, HUB_ADD_READ: 592, HUB_ADD_STAGE: 1072, HUB_ADD_SEAL: 5200}
# Deepest resolved linked chain of the Suite 2 wrap below the add.
HUB_ADD_WRAP_CHAIN = (
    HUB_ADD_BUILD,
    HUB_ADD_SEAL,
    "newt_hub_protocol::crypto::wrap_public",
    "<x25519_dalek::x25519::PublicKey as core::convert::From<&x25519_dalek::x25519::StaticSecret>>::from",
    "curve25519_dalek::field::<impl curve25519_dalek::backend::serial::u32::field::FieldElement2625>::invert",
    "<&curve25519_dalek::backend::serial::u32::field::FieldElement2625 as core::ops::arith::Mul>::mul",
    "curve25519_dalek::backend::serial::u32::field::FieldElement2625::reduce",
)
HUB_ADD_WRAP_CEILING = 9648
# Any of these called from the add itself means a helper was inlined back.
HUB_ADD_SD_CALLS = ("newt_core::hub_roster_state::", "newt_native_storage::hub_records::")


JUMPS = {"j", "jal", "jr", "jalr"}
TRANSFERS = JUMPS | BRANCHES


def _unresolved_transfer(body):
    """Any jump or call objdump could not name, other than a return. Such a
    call could reach a deeper chain the guard never sums."""
    return any(op in JUMPS and "<" not in line and (op, args) != ("jr", "ra")
               for op, args, line in native_instructions(body))


def _offset_cross_transfer(name, addr, body):
    """Any resolved branch, jump or call targeting an interior offset (+0x/-0x)
    outside this linked instance, which could skip a prologue or evade ordering checks."""
    entry = int(addr, 16)
    for op, _, line in native_instructions(body):
        if op not in TRANSFERS:
            continue
        target = re.search(r"<(.+)>", line)
        if not target:
            continue
        offset = re.match(r"^(.+?)([+-])0x([0-9a-fA-F]+)$", target[1])
        if not offset:
            continue
        base, sign, hex_off = offset.groups()
        resolved = re.search(r"(?:^|[\s,])([0-9a-fA-F]+)\s+<(.+)>\s*$", line)
        if sign != "+" or not resolved or base != name or int(resolved[1], 16) - int(hex_off, 16) != entry:
            return target[1]
    return None


def _instances_by_name(disassembly):
    by_name = {}
    for addr, name, body in _parse_instances(disassembly):
        by_name.setdefault(name, []).append((addr, body))
    return by_name


def _check_hub_instances(by_name, ceilings, kind, *, resolved=None):
    """Bound every linked address instance of each required Hub frame."""
    frames = {}
    for name, ceiling in ceilings.items():
        found = by_name.get(name)
        if not found:
            raise RuntimeError(f"Missing {kind} frame: {name}")
        sizes = [_check_instance(f"{name}@{addr}", body, ceiling, kind) for addr, body in found]
        for addr, body in found:
            bad_offset = _offset_cross_transfer(name, addr, body)
            if bad_offset:
                raise RuntimeError(f"Cross-function offset transfer in {kind} frame {name}@{addr}: {bad_offset}")
            if (resolved is None or name in resolved) and _unresolved_transfer(body):
                raise RuntimeError(f"Unresolved indirect call in {kind} frame {name}@{addr}")
        frames[name] = {"reserved_bytes": max(sizes), "instances": sizes, "ceiling_bytes": ceiling}
    return frames


def validate_hub_add_frames(disassembly):
    """Bound every linked instance of the add's sealing frames and its wrap chain.

    The read must be called before sealing and the staging after it, so their
    frames never stack under the wrap. The chain sum is the named linked path,
    not a whole-graph proof; the device watermark remains separate.
    """
    by_name = _instances_by_name(disassembly)
    # Links below sealing have no role ceiling; the chain sum bounds them.
    ceilings = {
        name: HUB_ADD_CEILINGS.get(name, HUB_ADD_WRAP_CEILING)
        for name in dict.fromkeys((*HUB_ADD_WRAP_CHAIN, HUB_ADD_READ, HUB_ADD_STAGE))
    }
    frames = _check_hub_instances(by_name, ceilings, "Hub add")
    for caller, callee in zip(HUB_ADD_WRAP_CHAIN, HUB_ADD_WRAP_CHAIN[1:]):
        for addr, body in by_name[caller]:
            if callee not in ordered_calls(body, preserve_offsets=True):
                raise RuntimeError(f"Hub add wrap chain unresolved: {caller}@{addr} does not call {callee}")
    for addr, body in by_name[HUB_ADD_BUILD]:
        calls = ordered_calls(body, preserve_offsets=True)
        inlined = [call for call in calls if any(sd in call for sd in HUB_ADD_SD_CALLS)]
        if inlined:
            raise RuntimeError(f"Hub add SD access inlined into {HUB_ADD_BUILD}@{addr}: {inlined[0]}")
        at = {name: [index for index, call in enumerate(calls) if call == name]
              for name in (HUB_ADD_READ, HUB_ADD_SEAL, HUB_ADD_STAGE)}
        for name, found in at.items():
            if not found:
                raise RuntimeError(f"{HUB_ADD_BUILD}@{addr} does not call {name}")
        if not max(at[HUB_ADD_READ]) < min(at[HUB_ADD_SEAL]) or not max(at[HUB_ADD_SEAL]) < min(at[HUB_ADD_STAGE]):
            raise RuntimeError(f"{HUB_ADD_BUILD}@{addr} must read the roster before sealing and stage after it")
    chain = sum(frames[name]["reserved_bytes"] for name in HUB_ADD_WRAP_CHAIN)
    if chain > HUB_ADD_WRAP_CEILING:
        raise RuntimeError(f"Hub add wrap chain reserves {chain} bytes, over {HUB_ADD_WRAP_CEILING}")
    frames["wrap_chain"] = {"reserved_bytes": chain, "ceiling_bytes": HUB_ADD_WRAP_CEILING}
    return frames


HUB_TURN_ACTION = "newt_app_image::reader_image::action::<impl newt_app_image::reader_image::Runtime>::"
HUB_TURN_DECIDE = HUB_TURN_ACTION + "decide_reader_action"
HUB_TURN_SLOW = HUB_TURN_ACTION + "finish_slow_turn_image"
HUB_TURN_MARK = HUB_TURN_ACTION + "finish_pending_mark_image"
HUB_TURN_SAMPLE = ("newt_app_image::reader_image::sample_action::<impl "
                   "newt_app_image::reader_image::Runtime>::sample_action_image")
HUB_TURN_OPERATE = ("newt_app_image::reader_image::operation::<impl "
                    "newt_app_image::reader_image::Runtime>::operate_action_image")
# Cold reader-turn helpers stay out of decide_reader_action on X3 Hub images so
# ordinary external turns do not carry sample, retry or Mark finished locals.
HUB_TURN_CEILINGS = {
    HUB_TURN_DECIDE: 576,
    HUB_TURN_SAMPLE: 1120,
    HUB_TURN_SLOW: 368,
    HUB_TURN_MARK: 384,
    HUB_TURN_OPERATE: 32,
}
# sample_action_image inlines bounded_chapters::Work's XmlStream vtable calls
# (ROM sample path only); external-turn, retry and mark frames have none.
HUB_TURN_RESOLVED = frozenset((HUB_TURN_DECIDE, HUB_TURN_SLOW, HUB_TURN_MARK, HUB_TURN_OPERATE))
HUB_TURN_REQUIRED_CALLS = (HUB_TURN_SAMPLE, HUB_TURN_OPERATE, HUB_TURN_SLOW, HUB_TURN_MARK)
# Any of these called directly from decide_reader_action means a cold helper was inlined back.
HUB_TURN_INLINED_CALLS = (
    "sample_owner::SampleOperation::",
    "sample_memory::SampleMemory::view",
    "Board::frame",
    "ReadingTracker::",
    "bounded::Reader::",
    "xml_session::XmlStream",
    "newt_target_expat::Expat",
    "zip_container::",
    "::position_info",
    "::acknowledged_for",
    "::finish_verification_image",
    "::finish_verification_core",
    "::operate_image",
    "::acknowledge_work_image",
    "::keeps_saved_place",
    "::publish_selection_notice",
)


def validate_hub_reader_turn_frames(disassembly):
    """Bound every linked instance of decide_reader_action and its outlined cold helpers."""
    by_name = _instances_by_name(disassembly)
    frames = _check_hub_instances(by_name, HUB_TURN_CEILINGS, "Hub reader-turn", resolved=HUB_TURN_RESOLVED)
    for addr, body in by_name[HUB_TURN_DECIDE]:
        calls = ordered_calls(body, preserve_offsets=True)
        inlined = [call for call in calls if any(marker in call for marker in HUB_TURN_INLINED_CALLS)]
        if inlined:
            raise RuntimeError(f"Hub reader-turn helper inlined into {HUB_TURN_DECIDE}@{addr}: {inlined[0]}")
        for callee in HUB_TURN_REQUIRED_CALLS:
            if callee not in calls:
                raise RuntimeError(f"{HUB_TURN_DECIDE}@{addr} does not call {callee}")
    return frames


def _reader_method(module, method):
    return f"newt_app_image::reader_image::{module}::<impl newt_app_image::reader_image::Runtime>::{method}"


HUB_IDLE = ("newt_app_image::reader_image::app::<impl newt_app_image::app_image::Reader "
            "for newt_app_image::reader_image::Runtime>::idle")
HUB_IDLE_COVERS = _reader_method("cover_producer", "service_covers_image")
HUB_IDLE_NOTICE = _reader_method("work", "idle_page_notice")
HUB_IDLE_SNAPSHOT = _reader_method("work", "idle_snapshot")
HUB_IDLE_CHANGED = _reader_method("work", "idle_changed")
HUB_IDLE_OFFER = _reader_method("hub_demo", "hub_idle_image")
HUB_IDLE_PROMPT = _reader_method("hub_demo", "hub_prompt_with")
HUB_IDLE_SETTLED = _reader_method("hub_demo", "hub_settled")
HUB_IDLE_HOLDING = _reader_method("hub_demo", "hub_holding_image")
HUB_IDLE_OPERATE = _reader_method("operation", "operate_image")
HUB_IDLE_CORE = _reader_method("operation", "operate_image_core")
HUB_IDLE_METADATA = _reader_method("metadata", "service_metadata_image")
HUB_IDLE_TITLE = _reader_method("metadata", "publish_title_image")
HUB_IDLE_CHECKPOINT = "newt_app_image::reader_image::idle_save::checkpoint"

# Larger of the X3 Founder and DEV frames. The paused producer dispatches
# checkpoint through a callback, so only its own reservation is checked.
HUB_IDLE_CEILINGS = {
    HUB_IDLE: 320, HUB_IDLE_COVERS: 240, HUB_IDLE_NOTICE: 96,
    HUB_IDLE_SNAPSHOT: 208, HUB_IDLE_CHANGED: 128,
    HUB_IDLE_OFFER: 656, HUB_IDLE_PROMPT: 416, HUB_IDLE_SETTLED: 576, HUB_IDLE_HOLDING: 208,
    HUB_IDLE_OPERATE: 0, HUB_IDLE_CORE: 2304, HUB_IDLE_METADATA: 400,
    HUB_IDLE_TITLE: 400, HUB_IDLE_CHECKPOINT: 368,
}
# Direct edges among the bounded frames. Settle and prompt both check a
# holding page, but their workspaces must remain on separate branches.
HUB_IDLE_CALLS = {
    HUB_IDLE: (HUB_IDLE_COVERS, HUB_IDLE_NOTICE, HUB_IDLE_SNAPSHOT, HUB_IDLE_CHANGED,
               HUB_IDLE_OFFER, HUB_IDLE_OPERATE, HUB_IDLE_METADATA, HUB_IDLE_TITLE),
    HUB_IDLE_CHANGED: (HUB_IDLE_SNAPSHOT,),
    HUB_IDLE_OFFER: (HUB_IDLE_SETTLED, HUB_IDLE_PROMPT, HUB_IDLE_OPERATE),
    HUB_IDLE_SETTLED: (HUB_IDLE_HOLDING,),
    HUB_IDLE_PROMPT: (HUB_IDLE_HOLDING,),
    HUB_IDLE_HOLDING: (HUB_IDLE_OPERATE,),
    HUB_IDLE_OPERATE: (HUB_IDLE_CORE,),
}


def validate_hub_reader_idle_frames(disassembly):
    """Keep sibling work out of the open book's idle frame on every X3 Hub link."""
    by_name = _instances_by_name(disassembly)
    frames = _check_hub_instances(by_name, HUB_IDLE_CEILINGS, "Hub reader-idle")
    for caller in frames:
        required = HUB_IDLE_CALLS.get(caller, ())
        for addr, body in by_name[caller]:
            calls = ordered_calls(body, preserve_offsets=True)
            for callee in required:
                if callee not in calls:
                    raise RuntimeError(f"{caller}@{addr} does not call {callee}")
            for callee in calls:
                if caller == HUB_IDLE and callee != HUB_IDLE_COVERS and (
                    "::cover_producer::" in callee or callee.endswith(("::book", "::save_restoration_ack"))
                ):
                    raise RuntimeError(f"Hub reader-idle helper inlined into {caller}@{addr}: {callee}")
                if callee in frames and callee not in required:
                    raise RuntimeError(f"Unexpected Hub reader-idle call from {caller}@{addr} to {callee}")
    return frames


HUB_STATS_FORBIDDEN_IN_PAINT = (
    "with_sync_stats",
    "synced_all_time_view",
    "hub_stats::",
    "hub_reading::",
    "hub_roster_state::",
    "hub_store::",
    "hub_records::",
    "hub_journal::",
    "hub_file::",
)
HUB_STATS_ALLOWED_IN_PAINT = (
    "newt_native_storage::hub_stats::view::View::apply",
)
HUB_STATS_FORBIDDEN_SYMBOLS = (
    "newt_app_image::app_image::statistics::active_collection",
)
HUB_STATS_CEILINGS = {
    "newt_app_image::reader_image::boot::<impl newt_app_image::reader_image::Runtime>::mount_stats": 64,
    "newt_app_image::app_image::statistics::<impl newt_app_image::home_startup::HomeRuntime<L,N,newt_app_image::home_startup::FirmwareCard>>::synced_all_time_view": 80,
    "newt_app_image::app_image::statistics::<impl newt_app_image::home_startup::HomeRuntime<L,N,newt_app_image::home_startup::FirmwareCard>>::with_sync_stats_dyn": 240,
    "newt_native_storage::hub_reading::active_collection": 304,
    "newt_native_storage::hub_store::CardJournal<B>::load_with_suite_in": 240,
    "newt_native_storage::hub_stats::view::load_view": 288,
    "newt_native_storage::hub_stats::view::open_roster_head": 432,
    "newt_native_storage::hub_stats::mount_in": 64,
    "newt_native_storage::hub_stats::mount_with": 304,
    "newt_native_storage::hub_stats::load_in": 96,
    "newt_native_storage::hub_stats::local": 592,
    "newt_native_storage::hub_stats::local_in": 240,
    "newt_native_storage::hub_stats::load_seeded_ledger": 272,
    "newt_native_storage::hub_stats::fold_leased": 416,
    "newt_core::reading_stats_sync::lineage::Lineage::decode_into": 576,
    "newt_core::reading_stats_sync::lineage::Lineage::start_into": 704,
    "newt_core::reading_stats_sync::lineage::Lineage::replace_into": 352,
    "newt_core::hub_roster_state::read": 1312,
    "newt_core::hub_roster_state::scan_format": 688,
    "newt_core::hub_roster_state::read_slot::{{closure}}": 464,
}
HUB_STATS_MULTI_CEILINGS = {
    "newt_app_image::app_image::statistics::<impl newt_app_image::home_startup::HomeRuntime<L,N,newt_app_image::home_startup::FirmwareCard>>::with_sync_stats::{{closure}}": 128,
}
HUB_STATS_NAMESPACE_PREFIXES = (
    "newt_native_storage::hub_stats::",
)
HUB_STATS_NAMESPACE_CAP = 432


def _paint_roots(functions):
    roots = []
    for name in functions:
        if name in (PAINT_SYSTEM_READY, PAINT_SYSTEM_READY + "_to"):
            roots.append(name)
        elif name.startswith("newt_app_image::app_image::Application::paint_system::{{closure}}"):
            roots.append(name)
        elif name.startswith(("newt_device_ui::screens::render_stats_to", "newt_device_ui::reading_history::render_history_to")):
            roots.append(name)
        elif name.startswith("newt_app_image::app_image::statistics::") and "read_stats_screen" in name:
            roots.append(name)
    return roots


def validate_hub_stats_frames(disassembly):
    """Bound all loop-task Hub Stats frames (including duplicate callbacks and new helpers)
    and forbid Hub storage/sync calls reachable from Stats paint."""
    functions = parse_functions(disassembly)
    instances = _parse_instances(disassembly)
    for forbidden in HUB_STATS_FORBIDDEN_SYMBOLS:
        if forbidden in functions:
            raise RuntimeError(f"Forbidden stack-scratch Hub Stats helper present: {forbidden}")
    roots = _paint_roots(functions)
    if not any(name in (PAINT_SYSTEM_READY, PAINT_SYSTEM_READY + "_to") for name in roots):
        raise RuntimeError(f"Missing selected Rust frame: {PAINT_SYSTEM_READY}")
    seen = set(roots)
    queue = [(root, [root]) for root in roots]
    while queue:
        current, path = queue.pop(0)
        for callee in ordered_calls(functions.get(current, ())):
            if callee not in HUB_STATS_ALLOWED_IN_PAINT:
                for needle in HUB_STATS_FORBIDDEN_IN_PAINT:
                    if needle in callee:
                        chain = " -> ".join(path + [callee])
                        raise RuntimeError(f"Hub Stats sync call '{needle}' reachable from paint: {chain}")
            if callee not in seen and callee in functions:
                seen.add(callee)
                queue.append((callee, path + [callee]))
    frames = _validate_exact_frames(disassembly, functions, HUB_STATS_CEILINGS, "Hub stats")
    by_name = {}
    for addr, name, body in instances:
        by_name.setdefault(name, []).append((addr, body))
    for name, ceiling in HUB_STATS_MULTI_CEILINGS.items():
        found = by_name.get(name, [])
        if not found:
            raise RuntimeError(f"Expected at least one Hub stats callback frame for {name}")
        sizes = [_check_instance(f"{name}@{addr}", body, ceiling, "Hub stats") for addr, body in found]
        frames[name] = {"reserved_bytes": max(sizes), "instances": sizes, "ceiling_bytes": ceiling}
    for addr, name, body in instances:
        if name in HUB_STATS_CEILINGS or name in HUB_STATS_MULTI_CEILINGS:
            continue
        if name.startswith(HUB_STATS_NAMESPACE_PREFIXES) or "with_sync_stats" in name or "mount_stats" in name:
            _check_instance(f"{name}@{addr}", body, HUB_STATS_NAMESPACE_CAP, "Hub stats")
    return frames
