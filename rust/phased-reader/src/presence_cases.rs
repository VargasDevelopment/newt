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
            text_size: TextSize::Px30,
        },
        spine: 7,
        digest: [
            1, 18, 35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34, 51, 68,
            85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
        ],
        generation: 1155029905,
        encoded: [
            1, 18, 35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0,
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 145, 91, 216, 68, 6, 0, 0, 0,
            0,
        ],
        sha: [
            51, 86, 69, 91, 123, 37, 30, 230, 113, 90, 43, 150, 94, 142, 231, 64,
            183, 10, 163, 43, 234, 60, 34, 18, 64, 246, 224, 39, 51, 22, 70, 162,
        ],
        base: *b"3356455b7b251ee6715a2b965e8ee740b70aa32bea3c221240f6e027331646a2.fibp",
        map_encoded: [
            51, 51, 53, 54, 52, 53, 53, 98, 55, 98, 50, 53, 49, 101, 101, 54,
            55, 49, 53, 97, 50, 98, 57, 54, 53, 101, 56, 101, 101, 55, 52, 48,
            98, 55, 48, 97, 97, 51, 50, 98, 101, 97, 51, 99, 50, 50, 49, 50,
            52, 48, 102, 54, 101, 48, 50, 55, 51, 51, 49, 54, 52, 54, 97, 50,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            59, 110, 157, 27, 92, 171, 227, 244, 122, 92, 196, 145, 123, 97, 85, 78,
            201, 197, 217, 207, 128, 145, 172, 146, 94, 55, 244, 52, 233, 49, 183, 42,
        ],
        map: *b"3b6e9d1b5cabe3f47a5cc4917b61554ec9c5d9cf8091ac925e37f434e931b72a.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: false,
            refresh_pages: 5,
            text_size: TextSize::Px30,
        },
        spine: 16909060,
        digest: [
            5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21, 38, 55, 72,
            89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20,
        ],
        generation: 1155029905,
        encoded: [
            5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4,
            21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 145, 91, 216, 68, 6, 0, 0, 0,
            0,
        ],
        sha: [
            79, 147, 55, 14, 96, 96, 110, 122, 147, 65, 15, 99, 30, 54, 129, 37,
            2, 143, 249, 189, 41, 225, 24, 126, 167, 64, 125, 167, 213, 67, 117, 202,
        ],
        base: *b"4f93370e60606e7a93410f631e368125028ff9bd29e1187ea7407da7d54375ca.fibp",
        map_encoded: [
            52, 102, 57, 51, 51, 55, 48, 101, 54, 48, 54, 48, 54, 101, 55, 97,
            57, 51, 52, 49, 48, 102, 54, 51, 49, 101, 51, 54, 56, 49, 50, 53,
            48, 50, 56, 102, 102, 57, 98, 100, 50, 57, 101, 49, 49, 56, 55, 101,
            97, 55, 52, 48, 55, 100, 97, 55, 100, 53, 52, 51, 55, 53, 99, 97,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            118, 4, 235, 63, 71, 163, 255, 57, 11, 233, 139, 116, 177, 16, 143, 41,
            187, 22, 140, 147, 241, 212, 23, 76, 157, 74, 8, 134, 47, 135, 81, 9,
        ],
        map: *b"7604eb3f47a3ff390be98b74b1108f29bb168c93f1d4174c9d4a08862f875109.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: false,
            refresh_pages: 10,
            text_size: TextSize::Px30,
        },
        spine: 7,
        digest: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9, 26, 43, 60, 77,
            94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
        ],
        generation: 1155029905,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 145, 91, 216, 68, 6, 0, 0, 0,
            0,
        ],
        sha: [
            191, 195, 77, 145, 244, 241, 129, 18, 48, 191, 84, 108, 138, 89, 33, 121,
            128, 203, 64, 59, 160, 141, 86, 134, 50, 217, 58, 101, 9, 165, 25, 160,
        ],
        base: *b"bfc34d91f4f1811230bf546c8a59217980cb403ba08d568632d93a6509a519a0.fibp",
        map_encoded: [
            98, 102, 99, 51, 52, 100, 57, 49, 102, 52, 102, 49, 56, 49, 49, 50,
            51, 48, 98, 102, 53, 52, 54, 99, 56, 97, 53, 57, 50, 49, 55, 57,
            56, 48, 99, 98, 52, 48, 51, 98, 97, 48, 56, 100, 53, 54, 56, 54,
            51, 50, 100, 57, 51, 97, 54, 53, 48, 57, 97, 53, 49, 57, 97, 48,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            109, 104, 157, 92, 89, 208, 243, 111, 3, 13, 93, 184, 198, 27, 41, 144,
            114, 136, 33, 47, 162, 206, 206, 129, 90, 150, 217, 130, 208, 99, 110, 62,
        ],
        map: *b"6d689d5c59d0f36f030d5db8c61b29907288212fa2cece815a96d982d0636e3e.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: true,
            refresh_pages: 1,
            text_size: TextSize::Px30,
        },
        spine: 16909060,
        digest: [
            4, 21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37, 54, 71,
            88, 105, 122, 139, 156, 173, 190, 207, 224, 241, 2, 19,
        ],
        generation: 1155029905,
        encoded: [
            4, 21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3,
            20, 37, 54, 71, 88, 105, 122, 139, 156, 173, 190, 207, 224, 241, 2, 19,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 145, 91, 216, 68, 6, 0, 0, 0,
            0,
        ],
        sha: [
            222, 157, 193, 172, 171, 1, 250, 23, 104, 164, 184, 189, 40, 136, 187, 206,
            136, 166, 168, 246, 2, 128, 14, 1, 185, 158, 183, 212, 140, 116, 68, 31,
        ],
        base: *b"de9dc1acab01fa1768a4b8bd2888bbce88a6a8f602800e01b99eb7d48c74441f.fibp",
        map_encoded: [
            100, 101, 57, 100, 99, 49, 97, 99, 97, 98, 48, 49, 102, 97, 49, 55,
            54, 56, 97, 52, 98, 56, 98, 100, 50, 56, 56, 56, 98, 98, 99, 101,
            56, 56, 97, 54, 97, 56, 102, 54, 48, 50, 56, 48, 48, 101, 48, 49,
            98, 57, 57, 101, 98, 55, 100, 52, 56, 99, 55, 52, 52, 52, 49, 102,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            144, 81, 9, 196, 78, 144, 85, 11, 125, 222, 164, 175, 153, 232, 159, 65,
            132, 165, 152, 220, 247, 170, 208, 212, 103, 231, 201, 131, 92, 235, 208, 191,
        ],
        map: *b"905109c44e90550b7ddea4af99e89f4184a598dcf7aad0d467e7c9835cebd0bf.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: true,
            refresh_pages: 5,
            text_size: TextSize::Px30,
        },
        spine: 0,
        digest: [
            8, 25, 42, 59, 76, 93, 110, 127, 144, 161, 178, 195, 212, 229, 246, 7, 24, 41, 58, 75,
            92, 109, 126, 143, 160, 177, 194, 211, 228, 245, 6, 23,
        ],
        generation: 1155029905,
        encoded: [
            8, 25, 42, 59, 76, 93, 110, 127, 144, 161, 178, 195, 212, 229, 246, 7,
            24, 41, 58, 75, 92, 109, 126, 143, 160, 177, 194, 211, 228, 245, 6, 23,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 145, 91, 216, 68, 6, 0, 0, 0,
            0,
        ],
        sha: [
            61, 154, 42, 88, 92, 240, 164, 30, 243, 238, 93, 30, 139, 165, 137, 176,
            206, 15, 3, 163, 104, 166, 43, 5, 165, 139, 41, 106, 162, 22, 210, 203,
        ],
        base: *b"3d9a2a585cf0a41ef3ee5d1e8ba589b0ce0f03a368a62b05a58b296aa216d2cb.fibp",
        map_encoded: [
            51, 100, 57, 97, 50, 97, 53, 56, 53, 99, 102, 48, 97, 52, 49, 101,
            102, 51, 101, 101, 53, 100, 49, 101, 56, 98, 97, 53, 56, 57, 98, 48,
            99, 101, 48, 102, 48, 51, 97, 51, 54, 56, 97, 54, 50, 98, 48, 53,
            97, 53, 56, 98, 50, 57, 54, 97, 97, 50, 49, 54, 100, 50, 99, 98,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            41, 170, 181, 26, 59, 77, 49, 250, 29, 110, 135, 1, 174, 3, 220, 20,
            104, 235, 214, 120, 71, 111, 161, 106, 161, 43, 200, 128, 122, 248, 13, 139,
        ],
        map: *b"29aab51a3b4d31fa1d6e8701ae03dc1468ebd678476fa16aa12bc8807af80d8b.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::Portrait,
            slim_progress_bar: true,
            refresh_pages: 10,
            text_size: TextSize::Px30,
        },
        spine: 16909060,
        digest: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29, 46, 63,
            80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
        ],
        generation: 1155029905,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 145, 91, 216, 68, 6, 0, 0, 0,
            0,
        ],
        sha: [
            14, 84, 137, 184, 226, 185, 170, 252, 45, 188, 220, 82, 32, 251, 219, 235,
            32, 137, 49, 245, 80, 224, 235, 125, 120, 252, 207, 153, 229, 67, 80, 4,
        ],
        base: *b"0e5489b8e2b9aafc2dbcdc5220fbdbeb208931f550e0eb7d78fccf99e5435004.fibp",
        map_encoded: [
            48, 101, 53, 52, 56, 57, 98, 56, 101, 50, 98, 57, 97, 97, 102, 99,
            50, 100, 98, 99, 100, 99, 53, 50, 50, 48, 102, 98, 100, 98, 101, 98,
            50, 48, 56, 57, 51, 49, 102, 53, 53, 48, 101, 48, 101, 98, 55, 100,
            55, 56, 102, 99, 99, 102, 57, 57, 101, 53, 52, 51, 53, 48, 48, 52,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            189, 177, 117, 207, 142, 173, 141, 123, 47, 212, 69, 43, 192, 25, 61, 205,
            241, 203, 68, 4, 132, 203, 121, 236, 68, 26, 244, 185, 204, 134, 116, 34,
        ],
        map: *b"bdb175cf8ead8d7b2fd4452bc0193dcdf1cb440484cb79ec441af4b9cc867422.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: false,
            refresh_pages: 1,
            text_size: TextSize::Px30,
        },
        spine: 7,
        digest: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9, 26, 43, 60, 77,
            94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
        ],
        generation: 2326507073,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 65, 174, 171, 138, 6, 0, 0, 0,
            1,
        ],
        sha: [
            247, 108, 75, 140, 163, 155, 137, 227, 79, 18, 194, 95, 173, 210, 81, 153,
            116, 106, 254, 43, 12, 152, 218, 215, 213, 193, 148, 107, 177, 123, 244, 87,
        ],
        base: *b"f76c4b8ca39b89e34f12c25fadd25199746afe2b0c98dad7d5c1946bb17bf457.fibp",
        map_encoded: [
            102, 55, 54, 99, 52, 98, 56, 99, 97, 51, 57, 98, 56, 57, 101, 51,
            52, 102, 49, 50, 99, 50, 53, 102, 97, 100, 100, 50, 53, 49, 57, 57,
            55, 52, 54, 97, 102, 101, 50, 98, 48, 99, 57, 56, 100, 97, 100, 55,
            100, 53, 99, 49, 57, 52, 54, 98, 98, 49, 55, 98, 102, 52, 53, 55,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            159, 71, 147, 4, 204, 243, 179, 134, 29, 92, 61, 55, 27, 55, 177, 219,
            153, 233, 7, 57, 179, 6, 210, 10, 158, 218, 187, 148, 164, 193, 174, 167,
        ],
        map: *b"9f479304ccf3b3861d5c3d371b37b1db99e90739b306d20a9edabb94a4c1aea7.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: false,
            refresh_pages: 5,
            text_size: TextSize::Px30,
        },
        spine: 16909060,
        digest: [
            14, 31, 48, 65, 82, 99, 116, 133, 150, 167, 184, 201, 218, 235, 252, 13, 30, 47, 64,
            81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29,
        ],
        generation: 2326507073,
        encoded: [
            14, 31, 48, 65, 82, 99, 116, 133, 150, 167, 184, 201, 218, 235, 252, 13,
            30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 65, 174, 171, 138, 6, 0, 0, 0,
            1,
        ],
        sha: [
            116, 222, 33, 75, 101, 114, 239, 222, 98, 241, 94, 204, 225, 178, 207, 139,
            90, 240, 154, 33, 19, 39, 172, 114, 58, 26, 115, 94, 75, 208, 64, 189,
        ],
        base: *b"74de214b6572efde62f15ecce1b2cf8b5af09a211327ac723a1a735e4bd040bd.fibp",
        map_encoded: [
            55, 52, 100, 101, 50, 49, 52, 98, 54, 53, 55, 50, 101, 102, 100, 101,
            54, 50, 102, 49, 53, 101, 99, 99, 101, 49, 98, 50, 99, 102, 56, 98,
            53, 97, 102, 48, 57, 97, 50, 49, 49, 51, 50, 55, 97, 99, 55, 50,
            51, 97, 49, 97, 55, 51, 53, 101, 52, 98, 100, 48, 52, 48, 98, 100,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            121, 8, 208, 148, 183, 81, 133, 159, 112, 204, 145, 214, 29, 141, 234, 119,
            113, 57, 252, 161, 94, 219, 164, 51, 39, 167, 104, 129, 115, 70, 160, 123,
        ],
        map: *b"7908d094b751859f70cc91d61d8dea777139fca15edba43327a768817346a07b.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: false,
            refresh_pages: 10,
            text_size: TextSize::Px30,
        },
        spine: 7,
        digest: [
            19, 36, 53, 70, 87, 104, 121, 138, 155, 172, 189, 206, 223, 240, 1, 18, 35, 52, 69, 86,
            103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34,
        ],
        generation: 2326507073,
        encoded: [
            19, 36, 53, 70, 87, 104, 121, 138, 155, 172, 189, 206, 223, 240, 1, 18,
            35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 65, 174, 171, 138, 6, 0, 0, 0,
            1,
        ],
        sha: [
            46, 133, 223, 71, 180, 115, 105, 145, 222, 209, 250, 170, 239, 204, 230, 171,
            87, 81, 118, 16, 193, 44, 208, 185, 26, 155, 238, 245, 233, 171, 46, 40,
        ],
        base: *b"2e85df47b4736991ded1faaaefcce6ab57517610c12cd0b91a9beef5e9ab2e28.fibp",
        map_encoded: [
            50, 101, 56, 53, 100, 102, 52, 55, 98, 52, 55, 51, 54, 57, 57, 49,
            100, 101, 100, 49, 102, 97, 97, 97, 101, 102, 99, 99, 101, 54, 97, 98,
            53, 55, 53, 49, 55, 54, 49, 48, 99, 49, 50, 99, 100, 48, 98, 57,
            49, 97, 57, 98, 101, 101, 102, 53, 101, 57, 97, 98, 50, 101, 50, 56,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            207, 170, 61, 57, 13, 26, 86, 27, 7, 193, 97, 220, 176, 250, 75, 119,
            99, 218, 143, 188, 130, 106, 45, 117, 94, 44, 194, 104, 28, 55, 163, 245,
        ],
        map: *b"cfaa3d390d1a561b07c161dcb0fa4b7763da8fbc826a2d755e2cc2681c37a3f5.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: true,
            refresh_pages: 1,
            text_size: TextSize::Px30,
        },
        spine: 16909060,
        digest: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29, 46, 63,
            80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
        ],
        generation: 2326507073,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 65, 174, 171, 138, 6, 0, 0, 0,
            1,
        ],
        sha: [
            56, 194, 100, 249, 234, 158, 108, 18, 117, 66, 106, 225, 111, 87, 183, 82,
            167, 143, 105, 75, 88, 75, 17, 173, 64, 26, 92, 138, 242, 171, 127, 124,
        ],
        base: *b"38c264f9ea9e6c1275426ae16f57b752a78f694b584b11ad401a5c8af2ab7f7c.fibp",
        map_encoded: [
            51, 56, 99, 50, 54, 52, 102, 57, 101, 97, 57, 101, 54, 99, 49, 50,
            55, 53, 52, 50, 54, 97, 101, 49, 54, 102, 53, 55, 98, 55, 53, 50,
            97, 55, 56, 102, 54, 57, 52, 98, 53, 56, 52, 98, 49, 49, 97, 100,
            52, 48, 49, 97, 53, 99, 56, 97, 102, 50, 97, 98, 55, 102, 55, 99,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            228, 19, 185, 89, 113, 225, 93, 165, 71, 156, 162, 248, 237, 94, 236, 196,
            126, 143, 223, 144, 134, 191, 62, 77, 153, 241, 98, 204, 177, 217, 152, 85,
        ],
        map: *b"e413b95971e15da5479ca2f8ed5eecc47e8fdf9086bf3e4d99f162ccb1d99855.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: true,
            refresh_pages: 5,
            text_size: TextSize::Px30,
        },
        spine: 0,
        digest: [
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16, 33, 50, 67,
            84, 101, 118, 135, 152, 169, 186, 203, 220, 237, 254, 15, 32,
        ],
        generation: 2326507073,
        encoded: [
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            33, 50, 67, 84, 101, 118, 135, 152, 169, 186, 203, 220, 237, 254, 15, 32,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 65, 174, 171, 138, 6, 0, 0, 0,
            1,
        ],
        sha: [
            96, 184, 72, 77, 244, 239, 27, 207, 212, 83, 23, 78, 119, 74, 4, 249,
            132, 218, 36, 248, 219, 32, 61, 250, 122, 30, 197, 32, 202, 212, 162, 43,
        ],
        base: *b"60b8484df4ef1bcfd453174e774a04f984da24f8db203dfa7a1ec520cad4a22b.fibp",
        map_encoded: [
            54, 48, 98, 56, 52, 56, 52, 100, 102, 52, 101, 102, 49, 98, 99, 102,
            100, 52, 53, 51, 49, 55, 52, 101, 55, 55, 52, 97, 48, 52, 102, 57,
            56, 52, 100, 97, 50, 52, 102, 56, 100, 98, 50, 48, 51, 100, 102, 97,
            55, 97, 49, 101, 99, 53, 50, 48, 99, 97, 100, 52, 97, 50, 50, 98,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            122, 57, 131, 84, 243, 91, 66, 232, 3, 161, 152, 48, 206, 191, 77, 239,
            116, 236, 50, 100, 166, 135, 129, 10, 227, 218, 123, 9, 113, 191, 72, 122,
        ],
        map: *b"7a398354f35b42e803a19830cebf4def74ec3264a687810ae3da7b0971bf487a.fibp",
    },
    Vector {
        settings: ViewSettings {
            orientation: Orientation::LandscapeCcw,
            slim_progress_bar: true,
            refresh_pages: 10,
            text_size: TextSize::Px30,
        },
        spine: 16909060,
        digest: [
            22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21, 38, 55, 72, 89,
            106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37,
        ],
        generation: 2326507073,
        encoded: [
            22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21,
            38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 65, 174, 171, 138, 6, 0, 0, 0,
            1,
        ],
        sha: [
            24, 43, 173, 70, 155, 216, 238, 23, 241, 220, 61, 171, 233, 219, 139, 194,
            90, 142, 243, 29, 172, 60, 151, 195, 70, 35, 81, 35, 192, 248, 144, 107,
        ],
        base: *b"182bad469bd8ee17f1dc3dabe9db8bc25a8ef31dac3c97c346235123c0f8906b.fibp",
        map_encoded: [
            49, 56, 50, 98, 97, 100, 52, 54, 57, 98, 100, 56, 101, 101, 49, 55,
            102, 49, 100, 99, 51, 100, 97, 98, 101, 57, 100, 98, 56, 98, 99, 50,
            53, 97, 56, 101, 102, 51, 49, 100, 97, 99, 51, 99, 57, 55, 99, 51,
            52, 54, 50, 51, 53, 49, 50, 51, 99, 48, 102, 56, 57, 48, 54, 98,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            122, 39, 94, 10, 221, 30, 155, 211, 179, 119, 124, 56, 188, 55, 15, 18,
            203, 131, 218, 77, 62, 171, 112, 52, 195, 68, 52, 174, 25, 98, 33, 50,
        ],
        map: *b"7a275e0add1e9bd3b3777c38bc370f12cb83da4d3eab7034c34434ae19622132.fibp",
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
