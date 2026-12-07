// Static cache-key fixtures. Python hashlib supplies the independent SHA-256 expectations.
use super::*;
use crate::imported_revision::RevisionHasher;
use newt_core::preferences::{Orientation, TextSize};
#[cfg(test)]
#[path = "../../host/sha256.rs"]
mod sha256;

#[test]
fn extra_large_pages_replace_the_v013_identity() {
    // v0.13.0 linearized tables that first fit at 20 px. Both the base
    // Pages file and its segment map must miss after the layout change.
    let old_base = b"2014d9256d13d13150bfd802c8cc715d40505bcff5ef732ff3671606de4d4ccf.fibp";
    let old_map = b"b87b71aa4e696b13250fc3f21f7e2c9452d7f6b298ee4416a842aa8ac19a4859.fibp";
    struct Sha;
    impl crate::hash_provider::CacheHash for Sha {
        fn hash(&mut self, input: &[u8], output: &mut Digest) -> bool {
            *output = sha256::sha256(input);
            true
        }
    }
    let v = &VECTORS[0];
    let settings = ViewSettings { text_size: TextSize::Px34, ..v.settings };
    let language = BookLanguage::default();
    let (current, generation) = identity(settings, &v.digest, v.spine, &mut Sha, language).unwrap();
    assert_ne!(generation, 3737434308);
    assert!(!cached_for_language(settings, &v.digest, v.spine, &mut Sha, language,
        &mut |name| name == old_base || name == old_map));
    assert!(cached_for_language(settings, &v.digest, v.spine, &mut Sha, language,
        &mut |name| name == current));
}
struct Vector {
    settings: ViewSettings,
    spine: u32,
    digest: Digest,
    generation: u32,
    encoded: [u8; 97],
    sha: Digest,
    base: [u8; 69],
    map_encoded: [u8; 76],
    map_sha: Digest,
    map: [u8; 69],
}
const VECTORS: &[Vector] = &[
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: false,
            refresh_pages: 1,
            ..ViewSettings::DEFAULT
        },
        spine: 7,
        digest: [
            1, 18, 35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34, 51, 68,
            85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
        ],
        generation: 950769224,
        encoded: [
            1, 18, 35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0,
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 72, 150, 171, 56, 9, 0, 0, 0,
            0,
        ],
        sha: [
            46, 44, 32, 153, 208, 232, 77, 20, 246, 72, 12, 134, 224, 240, 176, 198,
            0, 130, 3, 180, 238, 43, 189, 156, 55, 164, 0, 171, 241, 246, 82, 183,
        ],
        base: *b"2e2c2099d0e84d14f6480c86e0f0b0c6008203b4ee2bbd9c37a400abf1f652b7.fibp",
        map_encoded: [
            50, 101, 50, 99, 50, 48, 57, 57, 100, 48, 101, 56, 52, 100, 49, 52,
            102, 54, 52, 56, 48, 99, 56, 54, 101, 48, 102, 48, 98, 48, 99, 54,
            48, 48, 56, 50, 48, 51, 98, 52, 101, 101, 50, 98, 98, 100, 57, 99,
            51, 55, 97, 52, 48, 48, 97, 98, 102, 49, 102, 54, 53, 50, 98, 55,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            44, 33, 231, 62, 249, 250, 212, 151, 167, 209, 179, 175, 5, 180, 35, 200,
            162, 142, 68, 173, 170, 76, 96, 215, 97, 94, 220, 144, 32, 233, 152, 215,
        ],
        map: *b"2c21e73ef9fad497a7d1b3af05b423c8a28e44adaa4c60d7615edc9020e998d7.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: false,
            refresh_pages: 5,
            ..ViewSettings::DEFAULT
        },
        spine: 16909060,
        digest: [
            5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21, 38, 55, 72,
            89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20,
        ],
        generation: 950769224,
        encoded: [
            5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4,
            21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 72, 150, 171, 56, 9, 0, 0, 0,
            0,
        ],
        sha: [
            207, 220, 12, 60, 11, 235, 170, 165, 34, 84, 222, 79, 102, 166, 85, 93,
            142, 172, 218, 125, 241, 252, 138, 243, 165, 203, 125, 15, 221, 241, 231, 217,
        ],
        base: *b"cfdc0c3c0bebaaa52254de4f66a6555d8eacda7df1fc8af3a5cb7d0fddf1e7d9.fibp",
        map_encoded: [
            99, 102, 100, 99, 48, 99, 51, 99, 48, 98, 101, 98, 97, 97, 97, 53,
            50, 50, 53, 52, 100, 101, 52, 102, 54, 54, 97, 54, 53, 53, 53, 100,
            56, 101, 97, 99, 100, 97, 55, 100, 102, 49, 102, 99, 56, 97, 102, 51,
            97, 53, 99, 98, 55, 100, 48, 102, 100, 100, 102, 49, 101, 55, 100, 57,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            214, 233, 138, 42, 75, 26, 183, 171, 154, 91, 26, 8, 192, 121, 127, 1,
            75, 78, 217, 144, 151, 192, 111, 252, 129, 221, 22, 99, 215, 203, 138, 27,
        ],
        map: *b"d6e98a2a4b1ab7ab9a5b1a08c0797f014b4ed99097c06ffc81dd1663d7cb8a1b.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: false,
            refresh_pages: 10,
            ..ViewSettings::DEFAULT
        },
        spine: 7,
        digest: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9, 26, 43, 60, 77,
            94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
        ],
        generation: 950769224,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 72, 150, 171, 56, 9, 0, 0, 0,
            0,
        ],
        sha: [
            1, 24, 213, 166, 74, 64, 203, 180, 160, 166, 22, 78, 210, 19, 46, 154,
            90, 143, 242, 64, 155, 39, 69, 238, 251, 40, 7, 50, 225, 86, 246, 187,
        ],
        base: *b"0118d5a64a40cbb4a0a6164ed2132e9a5a8ff2409b2745eefb280732e156f6bb.fibp",
        map_encoded: [
            48, 49, 49, 56, 100, 53, 97, 54, 52, 97, 52, 48, 99, 98, 98, 52,
            97, 48, 97, 54, 49, 54, 52, 101, 100, 50, 49, 51, 50, 101, 57, 97,
            53, 97, 56, 102, 102, 50, 52, 48, 57, 98, 50, 55, 52, 53, 101, 101,
            102, 98, 50, 56, 48, 55, 51, 50, 101, 49, 53, 54, 102, 54, 98, 98,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            124, 106, 173, 12, 175, 231, 175, 121, 142, 32, 111, 223, 8, 34, 69, 223,
            110, 13, 246, 42, 36, 241, 147, 226, 118, 84, 203, 235, 193, 251, 69, 111,
        ],
        map: *b"7c6aad0cafe7af798e206fdf082245df6e0df62a24f193e27654cbebc1fb456f.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: true,
            refresh_pages: 1,
            ..ViewSettings::DEFAULT
        },
        spine: 16909060,
        digest: [
            4, 21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37, 54, 71,
            88, 105, 122, 139, 156, 173, 190, 207, 224, 241, 2, 19,
        ],
        generation: 950769224,
        encoded: [
            4, 21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3,
            20, 37, 54, 71, 88, 105, 122, 139, 156, 173, 190, 207, 224, 241, 2, 19,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 72, 150, 171, 56, 9, 0, 0, 0,
            0,
        ],
        sha: [
            161, 72, 84, 126, 188, 46, 85, 181, 12, 172, 192, 102, 249, 60, 1, 111,
            177, 68, 17, 197, 85, 215, 80, 162, 248, 227, 42, 148, 150, 101, 14, 41,
        ],
        base: *b"a148547ebc2e55b50cacc066f93c016fb14411c555d750a2f8e32a9496650e29.fibp",
        map_encoded: [
            97, 49, 52, 56, 53, 52, 55, 101, 98, 99, 50, 101, 53, 53, 98, 53,
            48, 99, 97, 99, 99, 48, 54, 54, 102, 57, 51, 99, 48, 49, 54, 102,
            98, 49, 52, 52, 49, 49, 99, 53, 53, 53, 100, 55, 53, 48, 97, 50,
            102, 56, 101, 51, 50, 97, 57, 52, 57, 54, 54, 53, 48, 101, 50, 57,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            182, 136, 220, 223, 170, 153, 135, 106, 171, 101, 110, 246, 184, 227, 60, 162,
            130, 191, 181, 13, 8, 81, 130, 182, 163, 158, 38, 156, 74, 118, 173, 85,
        ],
        map: *b"b688dcdfaa99876aab656ef6b8e33ca282bfb50d085182b6a39e269c4a76ad55.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: true,
            refresh_pages: 5,
            ..ViewSettings::DEFAULT
        },
        spine: 0,
        digest: [
            8, 25, 42, 59, 76, 93, 110, 127, 144, 161, 178, 195, 212, 229, 246, 7, 24, 41, 58, 75,
            92, 109, 126, 143, 160, 177, 194, 211, 228, 245, 6, 23,
        ],
        generation: 950769224,
        encoded: [
            8, 25, 42, 59, 76, 93, 110, 127, 144, 161, 178, 195, 212, 229, 246, 7,
            24, 41, 58, 75, 92, 109, 126, 143, 160, 177, 194, 211, 228, 245, 6, 23,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 72, 150, 171, 56, 9, 0, 0, 0,
            0,
        ],
        sha: [
            51, 142, 1, 162, 151, 180, 37, 34, 220, 62, 94, 223, 72, 221, 116, 183,
            199, 153, 49, 83, 92, 216, 168, 34, 97, 254, 35, 33, 72, 120, 70, 10,
        ],
        base: *b"338e01a297b42522dc3e5edf48dd74b7c79931535cd8a82261fe23214878460a.fibp",
        map_encoded: [
            51, 51, 56, 101, 48, 49, 97, 50, 57, 55, 98, 52, 50, 53, 50, 50,
            100, 99, 51, 101, 53, 101, 100, 102, 52, 56, 100, 100, 55, 52, 98, 55,
            99, 55, 57, 57, 51, 49, 53, 51, 53, 99, 100, 56, 97, 56, 50, 50,
            54, 49, 102, 101, 50, 51, 50, 49, 52, 56, 55, 56, 52, 54, 48, 97,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            39, 64, 134, 161, 6, 83, 105, 191, 67, 44, 122, 245, 149, 96, 132, 192,
            22, 41, 219, 154, 253, 33, 156, 147, 90, 95, 83, 176, 92, 151, 130, 20,
        ],
        map: *b"274086a1065369bf432c7af5956084c01629db9afd219c935a5f53b05c978214.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: true,
            refresh_pages: 10,
            ..ViewSettings::DEFAULT
        },
        spine: 16909060,
        digest: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29, 46, 63,
            80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
        ],
        generation: 950769224,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 72, 150, 171, 56, 9, 0, 0, 0,
            0,
        ],
        sha: [
            14, 172, 28, 197, 133, 113, 38, 100, 4, 206, 92, 45, 160, 16, 9, 135,
            249, 9, 121, 185, 113, 238, 46, 120, 85, 36, 199, 111, 55, 164, 77, 246,
        ],
        base: *b"0eac1cc58571266404ce5c2da0100987f90979b971ee2e785524c76f37a44df6.fibp",
        map_encoded: [
            48, 101, 97, 99, 49, 99, 99, 53, 56, 53, 55, 49, 50, 54, 54, 52,
            48, 52, 99, 101, 53, 99, 50, 100, 97, 48, 49, 48, 48, 57, 56, 55,
            102, 57, 48, 57, 55, 57, 98, 57, 55, 49, 101, 101, 50, 101, 55, 56,
            53, 53, 50, 52, 99, 55, 54, 102, 51, 55, 97, 52, 52, 100, 102, 54,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            212, 102, 83, 60, 215, 101, 120, 154, 230, 188, 118, 131, 25, 198, 255, 132,
            10, 35, 18, 194, 153, 15, 112, 124, 82, 2, 176, 181, 35, 181, 7, 133,
        ],
        map: *b"d466533cd765789ae6bc768319c6ff840a2312c2990f707c5202b0b523b50785.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: false,
            refresh_pages: 1,
            ..ViewSettings::DEFAULT
        },
        spine: 7,
        digest: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9, 26, 43, 60, 77,
            94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
        ],
        generation: 1923825656,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 248, 63, 171, 114, 9, 0, 0, 0,
            1,
        ],
        sha: [
            171, 219, 1, 82, 208, 95, 244, 208, 142, 237, 68, 154, 219, 11, 149, 173,
            7, 28, 129, 32, 191, 224, 117, 183, 11, 103, 22, 97, 162, 85, 213, 28,
        ],
        base: *b"abdb0152d05ff4d08eed449adb0b95ad071c8120bfe075b70b671661a255d51c.fibp",
        map_encoded: [
            97, 98, 100, 98, 48, 49, 53, 50, 100, 48, 53, 102, 102, 52, 100, 48,
            56, 101, 101, 100, 52, 52, 57, 97, 100, 98, 48, 98, 57, 53, 97, 100,
            48, 55, 49, 99, 56, 49, 50, 48, 98, 102, 101, 48, 55, 53, 98, 55,
            48, 98, 54, 55, 49, 54, 54, 49, 97, 50, 53, 53, 100, 53, 49, 99,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            29, 117, 122, 55, 129, 148, 155, 231, 181, 249, 18, 28, 156, 149, 113, 113,
            145, 2, 83, 227, 109, 10, 105, 249, 129, 75, 152, 171, 20, 86, 210, 134,
        ],
        map: *b"1d757a3781949be7b5f9121c9c957171910253e36d0a69f9814b98ab1456d286.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: false,
            refresh_pages: 5,
            ..ViewSettings::DEFAULT
        },
        spine: 16909060,
        digest: [
            14, 31, 48, 65, 82, 99, 116, 133, 150, 167, 184, 201, 218, 235, 252, 13, 30, 47, 64,
            81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29,
        ],
        generation: 1923825656,
        encoded: [
            14, 31, 48, 65, 82, 99, 116, 133, 150, 167, 184, 201, 218, 235, 252, 13,
            30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 248, 63, 171, 114, 9, 0, 0, 0,
            1,
        ],
        sha: [
            185, 186, 85, 31, 253, 120, 85, 36, 46, 149, 196, 154, 170, 78, 186, 253,
            73, 126, 244, 114, 115, 40, 94, 144, 98, 33, 14, 203, 45, 126, 60, 154,
        ],
        base: *b"b9ba551ffd7855242e95c49aaa4ebafd497ef47273285e9062210ecb2d7e3c9a.fibp",
        map_encoded: [
            98, 57, 98, 97, 53, 53, 49, 102, 102, 100, 55, 56, 53, 53, 50, 52,
            50, 101, 57, 53, 99, 52, 57, 97, 97, 97, 52, 101, 98, 97, 102, 100,
            52, 57, 55, 101, 102, 52, 55, 50, 55, 51, 50, 56, 53, 101, 57, 48,
            54, 50, 50, 49, 48, 101, 99, 98, 50, 100, 55, 101, 51, 99, 57, 97,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            206, 182, 176, 208, 238, 62, 211, 233, 131, 221, 173, 104, 207, 128, 127, 131,
            251, 234, 116, 235, 155, 79, 107, 253, 90, 244, 131, 115, 172, 49, 118, 157,
        ],
        map: *b"ceb6b0d0ee3ed3e983ddad68cf807f83fbea74eb9b4f6bfd5af48373ac31769d.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: false,
            refresh_pages: 10,
            ..ViewSettings::DEFAULT
        },
        spine: 7,
        digest: [
            19, 36, 53, 70, 87, 104, 121, 138, 155, 172, 189, 206, 223, 240, 1, 18, 35, 52, 69, 86,
            103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34,
        ],
        generation: 1923825656,
        encoded: [
            19, 36, 53, 70, 87, 104, 121, 138, 155, 172, 189, 206, 223, 240, 1, 18,
            35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 248, 63, 171, 114, 9, 0, 0, 0,
            1,
        ],
        sha: [
            211, 162, 156, 165, 226, 191, 73, 67, 48, 241, 161, 148, 59, 163, 195, 104,
            159, 231, 27, 246, 67, 181, 127, 153, 151, 142, 124, 186, 191, 242, 204, 124,
        ],
        base: *b"d3a29ca5e2bf494330f1a1943ba3c3689fe71bf643b57f99978e7cbabff2cc7c.fibp",
        map_encoded: [
            100, 51, 97, 50, 57, 99, 97, 53, 101, 50, 98, 102, 52, 57, 52, 51,
            51, 48, 102, 49, 97, 49, 57, 52, 51, 98, 97, 51, 99, 51, 54, 56,
            57, 102, 101, 55, 49, 98, 102, 54, 52, 51, 98, 53, 55, 102, 57, 57,
            57, 55, 56, 101, 55, 99, 98, 97, 98, 102, 102, 50, 99, 99, 55, 99,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            127, 28, 239, 147, 35, 92, 91, 227, 113, 79, 103, 136, 124, 143, 238, 217,
            189, 43, 234, 120, 164, 87, 61, 50, 23, 174, 204, 11, 235, 149, 20, 55,
        ],
        map: *b"7f1cef93235c5be3714f67887c8feed9bd2bea78a4573d3217aecc0beb951437.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: true,
            refresh_pages: 1,
            ..ViewSettings::DEFAULT
        },
        spine: 16909060,
        digest: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29, 46, 63,
            80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
        ],
        generation: 1923825656,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 248, 63, 171, 114, 9, 0, 0, 0,
            1,
        ],
        sha: [
            242, 161, 194, 203, 112, 87, 106, 250, 30, 131, 171, 6, 7, 219, 142, 106,
            246, 141, 221, 98, 121, 145, 23, 109, 74, 102, 224, 10, 147, 232, 213, 162,
        ],
        base: *b"f2a1c2cb70576afa1e83ab0607db8e6af68ddd627991176d4a66e00a93e8d5a2.fibp",
        map_encoded: [
            102, 50, 97, 49, 99, 50, 99, 98, 55, 48, 53, 55, 54, 97, 102, 97,
            49, 101, 56, 51, 97, 98, 48, 54, 48, 55, 100, 98, 56, 101, 54, 97,
            102, 54, 56, 100, 100, 100, 54, 50, 55, 57, 57, 49, 49, 55, 54, 100,
            52, 97, 54, 54, 101, 48, 48, 97, 57, 51, 101, 56, 100, 53, 97, 50,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            104, 26, 249, 177, 114, 79, 133, 27, 188, 243, 154, 32, 140, 59, 53, 224,
            168, 103, 206, 212, 67, 226, 123, 145, 81, 155, 94, 36, 90, 16, 212, 174,
        ],
        map: *b"681af9b1724f851bbcf39a208c3b35e0a867ced443e27b91519b5e245a10d4ae.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: true,
            refresh_pages: 5,
            ..ViewSettings::DEFAULT
        },
        spine: 0,
        digest: [
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16, 33, 50, 67,
            84, 101, 118, 135, 152, 169, 186, 203, 220, 237, 254, 15, 32,
        ],
        generation: 1923825656,
        encoded: [
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            33, 50, 67, 84, 101, 118, 135, 152, 169, 186, 203, 220, 237, 254, 15, 32,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 248, 63, 171, 114, 9, 0, 0, 0,
            1,
        ],
        sha: [
            124, 122, 233, 158, 68, 53, 161, 103, 221, 146, 228, 133, 52, 242, 192, 109,
            100, 175, 122, 31, 25, 254, 177, 238, 65, 173, 95, 220, 190, 217, 66, 101,
        ],
        base: *b"7c7ae99e4435a167dd92e48534f2c06d64af7a1f19feb1ee41ad5fdcbed94265.fibp",
        map_encoded: [
            55, 99, 55, 97, 101, 57, 57, 101, 52, 52, 51, 53, 97, 49, 54, 55,
            100, 100, 57, 50, 101, 52, 56, 53, 51, 52, 102, 50, 99, 48, 54, 100,
            54, 52, 97, 102, 55, 97, 49, 102, 49, 57, 102, 101, 98, 49, 101, 101,
            52, 49, 97, 100, 53, 102, 100, 99, 98, 101, 100, 57, 52, 50, 54, 53,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            42, 83, 93, 117, 108, 182, 239, 87, 134, 3, 150, 172, 239, 161, 159, 54,
            55, 98, 175, 96, 121, 171, 142, 219, 193, 241, 70, 25, 90, 145, 150, 108,
        ],
        map: *b"2a535d756cb6ef57860396acefa19f363762af6079ab8edbc1f146195a91966c.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: true,
            refresh_pages: 10,
            ..ViewSettings::DEFAULT
        },
        spine: 16909060,
        digest: [
            22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21, 38, 55, 72, 89,
            106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37,
        ],
        generation: 1923825656,
        encoded: [
            22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21,
            38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37,
            132, 236, 132, 104, 131, 57, 65, 176, 69, 35, 13, 233, 104, 211, 123, 218,
            243, 107, 17, 246, 167, 232, 119, 231, 48, 138, 228, 121, 86, 35, 119, 189,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 248, 63, 171, 114, 9, 0, 0, 0,
            1,
        ],
        sha: [
            35, 6, 148, 92, 177, 149, 12, 185, 235, 170, 226, 15, 16, 68, 3, 51,
            9, 238, 62, 204, 237, 151, 124, 127, 205, 58, 122, 146, 36, 89, 196, 187,
        ],
        base: *b"2306945cb1950cb9ebaae20f1044033309ee3ecced977c7fcd3a7a922459c4bb.fibp",
        map_encoded: [
            50, 51, 48, 54, 57, 52, 53, 99, 98, 49, 57, 53, 48, 99, 98, 57,
            101, 98, 97, 97, 101, 50, 48, 102, 49, 48, 52, 52, 48, 51, 51, 51,
            48, 57, 101, 101, 51, 101, 99, 99, 101, 100, 57, 55, 55, 99, 55, 102,
            99, 100, 51, 97, 55, 97, 57, 50, 50, 52, 53, 57, 99, 52, 98, 98,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            167, 73, 39, 11, 110, 230, 192, 196, 93, 234, 123, 248, 1, 84, 165, 86,
            106, 141, 17, 26, 7, 152, 113, 50, 148, 247, 91, 235, 254, 125, 49, 9,
        ],
        map: *b"a749270b6ee6c0c45dea7bf80154a5566a8d111a0798713294f75bebfe7d3109.fibp",
    },
];
// Scripted SHA transcript, not a hash implementation. Checks exact input bytes;
// returns independent SHA expected bytes. Root must also run with actual SHA.
struct Hash<'a> {
    v: &'a Vector,
    calls: usize,
    fail: usize,
}
impl RevisionHasher for Hash<'_> {
    fn begin(&mut self) -> bool {
        panic!("presence must use one-shot SHA")
    }
    fn update(&mut self, _: &[u8]) -> bool {
        panic!("stream SHA in presence")
    }
    fn finish(&mut self, _: &mut Digest) -> bool {
        panic!("stream SHA in presence")
    }
    fn hash(&mut self, input: &[u8], output: &mut Digest) -> bool {
        self.calls += 1;
        if self.calls == 1 {
            assert_eq!(input, self.v.encoded);
            *output = self.v.sha;
        } else {
            assert_eq!(self.calls, 2);
            assert_eq!(input, self.v.map_encoded);
            *output = self.v.map_sha;
        }
        self.calls != self.fail
    }
}
#[test]
fn independent_identity_presence_and_failures() {
    for orientation in [Orientation::Portrait, Orientation::LandscapeCcw] {
        let settings = ViewSettings { orientation, ..ViewSettings::default() };
        let generations = BookLanguage::ALL.map(|language| identity_generation(settings, language));
        for (index, generation) in generations.iter().enumerate() {
            assert!(!generations[..index].contains(generation));
        }
    }
    // Each text size lays out its own pages, so it names its own caches. The
    // pinned vectors below describe the current 30 px cache names.
    let mut sized = [0; 2 * TextSize::ALL.len()];
    for (index, slot) in sized.iter_mut().enumerate() {
        let orientation = if index % 2 == 0 { Orientation::Portrait } else { Orientation::LandscapeCcw };
        let text_size = TextSize::ALL[index / 2];
        *slot = identity_generation(ViewSettings { orientation, text_size, ..ViewSettings::default() }, BookLanguage::default());
    }
    for (index, generation) in sized.iter().enumerate() {
        assert!(!sized[..index].contains(generation), "text size {index} shares a cache generation");
    }
    for v in VECTORS {
        let mut h = Hash {
            v,
            calls: 0,
            fail: 0,
        };
        assert_eq!(
            identity(v.settings, &v.digest, v.spine, &mut h, BookLanguage::default()),
            Ok((v.base, v.generation))
        );
        // The slim bar and refresh cadence apply at show time, so every choice
        // shares the same pages (#190).
        for (slim_progress_bar, refresh_pages) in [(false, 1), (true, 5), (false, 10)] {
            let shown = ViewSettings { slim_progress_bar, refresh_pages, ..v.settings };
            let mut h = Hash { v, calls: 0, fail: 0 };
            assert_eq!(identity(shown, &v.digest, v.spine, &mut h, BookLanguage::default()),
                Ok((v.base, v.generation)));
        }
        // Clockwise hashes the counterclockwise bytes, so it reuses those pages.
        if v.settings.orientation == Orientation::LandscapeCcw {
            let turned = ViewSettings { orientation: Orientation::LandscapeCw, ..v.settings };
            let mut h = Hash { v, calls: 0, fail: 0 };
            assert_eq!(identity(turned, &v.digest, v.spine, &mut h, BookLanguage::default()),
                Ok((v.base, v.generation)));
        }
        // Existing base covers empty/invalid files: contents are never consulted.
        for (base, map, fail, answer, hc, pc) in [
            (true, false, 0, true, 1, 1),
            (true, true, 2, true, 1, 1),
            (false, true, 0, true, 2, 2),
            (false, false, 0, false, 2, 2),
            (false, true, 1, false, 1, 0),
            (false, true, 2, false, 2, 1),
        ] {
            let mut h = Hash { v, calls: 0, fail };
            let mut calls = 0;
            let result = cached_for_language(v.settings, &v.digest, v.spine, &mut h, BookLanguage::default(), &mut |name| {
                calls += 1;
                if calls == 1 {
                    assert_eq!(name, v.base);
                    base
                } else {
                    assert_eq!(calls, 2);
                    assert_eq!(name, v.map);
                    map
                }
            });
            assert_eq!((result, h.calls, calls), (answer, hc, pc));
        }
    }
}

// Root calls this with real already-allocated reader/resource loans. This is
// an executable scenario body, not a fabricated Reader/Parser implementation.
#[allow(dead_code)]
pub fn actual_reader_cases<B: ParserBackend + ?Sized>(
    r: &mut OperationReader<'_, '_, '_, '_, '_, '_, B>,
    memory: &mut WriterMemory<'_>,
) {
    struct Store {
        calls: usize,
        opening: bool,
        name: [u8; 69],
    }
    impl CachePresence for Store {
    fn with_index<R>(&mut self, _: &[u8; 32], _: impl FnOnce(&mut dyn crate::index_build::Store) -> R) -> Option<R> { None }
        fn present(&mut self, name: &[u8], opening: bool) -> bool {
            self.calls += 1;
            self.opening = opening;
            assert_eq!(name, self.name);
            true
        }
    }
    impl CacheStorage for Store {
        fn remove(&mut self, _: &[u8]) -> bool {
            panic!("remove")
        }
        fn file_size(&mut self, _: &[u8]) -> i64 {
            panic!("size is not exists")
        }
        fn read_at(&mut self, _: &[u8], _: u32, _: &mut [u8]) -> i32 {
            panic!("footer read")
        }
        fn begin_write(&mut self, _: &[u8]) -> bool {
            panic!("write")
        }
        fn write(&mut self, _: &[u8]) -> bool {
            panic!("write")
        }
        fn end_write(&mut self) -> bool {
            panic!("write")
        }
    }
    let old_layout = r.reader.page_layout;
    let old_page = r.reader.has_page;
    let old_opened = r.reader.opened;
    r.reader.opened = false;
    // Every slim bar and refresh choice is stored: only the page layout gates.
    for v in VECTORS {
        r.reader.page_layout = v.settings.page_layout();
        for page in [false, true] {
            r.reader.has_page = page;
            let mut store = Store {
                calls: 0,
                opening: false,
                name: v.base,
            };
            let mut hash = Hash {
                v,
                calls: 0,
                fail: 0,
            };
            let plan = r.reader.plan.take();
            {
                let mut cache = OperationCache {
                    store: &mut store,
                    memory,
                    hash: &mut hash,
                    settings: v.settings,
                };
                assert!(!session::Cache::stored(&mut cache, &v.digest, v.spine, r));
            }
            assert_eq!((hash.calls, store.calls), (0, 0));
            r.reader.plan = plan;
            assert!(r.reader.plan.is_some(), "root must supply actual plan");
            {
                let mut cache = OperationCache {
                    store: &mut store,
                    memory,
                    hash: &mut hash,
                    settings: v.settings,
                };
                assert!(session::Cache::stored(&mut cache, &v.digest, v.spine, r));
            }
            assert_eq!((hash.calls, store.calls, store.opening), (1, 1, !page));
            for bad in [
                ViewSettings {
                    orientation: if r.reader.page_layout.landscape {
                        Orientation::Portrait
                    } else {
                        Orientation::LandscapeCcw
                    },
                    ..v.settings
                },
                ViewSettings {
                    text_size: if v.settings.text_size == TextSize::Px30 { TextSize::Px22 } else { TextSize::Px30 },
                    ..v.settings
                },
            ] {
                let mut cache = OperationCache {
                    store: &mut store,
                    memory,
                    hash: &mut hash,
                    settings: bad,
                };
                assert!(!session::Cache::stored(&mut cache, &v.digest, v.spine, r));
            }
            assert_eq!((hash.calls, store.calls), (1, 1));
        }
    }
    r.reader.page_layout = old_layout;
    r.reader.has_page = old_page;
    r.reader.opened = old_opened;
}

// Root supplies the existing disjoint native SHA loan, not the transcript SHA.
#[allow(dead_code)]
pub fn actual_sha_cases(hash: &mut dyn crate::hash_provider::CacheHash) {
    for v in VECTORS {
        assert_eq!(
            identity(v.settings, &v.digest, v.spine, hash, BookLanguage::default()),
            Ok((v.base, v.generation))
        );
        let mut calls = 0;
        assert!(cached_for_language(v.settings, &v.digest, v.spine, hash, BookLanguage::default(), &mut |name| {
            calls += 1;
            if calls == 1 {
                assert_eq!(name, v.base);
                false
            } else {
                assert_eq!(name, v.map);
                true
            }
        }));
        assert_eq!(calls, 2);
    }
}

#[test]
fn legacy_raw_exists_counts_empty_and_invalid_files() {
    // Counted flat names with raw content, not a valid PageCache record.
    // The same existence operation handles empty and invalid existing records.
    struct Files<'a> {
        names: [&'a [u8]; 2],
        bytes: [&'a [u8]; 2],
        probes: usize,
    }
    let mut files = Files {
        names: [b"empty.fibp", b"invalid.fibp"],
        bytes: [b"", b"bad footer"],
        probes: 0,
    };
    let exists = |files: &mut Files<'_>, name: &[u8]| {
        files.probes += 1;
        files.names.iter().any(|n| *n == name)
    };
    for opening in [true, false] {
        let mut store = PresenceStore {
            store: &mut files,
            exists,
        };
        assert!(store.present(b"empty.fibp", opening));
        assert!(store.present(b"invalid.fibp", opening));
        assert!(!store.present(b"absent.fibp", opening));
    }
    assert_eq!(files.probes, 6);
    assert_eq!(files.bytes, [b"" as &[u8], b"bad footer"]);
}
