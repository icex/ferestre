"""The Store's catalog, pictures and trailers on this computer, for GUI tests.

A debug build of the window asks here with FERESTRE_TEST_STORE set to `address`.
The trailer is a made-up one of two minutes, blue under a yellow bar, in
fixtures/trailer.zip: 360 and 720 lines, and a size of 1080 in the manifest
that nobody may ask for, because it is not there.
"""
import http.server
import json
from pathlib import Path
import struct
import threading
import time
from urllib.parse import parse_qs, urlparse
import zipfile
import zlib

CLIP = Path(__file__).with_name("fixtures") / "trailer.zip"


def png(width, height, colour):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + bytes(c * (2 * height - y) // (2 * height) for c in colour) * width for y in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


class Store:
    def __init__(self):
        with zipfile.ZipFile(CLIP) as clip:
            self.clip = {name: clip.read(name) for name in clip.namelist()}
        self.products, self.asked = {}, []
        # What goes wrong: every manifest is gone, or parts take this long.
        self.gone, self.delay = False, 0
        # Where the parts are said to be instead, if anywhere.
        self.elsewhere = None
        store = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                store.answer(self)

            def log_message(self, *args):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        # A player that ends in the middle of an answer is no trouble.
        self.server.handle_error = lambda *_: None
        self.address = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def env(self, home):
        """What a window needs to ask here, and nobody else."""
        return {"FERESTRE_TEST_STORE": self.address, "GST_REGISTRY": str(home / "gst-registry"),
                "NO_PROXY": "127.0.0.1", "no_proxy": "127.0.0.1", "http_proxy": "", "all_proxy": "", "ALL_PROXY": ""}

    def product(self, id, name, captions=(), pictures=2):
        """A game with a trailer for each caption, and pictures."""
        self.products[id] = {
            "ProductId": id, "ProductType": "Game", "Properties": {"Categories": ["Test"]},
            "LocalizedProperties": [{
                "ProductTitle": name, "DeveloperName": "Test", "ProductDescription": f"All about {name}. " * 30,
                "Images": [{"ImagePurpose": "Screenshot", "ImagePositionInfo": f"Desktop/{n}",
                            "Uri": f"{self.address}/picture/{id}-{n}"} for n in range(pictures)],
                "CMSVideos": [{"DASH": f"{self.address}/trailer/{id}-{n}/manifest.mpd", "Caption": caption,
                               "VideoPurpose": "trailer", "SortOrder": n,
                               "PreviewImage": {"Uri": f"{self.address}/picture/{id}-preview-{n}"}}
                              for n, caption in enumerate(captions)]}],
            "MarketProperties": [{}],
            "DisplaySkuAvailabilities": [{"Sku": {"Properties": {"Packages": [{"PackageFormat": "MSIXVC"}]}}}]}

    def parts(self):
        """The parts of trailers that were asked for."""
        return [path.rsplit("/", 1)[1] for path in self.asked if path.startswith("/trailer/")]

    def answer(self, request):
        url = urlparse(request.path)
        self.asked.append(url.path)
        body, kind = None, "application/octet-stream"
        if url.path == "/products":
            ids = parse_qs(url.query)["bigIds"][0].split(",")
            body = json.dumps({"Products": [self.products[id] for id in ids if id in self.products]}).encode()
        elif url.path.startswith("/picture/"):
            shade = sum(url.path.encode()) % 120
            body = png(320, 180, (40 + shade, 60, 160 - shade))
        elif url.path.startswith("/trailer/") and not self.gone:
            part = url.path.rsplit("/", 1)[1]
            body = self.clip.get(part)
            if part.endswith(".mpd"):
                kind = "application/dash+xml"
            elif self.elsewhere:
                body = None
            else:
                time.sleep(self.delay)
        try:
            if self.elsewhere and body is None:
                request.send_response(302)
                request.send_header("Location", self.elsewhere + url.path)
            else:
                request.send_response(200 if body is not None else 404)
            request.send_header("Content-Type", kind)
            request.send_header("Content-Length", str(len(body or b"")))
            request.end_headers()
            request.wfile.write(body or b"")
        except OSError:
            # The player has gone meanwhile.
            request.close_connection = True

    def close(self):
        self.server.shutdown()
        self.server.server_close()
