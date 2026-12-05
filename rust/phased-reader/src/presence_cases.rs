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
        generation: 814376351,
        encoded: [
            1, 18, 35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0,
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 159, 101, 138, 48, 8, 0, 0, 0,
            0,
        ],
        sha: [
            92, 13, 202, 200, 63, 22, 250, 189, 209, 103, 39, 100, 120, 238, 162, 76,
            163, 249, 119, 131, 61, 249, 42, 100, 71, 236, 240, 24, 221, 148, 6, 72,
        ],
        base: *b"5c0dcac83f16fabdd167276478eea24ca3f977833df92a6447ecf018dd940648.fibp",
        map_encoded: [
            53, 99, 48, 100, 99, 97, 99, 56, 51, 102, 49, 54, 102, 97, 98, 100,
            100, 49, 54, 55, 50, 55, 54, 52, 55, 56, 101, 101, 97, 50, 52, 99,
            97, 51, 102, 57, 55, 55, 56, 51, 51, 100, 102, 57, 50, 97, 54, 52,
            52, 55, 101, 99, 102, 48, 49, 56, 100, 100, 57, 52, 48, 54, 52, 56,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            219, 44, 31, 43, 231, 246, 189, 142, 124, 199, 23, 115, 25, 44, 145, 53,
            67, 235, 115, 47, 1, 109, 95, 71, 26, 225, 201, 39, 174, 191, 55, 79,
        ],
        map: *b"db2c1f2be7f6bd8e7cc71773192c913543eb732f016d5f471ae1c927aebf374f.fibp",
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
        generation: 814376351,
        encoded: [
            5, 22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4,
            21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 159, 101, 138, 48, 8, 0, 0, 0,
            0,
        ],
        sha: [
            115, 184, 254, 180, 222, 243, 39, 231, 18, 56, 57, 204, 17, 235, 220, 98,
            178, 135, 97, 144, 210, 157, 202, 25, 197, 8, 96, 63, 169, 51, 28, 17,
        ],
        base: *b"73b8feb4def327e7123839cc11ebdc62b2876190d29dca19c508603fa9331c11.fibp",
        map_encoded: [
            55, 51, 98, 56, 102, 101, 98, 52, 100, 101, 102, 51, 50, 55, 101, 55,
            49, 50, 51, 56, 51, 57, 99, 99, 49, 49, 101, 98, 100, 99, 54, 50,
            98, 50, 56, 55, 54, 49, 57, 48, 100, 50, 57, 100, 99, 97, 49, 57,
            99, 53, 48, 56, 54, 48, 51, 102, 97, 57, 51, 51, 49, 99, 49, 49,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            154, 89, 177, 118, 99, 42, 50, 234, 166, 144, 251, 63, 168, 229, 76, 119,
            31, 42, 26, 63, 232, 207, 6, 111, 5, 170, 69, 32, 172, 230, 89, 144,
        ],
        map: *b"9a59b176632a32eaa690fb3fa8e54c771f2a1a3fe8cf066f05aa4520ace65990.fibp",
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
        generation: 814376351,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 159, 101, 138, 48, 8, 0, 0, 0,
            0,
        ],
        sha: [
            27, 80, 26, 11, 122, 205, 254, 15, 139, 37, 101, 199, 109, 79, 224, 200,
            254, 1, 216, 246, 0, 95, 114, 141, 130, 187, 144, 114, 236, 90, 197, 84,
        ],
        base: *b"1b501a0b7acdfe0f8b2565c76d4fe0c8fe01d8f6005f728d82bb9072ec5ac554.fibp",
        map_encoded: [
            49, 98, 53, 48, 49, 97, 48, 98, 55, 97, 99, 100, 102, 101, 48, 102,
            56, 98, 50, 53, 54, 53, 99, 55, 54, 100, 52, 102, 101, 48, 99, 56,
            102, 101, 48, 49, 100, 56, 102, 54, 48, 48, 53, 102, 55, 50, 56, 100,
            56, 50, 98, 98, 57, 48, 55, 50, 101, 99, 53, 97, 99, 53, 53, 52,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            225, 1, 116, 39, 29, 142, 16, 217, 152, 103, 56, 159, 50, 157, 173, 202,
            204, 141, 231, 177, 81, 250, 220, 219, 254, 1, 234, 114, 250, 55, 161, 80,
        ],
        map: *b"e10174271d8e10d99867389f329dadcacc8de7b151fadcdbfe01ea72fa37a150.fibp",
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
        generation: 814376351,
        encoded: [
            4, 21, 38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3,
            20, 37, 54, 71, 88, 105, 122, 139, 156, 173, 190, 207, 224, 241, 2, 19,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 159, 101, 138, 48, 8, 0, 0, 0,
            0,
        ],
        sha: [
            17, 16, 195, 119, 250, 213, 23, 39, 42, 58, 45, 224, 9, 77, 159, 248,
            39, 135, 194, 231, 202, 96, 255, 124, 207, 214, 190, 37, 92, 31, 144, 217,
        ],
        base: *b"1110c377fad517272a3a2de0094d9ff82787c2e7ca60ff7ccfd6be255c1f90d9.fibp",
        map_encoded: [
            49, 49, 49, 48, 99, 51, 55, 55, 102, 97, 100, 53, 49, 55, 50, 55,
            50, 97, 51, 97, 50, 100, 101, 48, 48, 57, 52, 100, 57, 102, 102, 56,
            50, 55, 56, 55, 99, 50, 101, 55, 99, 97, 54, 48, 102, 102, 55, 99,
            99, 102, 100, 54, 98, 101, 50, 53, 53, 99, 49, 102, 57, 48, 100, 57,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            87, 59, 152, 98, 204, 23, 248, 133, 129, 236, 126, 195, 80, 49, 181, 118,
            201, 183, 190, 14, 173, 205, 246, 37, 125, 78, 173, 62, 169, 37, 75, 15,
        ],
        map: *b"573b9862cc17f88581ec7ec35031b576c9b7be0eadcdf6257d4ead3ea9254b0f.fibp",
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
        generation: 814376351,
        encoded: [
            8, 25, 42, 59, 76, 93, 110, 127, 144, 161, 178, 195, 212, 229, 246, 7,
            24, 41, 58, 75, 92, 109, 126, 143, 160, 177, 194, 211, 228, 245, 6, 23,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 159, 101, 138, 48, 8, 0, 0, 0,
            0,
        ],
        sha: [
            123, 231, 5, 136, 43, 132, 222, 164, 185, 34, 120, 43, 84, 192, 150, 145,
            237, 40, 173, 210, 115, 200, 113, 83, 126, 133, 185, 120, 44, 139, 89, 251,
        ],
        base: *b"7be705882b84dea4b922782b54c09691ed28add273c871537e85b9782c8b59fb.fibp",
        map_encoded: [
            55, 98, 101, 55, 48, 53, 56, 56, 50, 98, 56, 52, 100, 101, 97, 52,
            98, 57, 50, 50, 55, 56, 50, 98, 53, 52, 99, 48, 57, 54, 57, 49,
            101, 100, 50, 56, 97, 100, 100, 50, 55, 51, 99, 56, 55, 49, 53, 51,
            55, 101, 56, 53, 98, 57, 55, 56, 50, 99, 56, 98, 53, 57, 102, 98,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            194, 177, 135, 9, 145, 165, 110, 127, 234, 8, 207, 2, 214, 13, 174, 250,
            101, 149, 212, 208, 218, 220, 178, 186, 93, 176, 172, 111, 230, 15, 90, 206,
        ],
        map: *b"c2b1870991a56e7fea08cf02d60daefa6595d4d0dadcb2ba5db0ac6fe60f5ace.fibp",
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
        generation: 814376351,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 159, 101, 138, 48, 8, 0, 0, 0,
            0,
        ],
        sha: [
            207, 30, 213, 234, 188, 109, 16, 55, 249, 201, 66, 113, 239, 134, 41, 47,
            182, 215, 248, 149, 224, 28, 250, 208, 29, 118, 159, 81, 255, 12, 240, 118,
        ],
        base: *b"cf1ed5eabc6d1037f9c94271ef86292fb6d7f895e01cfad01d769f51ff0cf076.fibp",
        map_encoded: [
            99, 102, 49, 101, 100, 53, 101, 97, 98, 99, 54, 100, 49, 48, 51, 55,
            102, 57, 99, 57, 52, 50, 55, 49, 101, 102, 56, 54, 50, 57, 50, 102,
            98, 54, 100, 55, 102, 56, 57, 53, 101, 48, 49, 99, 102, 97, 100, 48,
            49, 100, 55, 54, 57, 102, 53, 49, 102, 102, 48, 99, 102, 48, 55, 54,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            211, 157, 91, 177, 32, 80, 24, 67, 76, 234, 221, 204, 4, 193, 45, 63,
            79, 234, 254, 190, 54, 25, 35, 160, 195, 246, 246, 33, 99, 25, 170, 125,
        ],
        map: *b"d39d5bb1205018434ceaddcc04c12d3f4feafebe361923a0c3f6f6216319aa7d.fibp",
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
        generation: 1992456271,
        encoded: [
            10, 27, 44, 61, 78, 95, 112, 129, 146, 163, 180, 197, 214, 231, 248, 9,
            26, 43, 60, 77, 94, 111, 128, 145, 162, 179, 196, 213, 230, 247, 8, 25,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 79, 120, 194, 118, 8, 0, 0, 0,
            1,
        ],
        sha: [
            188, 107, 247, 229, 0, 207, 4, 215, 199, 226, 214, 87, 194, 63, 101, 3,
            63, 54, 219, 145, 55, 70, 237, 171, 100, 254, 60, 32, 100, 32, 49, 55,
        ],
        base: *b"bc6bf7e500cf04d7c7e2d657c23f65033f36db913746edab64fe3c2064203137.fibp",
        map_encoded: [
            98, 99, 54, 98, 102, 55, 101, 53, 48, 48, 99, 102, 48, 52, 100, 55,
            99, 55, 101, 50, 100, 54, 53, 55, 99, 50, 51, 102, 54, 53, 48, 51,
            51, 102, 51, 54, 100, 98, 57, 49, 51, 55, 52, 54, 101, 100, 97, 98,
            54, 52, 102, 101, 51, 99, 50, 48, 54, 52, 50, 48, 51, 49, 51, 55,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            234, 117, 253, 221, 78, 166, 86, 22, 76, 78, 98, 162, 75, 104, 88, 229,
            205, 143, 16, 79, 129, 72, 7, 67, 147, 63, 92, 83, 103, 246, 48, 31,
        ],
        map: *b"ea75fddd4ea656164c4e62a24b6858e5cd8f104f81480743933f5c5367f6301f.fibp",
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
        generation: 1992456271,
        encoded: [
            14, 31, 48, 65, 82, 99, 116, 133, 150, 167, 184, 201, 218, 235, 252, 13,
            30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12, 29,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 79, 120, 194, 118, 8, 0, 0, 0,
            1,
        ],
        sha: [
            220, 186, 15, 168, 117, 214, 161, 32, 209, 156, 178, 74, 245, 126, 123, 33,
            108, 148, 187, 219, 141, 61, 61, 157, 9, 77, 4, 136, 221, 190, 70, 127,
        ],
        base: *b"dcba0fa875d6a120d19cb24af57e7b216c94bbdb8d3d3d9d094d0488ddbe467f.fibp",
        map_encoded: [
            100, 99, 98, 97, 48, 102, 97, 56, 55, 53, 100, 54, 97, 49, 50, 48,
            100, 49, 57, 99, 98, 50, 52, 97, 102, 53, 55, 101, 55, 98, 50, 49,
            54, 99, 57, 52, 98, 98, 100, 98, 56, 100, 51, 100, 51, 100, 57, 100,
            48, 57, 52, 100, 48, 52, 56, 56, 100, 100, 98, 101, 52, 54, 55, 102,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            251, 196, 58, 15, 159, 201, 155, 145, 111, 124, 145, 6, 210, 122, 91, 237,
            240, 204, 254, 72, 16, 175, 61, 28, 200, 143, 173, 26, 231, 126, 162, 158,
        ],
        map: *b"fbc43a0f9fc99b916f7c9106d27a5bedf0ccfe4810af3d1cc88fad1ae77ea29e.fibp",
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
        generation: 1992456271,
        encoded: [
            19, 36, 53, 70, 87, 104, 121, 138, 155, 172, 189, 206, 223, 240, 1, 18,
            35, 52, 69, 86, 103, 120, 137, 154, 171, 188, 205, 222, 239, 0, 17, 34,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 7, 0, 0, 0, 79, 120, 194, 118, 8, 0, 0, 0,
            1,
        ],
        sha: [
            214, 218, 17, 28, 246, 178, 170, 154, 131, 141, 86, 11, 40, 151, 59, 32,
            44, 52, 162, 67, 216, 8, 84, 163, 230, 170, 166, 2, 82, 174, 234, 190,
        ],
        base: *b"d6da111cf6b2aa9a838d560b28973b202c34a243d80854a3e6aaa60252aeeabe.fibp",
        map_encoded: [
            100, 54, 100, 97, 49, 49, 49, 99, 102, 54, 98, 50, 97, 97, 57, 97,
            56, 51, 56, 100, 53, 54, 48, 98, 50, 56, 57, 55, 51, 98, 50, 48,
            50, 99, 51, 52, 97, 50, 52, 51, 100, 56, 48, 56, 53, 52, 97, 51,
            101, 54, 97, 97, 97, 54, 48, 50, 53, 50, 97, 101, 101, 97, 98, 101,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            139, 127, 139, 183, 250, 76, 117, 216, 203, 194, 61, 45, 192, 227, 130, 245,
            55, 111, 140, 7, 35, 78, 9, 69, 172, 8, 153, 37, 126, 173, 69, 75,
        ],
        map: *b"8b7f8bb7fa4c75d8cbc23d2dc0e382f5376f8c07234e0945ac0899257ead454b.fibp",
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
        generation: 1992456271,
        encoded: [
            13, 30, 47, 64, 81, 98, 115, 132, 149, 166, 183, 200, 217, 234, 251, 12,
            29, 46, 63, 80, 97, 114, 131, 148, 165, 182, 199, 216, 233, 250, 11, 28,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 79, 120, 194, 118, 8, 0, 0, 0,
            1,
        ],
        sha: [
            72, 117, 199, 121, 216, 252, 254, 142, 96, 130, 79, 67, 128, 44, 47, 144,
            170, 164, 25, 196, 218, 242, 89, 149, 158, 48, 132, 25, 159, 47, 181, 42,
        ],
        base: *b"4875c779d8fcfe8e60824f43802c2f90aaa419c4daf259959e3084199f2fb52a.fibp",
        map_encoded: [
            52, 56, 55, 53, 99, 55, 55, 57, 100, 56, 102, 99, 102, 101, 56, 101,
            54, 48, 56, 50, 52, 102, 52, 51, 56, 48, 50, 99, 50, 102, 57, 48,
            97, 97, 97, 52, 49, 57, 99, 52, 100, 97, 102, 50, 53, 57, 57, 53,
            57, 101, 51, 48, 56, 52, 49, 57, 57, 102, 50, 102, 98, 53, 50, 97,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            226, 244, 232, 24, 129, 162, 109, 9, 170, 154, 154, 0, 206, 253, 244, 50,
            72, 69, 86, 236, 20, 119, 18, 59, 74, 38, 10, 146, 203, 57, 158, 63,
        ],
        map: *b"e2f4e81881a26d09aa9a9a00cefdf432484556ec1477123b4a260a92cb399e3f.fibp",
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
        generation: 1992456271,
        encoded: [
            17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255, 16,
            33, 50, 67, 84, 101, 118, 135, 152, 169, 186, 203, 220, 237, 254, 15, 32,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 0, 0, 0, 0, 79, 120, 194, 118, 8, 0, 0, 0,
            1,
        ],
        sha: [
            22, 124, 118, 57, 60, 8, 89, 245, 38, 140, 149, 169, 254, 222, 102, 13,
            220, 30, 14, 203, 218, 200, 10, 94, 234, 224, 19, 214, 94, 0, 10, 141,
        ],
        base: *b"167c76393c0859f5268c95a9fede660ddc1e0ecbdac80a5eeae013d65e000a8d.fibp",
        map_encoded: [
            49, 54, 55, 99, 55, 54, 51, 57, 51, 99, 48, 56, 53, 57, 102, 53,
            50, 54, 56, 99, 57, 53, 97, 57, 102, 101, 100, 101, 54, 54, 48, 100,
            100, 99, 49, 101, 48, 101, 99, 98, 100, 97, 99, 56, 48, 97, 53, 101,
            101, 97, 101, 48, 49, 51, 100, 54, 53, 101, 48, 48, 48, 97, 56, 100,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            49, 211, 55, 152, 92, 246, 185, 176, 174, 151, 166, 184, 126, 12, 62, 97,
            23, 204, 69, 123, 140, 164, 246, 244, 132, 74, 176, 14, 180, 181, 188, 142,
        ],
        map: *b"31d337985cf6b9b0ae97a6b87e0c3e6117cc457b8ca4f6f4844ab00eb4b5bc8e.fibp",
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
        generation: 1992456271,
        encoded: [
            22, 39, 56, 73, 90, 107, 124, 141, 158, 175, 192, 209, 226, 243, 4, 21,
            38, 55, 72, 89, 106, 123, 140, 157, 174, 191, 208, 225, 242, 3, 20, 37,
            23, 46, 92, 202, 245, 107, 108, 39, 96, 55, 229, 191, 150, 246, 156, 72,
            94, 227, 40, 143, 20, 174, 242, 178, 157, 208, 112, 130, 183, 129, 186, 210,
            205, 111, 91, 131, 28, 143, 173, 137, 151, 35, 182, 212, 6, 88, 111, 0,
            197, 117, 240, 33, 4, 3, 2, 1, 79, 120, 194, 118, 8, 0, 0, 0,
            1,
        ],
        sha: [
            255, 96, 126, 60, 194, 79, 200, 20, 211, 170, 9, 146, 244, 174, 217, 51,
            61, 118, 45, 57, 197, 187, 38, 159, 191, 93, 162, 54, 68, 93, 55, 73,
        ],
        base: *b"ff607e3cc24fc814d3aa0992f4aed9333d762d39c5bb269fbf5da236445d3749.fibp",
        map_encoded: [
            102, 102, 54, 48, 55, 101, 51, 99, 99, 50, 52, 102, 99, 56, 49, 52,
            100, 51, 97, 97, 48, 57, 57, 50, 102, 52, 97, 101, 100, 57, 51, 51,
            51, 100, 55, 54, 50, 100, 51, 57, 99, 53, 98, 98, 50, 54, 57, 102,
            98, 102, 53, 100, 97, 50, 51, 54, 52, 52, 53, 100, 51, 55, 52, 57,
            255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        map_sha: [
            53, 139, 108, 127, 109, 5, 48, 45, 55, 130, 100, 132, 203, 199, 242, 168,
            203, 245, 0, 156, 133, 5, 151, 184, 175, 121, 81, 235, 149, 15, 76, 8,
        ],
        map: *b"358b6c7f6d05302d37826484cbc7f2a8cbf5009c850597b8af7951eb950f4c08.fibp",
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
