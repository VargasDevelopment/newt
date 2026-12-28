#!/usr/bin/env python3
"""Private Hub images: the scrub after a P-256 signature must cover every frame
a signature can open. Walks the linked image's calls below ecdsa::sign_below
and compares the deepest chain with what nb_p256_scrub zeroes, by running its
code. Every caller of sign_below must call the scrub right after it, at the
same depth. A call the walk cannot follow, a cycle or an unknown stack pointer
change fails. verify-wifi-link.py --hub runs it on every image that signs."""
import argparse
from pathlib import Path
import re
import subprocess
import sys

from linked_code import native_instructions, parse_functions
from rust_open_stack import BRANCHES, frame_bytes

ROOT = Path(__file__).resolve().parents[1]
BELOW = "newt_hub_protocol::ecdsa::sign_below"
PUBLIC_BELOW = "newt_hub_protocol::ecdsa::public_below"
PUBLIC = "nb_p256_public"
SIGN = "nb_p256_sign"
SENSITIVE = {BELOW: SIGN, PUBLIC_BELOW: PUBLIC}
SCRUB = "nb_p256_scrub"
TLS = "newt_c3_board::tls_frame::"
DRAW = "newt_c3_board::hub_p256::draw_into"
BLIND = "newt_c3_board::hub_p256::blind_into"
# mbedTLS hands the point multiplication its blinding callback, never the
# nonces'.
MULTIPLY = "mbedtls_ecp_mul_restartable"
# Every function the one pointer called here can hold.
INDIRECT = {
    "heap_caps_alloc_failed": (),  # a callback nothing registers
    # Hub passes sign under lend_hub's pair; Check's lend installs the other.
    "mbedtls_calloc": (TLS + "calloc", TLS + "hub_calloc", "esp_mbedtls_mem_calloc"),
    "mbedtls_free": (TLS + "free", TLS + "hub_free", "esp_mbedtls_mem_free"),
    "mbedtls_platform_zeroize": ("memset",),
    "mbedtls_mpi_mul_mod": ("ecp_mod_p256",),
    "mbedtls_mpi_core_fill_random": (DRAW, BLIND),
    # The pinned C3 SHA path uses the AHB v1 GDMA HAL for long inputs.
    # gdma_ahb_hal_init installs these handlers; C3 has no burst-size handler.
    "gdma_hal_clear_intr": ("gdma_ahb_hal_clear_intr",),
    "gdma_hal_connect_peri": ("gdma_ahb_hal_connect_peri",),
    "gdma_hal_disconnect_peri": ("gdma_ahb_hal_disconnect_peri",),
    "gdma_hal_enable_burst": ("gdma_ahb_hal_enable_burst",),
    "gdma_hal_enable_intr": ("gdma_ahb_hal_enable_intr",),
    "gdma_hal_set_burst_size": (),
    "gdma_hal_set_priority": ("gdma_ahb_hal_set_priority",),
    "gdma_hal_start_with_desc": ("gdma_ahb_hal_start_with_desc",),
    "gdma_del_channel": ("gdma_del_rx_channel", "gdma_del_tx_channel"),
}
# Never return, or print only on the way there: a panic restarts the reader.
# The heap logs only an allocation flag it refuses, and mbedTLS passes none.
ENDS = re.compile(r"abort|esp_rom_printf|esp_log|esp_log_timestamp|__assert_func|__stack_chk_fail|panic_abort|esp_system_abort|_Unwind_\w+|core::panicking::.*")
# The multiplier splits an operand it cannot hold, so above 1,536 bits it calls
# itself. A P-256 product has 512.
TOO_WIDE = re.compile(r"mpi_mult_mpi_overlong.*")
# ROM and runtime leaves, which the image holds no code for. Accepted: the
# scrub's margin over the walked depth covers theirs.
LEAVES = {"memcpy", "memset", "memcmp", "memmove", "strlen", "strcmp", "__clzsi2", "__ffssi2", "__bswapsi2", "__udivdi3",
          "Cache_Get_ICache_Line_Size", "esp_rom_get_cpu_ticks_per_us", "esp_rom_route_intr_matrix", "esprv_int_disable"}


def calls(name, body):
    """The functions the body calls or jumps to, and how many calls the image
    does not resolve."""
    found, unresolved = set(), 0
    for opcode, operands, line in native_instructions(body):
        if operands == "zero":
            continue  # a weak hook that nothing defines: its call is never reached
        target = re.search(r"<(.+?)(\+0x[0-9a-f]+)?>\s*$", line)
        if target and (opcode in ("jal", "jalr", "j", "jr") or opcode in BRANCHES):
            if target[1] != name or not target[2]:
                found.add(target[1])
        elif not target and opcode in ("jalr", "jr") and operands != "ra":
            unresolved += 1
    return found, unresolved


# LLVM's RISC-V size outliner uses x5 (t0) as the return address. Inlining
# a proved straight-line outline in its caller also charges its SP adjustment
# to all subsequent calls. Treating it as an ordinary child can undercount.
OUTLINE = re.compile(r"OUTLINED_FUNCTION_\d+")
MOVES = {"addi", "add", "sub", "li", "mv", "lui", "auipc", "andi", "and",
         "or", "ori", "xor", "xori", "slli", "srli", "srai", "not",
         "lb", "lbu", "lh", "lhu", "lw"}
STORES = {"sb", "sh", "sw"}


def literal_outlines(functions):
    outlines = {}
    for name, body in functions.items():
        if not OUTLINE.fullmatch(name):
            continue
        instructions = list(native_instructions(body))
        if not instructions or instructions[-1][:2] != ("jr", "t0") or "<" in instructions[-1][2]:
            continue
        if all(op in STORES or (op in MOVES and args.split(",", 1)[0] != "t0")
               for op, args, _ in instructions[:-1]):
            outlines[name] = [line for _, _, line in instructions[:-1]]
    return outlines


def expand_outlines(functions):
    outlines = literal_outlines(functions)
    if not outlines:
        return functions
    expanded = {}
    for name, body in functions.items():
        if not any("OUTLINED_FUNCTION_" in line for line in body):
            expanded[name] = body
            continue
        instructions = list(native_instructions(body))
        expanded[name] = []
        for index, (op, args, line) in enumerate(instructions):
            target = re.search(r"<(OUTLINED_FUNCTION_\d+)>\s*$", line)
            direct = op == "jal" and re.fullmatch(r"t0,[0-9a-f]+ <OUTLINED_FUNCTION_\d+>", args)
            long = (op == "jalr" and re.fullmatch(r"t0,-?\d+\(t0\)", args)
                    and index > 0 and instructions[index - 1][0] == "auipc"
                    and instructions[index - 1][1].startswith("t0,"))
            if target and (direct or long) and target[1] in outlines:
                expanded[name].extend(outlines[target[1]])
            else:
                expanded[name].append(line)
    return expanded


def deepest(functions, name, path=()):
    """The deepest chain from `name`, as (bytes, frames)."""
    if name in path:
        raise RuntimeError("Recursive: " + " -> ".join((*path[path.index(name):], name)))
    if ENDS.fullmatch(name) or TOO_WIDE.fullmatch(name) or name in LEAVES:
        return 0, ()
    if name not in functions:
        raise RuntimeError("No code: " + " -> ".join((*path, name)))
    targets, unresolved = calls(name, functions[name])
    if unresolved != (name in INDIRECT):
        raise RuntimeError(f"{unresolved} indirect calls: " + " -> ".join((*path, name)))
    if unresolved:
        targets |= set(INDIRECT[name])
        if MULTIPLY in path:
            targets.discard(DRAW)
    frame = frame_bytes(name, functions[name])
    below, chain = max((deepest(functions, target, (*path, name)) for target in sorted(targets)), default=(0, ()))
    return frame + below, ((name, frame), *chain)


def callers(functions):
    """Every call of sign_below, then nothing that could leave or move the
    stack pointer, then a call of the scrub. Neither is named anywhere else."""
    covered = set()
    for name, body in functions.items():
        sensitive = None
        for opcode, operands, line in native_instructions(body):
            target = re.search(r"<(.+)>\s*$", line)
            called = target[1] if target else None
            if called == SCRUB or called in SENSITIVE:
                if (sensitive is None) != (called != SCRUB) or opcode not in ("jal", "jalr"):
                    raise RuntimeError(f"{name} does not call the scrub after sign_below or public_below: {line}")
                if sensitive is None:
                    sensitive = called
                else:
                    covered.add(sensitive)
                    sensitive = None
            elif sensitive and (opcode[0] in "bj" or opcode == "ret" or operands.split(",")[0] == "sp"):
                raise RuntimeError(f"{name} does not scrub where it signed or derived: {line}")
        if sensitive:
            raise RuntimeError(f"{name} signs and never scrubs" if sensitive == BELOW else f"{name} derives and never scrubs")
    return covered


def zeroed(body):
    """Run the scrub: the bytes of its frame, which it must fill with zeros. An
    instruction outside this set, or one that reads a register it has not set
    itself, is not a wipe."""
    top = low = 0x3FCA0000
    registers, words = {"zero": 0, "sp": top}, set()
    code = {int(line.split(":")[0], 16): (opcode, operands, line)
            for opcode, operands, line in native_instructions(body)}
    after = dict(zip(sorted(code), sorted(code)[1:]))
    at, line = min(code), ""

    def value(text):
        return registers[text] if text in registers else int(text, 0)
    for _ in range(100_000):
        try:
            opcode, operands, line = code[at]
            operands = operands.split(",")
            at = after.get(at)
            if opcode == "ret":
                break
            if opcode in ("li", "mv", "add", "addi"):
                registers[operands[0]] = sum(map(value, operands[1:])) % 2**32
            elif opcode == "neg":
                registers[operands[0]] = -value(operands[1]) % 2**32
            elif opcode == "lui":
                registers[operands[0]] = (value(operands[1]) << 12) % 2**32
            elif opcode == "j" or opcode == "bne":
                if opcode == "j" or value(operands[0]) != value(operands[1]):
                    at = int(operands[-1].split()[0], 16)
            elif opcode == "sw" and value(operands[0]) == 0:
                offset, base = operands[1].rstrip(")").split("(")
                address = value(base) + int(offset)
                if address < registers["sp"]:
                    raise ValueError("below sp")
                words.add(address)
            else:
                raise ValueError(opcode)
        except (KeyError, ValueError):
            raise RuntimeError(f"The scrub is not a plain wipe: {line}") from None
        low = min(low, registers["sp"])
    else:
        raise RuntimeError("The scrub does not return")
    if registers["sp"] != top:
        raise RuntimeError("The scrub moves the stack pointer")
    if words != set(range(low, top, 4)):
        raise RuntimeError(f"The scrub zeroes {4 * len(words)} of its {top - low} bytes")
    return top - low


def check(disassembly):
    """None for an image that signs nothing."""
    functions = parse_functions(disassembly)
    active = {entry for entry, leaf in SENSITIVE.items() if leaf in functions or entry in functions}
    if not active and SCRUB not in functions:
        return None
    if not active:
        raise RuntimeError(f"0 functions are named {BELOW} or {PUBLIC_BELOW}")
    # A name two functions share would hide one of them from the walk.
    for name in sorted(active | {SCRUB, BLIND} | ({DRAW} if BELOW in active else set())):
        labels = len(re.findall(rf"^[0-9a-f]+ <{re.escape(name)}>:$", disassembly, re.MULTILINE))
        if labels != 1:
            raise RuntimeError(f"{labels} functions are named {name}")
    # The scrub interpreter follows machine addresses. Inlined instructions
    # retain the outline's addresses and are only valid for stack analysis.
    scrub = zeroed(functions[SCRUB])
    functions = expand_outlines(functions)
    missing = active - callers(functions)
    if missing:
        raise RuntimeError("Nothing calls " + ", ".join(name.rsplit("::", 1)[-1] for name in sorted(missing)))
    measured = [deepest(functions, entry) for entry in sorted(active)]
    depth, chain = max(measured)
    if depth > scrub:
        operation = "A signature" if chain[0][0] == BELOW else "A public key derivation"
        raise RuntimeError(f"{operation} reaches {depth} bytes, the scrub {scrub}:\n{chain}")
    return depth, scrub, chain


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("elf", type=Path)
    objdump = ROOT / ".toolchain/platformio/packages/toolchain-riscv32-esp/bin/riscv32-esp-elf-objdump"
    result = check(subprocess.run([objdump, "-d", "-C", parser.parse_args().elf], check=True,
                                  capture_output=True, text=True).stdout)
    if result is None:
        print("PASS the image signs nothing")
        return
    depth, scrub, chain = result
    print(f"PASS a secret P-256 operation reaches {depth} bytes, the scrub covers {scrub}")
    for name, frame in chain:
        print(f"  {frame:4} {name}")


if __name__ == "__main__":
    sys.exit(main())
