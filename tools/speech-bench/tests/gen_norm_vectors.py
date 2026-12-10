"""Writes norm_vectors.json: synthetic strings and the words VOIC-41 score_pair.norm gives.

Deterministic; no speech or transcripts. Run: python3 -I tests/gen_norm_vectors.py > tests/norm_vectors.json
"""
import json
import random
import unicodedata


def norm(s):
    s = unicodedata.normalize('NFKC', s or '').lower()
    s = ''.join(' ' if unicodedata.category(c)[0] in 'PS' and c != "'" else c for c in s)
    return s.replace("'", '').split()


FIXED = [
    "Don't stop—now!", 'ＡＢＣ ½', "it's 5:30 p.m.", 'Straße İstanbul ΟΔΟΣ', 'naïve café', 'ﬁve ﬂoors',
    '$100 + €5 = ¥?', '“quoted” ‘single’', 'a\u00a0b\u2009c', 'x\u0301y', 'e-mail_address', '#tag @user',
    'emoji 😀 ok', '中文，标点。', '日本語、テスト', 'ŉ ǅ ﬀ', '⅓ ² ③', 'tab\tnew\nline', "o'clock ''", '',
]
POOL = ("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 '\".,;:!?-—–_()[]{}"
        "/\\&%$€£¥+=<>|~^`*@#àéîõüßçñøåæœÀÉÎÕÜİıΣσςΑωЖжЁё中文日本한국어ｆｕｌｌ①½²™©®°…‘’“”«»¡¿\u00a0\u2009\u0301\u200b")


def main():
    rng = random.Random(4301645)
    cases = list(FIXED)
    for _ in range(400):
        cases.append(''.join(rng.choice(POOL) for _ in range(rng.randint(0, 40))))
    print(json.dumps([[c, norm(c)] for c in cases], ensure_ascii=False))


main()
