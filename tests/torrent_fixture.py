"""Offline BitTorrent v1 origin. All listeners and self-test clients use 127.0.0.1.

    with torrent_fixture(multi=True, delay=0.01, request_upload=True) as swarm:
        # Use swarm.write_torrent(folder), swarm.url or swarm.magnet.
        # Disable DHT, local discovery and extra trackers in the client.
        swarm.assert_files(download_folder)

Delay is mutable and measured in seconds per 16 KiB block. With request_upload
enabled, a second peer asks for upload_blocks distinct blocks during the download.
The monotonic timestamps in upload_times count only verified responses.
Run python -B tests/torrent_fixture.py --self-test to exercise both directions.
"""

import argparse
from contextlib import ExitStack, contextmanager, suppress
import hashlib
import http.client
from http.server import BaseHTTPRequestHandler
from pathlib import Path
import select
import socket
from socketserver import BaseRequestHandler, ThreadingTCPServer
import struct
import tempfile
import threading
import time
from urllib.parse import parse_qs, quote, urlencode, urlsplit

if __package__:
    from .fixture import LoopbackServer
else:
    from fixture import LoopbackServer


HOST = "127.0.0.1"
BLOCK = 16 * 1024
PROTOCOL = b"\x13BitTorrent protocol"
EXTENSIONS = b"\0\0\0\0\0\x10\0\0"
UT_METADATA = 3


def bencode(value):
    if isinstance(value, bytes):
        return str(len(value)).encode() + b":" + value
    if isinstance(value, int):
        return b"i%d" % value + b"e"
    if isinstance(value, list):
        return b"l" + b"".join(map(bencode, value)) + b"e"
    if isinstance(value, dict):
        return b"d" + b"".join(bencode(k) + bencode(value[k]) for k in sorted(value)) + b"e"
    raise TypeError(type(value))


def decode(data, pos=0, depth=0):
    """Decode one bencoded value and return the offset of any trailing BEP 9 data."""
    if depth > 16:
        raise ValueError("Too many nested values")
    kind = data[pos:pos + 1]
    if kind == b"i":
        end = data.index(b"e", pos + 1)
        return int(data[pos + 1:end]), end + 1
    if kind in (b"d", b"l"):
        result = {} if kind == b"d" else []
        pos += 1
        while data[pos:pos + 1] != b"e":
            item, pos = decode(data, pos, depth + 1)
            if kind == b"d":
                result[item], pos = decode(data, pos, depth + 1)
            else:
                result.append(item)
        return result, pos + 1
    start = data.index(b":", pos) + 1
    end = start + int(data[pos:start - 1])
    if not start <= end <= len(data):
        raise ValueError("Invalid byte string")
    return data[start:end], end


class Swarm:
    def __init__(self, tracker_port, peer_ports, size, multi, delay, upload_blocks, private=True,
                 piece_size=BLOCK):
        if size < (2 if multi else 1) or delay < 0:
            raise ValueError("Expected nonempty files and a nonnegative delay")
        if not 1 <= upload_blocks <= max(1, size // BLOCK):
            raise ValueError("Expected a positive upload count within the available blocks")
        self.delay = delay
        self.upload_blocks = upload_blocks
        self.upload_times = []
        self.name = "rill-bundle" if multi else "rill-single.bin"
        self.data = hashlib.shake_256(b"Rill local torrent fixture v1").digest(size)
        self.size = size
        self.piece_size = piece_size
        pieces = [hashlib.sha1(self.data[i:i + piece_size]).digest() for i in range(0, size, piece_size)]
        self.count = len(pieces)
        info = {b"name": self.name.encode(), b"piece length": piece_size,
                b"pieces": b"".join(pieces)}
        if private:
            info[b"private"] = 1
        if multi:
            cut = size // 3 or 1
            if cut % BLOCK == 0:
                cut += 1  # Exercise a piece spanning two files.
            info[b"files"] = [{b"length": cut, b"path": [b"first.bin"]},
                              {b"length": size - cut, b"path": [b"nested", b"second.bin"]}]
            self.files = {f"{self.name}/first.bin": self.data[:cut],
                          f"{self.name}/nested/second.bin": self.data[cut:]}
        else:
            info[b"length"] = size
            self.files = {self.name: self.data}
        self.info = bencode(info)
        self.info_hash = hashlib.sha1(self.info).hexdigest()
        base = f"http://{HOST}:{tracker_port}"
        self.tracker = base + "/announce"
        self.url = base + "/" + self.name + ".torrent"
        self.torrent = bencode({b"announce": self.tracker.encode(), b"info": info})
        self.magnet = f"magnet:?xt=urn:btih:{self.info_hash}&dn={self.name}&tr={quote(self.tracker, safe='')}"
        self.peers = b"".join(socket.inet_aton(HOST) + struct.pack("!H", p) for p in peer_ports)
        self.announces = []
        self.requests = []
        self.metadata_requests = self.sent = self.upload_requests = self.uploaded = 0
        self.errors = []
        self.first_served = None
        self.lock = threading.Lock()
        self.stopping = threading.Event()
        self.serve_blocks = threading.Event()
        self.serve_blocks.set()
        self.connections = set()

    def write_torrent(self, folder):
        path = Path(folder) / (self.name + ".torrent")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(self.torrent)
        return path

    def assert_files(self, folder):
        assert not self.errors, self.errors
        for name, expected in self.files.items():
            path = Path(folder) / name
            assert path.is_file() and path.read_bytes() == expected, f"Missing or incorrect file {path}"

    def piece(self, index):
        # The wire request may be just one 16 KiB block of a large piece.
        return memoryview(self.data)[index * self.piece_size:(index + 1) * self.piece_size]

    def close(self):
        self.stopping.set()
        self.serve_blocks.set()
        with self.lock:
            for conn in self.connections:
                with suppress(OSError):
                    conn.shutdown(socket.SHUT_RDWR)


class Tracker(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.do_GET()

    def do_GET(self):
        swarm = self.server.swarm
        url = urlsplit(self.path)
        if url.path == urlsplit(swarm.url).path:
            body = swarm.torrent
        elif url.path == "/announce":
            query = {k: v[0] for k, v in parse_qs(url.query, encoding="latin1").items()}
            if query.get("info_hash", "").encode("latin1").hex() != swarm.info_hash:
                body = bencode({b"failure reason": b"Unknown info hash"})
            else:
                swarm.announces.append(query)
                body = bencode({b"interval": 2, b"complete": 1, b"incomplete": 1, b"peers": swarm.peers})
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/x-bittorrent")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command == "GET":
            self.wfile.write(body)


def read_exact(conn, count):
    buf = bytearray()
    while len(buf) < count:
        part = conn.recv(count - len(buf))
        if not part:
            raise EOFError()
        buf.extend(part)
    return bytes(buf)


def message(kind, body=b""):
    return struct.pack("!IB", 1 + len(body), kind) + body


def receive(conn):
    length, = struct.unpack("!I", read_exact(conn, 4))
    if length > 128 * 1024:
        raise ValueError("Oversized peer message")
    data = read_exact(conn, length)
    return (data[0], data[1:]) if data else (None, b"")


class Peer(BaseRequestHandler):
    receiver = False

    def handle(self):
        swarm, conn = self.server.swarm, self.request
        with swarm.lock:
            if swarm.stopping.is_set():
                return
            swarm.connections.add(conn)
        try:
            conn.settimeout(15)
            conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            hello = read_exact(conn, 68)
            if not hello.startswith(PROTOCOL) or hello[28:48].hex() != swarm.info_hash:
                return
            extended = bool(hello[25] & 0x10) and not self.receiver
            flags = EXTENSIONS if extended else bytes(8)
            peer_id = b"-RF0001-" + (b"read" if self.receiver else b"seed") * 3
            bits = bytearray((swarm.count + 7) // 8)
            if not self.receiver:
                for i in range(swarm.count):
                    bits[i // 8] |= 0x80 >> (i % 8)
            conn.sendall(PROTOCOL + flags + hello[28:48] + peer_id + message(5, bits))
            if self.receiver:
                self.ask_for_upload(swarm, conn)
            else:
                self.serve(swarm, conn, extended)
        except (EOFError, OSError):
            pass  # Disconnects are expected when pausing or switching from metadata to data.
        except (IndexError, KeyError, TypeError, ValueError, struct.error) as error:
            swarm.errors.append(str(error))
        finally:
            with swarm.lock:
                swarm.connections.discard(conn)

    def serve(self, swarm, conn, extended):
        remote_id = None
        if extended:
            handshake = {b"m": {b"ut_metadata": UT_METADATA}, b"metadata_size": len(swarm.info)}
            conn.sendall(message(20, b"\0" + bencode(handshake)))
        conn.sendall(message(1))  # Unchoke.
        while not swarm.stopping.is_set():
            kind, body = receive(conn)
            if kind == 20 and extended:
                if body[0] == 0:
                    remote_id = decode(body, 1)[0].get(b"m", {}).get(b"ut_metadata")
                elif body[0] == UT_METADATA and remote_id:
                    req, _ = decode(body, 1)
                    if req[b"msg_type"] != 0:
                        continue
                    index = req[b"piece"]
                    block = swarm.info[index * BLOCK:(index + 1) * BLOCK] if index >= 0 else b""
                    header = {b"msg_type": 1 if block else 2, b"piece": index}
                    if block:
                        header[b"total_size"] = len(swarm.info)
                    with swarm.lock:
                        swarm.metadata_requests += 1
                    conn.sendall(message(20, bytes([remote_id]) + bencode(header) + block))
            elif kind == 6:
                index, offset, length = struct.unpack("!III", body)
                piece = swarm.piece(index)
                if length == 0 or offset + length > len(piece):
                    raise ValueError("Invalid piece request")
                swarm.requests.append((index, offset, length))
                if not swarm.serve_blocks.wait(20) or swarm.stopping.is_set():
                    return
                delay = swarm.delay
                # Short timed condition waits can be rounded up to several
                # scheduler ticks on macOS. Use a sleep for block pacing,
                # retaining immediate cancellation for simulated long stalls.
                if 0 < delay < 0.05:
                    time.sleep(delay)
                elif delay:
                    swarm.stopping.wait(delay)
                if swarm.stopping.is_set():
                    return
                conn.sendall(message(7, body[:8] + piece[offset:offset + length]))
                with swarm.lock:
                    swarm.sent += length
                    if (length == len(piece) and swarm.first_served is None
                            and (swarm.upload_blocks == 1 or length == BLOCK)):
                        swarm.first_served = (index, time.monotonic())

    def ask_for_upload(self, swarm, conn):
        conn.sendall(message(2))  # Interested, with an empty bitfield.
        unchoked = False
        available, returned = set(), set()
        requested = None

        def offer(index):
            if not 0 <= index < swarm.count:
                raise ValueError("Out-of-bounds HAVE from client")
            # Only full blocks give comparable per-block timings in a sustained test.
            if index not in returned and (swarm.upload_blocks == 1 or len(swarm.piece(index)) == BLOCK):
                available.add(index)

        while not swarm.stopping.is_set():
            if unchoked and requested is None and len(returned) < swarm.upload_blocks:
                # Upload-disabled clients may withhold HAVE despite sending UNCHOKE.
                # Give them a chance to refuse an actual, already delivered block.
                served = swarm.first_served
                if not available and not returned and served and time.monotonic() - served[1] > 0.2:
                    offer(served[0])
                if available:
                    requested = available.pop()
                    length = len(swarm.piece(requested))
                    conn.sendall(message(6, struct.pack("!III", requested, 0, length)))
                    with swarm.lock:
                        swarm.upload_requests += 1
            if not select.select([conn], [], [], 0.05)[0]:
                continue
            kind, body = receive(conn)
            if kind in (0, 1):
                unchoked = kind == 1
            elif kind == 4:
                offer(struct.unpack("!I", body)[0])
            elif kind == 5:
                for i in range(swarm.count):
                    if body[i // 8] & (0x80 >> (i % 8)):
                        offer(i)
            elif kind == 7:
                if requested is None or body != struct.pack("!II", requested, 0) + swarm.piece(requested):
                    raise ValueError("Incorrect uploaded block")
                with swarm.lock:
                    swarm.upload_times.append(time.monotonic())
                    swarm.uploaded += len(body) - 8
                if swarm.upload_blocks == 1:
                    return
                returned.add(requested)
                available.discard(requested)
                requested = None


class Receiver(Peer):
    receiver = True


@contextmanager
def torrent_fixture(*, multi=False, size=4 * 1024 * 1024 + 123, delay=0.01,
                    request_upload=False, upload_blocks=1, private=True, piece_size=BLOCK):
    if piece_size <= 0 or (request_upload and piece_size != BLOCK):
        raise ValueError("Expected a positive piece size and single-block pieces for upload tests")
    with ExitStack() as stack:
        tracker = stack.enter_context(LoopbackServer((HOST, 0), Tracker))
        peers = [stack.enter_context(ThreadingTCPServer((HOST, 0), Peer))]
        if request_upload:
            peers.append(stack.enter_context(ThreadingTCPServer((HOST, 0), Receiver)))
        swarm = Swarm(tracker.server_port, [p.server_address[1] for p in peers], size, multi,
                      delay, upload_blocks, private, piece_size)
        for server in [tracker, *peers]:
            server.swarm = swarm
            worker = threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True)
            worker.start()
            stack.callback(worker.join)
            stack.callback(server.shutdown)
        stack.callback(swarm.close)
        yield swarm


def self_test():
    def get(url):
        parts = urlsplit(url)
        assert parts.hostname == HOST
        client = http.client.HTTPConnection(HOST, parts.port, timeout=5)
        try:
            client.request("GET", parts.path + ("?" + parts.query if parts.query else ""))
            response = client.getresponse()
            assert response.status == 200
            return response.read()
        finally:
            client.close()

    for multi, size in [(False, 3 * BLOCK + 7), (True, 14 * 1024 * 1024 + 17)]:
        with tempfile.TemporaryDirectory() as folder, torrent_fixture(
            multi=multi, size=size, delay=0, request_upload=True
        ) as swarm:
            torrent = swarm.write_torrent(folder).read_bytes()
            assert torrent == get(swarm.url)
            meta, end = decode(torrent)
            assert end == len(torrent) and bencode(meta) == torrent
            info = meta[b"info"]
            digest = hashlib.sha1(bencode(info)).digest()
            magnet = parse_qs(urlsplit(swarm.magnet).query)
            assert magnet["xt"] == ["urn:btih:" + digest.hex()]
            assert magnet["tr"] == [meta[b"announce"].decode()]
            reply = get(magnet["tr"][0] + "?" + urlencode({"info_hash": digest, "compact": 1}))
            peers = decode(reply)[0][b"peers"]
            assert len(peers) == 12 and len(swarm.announces) == 1

            @contextmanager
            def connect(index, extensions=False):
                ip, port = struct.unpack_from("!4sH", peers, index * 6)
                assert socket.inet_ntoa(ip) == HOST
                with socket.create_connection((HOST, port), timeout=5) as conn:
                    flags = EXTENSIONS if extensions else bytes(8)
                    conn.sendall(PROTOCOL + flags + digest + b"-RF0002-clientclient")
                    hello = read_exact(conn, 68)
                    assert hello[:48] == PROTOCOL + flags + digest
                    kind, field = receive(conn)
                    assert kind == 5 and bool(any(field)) == (index == 0)
                    yield conn

            # The client and seed deliberately choose different extension IDs.
            with connect(0, extensions=True) as seed:
                kind, header = receive(seed)
                assert kind == 20 and header[0] == 0
                handshake, _ = decode(header, 1)
                assert receive(seed) == (1, b"")
                seed.sendall(message(20, b"\0" + bencode({b"m": {b"ut_metadata": 11}})))
                metadata = bytearray()
                while len(metadata) < handshake[b"metadata_size"]:
                    piece = len(metadata) // BLOCK
                    req = bencode({b"msg_type": 0, b"piece": piece})
                    seed.sendall(message(20, bytes([handshake[b"m"][b"ut_metadata"]]) + req))
                    kind, response = receive(seed)
                    assert kind == 20 and response[0] == 11
                    header, offset = decode(response, 1)
                    assert header == {b"piece": piece, b"msg_type": 1, b"total_size": len(swarm.info)}
                    assert len(response) > offset
                    metadata.extend(response[offset:])
                assert metadata == bencode(info)
                assert swarm.metadata_requests == (2 if multi else 1)

            def download(seed, index):
                length = min(BLOCK, size - index * BLOCK)
                seed.sendall(message(6, struct.pack("!III", index, 0, length)))
                kind, data = receive(seed)
                assert kind == 7 and data[:8] == struct.pack("!II", index, 0)
                assert hashlib.sha1(data[8:]).digest() == info[b"pieces"][20 * index:20 * (index + 1)]
                return data[8:]

            with connect(0) as seed, connect(1) as receiver:
                assert receive(seed) == (1, b"")
                assert receive(receiver) == (2, b"")
                receiver.sendall(message(1))
                data = bytearray(download(seed, 0))
                if multi:
                    receiver.sendall(message(4, struct.pack("!I", 0)))
                assert receive(receiver) == (6, struct.pack("!III", 0, 0, BLOCK))
                if multi:
                    receiver.sendall(message(7, struct.pack("!II", 0, 0) + data))
                    assert receiver.recv(1) == b""
                # Otherwise disconnect to model an upload-disabled client.
            with connect(0) as seed:
                assert receive(seed) == (1, b"")
                for index in range(1, swarm.count):
                    data.extend(download(seed, index))
            assert swarm.upload_requests == 1 and swarm.uploaded == (BLOCK if multi else 0)
            assert data == swarm.data and swarm.sent == size and len(swarm.requests) == swarm.count
            root = Path(folder) / info[b"name"].decode()
            offset = 0
            for file in info.get(b"files", [{b"path": [], b"length": size}]):
                path = root.joinpath(*(p.decode() for p in file[b"path"]))
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data[offset:offset + file[b"length"]])
                offset += file[b"length"]
            swarm.assert_files(folder)
    print("Loopback torrent, magnet metadata, reconnect, upload on/off and exact files passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--self-test", action="store_true", required=True)
    parser.parse_args()
    self_test()
