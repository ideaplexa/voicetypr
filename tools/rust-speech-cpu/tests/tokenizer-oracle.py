# /// script
# requires-python = ">=3.10"
# dependencies = ["sentencepiece==0.2.1", "protobuf==5.29.5"]
# ///
"""uv run tests/tokenizer-oracle.py /path/to/original/tokenizer.model"""

import argparse
import hashlib
import json
import random
import shutil
import struct
import subprocess
import tempfile
from importlib.metadata import version
from itertools import product
from pathlib import Path

import sentencepiece as spm
from sentencepiece.sentencepiece_model_pb2 import ModelProto


BLANK = 8192
MODEL_SHA256 = "eacec2b0a77f336d4a2ca4a25a7047575d3c2b74de47e997f4c205126ed3135e"
RUNNER = """
mod text;
use std::io::Read;
fn word(input: &mut &[u8]) -> u32 {
    let (head, tail) = input.split_at(4);
    *input = tail;
    u32::from_le_bytes(head.try_into().unwrap())
}
fn main() {
    let model = std::fs::read(std::env::args_os().nth(1).unwrap()).unwrap();
    let tokenizer = text::Tokenizer::load(&model).expect("model rejected");
    let mut data = Vec::new();
    std::io::stdin().read_to_end(&mut data).unwrap();
    let mut input = &data[..];
    let mut case = 0;
    while !input.is_empty() {
        let ids = (0..word(&mut input)).map(|_| word(&mut input)).collect::<Vec<_>>();
        let len = word(&mut input);
        let expected = if len == u32::MAX {
            None
        } else {
            let (s, rest) = input.split_at(len as usize);
            input = rest;
            Some(s)
        };
        let output = tokenizer.decode(&ids).ok();
        assert!(output.as_deref().map(str::as_bytes) == expected, "case {case}");
        case += 1;
    }
}
"""


def original_cases(sp):
    yield []
    for i in range(BLANK + 1):
        yield [i]
    marker = sp.piece_to_id("▁")
    word = next(i for i in range(BLANK) if sp.id_to_piece(i).startswith("▁") and i != marker)
    plain = next(i for i in range(BLANK) if not sp.id_to_piece(i).startswith(("▁", "<")))
    for ids in product([marker, word, plain, sp.unk_id(), sp.piece_to_id("<pad>"), BLANK], repeat=3):
        yield ids
    rng = random.Random(20261208)
    for _ in range(512):
        yield rng.choices(range(BLANK + 1), k=rng.randrange(2, 32))
    yield [BLANK + 1]
    yield [word, 0xFFFFFFFF]


def fallback_model(prefix, remove_extra):
    m = ModelProto()
    m.trainer_spec.byte_fallback = True
    m.trainer_spec.unk_surface = " ? "
    m.normalizer_spec.add_dummy_prefix = prefix
    m.normalizer_spec.remove_extra_whitespaces = remove_extra
    for text, kind in [("<unk>", 2), ("<s>", 3), ("▁", 1), ("▁word", 1), ("▁▁", 4)]:
        m.pieces.add(piece=text, type=kind)
    for byte in range(256):
        m.pieces.add(piece=f"<0x{byte:02X}>", type=6)
    return m.SerializeToString()


def fallback_cases(exhaustive):
    for ids in product([0, 1, 2, 3, 4, BLANK], repeat=3):
        yield ids
    if not exhaustive:
        return
    for i, j in product(range(256), repeat=2):
        yield [5 + i, 5 + j]
    for raw in (
        b"\x00", b"\xef\xbf\xbd", b"\xf0\x9f\x98\x80", b"\xf4\x8f\xbf\xbf",
        b"\xe2\x96\x81", b"\xe2\x82", b"\xf0\x9f\x98", b"\xe2\x82\x7f",
        b"\xed\xa0\x80", b"\xc0\x80", b"\xf4\x90\x80\x80", b"\xff\x80",
    ):
        ids = [byte + 5 for byte in raw]
        yield ids
        yield [2, *ids, 3, 2]
        for split in range(1, len(ids)):
            for separator in (0, 1, 2, 3, BLANK):
                yield [*ids[:split], separator, *ids[split:]]
    yield [261]


def compare(exe, path, serialized, cases):
    path.write_bytes(serialized)
    sp = spm.SentencePieceProcessor(model_proto=serialized)
    data = bytearray()
    count = 0
    for ids in cases(sp):
        filtered = [i for i in ids if i not in (BLANK, sp.unk_id())]
        data.extend(struct.pack(f"<{1 + len(ids)}I", len(ids), *ids))
        if any(i >= sp.get_piece_size() for i in filtered):
            data.extend(struct.pack("<I", 0xFFFFFFFF))
        else:
            expected = sp.decode_ids(filtered).encode()
            data.extend(struct.pack("<I", len(expected)))
            data.extend(expected)
        count += 1
    subprocess.run([exe, path], input=data, check=True)
    return count


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", type=Path)
    parser.add_argument("--results", nargs="+", type=Path)
    args = parser.parse_args()
    assert version("sentencepiece") == "0.2.1"
    model = args.model.read_bytes()
    if hashlib.sha256(model).hexdigest() != MODEL_SHA256:
        raise ValueError("not the original Parakeet tokenizer")
    if args.results:
        sp = spm.SentencePieceProcessor(model_proto=model)
        count = 0
        for path in args.results:
            with path.open(encoding="utf-8") as f:
                for line in f:
                    row = json.loads(line)
                    if sp.decode_ids([i for i in row["tokens"] if i != sp.unk_id()]) != row["text"]:
                        raise ValueError("decoder mismatch")
                    count += 1
        print(count)
        return
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        (work / "src").mkdir()
        root = Path(__file__).resolve().parents[1]
        shutil.copyfile(root / "src/text.rs", work / "src/text.rs")
        (work / "src/main.rs").write_text(RUNNER)
        (work / "Cargo.toml").write_text(
            '[package]\nname="text-oracle"\nversion="0.0.0"\nedition="2021"\n'
            '[dependencies]\nprost="=0.14.3"\n'
        )
        subprocess.run(["cargo", "build", "--quiet", "--target-dir", work / "target"], cwd=work, check=True)
        exe = work / "target/debug/text-oracle"
        path = work / "oracle.model"
        original_count = compare(exe, path, model, original_cases)
        generated_count = 0
        for prefix, remove_extra in product([False, True], repeat=2):
            fixture = fallback_model(prefix, remove_extra)
            generated_count += compare(exe, path, fixture, lambda _: fallback_cases(prefix and not remove_extra))
        print(f"PASS: {original_count} original, {generated_count} generated byte/control/whitespace cases")


if __name__ == "__main__":
    main()
