// SPDX-License-Identifier: MIT

//! The one Hub commit this branch compiles. Cargo takes the crate from a
//! path, so a checkout that moved, or that follows a branch, stops every
//! build here. Moving the pin is a reviewed change of COMMIT.
const COMMIT: &[u8] = b"6c56dbdeefda2f37f69e3f1d9b4e1988c3a1888f";
const HEAD: &[u8] = include_bytes!(env!("NEWT_HUB_HEAD"));

const _: () = {
    assert!(HEAD.len() == COMMIT.len() + 1, "the Hub pin follows a branch");
    let mut at = 0;
    while at < COMMIT.len() {
        assert!(HEAD[at] == COMMIT[at], "the Hub pin moved");
        at += 1;
    }
};
