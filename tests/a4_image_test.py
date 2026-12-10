#!/usr/bin/env python3
"""Focused controls for the offline A4 link and image contract."""
from pathlib import Path
import struct
import sys
import unittest
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from a4_image import require_descriptor, require_partitions, require_s3_header, require_wire_free


class A4ImageTest(unittest.TestCase):
    def test_link_gate_rejects_wire_definitions_and_references(self):
        require_wire_free('40120000 T salamander::a4_i2c::write()\n')
        for symbol in ('40120000 B Wire', '         U Wire1',
                       '40120000 T TwoWire::begin(int, int, unsigned long)',
                       '40120000 T i2cInit', '         U i2c_driver_install'):
            with self.subTest(symbol=symbol), self.assertRaisesRegex(ValueError, 'Wire symbols'):
                require_wire_free(symbol)

    def test_wrong_chip_fails_the_header_gate(self):
        image = bytearray(24)
        image[:4] = bytes((0xe9, 1, 2, 0x40))
        struct.pack_into('<H', image, 12, 9)
        require_s3_header(image)
        struct.pack_into('<H', image, 12, 5)
        with self.assertRaisesRegex(ValueError, 'chip ID 9'):
            require_s3_header(image)
        struct.pack_into('<H', image, 12, 9)
        image[2] = 0
        with self.assertRaisesRegex(ValueError, 'DIO flash'):
            require_s3_header(image)

    def test_partition_bytes_must_match_the_a4_recipe(self):
        class ExpectedLayout(list):
            def to_binary(self):
                return b'a4 layout'

        expected = ExpectedLayout([SimpleNamespace(type=0, subtype=0x10, offset=0x10000, size=4096)])
        require_partitions(b'a4 layout', expected, 4096)
        with self.assertRaisesRegex(ValueError, 'differs from the A4 layout'):
            require_partitions(b'different layout', expected, 4096)
        with self.assertRaisesRegex(ValueError, 'does not fit'):
            require_partitions(b'a4 layout', expected, 4097)

    def test_descriptor_binds_device_version_build_and_elf(self):
        image = bytearray(0x158)
        image[0x20:0x24] = b'\x32\x54\xcd\xab'
        image[0x30:0x35] = b'1.2.3'
        image[0x50:0x54] = b'Newt'
        image[0xb0:0xd0] = b'e' * 32
        image[0x120:0x130] = b'NEWT-A4-APP\0\x01\0\0\0'
        image[0x130:0x135] = b'1.2.3'
        image[0x148:0x154] = b'aabbccddeeff'
        require_descriptor(image, '1.2.3', 'aabbccddeeff', b'e' * 32)
        with self.assertRaisesRegex(ValueError, 'different ELF'):
            require_descriptor(image, '1.2.3', 'aabbccddeeff', b'f' * 32)
        with self.assertRaisesRegex(ValueError, 'identity differs'):
            require_descriptor(image, '1.2.3', 'ffeeddccbbaa', b'e' * 32)
        image[0x125:0x127] = b'X3'
        with self.assertRaisesRegex(ValueError, 'A4 identity mark'):
            require_descriptor(image, '1.2.3', 'aabbccddeeff', b'e' * 32)


if __name__ == '__main__':
    unittest.main()
    print('PASS: A4 link and image contract')
