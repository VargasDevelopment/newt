#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Private Hub PQ (ML-KEM-768 + FIPS-202 + X-Wing 0x647a) verification and
negative controls:
1. Compiles real rust/salamander/board/native/pq/nb_pq_mlkem.c under Clang
   ASan + UBSan and runs all 80/80 NIST ACVP FIPS 203 ML-KEM-768 KATs plus
   exhaustive OOM injection, 32/32 unaligned offsets, canaries, aliasing, and
   dirty-arena tests.
2. Compiles real rust/salamander/board/hub_pq.rs linked with nb_pq_mlkem.c and
   pinned x25519-dalek 3.0.0, running 80/80 ACVP + 3/3 IETF X-Wing (0x647a)
   KATs + 5/5 X-Wing negative controls (verified against independent Python
   RFC 7748 + hashlib SHA3-256 / SHAKE256).
3. Runs deliberate mutation negative controls (including removing scratch wipe,
   output wipe, alias checks, dirty-arena guard, short-scratch bound, and
   volatile zeroize body) plus Hub-off compile-guard checks."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PQ_DIR = ROOT / "rust/salamander/board/native/pq"
HUB_PQ_RS = ROOT / "rust/salamander/board/hub_pq.rs"
ACVP_JSON = ROOT / "tests/fixtures/pq/mlkem768-acvp-fips203.json"
XWING_JSON = ROOT / "tests/fixtures/pq/xwing-0x647a.json"
HARNESS_C = Path(__file__).with_suffix(".c")
HARNESS_RS = Path(__file__).with_suffix(".rs")
CLANG = ROOT / ".toolchain/llvm/bin/clang"
CARGO = ROOT / ".toolchain/rust/toolchain/bin/cargo"
RUSTC = ROOT / ".toolchain/rust/toolchain/bin/rustc"

XWING_LABEL = bytes([0x5C, 0x2E, 0x2F, 0x2F, 0x5E, 0x5C])
P25519 = (1 << 255) - 19

# Each (relative_file, before, after, expected_failing_case).
CONTROLS = [
    (
        "nb_pq_mlkem.c",
        "    if (rc != NB_PQ_OK) {\n        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);\n    }\n"
        "    nb_pq_zeroize(scratch, scratch_len);\n    return rc;\n}\n\nint nb_mlkem768_decaps(",
        "    if (rc != NB_PQ_OK) {\n        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);\n    }\n"
        "    return rc;\n}\n\nint nb_mlkem768_decaps(",
        "decaps_seed_wipe",
    ),
    (
        "nb_pq_mlkem.c",
        "    if (rc != NB_PQ_OK) {\n        nb_pq_zeroize(ct, NB_MLKEM768_CT_BYTES);\n"
        "        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);\n    }\n"
        "    nb_pq_zeroize(scratch, scratch_len);\n    return rc;\n}\n\nint nb_mlkem768_decaps_from_seed(",
        "    if (rc != NB_PQ_OK) {\n        nb_pq_zeroize(ct, NB_MLKEM768_CT_BYTES);\n"
        "        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);\n    }\n"
        "    return rc;\n}\n\nint nb_mlkem768_decaps_from_seed(",
        "acvp_encap",
    ),
    (
        "nb_pq_mlkem.c",
        "    if (rc != NB_PQ_OK) {\n        nb_pq_zeroize(ss, NB_MLKEM768_SS_BYTES);\n    }\n"
        "    nb_pq_zeroize(scratch, scratch_len);\n    return rc;\n}\n\nint nb_mlkem768_decaps(",
        "    nb_pq_zeroize(scratch, scratch_len);\n    return rc;\n}\n\nint nb_mlkem768_decaps(",
        "short_scratch",
    ),
    (
        "nb_pq_mlkem.c",
        "    if (any_writable_overlap(rw, 2u, ro, 2u)) {\n        return NB_PQ_ERR_ALIAS;\n    }\n"
        "    uint8_t *prefix = NULL;",
        "    (void)rw; (void)ro;\n    uint8_t *prefix = NULL;",
        "alias",
    ),
    (
        "nb_pq_mlkem.c",
        "    if (!arena_ready(arena)) {\n        return NB_PQ_ERR_LIFO;\n    }\n"
        "    const nb_span_t rw[] = {{ss, NB_MLKEM768_SS_BYTES}, {arena->buf, arena->cap}};",
        "    const nb_span_t rw[] = {{ss, NB_MLKEM768_SS_BYTES}, {arena->buf, arena->cap}};",
        "dirty_arena",
    ),
    (
        "nb_pq_mlkem.c",
        "    if (pad >= raw_len || (raw_len - pad) < min_aligned) return NB_PQ_ERR_OOM;",
        "    if (pad >= raw_len || (raw_len - pad) + 1u < min_aligned) return NB_PQ_ERR_OOM;",
        "short_scratch",
    ),
    (
        "nb_pq_mlkem.c",
        "    while (len--) {\n        *p++ = 0u;\n    }",
        "    (void)p;",
        "acvp_keygen",
    ),
    (
        "nb_pq_mlkem_config.h",
        "    if (a->pos > a->cap || aligned_sz > a->cap - a->pos) {\n        a->oom_count++;\n        return NULL;\n    }",
        "    if (a->pos > a->cap) { return NULL; }",
        "dirty_arena",
    ),
]

SCRUB_HARNESS = r"""
#include "nb_pq_mlkem.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ucontext.h>

static size_t measure_scrub(void (*fn)(void)) {
    _Alignas(16) static uint8_t stack[16384];
    static ucontext_t here, there;
    memset(stack, 0xff, sizeof(stack));
    getcontext(&there);
    there.uc_stack.ss_sp = stack;
    there.uc_stack.ss_size = sizeof(stack);
    there.uc_link = &here;
    makecontext(&there, fn, 0);
    swapcontext(&here, &there);
    size_t longest = 0u, run = 0u;
    for (size_t i = 0u; i < sizeof(stack); ++i) {
        run = stack[i] ? 0u : run + 1u;
        if (run > longest) longest = run;
    }
    return longest;
}

static uint8_t g_ct[NB_MLKEM768_CT_BYTES];
static uint8_t g_coins[NB_MLKEM768_KEYGEN_COINS_BYTES];
static uint8_t g_ss[NB_MLKEM768_SS_BYTES];
static _Alignas(32) uint8_t g_scratch[NB_MLKEM768_SCRATCH_DECAPS_SEED_ALIGNED];
static int g_rc;

static void call_decaps_from_seed(void) {
    g_rc = nb_mlkem768_decaps_from_seed(g_ss, g_ct, g_coins, g_scratch, sizeof(g_scratch));
}

static void call_shake256(void) {
    g_rc = nb_fips202_shake256(g_ss, sizeof(g_ss), g_coins, sizeof(g_coins));
}

int main(void) {
    size_t mlkem = measure_scrub(nb_pq_test_scrub_mlkem);
    size_t fips = measure_scrub(nb_pq_test_scrub_fips202);
    if (mlkem < 1856u) {
        fprintf(stderr, "FAIL stack_scrub_mlkem: wiped %zu < 1856 B\n", mlkem);
        return 1;
    }
    if (fips < 640u) {
        fprintf(stderr, "FAIL stack_scrub_fips202: wiped %zu < 640 B\n", fips);
        return 1;
    }
    memset(g_ct, 0x11, sizeof(g_ct));
    memset(g_coins, 0x22, sizeof(g_coins));
    size_t ep_dec = measure_scrub(call_decaps_from_seed);
    if (g_rc != NB_PQ_OK || ep_dec < 1856u) {
        fprintf(stderr, "FAIL entrypoint_scrub_decaps: rc=%d wiped %zu < 1856 B\n", g_rc, ep_dec);
        return 1;
    }
    size_t ep_shake = measure_scrub(call_shake256);
    if (g_rc != NB_PQ_OK || ep_shake < 640u) {
        fprintf(stderr, "FAIL entrypoint_scrub_shake256: rc=%d wiped %zu < 640 B\n", g_rc, ep_shake);
        return 1;
    }
    printf("PASS stack scrub proof: helpers=(%zu,%zu) B, entrypoints=(%zu,%zu) B\n",
           mlkem, fips, ep_dec, ep_shake);
    return 0;
}
"""

SCRUB_CONTROLS = [
    ("for (size_t i = 0u; i < NB_PQ_MLKEM_STACK_SCRUB_WORDS; ++i) below[i] = 0u;",
     "(void)below;", "stack_scrub_mlkem"),
    ("for (size_t i = 0u; i < NB_PQ_FIPS202_STACK_SCRUB_WORDS; ++i) below[i] = 0u;",
     "(void)below;", "stack_scrub_fips202"),
    ("if (rc == NB_PQ_OK) rc = nb_mlkem768_dec_arena(ss, ct, dk, &arena);\n"
     "        nb_pq_scrub_stack_mlkem();",
     "if (rc == NB_PQ_OK) rc = nb_mlkem768_dec_arena(ss, ct, dk, &arena);",
     "entrypoint_scrub_decaps"),
    ("nb_mlk768_int_shake256(out, outlen, inlen ? in : &empty, inlen);\n"
     "    nb_pq_scrub_stack_fips202();",
     "nb_mlk768_int_shake256(out, outlen, inlen ? in : &empty, inlen);",
     "entrypoint_scrub_shake256"),
]

RS_CONTROLS = [
    ("-4 => Err(PqError::InvalidPublicKey),", "-4 => Ok(()),", "InvalidPublicKey"),
    ("unsafe { nb_pq_zeroize(buf.as_mut_ptr(), buf.len()) }", "let _ = buf;", "rust_zeroize"),
]


def x25519_scalar_mult(k_bytes: bytes, u_bytes: bytes) -> bytes:
    """Pure-Python RFC 7748 X25519 Montgomery ladder (zero external deps)."""
    k_list = bytearray(k_bytes)
    k_list[0] &= 248
    k_list[31] &= 127
    k_list[31] |= 64
    k = int.from_bytes(k_list, "little")
    u_list = bytearray(u_bytes)
    u_list[31] &= 127
    u = int.from_bytes(u_list, "little") % P25519

    x_1 = u
    x_2, z_2, x_3, z_3, swap = 1, 0, u, 1, 0
    for t in range(254, -1, -1):
        k_t = (k >> t) & 1
        swap ^= k_t
        if swap:
            x_2, x_3 = x_3, x_2
            z_2, z_3 = z_3, z_2
        swap = k_t
        a = (x_2 + z_2) % P25519
        aa = (a * a) % P25519
        b = (x_2 - z_2) % P25519
        bb = (b * b) % P25519
        e = (aa - bb) % P25519
        c = (x_3 + z_3) % P25519
        d = (x_3 - z_3) % P25519
        da = (d * a) % P25519
        cb = (c * b) % P25519
        x_3 = pow((da + cb) % P25519, 2, P25519)
        z_3 = (x_1 * pow((da - cb) % P25519, 2, P25519)) % P25519
        x_2 = (aa * bb) % P25519
        z_2 = (e * (aa + 121665 * e)) % P25519
    if swap:
        x_2, x_3 = x_3, x_2
        z_2, z_3 = z_3, z_2
    res = (x_2 * pow(z_2, P25519 - 2, P25519)) % P25519
    return res.to_bytes(32, "little")


def xwing_combiner_py(ss_m: bytes, ss_x: bytes, ct_x: bytes, pk_x: bytes) -> bytes:
    return hashlib.sha3_256(ss_m + ss_x + ct_x + pk_x + XWING_LABEL).digest()


def build_kats_bin(dest: Path, mlk_ss_for_xw0: bytes) -> Path:
    acvp = json.loads(ACVP_JSON.read_text())
    xwing = json.loads(XWING_JSON.read_text())
    vecs = xwing["vectors"]
    out = bytearray(b"NBKAT001")
    out += struct.pack(
        "<6I",
        len(acvp["keygen"]),
        len(acvp["encap"]),
        len(acvp["decap"]),
        len(acvp["check_pk"]),
        len(acvp["check_sk"]),
        len(vecs),
    )
    for t in acvp["keygen"]:
        out += bytes.fromhex(t["d"]) + bytes.fromhex(t["z"])
        out += bytes.fromhex(t["ek"]) + bytes.fromhex(t["dk"])
    for t in acvp["encap"]:
        out += bytes.fromhex(t["ek"]) + bytes.fromhex(t["m"])
        out += bytes.fromhex(t["c"]) + bytes.fromhex(t["k"])
    for t in acvp["decap"]:
        out += bytes.fromhex(t["dk"]) + bytes.fromhex(t["c"]) + bytes.fromhex(t["k"])
    for t in acvp["check_pk"]:
        out += bytes.fromhex(t["ek"]) + bytes([1 if t["testPassed"] else 0])
    for t in acvp["check_sk"]:
        out += bytes.fromhex(t["dk"]) + bytes([1 if t["testPassed"] else 0])
    for v in vecs:
        out += (
            bytes.fromhex(v["seed"])
            + bytes.fromhex(v["eseed"])
            + bytes.fromhex(v["pk"])
            + bytes.fromhex(v["ct"])
            + bytes.fromhex(v["ss"])
        )

    # Independently derive the 4 X-Wing negative-control expected ss values using
    # RFC 7748 X25519 + FIPS 202 SHAKE256/SHA3-256 on vector 0.
    v0 = vecs[0]
    seed0 = bytes.fromhex(v0["seed"])
    eseed0 = bytes.fromhex(v0["eseed"])
    pk0 = bytes.fromhex(v0["pk"])
    ct0 = bytes.fromhex(v0["ct"])
    expanded0 = hashlib.shake_256(seed0).digest(96)
    z0, sk_x0 = expanded0[32:64], expanded0[64:96]
    pk_x0 = x25519_scalar_mult(sk_x0, bytes([9]) + bytes(31))
    assert pk_x0 == pk0[1184:1216], "Python X25519 pk_x0 mismatch"
    ct_x0 = ct0[1088:1120]
    ss_x0 = x25519_scalar_mult(sk_x0, ct_x0)
    assert xwing_combiner_py(mlk_ss_for_xw0, ss_x0, ct_x0, pk_x0) == bytes.fromhex(v0["ss"])

    bad_ctm = bytearray(ct0[:1088])
    bad_ctm[0] ^= 0x01
    rej_ss_m = hashlib.shake_256(z0 + bytes(bad_ctm)).digest(32)
    want_bad_ctm = xwing_combiner_py(rej_ss_m, ss_x0, ct_x0, pk_x0)

    bad_ctx = bytearray(ct_x0)
    bad_ctx[0] ^= 0x80
    want_bad_ctx = xwing_combiner_py(mlk_ss_for_xw0, x25519_scalar_mult(sk_x0, bytes(bad_ctx)), bytes(bad_ctx), pk_x0)

    zero32 = bytes(32)
    want_small_ctx = xwing_combiner_py(mlk_ss_for_xw0, x25519_scalar_mult(sk_x0, zero32), zero32, pk_x0)

    ek_x0 = eseed0[32:64]
    enc_ct_x0 = x25519_scalar_mult(ek_x0, bytes([9]) + bytes(31))
    assert enc_ct_x0 == ct_x0
    want_small_pkx = xwing_combiner_py(mlk_ss_for_xw0, x25519_scalar_mult(ek_x0, zero32), enc_ct_x0, zero32)

    out += want_bad_ctm + want_bad_ctx + want_small_ctx + want_small_pkx
    kats_bin = dest / "kats.bin"
    kats_bin.write_bytes(out)
    return kats_bin


def build_c(pq_copy: Path, out_bin: Path, extra_flags=()):
    cmd = [
        str(CLANG), "--no-default-config", "-std=c11", "-O2", "-g",
        "-Wall", "-Wextra", "-Werror", "-Wno-unused-function",
        "-DNB_PQ_HOST_TEST=1",
        "-fsanitize=address,undefined", "-fno-sanitize-recover=all",
        f"-I{pq_copy}", str(pq_copy / "nb_pq_mlkem.c"), str(HARNESS_C),
        "--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd",
        *extra_flags, "-o", str(out_bin),
    ]
    subprocess.run(cmd, check=True)


def run_c(binary: Path, kats_bin: Path) -> subprocess.CompletedProcess:
    env = {**os.environ, "ASAN_OPTIONS": "halt_on_error=1:abort_on_error=1", "UBSAN_OPTIONS": "halt_on_error=1"}
    return subprocess.run([str(binary), str(kats_bin)], capture_output=True, text=True, env=env, timeout=120)


def check_compile_guards(pq_copy: Path, work: Path):
    base = [str(CLANG), "--no-default-config", "-std=c11", "-fsyntax-only", f"-I{pq_copy}",
            str(pq_copy / "nb_pq_mlkem.c")]
    for label, flags, needle in (
        ("hub-off refusal", [], "requires NEWT_HUB_ENABLED"),
        ("ESP_PLATFORM+NB_PQ_HOST_TEST refusal", ["-DESP_PLATFORM=1", "-DNB_PQ_HOST_TEST=1", "-DNEWT_HUB_ENABLED=1"],
         "NB_PQ_HOST_TEST is host-only"),
        ("MLK_CONFIG_NO_ASM refusal", ["-DNB_PQ_HOST_TEST=1", "-DMLK_CONFIG_NO_ASM=1"], "without MLK_CONFIG_NO_ASM"),
        ("MLK_CONFIG_NO_ASM_VALUE_BARRIER refusal",
         ["-DNB_PQ_HOST_TEST=1", "-DMLK_CONFIG_NO_ASM_VALUE_BARRIER=1"], "MLK_CONFIG_NO_ASM_VALUE_BARRIER"),
    ):
        res = subprocess.run([*base, *flags], capture_output=True, text=True)
        assert res.returncode != 0 and needle in res.stderr, (label, res.returncode, res.stderr)
        print(f"PASS compile guard: {label}")


def run_scrub_check(pq_copy: Path, work: Path, tag: str) -> subprocess.CompletedProcess:
    src = work / f"scrub_{tag}.c"
    src.write_text(SCRUB_HARNESS)
    out_bin = work / f"scrub_{tag}"
    subprocess.run([
        str(CLANG), "--no-default-config", "-std=c11", "-O2", "-DNB_PQ_HOST_TEST=1",
        "-fsanitize=undefined", "-fno-sanitize-recover=all",
        f"-I{pq_copy}", str(pq_copy / "nb_pq_mlkem.c"), str(src),
        "--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd", "-o", str(out_bin),
    ], check=True)
    return subprocess.run([str(out_bin)], capture_output=True, text=True, timeout=60)


def run_rust_xwing_suite(pq_copy: Path, kats_bin: Path, work: Path, hub_pq_path: Path = HUB_PQ_RS,
                         check: bool = True) -> subprocess.CompletedProcess:
    obj = work / "nb_pq_mlkem.o"
    lib = work / "libnb_pq_mlkem.a"
    if not lib.exists():
        subprocess.run([
            str(CLANG), "--no-default-config", "-std=c11", "-O2", "-fPIC",
            "-Wall", "-Wextra", "-Werror", "-Wno-unused-function",
            "-DNB_PQ_HOST_TEST=1", f"-I{pq_copy}", "-c", str(pq_copy / "nb_pq_mlkem.c"), "-o", str(obj),
        ], check=True)
        subprocess.run(["ar", "rcs", str(lib), str(obj)], check=True)

    proj = work / "rust-pq-test"
    (proj / "src").mkdir(parents=True, exist_ok=True)
    (proj / "src/main.rs").write_text(HARNESS_RS.read_text().replace("/*HUB_PQ*/", str(hub_pq_path)))
    (proj / "build.rs").write_text(
        f'fn main() {{ println!("cargo:rustc-link-search=native={work}"); '
        'println!("cargo:rustc-link-lib=static=nb_pq_mlkem"); }\n'
    )
    if not (proj / "Cargo.toml").exists():
        import hub_inputs
        import hub_workspace
        hub_inputs.bound_files(ROOT)
        (proj / "Cargo.toml").write_text(
            '[package]\nname = "hub-pq-test"\nversion = "0.0.0"\nedition = "2024"\n\n'
            '[dependencies]\nx25519-dalek = { version = "=3.0.0", default-features = false, features = ["static_secrets"] }\n\n'
            + hub_workspace.patches(ROOT)
        )
        shutil.copyfile(ROOT / "rust/Hub.lock", proj / "Cargo.lock")
    env = {
        **os.environ,
        "RUSTC": str(RUSTC),
        "CARGO_NET_OFFLINE": "true",
        "CARGO_HOME": str(work / "cargo-home"),
        "TMPDIR": str(work),
    }
    return subprocess.run(
        [str(CARGO), "run", "--offline", "--quiet", "--target-dir", str(work / "target"), "--", str(kats_bin)],
        cwd=proj, env=env, check=check, capture_output=not check, text=True, timeout=180,
    )


def compute_xw0_mlk_ss(pq_copy: Path, work: Path) -> bytes:
    """Compute ML-KEM-768 ss for X-Wing vector 0 via real nb_pq_mlkem.c, cross-checked against v0['ss']."""
    v0 = json.loads(XWING_JSON.read_text())["vectors"][0]
    probe = work / "xw0_ss.c"
    probe.write_text(
        '#include "nb_pq_mlkem.h"\n#include <stdio.h>\n'
        'int main(void){static uint8_t s[17951],ct[1088],ss[32];'
        f'const uint8_t pk[1184]={{{",".join(str(b) for b in bytes.fromhex(v0["pk"])[:1184])}}};'
        f'const uint8_t m[32]={{{",".join(str(b) for b in bytes.fromhex(v0["eseed"])[:32])}}};'
        'if(nb_mlkem768_encaps_from_seed(ct,ss,pk,m,s,sizeof(s))!=0)return 1;'
        'for(int i=0;i<32;i++)printf("%02x",ss[i]);return 0;}\n'
    )
    out_bin = work / "xw0_ss"
    subprocess.run([
        str(CLANG), "--no-default-config", "-std=c11", "-O2", "-DNB_PQ_HOST_TEST=1",
        f"-I{pq_copy}", str(pq_copy / "nb_pq_mlkem.c"), str(probe),
        "--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd", "-o", str(out_bin),
    ], check=True)
    return bytes.fromhex(subprocess.check_output([str(out_bin)], text=True).strip())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    args.scratch_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="hub-pq-controls-", dir=args.scratch_root) as tmp:
        work = Path(tmp)
        pq_copy = work / "pq"
        shutil.copytree(PQ_DIR, pq_copy)
        check_compile_guards(pq_copy, work)
        mlk_ss0 = compute_xw0_mlk_ss(pq_copy, work)
        kats_bin = build_kats_bin(work, mlk_ss0)

        clean_bin = work / "pq_asan_clean"
        build_c(pq_copy, clean_bin)
        res = run_c(clean_bin, kats_bin)
        assert res.returncode == 0, res.stdout + res.stderr
        print(res.stdout, end="")

        sres = run_scrub_check(pq_copy, work, "clean")
        assert sres.returncode == 0, sres.stdout + sres.stderr
        print(sres.stdout, end="")

        run_rust_xwing_suite(pq_copy, kats_bin, work)

        originals = {name: (pq_copy / name).read_text() for name in ("nb_pq_mlkem.c", "nb_pq_mlkem_config.h")}
        for idx, (rel, before, after, want_case) in enumerate(CONTROLS):
            src = originals[rel]
            assert src.count(before) == 1, f"control anchor count != 1 in {rel}: {before!r}"
            (pq_copy / rel).write_text(src.replace(before, after, 1))
            try:
                mut_bin = work / f"pq_asan_mut_{idx}"
                build_c(pq_copy, mut_bin)
                mres = run_c(mut_bin, kats_bin)
                assert mres.returncode != 0 and f"FAIL {want_case}:" in mres.stderr, (
                    idx, want_case, mres.returncode, mres.stdout, mres.stderr
                )
                print(f"PASS control #{idx + 1} ({want_case}): {mres.stderr.strip()}")
            finally:
                (pq_copy / rel).write_text(src)

        c_src = originals["nb_pq_mlkem.c"]
        for idx, (before, after, want_case) in enumerate(SCRUB_CONTROLS):
            assert c_src.count(before) == 1, f"scrub anchor count != 1: {before!r}"
            (pq_copy / "nb_pq_mlkem.c").write_text(c_src.replace(before, after, 1))
            try:
                mres = run_scrub_check(pq_copy, work, f"mut_{idx}")
                assert mres.returncode != 0 and f"FAIL {want_case}:" in mres.stderr, (
                    idx, want_case, mres.returncode, mres.stdout, mres.stderr
                )
                print(f"PASS scrub control #{idx + 1} ({want_case}): {mres.stderr.strip()}")
            finally:
                (pq_copy / "nb_pq_mlkem.c").write_text(c_src)

        rs_orig = HUB_PQ_RS.read_text()
        rs_copy = work / "hub_pq_mut.rs"
        for idx, (before, after, needle) in enumerate(RS_CONTROLS):
            assert rs_orig.count(before) == 1, f"Rust anchor count != 1: {before!r}"
            rs_copy.write_text(rs_orig.replace(before, after, 1))
            mres = run_rust_xwing_suite(pq_copy, kats_bin, work, hub_pq_path=rs_copy, check=False)
            assert mres.returncode != 0 and needle in (mres.stderr + mres.stdout), (
                idx, needle, mres.returncode, mres.stdout, mres.stderr
            )
            print(f"PASS Rust control #{idx + 1} ({needle})")

        total = len(CONTROLS) + len(SCRUB_CONTROLS) + len(RS_CONTROLS)
        print(f"PASS Hub PQ controls ({total}/{total} mutation controls + 4/4 compile guards)")


if __name__ == "__main__":
    main()
