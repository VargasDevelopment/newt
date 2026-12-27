// SPDX-License-Identifier: MIT
//! The Hub mark of the Rust archive. Each crate's `hub` feature brings this
//! crate in, so an image holds Hub Rust code only with its mark: an `R` in a
//! section the image's loaded bytes never hold.
#![no_std]
#![cfg_attr(target_arch = "xtensa", feature(asm_experimental_arch))]
#[cfg(any(target_arch = "riscv32", target_arch = "xtensa"))]
core::arch::global_asm!(".pushsection .newt.hub,\"\",@progbits\n.ascii \"R\"\n.popsection");
