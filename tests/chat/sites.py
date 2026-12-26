"""A web server that answers as the chat's sites, for a container without a
network. /etc/hosts sends their names here, and the container trusts the test's
own certificate authority. So the chat runs with its real list of addresses.
"""
import http.server
import json
from pathlib import Path
import ssl
import threading
import time
from urllib.parse import parse_qs, urlsplit

HOSTS = ('other.example', 'discord.com', 'login.live.com', 'newassets.hcaptcha.com', 'evil.example')

HEAD = '''<!doctype html><meta charset=utf-8><title>test</title>
<style>body{background:#0a6;color:#fff;font:16px sans-serif;margin:0}
#all{position:fixed;inset:0;opacity:.01}</style>
<script>
const say = (what, value) => fetch('/say', {method: 'POST', keepalive: true,
    body: JSON.stringify([what, value])});
const sleep = ms => new Promise(done => setTimeout(done, ms));
</script>'''


class Sites:
    def __init__(self, certificate, key, port=443, plain=80):
        self.pages = {}          # (host, path) -> html
        self.said = []           # [what, value] from the pages' own scripts
        self.asked = []          # (host, path, headers) of every request
        self.down = False        # it hangs up without an answer
        self.sound = bytearray()
        self.taps = {}           # host -> everything its page recorded, from the first sample
        self.lock = threading.Lock()
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def log_message(self, *_):
                pass

            def answer(self, status, body=b'', **headers):
                self.send_response(status)
                headers.setdefault('Content_Type', 'text/html; charset=utf-8')
                for name, value in headers.items():
                    self.send_header(name.replace('_', '-'), value)
                self.send_header('Content-Length', str(len(body)))
                self.send_header('Cache-Control', 'no-store')
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                host = self.headers.get('Host', '').split(':')[0]
                url = urlsplit(self.path)
                with outer.lock:
                    outer.asked.append((host, self.path, dict(self.headers)))
                if outer.down:
                    self.close_connection = True
                    return None
                if url.path == '/redirect':
                    return self.answer(302, Location=parse_qs(url.query)['to'][0])
                if url.path == '/attached':
                    return self.answer(200, b'secret', Content_Type='text/plain',
                                       Content_Disposition='attachment; filename="attached.txt"')
                if url.path == '/binary':
                    return self.answer(200, b'\0\1\2', Content_Type='application/octet-stream')
                page = outer.pages.get((host, url.path))
                if page is None:
                    page = f'<p>{host}<script>parent.postMessage("ran {host}", "*")</script>'
                self.answer(200, (HEAD + page).encode(), Set_Cookie=f'seen={time.time()}; Max-Age=99999; Secure')

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
                host = self.headers.get('Host', '').split(':')[0]
                with outer.lock:
                    if self.path == '/say':
                        outer.said.append(json.loads(body))
                    elif self.path == '/sound':
                        outer.sound += body
                    elif self.path == '/tap':
                        outer.taps.setdefault(host, bytearray()).extend(body)
                    else:
                        outer.asked.append((host, self.path, dict(self.headers)))
                self.answer(200)

        class Server(http.server.ThreadingHTTPServer):
            daemon_threads = True

            def handle_error(self, *_):
                pass  # A page that went away in the middle.

        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        for number, wrap in ((port, True), (plain, False)):
            server = Server(('127.0.0.1', number), Handler)
            if wrap:
                server.socket = context.wrap_socket(server.socket, server_side=True)
            threading.Thread(target=server.serve_forever, daemon=True).start()

    def heard(self, what):
        with self.lock:
            return [value for name, value in self.said if name == what]

    def requests(self, host, start=0):
        with self.lock:
            return [path for name, path, _ in self.asked[start:] if name == host]
