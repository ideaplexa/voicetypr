import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

spec = importlib.util.spec_from_file_location("convert_nvidia", Path(__file__).resolve().parents[1] / "convert_nvidia.py")
converter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(converter)


class ConvertSources(unittest.TestCase):
    def test_each_source_rejects_a_wrong_archive_hash_at_its_exact_size(self):
        self.assertEqual(sorted(converter.SOURCES), ["parakeet-ultra", "parakeet-v3"])
        v3, ultra = converter.SOURCES["parakeet-v3"], converter.SOURCES["parakeet-ultra"]
        self.assertEqual(v3["sha256"], "3cbdc85877e668ca7b82d0d56770eb1fac76691f55d6b97545e8d61ca588d10d")
        self.assertEqual(ultra["sha256"], "4367fbaefd6d2fb0569540dc57e643e4318ec9f26a488bd383e5e6df0aa0b0e2")
        self.assertIn("revision=541d1f99c6b0c3cd0b11a95167540bb8edefd82b\n", v3["source_txt"])
        self.assertIn("revision=73175eb7aeb0d82f1e2a6b53b3aabc10a90bcd0b\n", ultra["source_txt"])
        self.assertIn("base_revision=541d1f99c6b0c3cd0b11a95167540bb8edefd82b\n", ultra["source_txt"])
        with tempfile.TemporaryDirectory() as directory, patch.dict(sys.modules, {"torch": MagicMock(), "numpy": MagicMock()}):
            archive = Path(directory) / "archive"
            output = Path(directory) / "output.gguf"
            for name, pins in converter.SOURCES.items():
                with self.subTest(source=name):
                    with archive.open("wb") as stream:
                        stream.truncate(pins["bytes"])
                    with self.assertRaisesRegex(ValueError, "digest mismatch"):
                        converter.convert(archive, output, "f32", name)
                    self.assertFalse(output.exists())
                    other = next(p for n, p in converter.SOURCES.items() if n != name)
                    with archive.open("wb") as stream:
                        stream.truncate(other["bytes"])
                    with self.assertRaisesRegex(ValueError, "size or digest mismatch"):
                        converter.convert(archive, output, "f32", name)


if __name__ == "__main__":
    unittest.main()
