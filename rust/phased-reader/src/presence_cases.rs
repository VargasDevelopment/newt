// Static cache-key fixtures. Python hashlib supplies the independent SHA-256 expectations.
use super::*;
use crate::imported_revision::RevisionHasher;
use newt_core::preferences::{Orientation, TextSize};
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
        generation: 1452722604,
        encoded: [
            1, 18, 35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0,
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 172, 201, 150, 86, 7, 0, 0, 0,
            0,
        ],
        sha: [
            18, 130, 120, 231, 157, 198, 161, 247, 68, 6, 153, 28, 0, 239, 230, 63,
            243, 74, 123, 18, 170, 73, 172, 70, 49, 173, 126, 134, 115, 20, 51, 49,
        ],
        base: *b"128278e79dc6a1f74406991c00efe63ff34a7b12aa49ac4631ad7e8673143331.fibp",
        map_encoded: [
            49, 50, 56, 50, 55, 56, 101, 55, 57, 100, 99, 54, 97, 49, 102, 55,
            52, 52, 48, 54, 57, 57, 49, 99, 48, 48, 101, 102, 101, 54, 51, 102,
            102, 51, 52, 97, 55, 98, 49, 50, 97, 97, 52, 57, 97, 99, 52, 54,
            51, 49, 97, 100, 55, 101, 56, 54, 55, 51, 49, 52, 51, 51, 51, 49,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            191, 147, 121, 10, 23, 235, 161, 129, 154, 170, 34, 219, 26, 82, 249, 20,
            142, 12, 201, 197, 37, 25, 215, 169, 138, 228, 152, 72, 203, 78, 188, 184,
        ],
        map: *b"bf93790a17eba1819aaa22db1a52f9148e0cc9c52519d7a98ae49848cb4ebcb8.fibp",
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
        generation: 1452722604,
        encoded: [
            5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4,
            21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 172, 201, 150, 86, 7, 0, 0, 0,
            0,
        ],
        sha: [
            167, 78, 14, 52, 40, 145, 99, 46, 142, 67, 90, 231, 50, 204, 104, 1,
            221, 4, 246, 2, 138, 152, 171, 112, 71, 57, 183, 250, 43, 36, 117, 108,
        ],
        base: *b"a74e0e342891632e8e435ae732cc6801dd04f6028a98ab704739b7fa2b24756c.fibp",
        map_encoded: [
            97, 55, 52, 101, 48, 101, 51, 52, 50, 56, 57, 49, 54, 51, 50, 101,
            56, 101, 52, 51, 53, 97, 101, 55, 51, 50, 99, 99, 54, 56, 48, 49,
            100, 100, 48, 52, 102, 54, 48, 50, 56, 97, 57, 56, 97, 98, 55, 48,
            52, 55, 51, 57, 98, 55, 102, 97, 50, 98, 50, 52, 55, 53, 54, 99,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            56, 24, 113, 14, 80, 160, 247, 157, 254, 109, 97, 98, 150, 143, 100, 104,
            39, 186, 74, 229, 79, 130, 54, 29, 228, 187, 22, 130, 175, 232, 50, 36,
        ],
        map: *b"3818710e50a0f79dfe6d6162968f646827ba4ae54f82361de4bb1682afe83224.fibp",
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
        generation: 1452722604,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 172, 201, 150, 86, 7, 0, 0, 0,
            0,
        ],
        sha: [
            118, 89, 245, 58, 86, 156, 11, 233, 16, 198, 87, 69, 129, 76, 120, 204,
            67, 184, 11, 144, 165, 2, 213, 89, 23, 155, 177, 191, 7, 5, 48, 77,
        ],
        base: *b"7659f53a569c0be910c65745814c78cc43b80b90a502d559179bb1bf0705304d.fibp",
        map_encoded: [
            55, 54, 53, 57, 102, 53, 51, 97, 53, 54, 57, 99, 48, 98, 101, 57,
            49, 48, 99, 54, 53, 55, 52, 53, 56, 49, 52, 99, 55, 56, 99, 99,
            52, 51, 98, 56, 48, 98, 57, 48, 97, 53, 48, 50, 100, 53, 53, 57,
            49, 55, 57, 98, 98, 49, 98, 102, 48, 55, 48, 53, 51, 48, 52, 100,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            50, 16, 196, 92, 236, 143, 25, 112, 199, 116, 252, 158, 14, 145, 217, 58,
            4, 94, 188, 112, 2, 7, 125, 209, 50, 106, 168, 101, 12, 230, 151, 235,
        ],
        map: *b"3210c45cec8f1970c774fc9e0e91d93a045ebc7002077dd1326aa8650ce697eb.fibp",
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
        generation: 1452722604,
        encoded: [
            4, 21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3,
            20, 37, 54, 71, 88, 105, 122, 139, 156, 173, 190, 207, 224, 241, 2, 19,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 172, 201, 150, 86, 7, 0, 0, 0,
            0,
        ],
        sha: [
            184, 235, 245, 31, 233, 116, 231, 176, 198, 17, 70, 9, 227, 147, 101, 221,
            84, 113, 151, 103, 50, 130, 242, 0, 202, 97, 100, 229, 146, 57, 186, 60,
        ],
        base: *b"b8ebf51fe974e7b0c6114609e39365dd547197673282f200ca6164e59239ba3c.fibp",
        map_encoded: [
            98, 56, 101, 98, 102, 53, 49, 102, 101, 57, 55, 52, 101, 55, 98, 48,
            99, 54, 49, 49, 52, 54, 48, 57, 101, 51, 57, 51, 54, 53, 100, 100,
            53, 52, 55, 49, 57, 55, 54, 55, 51, 50, 56, 50, 102, 50, 48, 48,
            99, 97, 54, 49, 54, 52, 101, 53, 57, 50, 51, 57, 98, 97, 51, 99,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            47, 144, 229, 197, 35, 185, 203, 87, 5, 246, 243, 2, 139, 125, 73, 119,
            255, 89, 200, 83, 70, 23, 40, 188, 36, 164, 82, 119, 219, 140, 141, 160,
        ],
        map: *b"2f90e5c523b9cb5705f6f3028b7d4977ff59c853461728bc24a45277db8c8da0.fibp",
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
        generation: 1452722604,
        encoded: [
            8, 25, 42, 59, 76, 93, 110, 127, 144, 161, 178, 195, 212, 229, 246, 7,
            24, 41, 58, 75, 92, 109, 126, 143, 160, 177, 194, 211, 228, 245, 6, 23,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 172, 201, 150, 86, 7, 0, 0, 0,
            0,
        ],
        sha: [
            122, 150, 81, 115, 232, 252, 138, 214, 77, 24, 252, 33, 188, 238, 151, 109,
            189, 76, 239, 224, 50, 171, 236, 242, 228, 212, 74, 95, 99, 161, 60, 230,
        ],
        base: *b"7a965173e8fc8ad64d18fc21bcee976dbd4cefe032abecf2e4d44a5f63a13ce6.fibp",
        map_encoded: [
            55, 97, 57, 54, 53, 49, 55, 51, 101, 56, 102, 99, 56, 97, 100, 54,
            52, 100, 49, 56, 102, 99, 50, 49, 98, 99, 101, 101, 57, 55, 54, 100,
            98, 100, 52, 99, 101, 102, 101, 48, 51, 50, 97, 98, 101, 99, 102, 50,
            101, 52, 100, 52, 52, 97, 53, 102, 54, 51, 97, 49, 51, 99, 101, 54,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            202, 254, 155, 64, 85, 22, 135, 18, 235, 132, 138, 84, 163, 151, 27, 60,
            80, 183, 21, 189, 27, 186, 210, 105, 121, 237, 180, 194, 153, 81, 195, 5,
        ],
        map: *b"cafe9b4055168712eb848a54a3971b3c50b715bd1bbad26979edb4c29951c305.fibp",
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
        generation: 1452722604,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 172, 201, 150, 86, 7, 0, 0, 0,
            0,
        ],
        sha: [
            123, 243, 99, 193, 83, 201, 116, 35, 20, 207, 149, 122, 117, 145, 159, 58,
            161, 155, 64, 216, 2, 148, 132, 237, 13, 88, 179, 42, 0, 92, 159, 70,
        ],
        base: *b"7bf363c153c9742314cf957a75919f3aa19b40d8029484ed0d58b32a005c9f46.fibp",
        map_encoded: [
            55, 98, 102, 51, 54, 51, 99, 49, 53, 51, 99, 57, 55, 52, 50, 51,
            49, 52, 99, 102, 57, 53, 55, 97, 55, 53, 57, 49, 57, 102, 51, 97,
            97, 49, 57, 98, 52, 48, 100, 56, 48, 50, 57, 52, 56, 52, 101, 100,
            48, 100, 53, 56, 98, 51, 50, 97, 48, 48, 53, 99, 57, 102, 52, 54,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            142, 97, 96, 240, 182, 216, 177, 58, 177, 242, 14, 233, 192, 233, 100, 1,
            135, 113, 231, 153, 156, 248, 170, 46, 160, 143, 23, 181, 50, 173, 216, 27,
        ],
        map: *b"8e6160f0b6d8b13ab1f20ee9c0e964018771e7999cf8aa2ea08f17b532add81b.fibp",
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
        generation: 2630802524,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 92, 220, 206, 156, 7, 0, 0, 0,
            1,
        ],
        sha: [
            126, 212, 101, 87, 36, 54, 80, 239, 120, 76, 177, 229, 184, 10, 255, 63,
            155, 93, 103, 115, 150, 33, 50, 210, 118, 6, 89, 99, 165, 115, 10, 142,
        ],
        base: *b"7ed46557243650ef784cb1e5b80aff3f9b5d6773962132d276065963a5730a8e.fibp",
        map_encoded: [
            55, 101, 100, 52, 54, 53, 53, 55, 50, 52, 51, 54, 53, 48, 101, 102,
            55, 56, 52, 99, 98, 49, 101, 53, 98, 56, 48, 97, 102, 102, 51, 102,
            57, 98, 53, 100, 54, 55, 55, 51, 57, 54, 50, 49, 51, 50, 100, 50,
            55, 54, 48, 54, 53, 57, 54, 51, 97, 53, 55, 51, 48, 97, 56, 101,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            87, 145, 67, 122, 186, 65, 189, 253, 187, 167, 193, 49, 133, 179, 24, 183,
            183, 118, 215, 71, 131, 106, 132, 23, 192, 196, 196, 116, 10, 101, 167, 171,
        ],
        map: *b"5791437aba41bdfdbba7c13185b318b7b776d747836a8417c0c4c4740a65a7ab.fibp",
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
        generation: 2630802524,
        encoded: [
            14, 31, 48, 65, 82, 99, 116, 133, 150, 167, 184, 201, 218, 235, 252, 13,
            30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 92, 220, 206, 156, 7, 0, 0, 0,
            1,
        ],
        sha: [
            1, 197, 96, 9, 146, 20, 84, 226, 159, 148, 189, 159, 248, 62, 197, 188,
            58, 71, 240, 9, 240, 42, 174, 170, 198, 70, 110, 255, 211, 81, 169, 105,
        ],
        base: *b"01c56009921454e29f94bd9ff83ec5bc3a47f009f02aaeaac6466effd351a969.fibp",
        map_encoded: [
            48, 49, 99, 53, 54, 48, 48, 57, 57, 50, 49, 52, 53, 52, 101, 50,
            57, 102, 57, 52, 98, 100, 57, 102, 102, 56, 51, 101, 99, 53, 98, 99,
            51, 97, 52, 55, 102, 48, 48, 57, 102, 48, 50, 97, 97, 101, 97, 97,
            99, 54, 52, 54, 54, 101, 102, 102, 100, 51, 53, 49, 97, 57, 54, 57,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            200, 207, 104, 87, 29, 123, 74, 71, 243, 174, 235, 57, 205, 164, 104, 48,
            238, 100, 7, 151, 216, 10, 195, 67, 250, 249, 214, 188, 142, 157, 166, 55,
        ],
        map: *b"c8cf68571d7b4a47f3aeeb39cda46830ee640797d80ac343faf9d6bc8e9da637.fibp",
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
        generation: 2630802524,
        encoded: [
            19, 36, 53, 70, 87, 104, 121, 138, 155, 172, 189, 206, 223, 240, 1, 18,
            35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 92, 220, 206, 156, 7, 0, 0, 0,
            1,
        ],
        sha: [
            114, 170, 40, 171, 14, 230, 60, 230, 118, 164, 35, 248, 133, 206, 62, 39,
            76, 175, 251, 69, 65, 136, 100, 208, 52, 25, 247, 168, 206, 139, 84, 192,
        ],
        base: *b"72aa28ab0ee63ce676a423f885ce3e274caffb45418864d03419f7a8ce8b54c0.fibp",
        map_encoded: [
            55, 50, 97, 97, 50, 56, 97, 98, 48, 101, 101, 54, 51, 99, 101, 54,
            55, 54, 97, 52, 50, 51, 102, 56, 56, 53, 99, 101, 51, 101, 50, 55,
            52, 99, 97, 102, 102, 98, 52, 53, 52, 49, 56, 56, 54, 52, 100, 48,
            51, 52, 49, 57, 102, 55, 97, 56, 99, 101, 56, 98, 53, 52, 99, 48,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            230, 136, 214, 249, 119, 60, 53, 9, 123, 180, 4, 237, 127, 83, 174, 233,
            153, 50, 176, 188, 199, 142, 219, 10, 76, 40, 125, 190, 134, 163, 124, 211,
        ],
        map: *b"e688d6f9773c35097bb404ed7f53aee99932b0bcc78edb0a4c287dbe86a37cd3.fibp",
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
        generation: 2630802524,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 92, 220, 206, 156, 7, 0, 0, 0,
            1,
        ],
        sha: [
            63, 83, 148, 155, 118, 154, 220, 128, 61, 75, 92, 191, 26, 206, 181, 107,
            42, 200, 218, 160, 71, 181, 222, 60, 214, 175, 168, 88, 183, 79, 47, 179,
        ],
        base: *b"3f53949b769adc803d4b5cbf1aceb56b2ac8daa047b5de3cd6afa858b74f2fb3.fibp",
        map_encoded: [
            51, 102, 53, 51, 57, 52, 57, 98, 55, 54, 57, 97, 100, 99, 56, 48,
            51, 100, 52, 98, 53, 99, 98, 102, 49, 97, 99, 101, 98, 53, 54, 98,
            50, 97, 99, 56, 100, 97, 97, 48, 52, 55, 98, 53, 100, 101, 51, 99,
            100, 54, 97, 102, 97, 56, 53, 56, 98, 55, 52, 102, 50, 102, 98, 51,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            116, 127, 12, 206, 24, 131, 238, 121, 242, 198, 75, 253, 172, 38, 23, 44,
            221, 171, 147, 231, 130, 13, 108, 197, 168, 66, 116, 27, 167, 194, 161, 37,
        ],
        map: *b"747f0cce1883ee79f2c64bfdac26172cddab93e7820d6cc5a842741ba7c2a125.fibp",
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
        generation: 2630802524,
        encoded: [
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            33, 50, 67, 84, 101, 118, 135, 152, 169, 186, 203, 220, 237, 254, 15, 32,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 92, 220, 206, 156, 7, 0, 0, 0,
            1,
        ],
        sha: [
            178, 235, 155, 150, 118, 211, 64, 5, 218, 73, 66, 167, 208, 23, 15, 225,
            35, 230, 202, 197, 98, 120, 217, 192, 150, 97, 104, 148, 114, 82, 109, 86,
        ],
        base: *b"b2eb9b9676d34005da4942a7d0170fe123e6cac56278d9c09661689472526d56.fibp",
        map_encoded: [
            98, 50, 101, 98, 57, 98, 57, 54, 55, 54, 100, 51, 52, 48, 48, 53,
            100, 97, 52, 57, 52, 50, 97, 55, 100, 48, 49, 55, 48, 102, 101, 49,
            50, 51, 101, 54, 99, 97, 99, 53, 54, 50, 55, 56, 100, 57, 99, 48,
            57, 54, 54, 49, 54, 56, 57, 52, 55, 50, 53, 50, 54, 100, 53, 54,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            18, 118, 215, 72, 233, 54, 186, 6, 80, 139, 141, 210, 58, 230, 106, 213,
            71, 232, 118, 164, 68, 165, 198, 149, 175, 11, 237, 212, 66, 147, 190, 237,
        ],
        map: *b"1276d748e936ba06508b8dd23ae66ad547e876a444a5c695af0bedd44293beed.fibp",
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
        generation: 2630802524,
        encoded: [
            22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21,
            38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 92, 220, 206, 156, 7, 0, 0, 0,
            1,
        ],
        sha: [
            180, 179, 201, 220, 138, 140, 152, 96, 68, 236, 160, 118, 16, 238, 222, 197,
            189, 29, 199, 188, 174, 5, 206, 103, 92, 42, 195, 18, 93, 174, 182, 80,
        ],
        base: *b"b4b3c9dc8a8c986044eca07610eedec5bd1dc7bcae05ce675c2ac3125daeb650.fibp",
        map_encoded: [
            98, 52, 98, 51, 99, 57, 100, 99, 56, 97, 56, 99, 57, 56, 54, 48,
            52, 52, 101, 99, 97, 48, 55, 54, 49, 48, 101, 101, 100, 101, 99, 53,
            98, 100, 49, 100, 99, 55, 98, 99, 97, 101, 48, 53, 99, 101, 54, 55,
            53, 99, 50, 97, 99, 51, 49, 50, 53, 100, 97, 101, 98, 54, 53, 48,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            251, 79, 233, 180, 106, 8, 240, 57, 98, 75, 34, 254, 55, 33, 198, 49,
            129, 12, 204, 181, 48, 79, 105, 193, 243, 11, 254, 122, 230, 55, 61, 104,
        ],
        map: *b"fb4fe9b46a08f039624b22fe3721c631810cccb5304f69c1f30bfe7ae6373d68.fibp",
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
