#!/usr/bin/env python3
"""Read-only, token-gated asset server for the Apple M1 pair workflow.

Serves exactly the allowlisted files below, by name, from --root. Every
request needs `Authorization: Bearer <token>`; the token comes from the
environment variable VT_BENCH_ASSET_TOKEN (at least 32 characters) and is
compared in constant time. Unauthenticated requests get 401 before any name
is looked at; any other name gets 404. GET and HEAD only, single byte ranges
(206/416), streamed in chunks. No directory listing, and no request line,
path, header or token is ever logged.

It speaks plain HTTP on 127.0.0.1 unless --bind says otherwise; put it behind
an HTTPS tunnel or pass --tls-cert/--tls-key. The workflow refuses non-HTTPS.

    VT_BENCH_ASSET_TOKEN=... python3 -I serve_assets.py --root DIR --port 8787
"""

import argparse
import hmac
import http.server
import os
import re
import ssl
import stat
import sys

ALLOWLIST = {
    'w8-pack.bin': 'w8-pack.bin',
    'encoder-model.int8.onnx': 'own-u8/encoder-model.int8.onnx',
    'decoder_joint-model.int8.onnx': 'own-u8/decoder_joint-model.int8.onnx',
    'vocab.txt': 'own-u8/vocab.txt',
    'm4-dev25.tar': 'm4-dev25.tar',
}
CHUNK = 1 << 20
RANGE = re.compile(r'bytes=(\d*)-(\d*)')


def resolve(root):
    files = {}
    for name, rel in ALLOWLIST.items():
        path = os.path.realpath(os.path.join(root, rel))
        try:
            regular = stat.S_ISREG(os.stat(path).st_mode)
        except OSError:
            regular = False
        if os.path.commonpath([root, path]) != root or not regular:
            raise SystemExit('an allowlisted file is missing or outside --root')
        files['/' + name] = path
    return files


def handler(files, expected):
    class Handler(http.server.BaseHTTPRequestHandler):
        server_version = 'assets'
        sys_version = ''
        protocol_version = 'HTTP/1.1'
        timeout = 120

        def log_message(self, *_):
            pass

        def log_request(self, *_):
            pass

        def log_error(self, *_):
            pass

        def send_error(self, code, message=None, explain=None):
            self.plain(code)

        def plain(self, code, extra=()):
            self.send_response(code)
            for key, value in extra:
                self.send_header(key, value)
            self.send_header('Content-Length', '0')
            self.send_header('Cache-Control', 'no-store')
            self.end_headers()

        def authorised(self):
            given = self.headers.get('Authorization', '').encode()
            return hmac.compare_digest(given, expected)

        def do_GET(self):
            self.serve(body=True)

        def do_HEAD(self):
            self.serve(body=False)

        def serve(self, body):
            if not self.authorised():
                self.plain(401, [('WWW-Authenticate', 'Bearer')])
                return
            path = files.get(self.path)
            if path is None:
                self.plain(404)
                return
            with open(path, 'rb') as f:
                size = os.fstat(f.fileno()).st_size
                start, end, code = 0, size - 1, 200
                wanted = self.headers.get('Range')
                if wanted is not None:
                    m = RANGE.fullmatch(wanted.strip())
                    if m is None or m.group(1) == m.group(2) == '':
                        self.plain(416, [('Content-Range', f'bytes */{size}')])
                        return
                    if m.group(1) == '':
                        start = max(0, size - int(m.group(2)))
                    else:
                        start = int(m.group(1))
                        if m.group(2) != '':
                            end = min(end, int(m.group(2)))
                    if start >= size or start > end:
                        self.plain(416, [('Content-Range', f'bytes */{size}')])
                        return
                    code = 206
                self.send_response(code)
                self.send_header('Content-Type', 'application/octet-stream')
                self.send_header('Content-Length', str(end - start + 1))
                self.send_header('Accept-Ranges', 'bytes')
                self.send_header('Cache-Control', 'no-store')
                if code == 206:
                    self.send_header('Content-Range', f'bytes {start}-{end}/{size}')
                self.end_headers()
                if not body:
                    return
                f.seek(start)
                left = end - start + 1
                while left:
                    data = f.read(min(CHUNK, left))
                    if not data:
                        break
                    self.wfile.write(data)
                    left -= len(data)

    return Handler


class Server(http.server.ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        pass


def main():
    p = argparse.ArgumentParser(description='Serve the allowlisted M1 pair assets.')
    p.add_argument('--root', required=True)
    p.add_argument('--bind', default='127.0.0.1')
    p.add_argument('--port', type=int, default=8787)
    p.add_argument('--tls-cert')
    p.add_argument('--tls-key')
    args = p.parse_args()
    token = os.environ.get('VT_BENCH_ASSET_TOKEN', '')
    if len(token) < 32 or not token.isascii() or not token.isprintable() or ' ' in token:
        raise SystemExit('VT_BENCH_ASSET_TOKEN must be 32+ printable ASCII characters without spaces')
    files = resolve(os.path.realpath(args.root))
    server = Server(
        (args.bind, args.port), handler(files, f'Bearer {token}'.encode()))
    del token
    if args.tls_cert:
        context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
        context.minimum_version = ssl.TLSVersion.TLSv1_2
        context.load_cert_chain(args.tls_cert, args.tls_key)
        server.socket = context.wrap_socket(
            server.socket, server_side=True, do_handshake_on_connect=False)
    print(f'serving {len(files)} allowlisted files on port {args.port}', file=sys.stderr, flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == '__main__':
    main()
