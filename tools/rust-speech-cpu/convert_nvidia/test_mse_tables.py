from contextlib import redirect_stderr
import io
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import numpy as np

from mse_tables import MODELS, convert, main, mse_clip, write_tensor


class MseTables(unittest.TestCase):
    def test_exact_channel_selection_rounding_and_wire_bytes(self):
        weights = np.array([
            [-64, -63.5, -62.5, 0, .5, 1.5, 63],
            [0, 0, 0, 0, 0, 0, 0],
            [.002, .001, .04, .05, .06, .07, 1],
            [-1, -.001, -.04, -.05, -.06, -.07, -.002],
            [-.46, .01, -.51, .07, -.28, -.25, -.64],
        ], dtype=np.float32)
        codes, zp, scales, before, after = mse_clip(weights)
        expected_codes = [
            [0, 0, 2, 64, 64, 66, 127],
            [0, 0, 0, 0, 0, 0, 0],
            [0, 0, 5, 6, 8, 9, 127],
            [0, 127, 122, 121, 119, 118, 127],
            [32, 117, 23, 127, 65, 70, 0],
        ]
        expected_zp = [64, 0, 0, 127, 115]
        expected_scale_bits = [1065353216, 1065353216, 1006699012, 1006699012, 1001790342]
        self.assertEqual(codes.tolist(), expected_codes)
        self.assertEqual(zp.tolist(), expected_zp)
        self.assertEqual(scales.view(np.uint32).tolist(), expected_scale_bits)
        self.assertLess(after, before)
        stream = io.BytesIO()
        write_tensor(stream, "fixture", codes, zp, scales)
        expected = (
            struct.pack("<III", 7, 5, 7) + b"fixture"
            + bytes(code for row in expected_codes for code in row)
            + bytes(expected_zp) + struct.pack("<5I", *expected_scale_bits)
        )
        self.assertEqual(stream.getvalue(), expected)

    def test_cli_errors_do_not_echo_private_paths(self):
        for argv, failure, code in [
            (["model", "output", "/private/argument.wav"], None, 2),
            (["model", "output"], MemoryError("/private/allocation.wav"), 1),
        ]:
            with self.subTest(code=code), patch("mse_tables.convert", side_effect=failure), patch("mse_tables.os.umask"), redirect_stderr(io.StringIO()) as stderr:
                with self.assertRaises(SystemExit) as result:
                    main(argv)
                self.assertEqual(result.exception.code, code)
                self.assertIn("MSE_TABLE_", stderr.getvalue())
                self.assertNotIn("/private/", stderr.getvalue())
                self.assertNotIn("Traceback", stderr.getvalue())

    def test_each_source_rejects_a_wrong_f32_hash_even_when_size_matches(self):
        self.assertEqual(sorted(MODELS), ["parakeet-ultra", "parakeet-v3"])
        self.assertEqual(MODELS["parakeet-v3"]["table_sha256"], "f65106c5afab4e94c233a93280256565b5d218a5d54b1efdb08eca4ed5a4d06e")
        self.assertNotEqual(MODELS["parakeet-v3"]["f32_sha256"], MODELS["parakeet-ultra"]["f32_sha256"])
        self.assertNotEqual(MODELS["parakeet-v3"]["table_sha256"], MODELS["parakeet-ultra"]["table_sha256"])
        with tempfile.TemporaryDirectory() as directory:
            model = Path(directory) / "model"
            model.write_bytes(b"valid size but incorrect bytes")
            output = Path(directory) / "output"
            for source in MODELS:
                with self.subTest(source=source), patch.dict(MODELS[source], {"f32_bytes": model.stat().st_size}):
                    with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                        convert(model, output, source)
                    self.assertFalse(output.exists())
                with self.subTest(source=source, check="size"), self.assertRaisesRegex(ValueError, "size mismatch"):
                    convert(model, output, source)

    def test_missing_numpy_emits_generic_error(self):
        script = Path(__file__).with_name("mse_tables.py").resolve()
        run = subprocess.run([sys.executable, "-I", "-S", str(script)], capture_output=True, text=True, check=False)
        self.assertEqual(run.returncode, 1)
        self.assertEqual(run.stdout, "")
        self.assertEqual(run.stderr, "MSE_TABLE_ENVIRONMENT_FAILED: check the documented Python and NumPy setup\n")


if __name__ == "__main__":
    unittest.main()
