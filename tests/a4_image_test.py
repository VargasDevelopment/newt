#!/usr/bin/env python3
"""Focused controls for the offline A4 link and image contract."""
from pathlib import Path
import struct
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
from device_profiles import A4, X3
from a4_image import (elf_memory_usage_from_sections, parse_size_sections,
                      require_descriptor, require_early_power_latch, require_hub_marks, require_partitions,
                      require_s3_header, require_s3_link_boundaries,
                      require_sd_maint_boundary, require_wake_trace_boundary, require_wire_free)


class A4ImageTest(unittest.TestCase):
    def test_link_gate_rejects_wire_definitions_and_references(self):
        require_wire_free('40120000 T salamander::a4_i2c::write()\n')
        for symbol in ('40120000 B Wire', '         U Wire1',
                       '40120000 T TwoWire::begin(int, int, unsigned long)',
                       '40120000 T i2cInit', '         U i2c_driver_install'):
            with self.subTest(symbol=symbol), self.assertRaisesRegex(ValueError, 'Wire symbols'):
                require_wire_free(symbol)

    def test_s3_link_boundaries_enforce_zero_lending_and_profile_symbols(self):
        offline = '40120000 T newt_rust_app_run\n403811e8 W xTimerCreateTimerTask\n'
        wifi = (
            '40120000 T newt_rust_app_run\n'
            '403811e8 T xTimerCreateTimerTask\n'
            '3c100000 D _binary_x509_crt_bundle_start\n'
            '3c10f000 D _binary_x509_crt_bundle_end\n'
            '42010000 T esp_wifi_init\n'
            '42020000 T esp_http_client_init\n'
        )
        require_s3_link_boundaries(offline, wifi_update=False)
        require_s3_link_boundaries(wifi, wifi_update=True)
        for forbidden in ('3fc90000 B _newt_wifi_start', '3fc95800 B _newt_wifi_end',
                          '3c010000 R _newt_wifi_init_start', '3c010004 R _newt_wifi_init_end',
                          '42001000 T newt_wifi_lend_memory',
                          '42001500 T xTimerPendFunctionCallFromISR',
                          '42001800 T nh_tls_install',
                          '42001900 T nh_tls_restore',
                          '42002000 T mbedtls_platform_set_calloc_free'):
            for mode, base in ((False, offline), (True, wifi)):
                with self.subTest(forbidden=forbidden, wifi_update=mode), \
                        self.assertRaisesRegex(ValueError, 'Forbidden X3 Wi-Fi'):
                    require_s3_link_boundaries(base + forbidden + '\n', wifi_update=mode)
        with self.assertRaisesRegex(ValueError, 'timers.c'):
            require_s3_link_boundaries(offline + '403811e8 T xTimerCreateTimerTask\n', wifi_update=False)
        with self.assertRaisesRegex(ValueError, 'unexpectedly links Wi-Fi'):
            require_s3_link_boundaries(offline + '42010000 T esp_wifi_init\n', wifi_update=False)
        with self.assertRaisesRegex(ValueError, 'missing required defined symbols'):
            require_s3_link_boundaries(offline, wifi_update=True)
        undefined_only = (
            '40120000 T newt_rust_app_run\n'
            '         U _binary_x509_crt_bundle_start\n'
            '         U _binary_x509_crt_bundle_end\n'
            '         U esp_wifi_init\n'
            '         U esp_http_client_init\n'
        )
        with self.assertRaisesRegex(ValueError, 'missing required defined symbols'):
            require_s3_link_boundaries(undefined_only, wifi_update=True)

    def test_wake_trace_symbols_only_in_the_trace_build(self):
        plain = '40120000 T newt_rust_app_run\n00000000 a a4_wake_trace.cpp\n'
        traced = ('42001000 T salamander::a4::wake_trace::mark(salamander::a4::wake_trace::Ring, '
                  'salamander::a4::wake_trace::Event, unsigned short)\n42001100 T nb_a4_wake_mark\n')
        require_wake_trace_boundary(plain, wake_trace=False)
        require_wake_trace_boundary(plain + traced, wake_trace=True)
        for line in traced.splitlines():
            with self.subTest(line=line), self.assertRaisesRegex(ValueError, 'bench-only'):
                require_wake_trace_boundary(plain + line + '\n', wake_trace=False)
        with self.assertRaisesRegex(ValueError, 'no wake-trace symbols'):
            require_wake_trace_boundary(plain, wake_trace=True)

    def test_sd_maint_symbols_only_in_the_opt_in_bench_build(self):
        plain = '40120000 T newt_rust_app_run\n'
        maint = (
            '42002000 T newt_core::dev_sd_maint::run\n'
            '42002100 T newt_app_image::app_runtime::card_write::sd_maint_lease\n'
            '42002200 t <newt_app_image::app_dev::Publication as newt_app_image::dev_usb::types::Device>::sd_maint\n'
            '42002300 T dev_sd_maint\n'
            '42002320 T sd_maint\n'
            '42002340 T sdmaint\n'
        )
        require_sd_maint_boundary(plain, sd_maint=False)
        require_sd_maint_boundary(plain + maint, sd_maint=True)
        for line in maint.splitlines():
            with self.subTest(line=line), self.assertRaisesRegex(ValueError, 'bench-only dev-usb-sd-maint'):
                require_sd_maint_boundary(plain + line + '\n', sd_maint=False)
        with self.assertRaisesRegex(ValueError, 'no dev_sd_maint symbols'):
            require_sd_maint_boundary(plain, sd_maint=True)

    def test_a4_sd_maint_crt_lane_preserves_shipping_bundle(self):
        import crt_bundle
        import tempfile
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            shipping = root / '.build/regional-dev-usb/crt/x509_crt_bundle'
            shipping.parent.mkdir(parents=True)
            shipping.write_bytes(b'shipping-crt')
            shipping_r4 = root / '.build/regional-dev-usb/crt/x509_crt_bundle.r4'
            shipping_r4.write_bytes(b'shipping-r4')
            with patch.object(crt_bundle, 'ROOT', root), \
                    patch.object(crt_bundle, 'pinned_pem', return_value='pem'), \
                    patch.object(crt_bundle, 'gts_root_r4', return_value=b'new-r4'), \
                    patch.object(crt_bundle, 'bundle', return_value=b'new-crt'), \
                    patch.object(sys, 'argv', ['crt_bundle.py', '--lane', 'regional-dev-usb-sd-maint']):
                crt_bundle.main()
            self.assertEqual(shipping.read_bytes(), b'shipping-crt')
            self.assertEqual(shipping_r4.read_bytes(), b'shipping-r4')
            self.assertEqual((root / '.build/regional-dev-usb-sd-maint/crt/x509_crt_bundle').read_bytes(), b'new-crt')
            self.assertEqual((root / '.build/regional-dev-usb-sd-maint/crt/x509_crt_bundle.r4').read_bytes(), b'new-r4')
        a4_script = (Path(__file__).resolve().parents[1] / 'tools/firmware-build-a4.py').read_text()
        self.assertIn("crt_lane = 'regional-dev-usb-sd-maint' if profile.sd_maint else 'regional-dev-usb'", a4_script)
        self.assertIn("'tools/crt_bundle.py', '--lane', crt_lane", a4_script)

    def test_early_power_latch_occupies_init_slot_one_after_console_gate(self):
        good_syms = (
            '3c3d67dc A _esp_system_init_fn_array_start\n'
            '3c3d67dc d esp_system_init_fn_newt_console_gate\n'
            '3c3d67e4 d esp_system_init_fn_newt_a4_power_latch\n'
            '42013e6c t __esp_system_init_fn_newt_a4_power_latch()\n'
        )
        good_rec = struct.pack('<IHH', 0x42013e6c, 1, 0)
        good_disasm = (
            '42013e6c <__esp_system_init_fn_newt_a4_power_latch()>:\n'
            '42013e74: call8 4201fa70 <gpio_set_level>\n'
            '42013e7b: call8 4201fb40 <gpio_set_direction>\n'
            '42013e80: call8 4202013c <gpio_hold_dis>\n'
            '42013e85: call8 420200ac <gpio_hold_en>\n'
            '42013e8a: retw.n\n'
        )
        require_early_power_latch(good_syms, good_rec, good_disasm)
        longcall_disasm = (
            '42013e6c <__esp_system_init_fn_newt_a4_power_latch()>:\n'
            '42013e70: l32r a8, 42000a64 <_stext+0xa44> (4201fa70 <gpio_set_level>)\n'
            '42013e73: callx8 a8\n'
            '42013e76: l32r a8, 42000a68 <_stext+0xa48> (4201fb40 <gpio_set_direction>)\n'
            '42013e79: callx8 a8\n'
            '42013e7c: l32r a8, 42000a6c <_stext+0xa4c> (4202013c <gpio_hold_dis>)\n'
            '42013e7f: callx8 a8\n'
            '42013e82: l32r a8, 42000a70 <_stext+0xa50> (420200ac <gpio_hold_en>)\n'
            '42013e85: callx8 a8\n'
            '42013e88: retw.n\n'
        )
        require_early_power_latch(good_syms, good_rec, longcall_disasm)
        with self.assertRaisesRegex(ValueError, 'missing early power-latch'):
            require_early_power_latch(
                '3c3d67dc A _esp_system_init_fn_array_start\n'
                '3c3d67dc d esp_system_init_fn_newt_console_gate\n',
                b'',
                '',
            )
        with self.assertRaisesRegex(ValueError, 'not init slot 1'):
            require_early_power_latch(good_syms.replace('3c3d67e4', '3c3d67ec'), good_rec, good_disasm)
        with self.assertRaisesRegex(ValueError, 'no longer init slot 0'):
            require_early_power_latch(
                '3c3d67dc A _esp_system_init_fn_array_start\n'
                '3c3d67dc d esp_system_init_fn_newt_a4_power_latch\n'
                '3c3d67e4 d esp_system_init_fn_newt_console_gate\n'
                '42013e6c t __esp_system_init_fn_newt_a4_power_latch()\n',
                good_rec,
                good_disasm,
            )
        for label, bad_rec in (
            ('wrong-core-mask', struct.pack('<IHH', 0x42013e6c, 2, 0)),
            ('wrong-stage', struct.pack('<IHH', 0x42013e6c, 1, 1)),
            ('wrong-fn-ptr', struct.pack('<IHH', 0x42013e54, 1, 0)),
        ):
            with self.subTest(case=label), self.assertRaisesRegex(ValueError, 'early power-latch record'):
                require_early_power_latch(good_syms, bad_rec, good_disasm)
        for label, bad_disasm in (
            ('empty-hook', '42013e6c: retw.n\n'),
            ('missing-hold-en', good_disasm.replace('42013e85: call8 420200ac <gpio_hold_en>\n', '')),
            ('early-hold-dis',
             '42013e74: call8 4201fa70 <gpio_set_level>\n'
             '42013e7b: call8 4202013c <gpio_hold_dis>\n'
             '42013e80: call8 4201fb40 <gpio_set_direction>\n'
             '42013e85: call8 420200ac <gpio_hold_en>\n'
             '42013e8a: retw.n\n'),
        ):
            with self.subTest(case=label), self.assertRaisesRegex(ValueError, 'early power-latch calls'):
                require_early_power_latch(good_syms, good_rec, bad_disasm)

    def test_founder_requires_native_and_rust_marks_and_hardware_crypto(self):
        wifi = ('3c100000 D _binary_x509_crt_bundle_start\n'
                '3c10f000 D _binary_x509_crt_bundle_end\n'
                '42010000 T esp_wifi_init\n42020000 T esp_http_client_init\n')
        crypto = {
            name: f'42030000 T {name}\n' for name in (
                'nhub_open', 'nhub_connect', 'nhub_close',
                'nb_hub_aes256_block', 'nb_hub_sha_init',
                'esp_aes_crypt_ecb', 'esp_aes_acquire_hardware',
                'mbedtls_sha256_update', 'esp_sha_acquire_hardware',
                'mbedtls_ecp_mul_restartable', 'mbedtls_mpi_mul_mpi',
                'esp_mpi_mul_mpi_hw_op',
                'nb_mlkem768_ek_from_seed', 'nb_mlkem768_check_pk',
                'nb_mlkem768_encaps_from_seed', 'nb_mlkem768_decaps_from_seed',
                'nb_fips202_shake256', 'nb_fips202_sha3_256',
            )
        }
        founder = wifi + ''.join(crypto.values())
        require_s3_link_boundaries(founder, hub=True)
        for name, symbol in crypto.items():
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, name):
                require_s3_link_boundaries(founder.replace(symbol, f'         U {name}\n'), hub=True)
        for wifi_update in (False, True):
            symbols = (wifi if wifi_update else '') + crypto['nb_mlkem768_ek_from_seed']
            with self.subTest(wifi_update=wifi_update), self.assertRaisesRegex(ValueError, 'unexpectedly links Hub'):
                require_s3_link_boundaries(symbols, wifi_update=wifi_update)
        for leak in ('newt_wifi_lend_memory', 'xTimerPendFunctionCallFromISR',
                     'mbedtls_platform_set_calloc_free'):
            with self.subTest(leak=leak), self.assertRaisesRegex(ValueError, leak):
                require_s3_link_boundaries(founder + f'42030000 T {leak}\n', hub=True)

        require_hub_marks(b'RNNCCR', hub=True)
        require_hub_marks(b'N', hub=False)
        for marks, hub in ((b'', False), (b'NR', False), (b'NC', False),
                           (b'NR', True), (b'NC', True), (b'NCRx', True)):
            with self.subTest(marks=marks, hub=hub), self.assertRaisesRegex(ValueError, 'build marks'):
                require_hub_marks(marks, hub=hub)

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
        table = A4.partition_table
        # MD5 stored after the seven entries on a retail A4 running V1.1.7.
        self.assertEqual(table[240:256].hex(), '0f2a0cc907fcda503e18d4969a7f193b')
        require_partitions(table, table, 4_718_592)
        for actual, recipe in ((X3.partition_table, table), (table, X3.partition_table),
                               (X3.partition_table, X3.partition_table)):
            with self.assertRaisesRegex(ValueError, 'differs from the A4 layout'):
                require_partitions(actual, recipe, 4096)
        for size in (4_718_593, 0x500001):
            with self.subTest(size=size), self.assertRaisesRegex(ValueError, 'does not fit'):
                require_partitions(table, table, size)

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

    def test_memory_usage_counts_occupied_noinit_pad_and_iram_end(self):
        sample = """\
firmware.elf  :
section            size         addr
.rtc.text            92   1611653120
.rtc.force_fast       4   1611653212
.rtc_noinit         208   1342177792
.rtc.force_slow      32   1342178000
.rtc_reserved        40   1611661272
.iram0.vectors     1028   1077362688
.iram0.text       78783   1077363716
.iram0.text_end      61   1077442499
.dram0.data       23211   1070168064
.noinit               1   1070191275
.dram0.bss        83128   1070191280
.dram0.heap_start     0   1070274408
"""
        usage = elf_memory_usage_from_sections(parse_size_sections(sample))
        self.assertEqual(usage['dram_payload_bytes'], 23211 + 1 + 83128)
        self.assertEqual(usage['dram_bytes'], 1070274408 - 1070168064)
        self.assertEqual(usage['dram_noinit_bytes'], 1)
        self.assertEqual(usage['iram_payload_bytes'], 1028 + 78783)
        self.assertEqual(usage['iram_reserved_bytes'], 61)
        self.assertEqual(usage['iram_bytes'], 1028 + 78783 + 61)
        self.assertEqual(usage['rtc_active_bytes'], 92 + 4 + 208 + 32)
        self.assertEqual(usage['rtc_reserved_bytes'], 40)
        self.assertEqual(usage['rtc_bytes'], 376)
        self.assertEqual(usage['wifi_lent_bytes'], 0)


if __name__ == '__main__':
    unittest.main()
    print('PASS: A4 link and image contract')
