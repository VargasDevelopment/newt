#!/usr/bin/env python3
"""Private Hub P-256 test: compiles the real p256.h for the host against a stub
mbedTLS that fails at every step in turn, then each control with one check or
wipe removed, which must fail the named case. The stub does no arithmetic: the
answers of the real mbedTLS are not covered here."""
import argparse
import importlib
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "rust/salamander/board/native/p256.h"
HEADERS = ("mbedtls/ecdsa.h", "mbedtls/platform_util.h")

SDK = r"""
#pragma once
#include <cstddef>
#include <cstdint>
#define MBEDTLS_PRIVATE(name) private_##name
using mbedtls_mpi_uint = std::uint32_t;
struct mbedtls_mpi { mbedtls_mpi_uint* private_p; signed short private_s; unsigned short private_n; };
struct mbedtls_ecp_point { int live; };
struct mbedtls_ecp_group { int live; mbedtls_ecp_point G; };
enum { MBEDTLS_ECP_DP_SECP256R1 = 3, MBEDTLS_ECP_PF_UNCOMPRESSED = 0, MBEDTLS_ERR_ECP_INVALID_KEY = -0x4C80, MBEDTLS_ERR_ECP_VERIFY_FAILED = -0x4E00,
       MBEDTLS_ERR_MPI_ALLOC_FAILED = -0x10 };
extern "C" {
void mbedtls_ecp_group_init(mbedtls_ecp_group*);
void mbedtls_ecp_group_free(mbedtls_ecp_group*);
int mbedtls_ecp_group_load(mbedtls_ecp_group*, int);
void mbedtls_ecp_point_init(mbedtls_ecp_point*);
void mbedtls_ecp_point_free(mbedtls_ecp_point*);
void mbedtls_mpi_init(mbedtls_mpi*);
void mbedtls_mpi_free(mbedtls_mpi*);
int mbedtls_mpi_read_binary(mbedtls_mpi*, const unsigned char*, std::size_t);
int mbedtls_mpi_write_binary(const mbedtls_mpi*, unsigned char*, std::size_t);
int mbedtls_ecp_point_read_binary(const mbedtls_ecp_group*, mbedtls_ecp_point*, const unsigned char*, std::size_t);
int mbedtls_ecp_check_pubkey(const mbedtls_ecp_group*, const mbedtls_ecp_point*);
int mbedtls_ecdsa_verify(mbedtls_ecp_group*, const unsigned char*, std::size_t, const mbedtls_ecp_point*,
                         const mbedtls_mpi*, const mbedtls_mpi*);
using mbedtls_f_rng_t = int(void*, unsigned char*, std::size_t);
int mbedtls_ecp_check_privkey(const mbedtls_ecp_group*, const mbedtls_mpi*);
int mbedtls_ecp_mul_restartable(mbedtls_ecp_group*, mbedtls_ecp_point*, const mbedtls_mpi*,
                                const mbedtls_ecp_point*, mbedtls_f_rng_t*, void*, void*);
int mbedtls_ecp_point_write_binary(const mbedtls_ecp_group*, const mbedtls_ecp_point*, int,
                                   std::size_t*, unsigned char*, std::size_t);
int mbedtls_ecdsa_sign_restartable(mbedtls_ecp_group*, mbedtls_mpi*, mbedtls_mpi*, const mbedtls_mpi*,
                                   const unsigned char*, std::size_t, mbedtls_f_rng_t*, void*, mbedtls_f_rng_t*,
                                   void*, void*);
void mbedtls_platform_zeroize(void*, std::size_t);
}
"""

TEST = r"""
#include "p256.h"
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <iterator>
#include <ucontext.h>
namespace {
const char* name;
int live, step, failStep, failWith, draws, rejects, blinds, blindFails;
bool drawFails;
const void* limbs;
bool limbsFreed, limbsWiped;
std::uint8_t secretSeen[32], bytes[65], out[65];

void need(bool condition, const char* message) {
  if (!condition) { std::printf("FAIL %s: %s\n", name, message); std::exit(1); }
}
void fresh(const char* label, int failingStep = 0, int error = 0) {
  name = label; live = step = draws = rejects = blinds = blindFails = 0; failStep = failingStep; failWith = error;
  drawFails = limbsFreed = limbsWiped = false; limbs = nullptr;
  for (std::size_t at = 0; at < sizeof(bytes); at++) bytes[at] = std::uint8_t(at * 7 + 1);
  bytes[0] = 4;
  std::memset(out, 0, sizeof(out));
}
int next() { return ++step == failStep ? failWith : 0; }
int draw(void* context, unsigned char* to, std::size_t length) {
  need(context == &draws && length == 32, "the draw lost its context");
  std::memset(to, 9, length); draws++;
  return drawFails ? -1 : 0;
}
int blind(void* context, unsigned char* to, std::size_t length) {
  need(context == &blinds && length == 32, "the blinding lost its context");
  std::memset(to, 1, length);
  return ++blinds == blindFails ? -1 : 0;
}
bool sign() {
  const bool signed_ = nb_p256_sign(bytes, bytes + 32, draw, &draws, blind, &blinds, out);
  need(live == 0, "an SDK object leaked");
  need(!limbsFreed, "the secret reached the allocator");
  need(limbs == nullptr || limbsWiped, "the secret was not wiped");
  return signed_;
}
int public_point() {
  const int result = nb_p256_public(bytes, blind, &blinds, out);
  need(live == 0, "an SDK object leaked");
  need(limbs == nullptr || limbsWiped, "the private scalar was not wiped");
  return result;
}
// The bytes the scrub zeroes on a stack of its own, which starts all ones.
std::size_t wiped() {
  alignas(16) static std::uint8_t stack[16384];
  static ucontext_t here, there;
  std::memset(stack, 0xff, sizeof(stack));
  getcontext(&there);
  there.uc_stack.ss_sp = stack; there.uc_stack.ss_size = sizeof(stack); there.uc_link = &here;
  makecontext(&there, nb_p256_scrub, 0);
  swapcontext(&here, &there);
  std::size_t longest = 0, run = 0;
  for (std::uint8_t byte : stack) { run = byte ? 0 : run + 1; longest = run > longest ? run : longest; }
  return longest;
}
int point() { const int code = nb_p256_point(bytes); need(live == 0, "an SDK object leaked"); return code; }
int verify() { const int code = nb_p256_verify(bytes, bytes, bytes); need(live == 0, "an SDK object leaked"); return code; }
}
extern "C" {
void mbedtls_ecp_group_init(mbedtls_ecp_group* g) { g->live = 1; live++; }
void mbedtls_ecp_group_free(mbedtls_ecp_group* g) { need(g->live == 1, "freed twice"); g->live = 0; live--; }
int mbedtls_ecp_group_load(mbedtls_ecp_group* g, int id) {
  need(g->live == 1 && id == MBEDTLS_ECP_DP_SECP256R1, "another curve"); return next(); }
void mbedtls_ecp_point_init(mbedtls_ecp_point* p) { p->live = 1; live++; }
void mbedtls_ecp_point_free(mbedtls_ecp_point* p) { need(p->live == 1, "freed twice"); p->live = 0; live--; }
// An mpi counts as live only while it holds limbs, as the real one does.
void mbedtls_mpi_init(mbedtls_mpi* x) { *x = {nullptr, 1, 0}; }
void mbedtls_mpi_free(mbedtls_mpi* x) {
  if (x->private_p && x->private_p == limbs) { limbsFreed = true; return; }
  if (x->private_p) { std::free(x->private_p); live--; }
  *x = {nullptr, 1, 0};
}
static int grow(mbedtls_mpi* x) {
  x->private_p = static_cast<mbedtls_mpi_uint*>(std::calloc(8, 4)); x->private_n = 8; live++; return next(); }
int mbedtls_mpi_read_binary(mbedtls_mpi* x, const unsigned char*, std::size_t n) { need(n == 32, "another length"); return grow(x); }
int mbedtls_mpi_write_binary(const mbedtls_mpi* x, unsigned char* to, std::size_t n) {
  need(n == 32 && x->private_n == 8, "wrote no number"); std::memset(to, int(x->private_p[0]), n); return next(); }
int mbedtls_ecp_point_read_binary(const mbedtls_ecp_group*, mbedtls_ecp_point*, const unsigned char* from, std::size_t n) {
  need(from == bytes && n == 65, "another encoding"); return next(); }
int mbedtls_ecp_check_pubkey(const mbedtls_ecp_group*, const mbedtls_ecp_point*) { return next(); }
int mbedtls_ecdsa_verify(mbedtls_ecp_group*, const unsigned char*, std::size_t n, const mbedtls_ecp_point*,
                         const mbedtls_mpi* r, const mbedtls_mpi* s) {
  need(n == 32 && r->private_n == 8 && s->private_n == 8 && r != s, "another input"); return next(); }
int mbedtls_ecp_check_privkey(const mbedtls_ecp_group*, const mbedtls_mpi* d) {
  limbs = d->private_p; return next();
}
int mbedtls_ecp_mul_restartable(mbedtls_ecp_group* g, mbedtls_ecp_point* point, const mbedtls_mpi* d,
                                const mbedtls_ecp_point* base, mbedtls_f_rng_t* blindF, void* blindP, void* restart) {
  need(point->live == 1 && d->private_p == limbs && base == &g->G && !restart, "another derivation");
  need(blindF, "unblinded derivation");
  unsigned char scratch[32];
  if (blindF(blindP, scratch, sizeof(scratch))) return -1;
  return next();
}
int mbedtls_ecp_point_write_binary(const mbedtls_ecp_group*, const mbedtls_ecp_point*, int format,
                                   std::size_t* written, unsigned char* output, std::size_t capacity) {
  need(format == MBEDTLS_ECP_PF_UNCOMPRESSED && capacity == 65 && output == out, "another output");
  *written = capacity;
  output[0] = 4;
  return next();
}
int mbedtls_ecdsa_sign_restartable(mbedtls_ecp_group*, mbedtls_mpi* r, mbedtls_mpi* s, const mbedtls_mpi* d,
                                   const unsigned char* digest, std::size_t n, mbedtls_f_rng_t* f, void* p,
                                   mbedtls_f_rng_t* blindF, void* blindP, void* restart) {
  need(digest == bytes + 32 && n == 32 && !restart, "another input");
  limbs = d->private_p;
  need(d->private_s == 1 && d->private_n == 8, "another scalar");
  for (int at = 0; at < 32; at++) secretSeen[at] = std::uint8_t(d->private_p[7 - at / 4] >> (24 - 8 * (at % 4)));
  need(std::memcmp(secretSeen, bytes, 32) == 0, "another secret");
  unsigned char k[32];
  // A candidate at or above n is refused and the next one drawn. Each use of
  // the nonce is blinded.
  for (int at = 0; at <= rejects; at++) if (f(p, k, 32)) return -1;
  need(blindF && blindF != f, "unblinded");
  for (int at = 0; at < 2; at++) if (blindF(blindP, k, 32)) return -1;
  grow(r); step--; grow(s); step--;
  r->private_p[0] = 5; s->private_p[0] = 6;
  return next();
}
void mbedtls_platform_zeroize(void* at, std::size_t n) {
  if (at == limbs && n == 32) limbsWiped = true;
  std::memset(at, 0, n);
}
}
int main() {
  const int OOM = MBEDTLS_ERR_MPI_ALLOC_FAILED;
  fresh("point"); need(point() == 1 && step == 3, "a good point");
  for (int tag : {0, 2, 3, 6, 5}) {
    fresh("tag"); bytes[0] = std::uint8_t(tag);
    need(point() == 0 && verify() == 0 && step == 0, "another encoding reached the SDK");
  }
  fresh("off curve", 3, MBEDTLS_ERR_ECP_INVALID_KEY); need(point() == 0, "off the curve");
  for (int at = 1; at <= 3; at++) { fresh("point memory", at, OOM); need(point() == -1, "no memory read as an answer"); }

  fresh("verify"); need(verify() == 1 && step == 6, "a good signature");
  fresh("verify off curve", 3, MBEDTLS_ERR_ECP_INVALID_KEY); need(verify() == 0 && step == 3, "verified off the curve");
  fresh("forged", 6, MBEDTLS_ERR_ECP_VERIFY_FAILED); need(verify() == 0, "a forgery");
  for (int at = 1; at <= 6; at++) { fresh("verify memory", at, OOM); need(verify() == -1, "no memory read as an answer"); }

  fresh("sign"); need(sign() && draws == 1 && blinds == 2 && step == 4, "no signature");
  for (int at = 0; at < 64; at++) need(out[at] == (at < 32 ? 5 : 6), "r and s moved");
  for (int at = 1; at <= 4; at++) { fresh("sign memory", at, OOM); need(!sign(), "signed without memory"); }
  fresh("draw fails"); drawFails = true; need(!sign(), "signed without a nonce");

  fresh("retry"); rejects = 2; need(sign() && draws == 3, "no signature after a retry");
  for (int at = 1; at <= 2; at++) { fresh("blind fails"); blindFails = at; need(!sign(), "signed without blinding"); }
  fresh("public point"); need(public_point() == 1 && step == 4 && out[0] == 4 && blinds == 1, "no public point");
  fresh("invalid scalar", 2, MBEDTLS_ERR_ECP_INVALID_KEY); need(public_point() == 0 && step == 2, "bad scalar used");
  for (int at = 1; at <= 4; at++) { fresh("public memory", at, OOM); need(public_point() == -1, "no memory read as a point"); }
  fresh("public blinding"); blindFails = 1; need(public_point() == -1, "unblinded derivation");
  fresh("scrub"); need(wiped() >= 2560, "the stack was not wiped");
  std::puts("PASS Hub P-256 port");
}
"""

# Remove one check or wipe; the named case must fail.
CONTROLS = [
    ("blind, context, nullptr) != 0", "nullptr, context, nullptr) != 0", "public point"),
    ("if (checked == MBEDTLS_ERR_ECP_INVALID_KEY) return p256::NO;", "", "invalid scalar"),
    ("result, p256::POINT) == 0 && size == p256::POINT", "result, p256::POINT) <= 0", "public memory"),
    ("  if (encoded[0] != 4) return NO;\n", "", "tag"),
    ("    case MBEDTLS_ERR_ECP_INVALID_KEY: return NO;\n", "", "off curve"),
    ("switch (mbedtls_ecp_check_pubkey(&curve.group, &point.value)) {", "switch (0) {", "point"),
    ("if (decoded != p256::YES) return decoded;", "if (decoded < 0) return decoded;", "tag"),
    ("    case MBEDTLS_ERR_ECP_VERIFY_FAILED: return p256::NO;\n", "", "forged"),
    ("    default: return p256::UNAVAILABLE;", "    default: return p256::NO;", "verify memory"),
    ("    default: return UNAVAILABLE;", "    default: return NO;", "point memory"),
    ("if (!r.read(signature) || !s.read(signature + p256::SCALAR)) return p256::UNAVAILABLE;",
     "r.read(signature); s.read(signature + p256::SCALAR);", "verify memory"),
    ("  ~Secret() { mbedtls_platform_zeroize(limbs, sizeof(limbs)); }\n", "  ~Secret() {}\n", "sign"),
    ("  ~Secret() { mbedtls_platform_zeroize(limbs, sizeof(limbs)); }\n",
     "  ~Secret() { mbedtls_mpi_free(&value); mbedtls_platform_zeroize(limbs, sizeof(limbs)); }\n", "sign"),
    ("  ~Number() { mbedtls_mpi_free(&value); }\n", "", "verify"),
    ("  ~Point() { mbedtls_ecp_point_free(&value); }\n", "", "point"),
    ("  ~Curve() { mbedtls_ecp_group_free(&group); }\n", "", "point"),
    ("bytes + SCALAR - at * sizeof(limbs[0])", "bytes + (at + 1) * sizeof(limbs[0])", "sign"),
    ("blind, blinding, nullptr) == 0", "nullptr, nullptr, nullptr) == 0", "sign"),
    ("blind, blinding, nullptr) == 0", "draw, nonces, nullptr) == 0", "sign"),
    ("blind, blinding, nullptr) == 0", "blind, nonces, nullptr) == 0", "sign"),
    ("blind, blinding, nullptr) == 0", "blind, blinding, nullptr) <= 0", "sign memory"),
    ("blind, blinding, nullptr) == 0", "blind, blinding, nullptr) != -0x10", "draw fails"),
    ("return curve.load() &&", "return (curve.load(), true) &&", "sign memory"),
    ("  for (volatile std::uint32_t& word : below) word = 0;\n", "  (void)below;\n", "scrub"),
    ("word = 0;", "word = 1;", "scrub"),
    ("SCRUB = 2560;", "SCRUB = 2544;", "scrub"),
    ("r.write(signature) && ", "(r.write(signature), true) && ", "sign memory"),
]

STACK = importlib.import_module("hub-p256-stack")


def frame(size):
    return f"addi\tsp,sp,-{size}"


def call(target, opcode="jal"):
    return f"{opcode}\t42000100 <{target}>"


SIGNS, SCRUBS, INDIRECT = call(STACK.BELOW), call(STACK.SCRUB), "jalr\ta5"


def wipe(size=96, first=0, value="zero", inside=(), end=("ret",)):
    """A scrub as the compiler writes one, which zeroes its frame from `first` up."""
    start = ["li\tt0,-%d" % size, "add\tsp,sp,t0", f"addi\ta5,sp,{first}", f"li\ta4,{size - first}", "add\ta4,a4,a5", *inside]
    return [*start, f"sw\t{value},0(a5)", "addi\ta5,a5,4", f"bne\ta5,a4,{0x42000000 + 4 * len(start):x} <loop>",
            f"addi\tsp,sp,{size}", *end]


def image(sign=64, below=32, body=(), scrub=None, caller=(SIGNS, SCRUBS), random=(INDIRECT,), also=()):
    """The disassembly of a signer, as hub-p256-stack.py reads it."""
    functions = [
        ("caller", [frame(16), *caller, "ret"]),
        (STACK.BELOW, [frame(sign), call("mbedtls"), *body]),
        ("mbedtls", [frame(below)]),
        (STACK.SCRUB, scrub or wipe()),
        # A random draw at 16, with nonces 4 deeper than the scrub allows.
        ("mbedtls_mpi_core_fill_random", [frame(16), *random]),
        (STACK.DRAW, [frame(20)]), (STACK.BLIND, [frame(16)]),
        *also,
    ]
    disassembly = []
    for name, code in functions:
        address = 0x42000100 if name.startswith("OUTLINED_FUNCTION_") else 0x42000000
        disassembly.append(f"{address:x} <{name}>:")
        disassembly.extend(f"{address + 4 * at:x}:\t0001\t{text}" for at, text in enumerate(code))
    return "\n".join(disassembly)


DRAWS = call("mbedtls_mpi_core_fill_random")
# A jump to itself, as the tenth instruction: the end of wipe().
SPIN = "j\t42000024 <spin>"
OUTLINED = "OUTLINED_FUNCTION_1"
OUTLINE_CALL = f"jal\tt0,42000100 <{OUTLINED}>"
# One broken image and what the stack check says of it.
STACKS = [
    (dict(below=0, body=[OUTLINE_CALL, call("wide")], also=[
        (OUTLINED, [frame(16), "jr\tt0"]), ("wide", [frame(32)]),
    ]), "A signature reaches 112 bytes"),
    (dict(body=[OUTLINE_CALL], also=[(OUTLINED, ["mv\tt0,a1", "jr\tt0"])]), "1 indirect calls"),
    (dict(body=[OUTLINE_CALL], also=[(OUTLINED, ["jr\ta1"])]), "1 indirect calls"),
    (dict(body=[call(OUTLINED)], also=[(OUTLINED, ["jr\tt0"])]), "1 indirect calls"),
    (dict(body=[OUTLINE_CALL], also=[(OUTLINED, [call("memcpy"), "jr\tt0"])]), "1 indirect calls"),
    (dict(below=33), "A signature reaches 97 bytes, the scrub 96"),
    (dict(scrub=wipe(80)), "A signature reaches 96 bytes, the scrub 80"),
    (dict(body=[call("wide", "bnez")], also=[("wide", [frame(48)])]), "A signature reaches 112 bytes"),
    (dict(body=[DRAWS]), "A signature reaches 100 bytes, the scrub 96"),
    (dict(body=[INDIRECT]), "1 indirect calls"),
    (dict(body=[DRAWS], random=[INDIRECT, INDIRECT]), "2 indirect calls"),
    (dict(body=[DRAWS], random=[]), "0 indirect calls"),
    (dict(body=[call("rom_thing")]), "No code"),
    (dict(body=[call("again")], also=[("again", [call("again")])]), "Recursive"),
    (dict(body=[SIGNS]), "sign_below signs and never scrubs"),
    (dict(body=["sub\tsp,sp,t0"]), "Unresolved"),
    # The scrub.
    (dict(scrub=["ret"]), "the scrub 0"),
    (dict(scrub=[frame(96), "addi\tsp,sp,96", "ret"]), "zeroes 0 of its 96 bytes"),
    (dict(scrub=wipe(112, first=16)), "zeroes 96 of its 112 bytes"),
    (dict(scrub=wipe(first=-4)), "not a plain wipe"),
    # The whole frame is zeroed, and the scrub never ends.
    (dict(scrub=wipe(end=(SPIN,))), "does not return"),
    (dict(scrub=wipe(end=("mv\tsp,a5", "addi\tsp,sp,-16", "ret"))), "moves the stack pointer"),
    (dict(scrub=wipe(inside=["sw\ts0,0(sp)"])), "not a plain wipe"),
    (dict(scrub=wipe(inside=["li\ta3,1", "sw\ta3,0(sp)"])), "not a plain wipe"),
    (dict(scrub=wipe(value="sp")), "not a plain wipe"),
    (dict(scrub=wipe(inside=[INDIRECT])), "not a plain wipe"),
    (dict(scrub=wipe(inside=[call("memset")])), "not a plain wipe"),
    (dict(scrub=wipe(inside=[OUTLINE_CALL]), also=[
        (OUTLINED, ["addi\ta5,a5,4", "jr\tt0"]),
    ]), "not a plain wipe"),
    (dict(scrub=wipe(end=())), "not a plain wipe"),
    (dict(scrub=wipe(end=(call("mbedtls", "j"),))), "not a plain wipe"),
    # Its callers.
    (dict(caller=[]), "Nothing calls sign_below"),
    (dict(caller=[SIGNS]), "does not scrub where"),
    (dict(caller=[SCRUBS]), "does not call the scrub after"),
    (dict(caller=[SCRUBS, SIGNS]), "does not call the scrub after"),
    (dict(caller=[SIGNS, SIGNS, SCRUBS]), "does not call the scrub after"),
    (dict(caller=[SIGNS, SCRUBS, SIGNS]), "does not scrub where"),
    (dict(caller=[SIGNS, call(STACK.SCRUB, "j")]), "does not call the scrub after"),
    (dict(caller=[SIGNS, "addi\tsp,sp,16", call(STACK.SCRUB, "jr")]), "does not scrub where"),
    (dict(caller=[SIGNS, "addi\tsp,sp,16", SCRUBS]), "does not scrub where"),
    (dict(caller=[SIGNS, call("caller+0x10", "beqz"), SCRUBS]), "does not scrub where"),
    (dict(caller=[SIGNS, call("mbedtls"), SCRUBS]), "does not scrub where"),
    (dict(caller=[SIGNS, "ret", SCRUBS]), "does not scrub where"),
    (dict(caller=[call(STACK.BELOW, "j")]), "does not call the scrub after"),
    (dict(caller=[SIGNS, SCRUBS], also=[("other", [SIGNS])]), "other signs and never scrubs"),
    (dict(caller=[f"addi\ta0,a0,1 # 42000100 <{STACK.BELOW}>", SIGNS, SCRUBS]), "does not call the scrub after"),
    # Two functions of one name hide one another.
    *((dict(also=[(name, ["ret"])]), f"2 functions are named {name}")
      for name in (STACK.BELOW, STACK.SCRUB, STACK.DRAW, STACK.BLIND)),
]


def stack_controls():
    assert STACK.check(image())[:2] == (96, 96)
    for outline_call in ([OUTLINE_CALL],
                         ["auipc\tt0,0x0", f"jalr\tt0,256(t0) # 42000100 <{OUTLINED}>"]):
        assert STACK.check(image(below=0, body=[*outline_call, call("narrow")], also=[
            (OUTLINED, [frame(16), "jr\tt0"]), ("narrow", [frame(16)]),
        ]))[:2] == (96, 96)
    # Below the point multiplication only the blinding is drawn.
    multiply = (STACK.MULTIPLY, [DRAWS])
    assert STACK.check(image(body=[call(STACK.MULTIPLY)], also=[multiply]))[:2] == (96, 96)
    for change, want in STACKS:
        try:
            STACK.check(image(**change))
        except RuntimeError as error:
            assert want in str(error), (change, error)
            print("PASS stack control: " + str(error).splitlines()[0])
        else:
            raise AssertionError(f"the stack check missed {change}")
    derives = call(STACK.PUBLIC_BELOW)
    public = (STACK.PUBLIC_BELOW, [frame(92)])
    derived = [("derive", [derives, SCRUBS]), public]
    assert STACK.check(image(also=derived))[:2] == (96, 96)
    for extra, want in [
        ([("derive", [derives, "ret"]), public], "does not scrub where"),
        ([("derive", [derives, SCRUBS]), (STACK.PUBLIC_BELOW, [frame(112)])],
         "A public key derivation reaches 112 bytes"),
    ]:
        try:
            STACK.check(image(also=extra))
        except RuntimeError as error:
            assert want in str(error), error
            print("PASS public key stack control: " + str(error).splitlines()[0])
        else:
            raise AssertionError("the stack check missed a public key derivation")
    # Skipped only where nothing of a signature is linked.
    assert STACK.check("42000000 <caller>:\n42000000:\t8082\tret") is None
    for name in (STACK.BELOW, STACK.SCRUB, STACK.SIGN):
        try:
            STACK.check(f"42000000 <{name}>:\n42000000:\t8082\tret")
        except RuntimeError as error:
            assert "0 functions are named" in str(error), error
        else:
            raise AssertionError(f"the stack check skipped an image with {name}")


def build_and_run(directory, source):
    (directory / "p256.h").write_text(source)
    binary = directory / "test"
    subprocess.run([ROOT / ".toolchain/llvm/bin/clang++", "--no-default-config", "-std=c++17", "-DNEWT_HUB_ENABLED=1", "-Wall", "-Wextra", "-Werror",
                    "-Wno-unused-value", "-Wno-unused-variable", "-Wno-unused-parameter", "-fsanitize=undefined", "-fno-sanitize-recover=all",
                    f"-I{directory}", directory / "test.cpp", "--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd", "-o", binary],
                   check=True)
    return subprocess.run([binary], capture_output=True, text=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    stack_controls()
    good = SOURCE.read_text()
    with tempfile.TemporaryDirectory(prefix="hub-p256-controls-", dir=args.scratch_root) as name:
        directory = Path(name)
        (directory / "sdk.h").write_text(SDK)
        (directory / "test.cpp").write_text(TEST)
        for header in HEADERS:
            path = directory / header
            path.parent.mkdir(exist_ok=True)
            path.write_text('#include "sdk.h"\n')
        result = build_and_run(directory, good)
        assert result.returncode == 0, result.stdout + result.stderr
        print(result.stdout, end="")
        for before, after, case in CONTROLS:
            assert good.count(before) == 1, f"control text moved: {before}"
            result = build_and_run(directory, good.replace(before, after))
            assert result.returncode != 0 and f"FAIL {case}: " in result.stdout, (
                before, after, result.returncode, result.stdout, result.stderr)
            print(f"PASS control {(after.strip() or 'without ' + before.strip())[:60]!r}: {result.stdout.strip()}")


if __name__ == "__main__":
    main()
