import hashlib
import json
import pathlib
import subprocess
import sys


def verify(root, profile):
    manifest = json.loads(pathlib.Path(__file__).with_name('resident-upstream-hashes.json').read_text())
    expected = manifest['profile' if profile else 'clean']
    changed = subprocess.check_output(['git', 'diff', '--name-only', 'HEAD', '--', 'ggml'], cwd=root, stderr=subprocess.DEVNULL).decode().splitlines()
    untracked = subprocess.check_output(['git', 'ls-files', '--others', '--exclude-standard', '--', 'ggml'], cwd=root, stderr=subprocess.DEVNULL).decode().splitlines()
    revision = subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=root, stderr=subprocess.DEVNULL).decode().strip()
    if revision != '45acbbae461c975622bdb6093176b6ddabd1b9ff':
        raise ValueError('upstream pin changed')
    for name in changed + untracked:
        if name not in expected:
            if name in untracked and '/__pycache__/' in name and name.endswith('.pyc'):
                continue
            raise ValueError('unapproved upstream change')
    for name, digest in expected.items():
        path = root / name
        if path.is_symlink() or not path.is_file() or hashlib.sha256(path.read_bytes()).hexdigest() != digest:
            raise ValueError('approved upstream extension hash mismatch')


if __name__ == '__main__':
    try:
        verify(pathlib.Path(sys.argv[1]), sys.argv[2] == '1')
    except Exception:
        print('Resident upstream verification failed: required approved source hashes or change set differ', file=sys.stderr)
        sys.exit(1)
