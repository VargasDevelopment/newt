// SPDX-License-Identifier: MIT
//! Resolve taps against the targets from a completed render.
#![forbid(unsafe_code)]

use newt_core::{app::Action, hit_target::{HitTargets, Point}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedTap {
    pub action: Action,
    pub index: Option<u8>,
}

/// Match within the requested radius, capped at 32 logical pixels and half
/// the target's shorter side. Measure from the nearest pixel in each rect.
/// Closest wins (including direct hits at distance zero), then smallest
/// area, then first registration. An overflowed render cannot resolve taps.
pub fn resolve<const N: usize>(
    tap: Point,
    targets: &HitTargets<N>,
    expected_generation: u32,
    slop: u16,
) -> Option<ResolvedTap> {
    if targets.generation() != expected_generation || targets.overflowed() {
        return None;
    }
    let (x, y) = (u16::try_from(tap.x).ok()?, u16::try_from(tap.y).ok()?);
    let screen = targets.screen();
    if x >= screen.width || y >= screen.height {
        return None;
    }
    targets.as_slice().iter().filter_map(|target| {
        let rect = target.rect;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let radius = slop.min(32).min(width.min(height) / 2);
        let dx = x.abs_diff(x.clamp(rect.left, rect.right - 1));
        let dy = y.abs_diff(y.clamp(rect.top, rect.bottom - 1));
        if dx > radius || dy > radius {
            return None;
        }
        let distance = u32::from(dx).pow(2) + u32::from(dy).pow(2);
        (distance <= u32::from(radius).pow(2)).then_some((
            (distance, u32::from(width) * u32::from(height)),
            ResolvedTap { action: target.action, index: target.index },
        ))
    }).min_by_key(|&(rank, _)| rank).map(|(_, tap)| tap)
}

#[cfg(test)]
mod tests;
