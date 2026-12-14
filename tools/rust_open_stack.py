"""Selected Rust frame ceilings within the X3 linked-image guard."""
import re

from linked_code import native_instructions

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
