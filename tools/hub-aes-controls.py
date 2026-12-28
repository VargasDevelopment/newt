#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Private Hub AES-256 hardware shim verification and negative controls:
1. Checks hub_crypto.h compile guards (NEWT_HUB_ENABLED and MBEDTLS_AES_ALT).
2. Compiles real rust/salamander/board/native/hub_crypto.h under Clang++ ASan +
   UBSan and verifies NIST FIPS 197 (AES-128 & AES-256), NIST SP 800-38A F.1.5,
   context free/zeroize, fault fail-closed output wipe, and NULL guards.
3. Compiles real rust/salamander/board/hub_aes.rs linked with hub_crypto.h and
   verifies FIPS 197, 4/4 RFC 8452 Appendix C.2 AES-256-GCM-SIV vectors,
   sticky/caller fail-closed latching, and Drop volatile key zeroization.
4. Runs deliberate mutation negative controls across hub_crypto.h and
   hub_aes.rs proving each check/wipe catches its removal."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
HUB_CRYPTO_H = ROOT / "rust/salamander/board/native/hub_crypto.h"
HUB_AES_RS = ROOT / "rust/salamander/board/hub_aes.rs"
HARNESS_CPP = Path(__file__).with_suffix(".cpp")
HARNESS_RS = Path(__file__).with_suffix(".rs")
CLANGXX = ROOT / ".toolchain/llvm/bin/clang++"
RUSTC = ROOT / ".toolchain/rust/toolchain/bin/rustc"

STUB_AES_H = """#pragma once
#include <cstddef>
#ifndef NB_AES_TEST_NO_ALT
#define MBEDTLS_AES_ALT 1
#endif
#define MBEDTLS_AES_ENCRYPT 1
struct mbedtls_aes_context {
    unsigned int key_bytes;
    unsigned char key[32];
    int live;
};
extern "C" {
void mbedtls_aes_init(mbedtls_aes_context* ctx);
void mbedtls_aes_free(mbedtls_aes_context* ctx);
int mbedtls_aes_setkey_enc(mbedtls_aes_context* ctx, const unsigned char* key, unsigned int keybits);
int mbedtls_aes_crypt_ecb(mbedtls_aes_context* ctx, int mode,
                          const unsigned char input[16], unsigned char output[16]);
}
"""

STUB_SHA256_H = """#pragma once
#include <cstddef>
struct alignas(4) mbedtls_sha256_context { unsigned char opaque[116]; };
extern "C" {
void mbedtls_sha256_init(mbedtls_sha256_context*);
void mbedtls_sha256_free(mbedtls_sha256_context*);
int mbedtls_sha256_starts(mbedtls_sha256_context*, int);
int mbedtls_sha256_update(mbedtls_sha256_context*, const unsigned char*, std::size_t);
int mbedtls_sha256_finish(mbedtls_sha256_context*, unsigned char*);
}
"""

STUB_PLAT_H = """#pragma once
#include <cstddef>
extern "C" void mbedtls_platform_zeroize(void* buf, std::size_t len);
"""

CPP_CONTROLS = [
    ("mbedtls_platform_zeroize(output, 16);\n    }\n    mbedtls_platform_zeroize(out_block",
     "(void)output;\n    }\n    mbedtls_platform_zeroize(out_block", "ecb_fault_output_wipe"),
    ("mbedtls_platform_zeroize(&aes, sizeof(aes));", "(void)aes;", "ctx_wipe"),
    ("mbedtls_aes_free(&aes);", "(void)aes;", "ctx_free"),
    ("if (!result) result = mbedtls_aes_crypt_ecb", "result = mbedtls_aes_crypt_ecb", "setkey_fault"),
    ("mbedtls_aes_crypt_ecb(&aes, MBEDTLS_AES_ENCRYPT, in_block, out_block);",
     "mbedtls_aes_crypt_ecb(&aes, MBEDTLS_AES_ENCRYPT, input, out_block);", "dram_staging"),
    ("mbedtls_platform_zeroize(in_block, sizeof(in_block));", "(void)in_block;", "staging_wipe"),
    ("mbedtls_platform_zeroize(out_block, sizeof(out_block));", "(void)out_block;", "staging_wipe"),
    ("return nb_hub_aes_block_bits(key, 256, input, output);",
     "return nb_hub_aes_block_bits(key, 128, input, output);", "fips197_aes256"),
    ("if (!key || !input || !output) {\n        if (output) mbedtls_platform_zeroize(output, 16);\n        return -1;\n    }",
     "if (!key || !input || !output) return 0;", "null_args"),
]

RS_CONTROLS = [
    ("wipe_bytes(&mut self.key);", "let _ = &mut self.key;", "drop_key_wipe"),
    ("if self.failed.get() {", "if false {", "sticky_latch"),
    ("if self.failed.get() {\n            wipe_bytes(output);",
     "if self.failed.get() {\n            let _ = output;", "sticky_latch"),
    ("if latch.get() || self.failed.get() {\n            wipe_bytes(output);\n            latch.set(true);\n            self.failed.set(true);",
     "if latch.get() || self.failed.get() {\n            wipe_bytes(output);\n            latch.set(true);", "caller_latch"),
    ("if latch.get() || self.failed.get() {\n            wipe_bytes(output);",
     "if latch.get() || self.failed.get() {\n            let _ = output;", "caller_latch"),
    ("if self.encrypt_block_into(input, output).is_err() {\n            latch.set(true);\n        }",
     "let _ = self.encrypt_block_into(input, output);", "caller_latch"),
    ("if rc == 0 {", "if rc <= 0 {", "rust_fault_closed"),
]


def setup_headers(inc: Path):
    mb = inc / "mbedtls"
    mb.mkdir(parents=True, exist_ok=True)
    (mb / "aes.h").write_text(STUB_AES_H)
    (mb / "sha256.h").write_text(STUB_SHA256_H)
    (mb / "platform_util.h").write_text(STUB_PLAT_H)


def check_compile_guards(inc: Path):
    base = [str(CLANGXX), "--no-default-config", "-std=c++17", "-x", "c++", "-fsyntax-only",
            f"-I{inc}", str(inc / "hub_crypto.h")]
    for label, flags, needle in (
        ("hub-off refusal", [], "requires NEWT_HUB_ENABLED"),
        ("no-MBEDTLS_AES_ALT refusal", ["-DNEWT_HUB_ENABLED=1", "-DNB_AES_TEST_NO_ALT=1"],
         "hardware AES block engine"),
    ):
        res = subprocess.run([*base, *flags], capture_output=True, text=True)
        assert res.returncode != 0 and needle in res.stderr, (label, res.returncode, res.stderr)
        print(f"PASS compile guard: {label}")


def build_and_run_cpp(inc: Path, out_bin: Path) -> subprocess.CompletedProcess:
    subprocess.run([
        str(CLANGXX), "--no-default-config", "-std=c++17", "-O2", "-g",
        "-DNEWT_HUB_ENABLED=1", "-Wall", "-Wextra", "-Werror",
        "-fsanitize=address,undefined", "-fno-sanitize-recover=all",
        f"-I{inc}", str(HARNESS_CPP),
        "--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd", "-o", str(out_bin),
    ], check=True)
    env = {**os.environ, "ASAN_OPTIONS": "halt_on_error=1:abort_on_error=1", "UBSAN_OPTIONS": "halt_on_error=1"}
    return subprocess.run([str(out_bin)], capture_output=True, text=True, env=env, timeout=60)


def build_and_run_rust(inc: Path, work: Path, rs_copy: Path, tag: str) -> subprocess.CompletedProcess:
    obj = work / f"aes_stub_{tag}.o"
    lib = work / f"libaes_stub_{tag}.a"
    subprocess.run([
        str(CLANGXX), "--no-default-config", "-std=c++17", "-O2", "-fPIC",
        "-DNEWT_HUB_ENABLED=1", "-DNB_AES_LIB_ONLY=1", "-Wall", "-Wextra", "-Werror",
        f"-I{inc}", "-c", str(HARNESS_CPP), "-o", str(obj),
    ], check=True)
    subprocess.run(["ar", "rcs", str(lib), str(obj)], check=True)
    main_rs = work / f"main_{tag}.rs"
    main_rs.write_text(HARNESS_RS.read_text().replace("/*HUB_AES*/", str(rs_copy)))
    out_bin = work / f"aes_rs_{tag}"
    subprocess.run([
        str(RUSTC), "--edition=2024", "-O", str(main_rs),
        "-L", f"native={work}", "-l", f"static=aes_stub_{tag}", "-l", "stdc++",
        "-o", str(out_bin),
    ], check=True)
    return subprocess.run([str(out_bin)], capture_output=True, text=True, timeout=60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    args.scratch_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="hub-aes-controls-", dir=args.scratch_root) as tmp:
        work = Path(tmp)
        inc = work / "inc"
        setup_headers(inc)
        good_h = HUB_CRYPTO_H.read_text()
        good_rs = HUB_AES_RS.read_text()
        (inc / "hub_crypto.h").write_text(good_h)
        rs_copy = work / "hub_aes.rs"
        rs_copy.write_text(good_rs)

        check_compile_guards(inc)

        res_cpp = build_and_run_cpp(inc, work / "aes_cpp_clean")
        assert res_cpp.returncode == 0, res_cpp.stdout + res_cpp.stderr
        print(res_cpp.stdout, end="")

        res_rs = build_and_run_rust(inc, work, rs_copy, "clean")
        assert res_rs.returncode == 0, res_rs.stdout + res_rs.stderr
        print(res_rs.stdout, end="")

        for idx, (before, after, want_case) in enumerate(CPP_CONTROLS):
            assert good_h.count(before) == 1, f"C++ control anchor count != 1: {before!r}"
            (inc / "hub_crypto.h").write_text(good_h.replace(before, after, 1))
            try:
                mres = build_and_run_cpp(inc, work / f"aes_cpp_mut_{idx}")
                assert mres.returncode != 0 and f"FAIL {want_case}:" in mres.stderr, (
                    idx, want_case, mres.returncode, mres.stdout, mres.stderr
                )
                print(f"PASS C++ control #{idx + 1} ({want_case}): {mres.stderr.strip()}")
            finally:
                (inc / "hub_crypto.h").write_text(good_h)

        for idx, (before, after, want_case) in enumerate(RS_CONTROLS):
            assert good_rs.count(before) == 1, f"Rust control anchor count != 1: {before!r}"
            rs_copy.write_text(good_rs.replace(before, after, 1))
            try:
                mres = build_and_run_rust(inc, work, rs_copy, f"mut_{idx}")
                assert mres.returncode != 0 and f"FAIL {want_case}:" in mres.stderr, (
                    idx, want_case, mres.returncode, mres.stdout, mres.stderr
                )
                print(f"PASS Rust control #{idx + 1} ({want_case}): {mres.stderr.strip()}")
            finally:
                rs_copy.write_text(good_rs)

        total = len(CPP_CONTROLS) + len(RS_CONTROLS)
        print(f"PASS Hub AES-256 controls ({total}/{total} mutation controls + 2/2 compile guards)")


if __name__ == "__main__":
    main()
