// Included privately: canonical 8.3 and logical 64-hex page-route resolution.
/// C-string APIs consume the bytes before the first NUL.
fn c_str(name: &[u8]) -> &[u8] {
    &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())]
}

#[derive(Clone, Copy)]
enum ResolvedName {
    Page {
        route: envelope::Route,
        short: newt_core::cache_names::short_name::ShortName,
    },
    Short(newt_core::cache_names::short_name::ShortName),
}

impl ResolvedName {
    fn short(self) -> newt_core::cache_names::short_name::ShortName {
        match self {
            Self::Page { short, .. } | Self::Short(short) => short,
        }
    }
}

/// Resolve a caller's logical name to its on-disk 8.3 short name:
/// - 69-byte logical `<64-hex>.fibp` carries the full 32-byte page route key
///   and maps to `Cache/Pages/XXXXXXXX.FBP`.
/// - 12-byte canonical 8.3 names map directly to `Index/` (`.IDX`) or
///   `Meta/` (`.NPE`, `.NSM`, `.NCI`).
#[inline(never)]
fn resolve_name(name: &[u8]) -> Option<ResolvedName> {
    use newt_core::cache_names::{
        namespace::Form,
        short_name::{ShortKind, ShortName, parse_hex_digest},
    };
    let name = c_str(name);
    if let Some(short) = ShortName::parse(name) {
        let allowed = short.is_canonical()
            && matches!(
                short.kind(),
                ShortKind::Index | ShortKind::Progress | ShortKind::Semantic | ShortKind::Identity
            );
        return allowed.then_some(ResolvedName::Short(short));
    }
    if let Some(hex) = name.strip_suffix(b".fibp") {
        let mut route = [0u8; 32];
        if parse_hex_digest(hex, &mut route) {
            let short = ShortName::for_page(&route, Form::Canonical);
            return Some(ResolvedName::Page { route, short });
        }
    }
    None
}
