from contextlib import redirect_stderr
import io
import hashlib
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import compact_w7

from compact_w7 import (
    HEADER, PACK_BYTES, MAX_BYTES, Reader, convert, main, metadata_section,
    pack_codes, unpack_codes, write_retained, write_w7,
)


class CompactW7(unittest.TestCase):
    def test_seven_bit_wire_matches_independent_integer_reference(self):
        codes = bytes(range(128)) + bytes([127, 0, 64, 1, 126, 2, 65, 63])
        expected = b"".join(sum(value << (7 * i) for i, value in enumerate(codes[start:start + 8])).to_bytes(7, "little")
                            for start in range(0, len(codes), 8))
        self.assertEqual(pack_codes(codes), expected)
        self.assertEqual(unpack_codes(expected), codes)
        for invalid in [b"\0", bytes([128]) * 8, bytes([255]) * 8]:
            with self.assertRaises(ValueError):
                pack_codes(invalid)
        with self.assertRaises(ValueError):
            unpack_codes(b"\0")

    def test_retained_records_keep_protected_f32_joint_signed_codes_and_i64(self):
        original = struct.pack("<f", -3.25)
        q8 = struct.pack("<f", 2.5) + bytes([255]) + struct.pack("<f", .25) + struct.pack("<q", 19)
        f32 = {f"fixture.{i}": ((1,), 0, 0, 4) for i in range(436)}
        quantized = {name: ((1,), 0, 0, 4) for name in f32}
        for i in range(9):
            name = f"encoder.layers.17.protected.{i}.weight"
            f32[name] = ((1, 1), 0, 0, 4)
            quantized[name + ".rowq8_values"] = ((1, 1), 24, 4, 1)
            quantized[name + ".rowq8_scales"] = ((1,), 0, 5, 4)
        for i in range(3):
            name = f"joint.{i}.weight"
            f32[name] = ((1, 1), 0, 0, 4)
            quantized[name + ".rowq8_values"] = ((1, 1), 24, 4, 1)
            quantized[name + ".rowq8_scales"] = ((1,), 0, 5, 4)
        for i in range(24):
            name = f"encoder.layers.{i}.conv.batch_norm.num_batches_tracked"
            f32[name] = ((1,), 27, 0, 8)
            quantized[name] = ((1,), 27, 9, 8)
        f32["w7.weight"] = ((1, 8), 0, 0, 32)
        output = io.BytesIO()
        counts = write_retained(original, q8, f32, quantized, {"w7.weight": (1, 8)}, output)
        self.assertEqual(counts, {"f32": 445, "rowq8": 3, "i64": 24, "protected_f32": 9})
        reader = Reader(output.getvalue())
        self.assertEqual(reader.unpack("I"), 472)
        records = {}
        for _ in range(472):
            size, kind, rank, length = reader.unpack("HBBQ")
            shape = tuple(reader.unpack("Q") for _ in range(rank))
            name = reader.take(size).decode("ascii")
            records[name] = (kind, shape, reader.take(length))
        self.assertEqual(list(records), sorted(records))
        self.assertNotIn("w7.weight", records)
        self.assertEqual(records["encoder.layers.17.protected.0.weight"], (0, (1, 1), original))
        self.assertEqual(records["fixture.0"], (0, (1,), q8[:4]))
        self.assertEqual(records["joint.0.weight"], (1, (1, 1), q8[4:9]))
        self.assertEqual(records["encoder.layers.0.conv.batch_norm.num_batches_tracked"], (2, (), q8[9:]))
        self.assertEqual(reader.pos, len(output.getvalue()))

    def test_pinned_input_and_output_fail_closed(self):
        self.assertEqual(HEADER.size, 168)
        self.assertLess(PACK_BYTES, MAX_BYTES)
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "input"
            source.write_bytes(b"not a model")
            output = Path(directory) / "output"
            with self.assertRaises(ValueError):
                convert(source, source, source, output)
            self.assertFalse(output.exists())
            output.write_bytes(b"existing")
            with self.assertRaises(ValueError):
                convert(source, source, source, output)
            self.assertEqual(output.read_bytes(), b"existing")
        with self.assertRaises(ValueError):
            metadata_section({})
        with self.assertRaises(ValueError):
            write_w7(b"VCAFF008" + struct.pack("<I", 253), io.BytesIO())
        with self.assertRaises(ValueError):
            Reader(b"x").take(2)

    def test_cli_errors_do_not_echo_private_paths(self):
        for argv, failure, code in [
            (["a", "b", "c", "d", "/private/extra"], None, 2),
            (["a", "b", "c", "d"], OSError("/private/input"), 1),
            (["a", "b", "c", "d"], MemoryError("/private/input"), 1),
            (["a", "b", "c", "d"], KeyboardInterrupt(), 1),
        ]:
            with self.subTest(code=code), patch("compact_w7.convert", side_effect=failure), patch("compact_w7.os.umask"), redirect_stderr(io.StringIO()) as stderr:
                with self.assertRaises(SystemExit) as result:
                    main(argv)
                self.assertEqual(result.exception.code, code)
                self.assertIn("COMPACT_W7_", stderr.getvalue())
                self.assertNotIn("/private/", stderr.getvalue())
                self.assertNotIn("Traceback", stderr.getvalue())

    def test_missing_numpy_emits_generic_error(self):
        script = Path(__file__).with_name("compact_w7.py").resolve()
        run = subprocess.run([sys.executable, "-I", "-S", str(script)], capture_output=True, text=True, check=False)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(run.stdout, "")
        self.assertEqual(run.stderr, "COMPACT_W7_ENVIRONMENT_FAILED: check the documented Python and NumPy setup\n")

    def test_isolated_import_emits_generic_error(self):
        script = Path(__file__).with_name("compact_w7.py").resolve()
        run = subprocess.run([sys.executable, "-I", str(script)], capture_output=True, text=True, check=False)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(run.stdout, "")
        self.assertEqual(run.stderr, "COMPACT_W7_ENVIRONMENT_FAILED: check the documented Python and NumPy setup\n")

    def test_each_input_hash_is_checked_even_when_size_matches(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "input"
            source.write_bytes(b"valid size but incorrect bytes")
            size = source.stat().st_size
            digest = hashlib.sha256(source.read_bytes()).hexdigest()
            for index, key in enumerate(("F32_SHA256", "ROWQ8_SHA256", "TABLE_SHA256")):
                pins = {"F32_BYTES": size, "ROWQ8_BYTES": size, "TABLE_BYTES": size,
                        "F32_SHA256": digest, "ROWQ8_SHA256": digest, "TABLE_SHA256": digest}
                pins[key] = "0" * 64
                output = Path(directory) / "output"
                with self.subTest(key=key), patch.multiple(compact_w7, **pins), patch("compact_w7.hashlib.file_digest", wraps=hashlib.file_digest) as hashed:
                    with self.assertRaisesRegex(ValueError, "input identity"):
                        convert(source, source, source, output)
                    self.assertEqual(hashed.call_count, index + 1)
                    self.assertFalse(output.exists())

    def test_publication_race_never_replaces_existing_destination(self):
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "input"
            source.write_bytes(b"x")
            output = Path(directory) / "output"
            digest = hashlib.sha256(b"x").hexdigest()
            section_hashes = [hashlib.sha256(value).digest() for value in (b"m", b"r", b"w")]
            artifact = HEADER.pack(b"VCW7PK01", 1, 0, 1, 1, 1, *section_hashes, bytes.fromhex(digest)) + b"mrw"
            pins = {"F32_BYTES": 1, "ROWQ8_BYTES": 1, "TABLE_BYTES": 1,
                    "F32_SHA256": digest, "ROWQ8_SHA256": digest, "TABLE_SHA256": digest,
                    "PACK_BYTES": len(artifact), "PACK_SHA256": hashlib.sha256(artifact).hexdigest()}
            real_link = os.link

            def race(temporary, destination):
                self.assertEqual(Path(temporary).read_bytes(), artifact)
                destination.write_bytes(b"other writer")
                real_link(temporary, destination)

            with patch.multiple(compact_w7, **pins), patch("compact_w7.gguf", return_value=({}, {})), patch("compact_w7.metadata_section", return_value=b"m"), patch("compact_w7.write_retained", side_effect=lambda *args: args[-1].write(b"r")), patch("compact_w7.write_w7", side_effect=lambda _data, stream: stream.write(b"w")), patch("compact_w7.os.link", side_effect=race) as linked:
                with self.assertRaises(FileExistsError):
                    convert(source, source, source, output)
                linked.assert_called_once()
            self.assertEqual(output.read_bytes(), b"other writer")
            self.assertEqual(sorted(path.name for path in Path(directory).iterdir()), ["input", "output"])


if __name__ == "__main__":
    unittest.main()
