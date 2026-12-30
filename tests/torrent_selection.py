"""Use the debug queue driver and generated loopback peers only.

Run python -B tests/torrent_selection.py after building the driver.
"""

import hashlib
import os
from pathlib import Path
import time
import unittest

if __package__:
    from . import torrent_transfer
    from .torrent_fixture import BLOCK, bencode, decode, torrent_fixture
else:
    import torrent_transfer
    from torrent_fixture import BLOCK, bencode, decode, torrent_fixture


def split_bundle(swarm, members, *, archive_padding=False):
    """Change the synthetic file boundaries before making any tracker requests.

    A None path is BEP 47 padding and therefore consumes zero-filled wire bytes
    but no picker index. A zero length with a path is a real empty member.
    """
    info, _ = decode(swarm.info)
    files = []
    data = bytearray(swarm.data)
    offset = 0
    swarm.files = {}
    for name, size in members:
        entry = {b"length": size}
        if name is None:
            # Internet Archive uses numbered entries instead of .pad/<length>.
            path = ([b".____padding_file", str(len(swarm.files) - 1).encode()]
                    if archive_padding else [b".pad", str(size).encode()])
            entry.update({b"attr": b"p", b"path": path})
            data[offset:offset + size] = bytes(size)
        else:
            entry[b"path"] = name.encode().split(b"/")
            swarm.files[f"{swarm.name}/{name}"] = bytes(data[offset:offset + size])
        files.append(entry)
        offset += size
    assert offset == swarm.size
    swarm.data = bytes(data)
    info[b"pieces"] = b"".join(hashlib.sha1(swarm.piece(i)).digest() for i in range(swarm.count))
    info[b"files"] = files
    swarm.info = bencode(info)
    new_hash = hashlib.sha1(swarm.info).hexdigest()
    swarm.magnet = swarm.magnet.replace(swarm.info_hash, new_hash)
    swarm.info_hash = new_hash
    swarm.torrent = bencode({b"announce": swarm.tracker.encode(), b"info": info})


class TorrentSelection(unittest.TestCase):
    def setUp(self):
        self.rill = torrent_transfer.TorrentTransfers()
        self.rill.setUp()
        self.addCleanup(self.rill.doCleanups)

    def preview(self, swarm, magnet=False):
        if magnet:
            result = self.rill.call("preview_magnet", url=swarm.magnet)
            self.assertGreater(swarm.metadata_requests, 0)
        else:
            path = swarm.write_torrent(self.rill.root)
            result = self.rill.call("preview_torrent", path=str(path))
            path.unlink()  # A ticket keeps the original bytes.
            self.assertEqual(swarm.announces, [])
        self.assertEqual(swarm.requests, [])
        self.assertEqual(swarm.uploaded, 0)
        self.assertEqual(result["magnet"], magnet)
        self.assertTrue(result["private"])
        self.assertEqual(result["files"], len(swarm.files))
        self.assertEqual(result["entries"], [
            {"index": index, "path": name.split("/", 1)[-1], "size": len(data)}
            for index, (name, data) in enumerate(swarm.files.items())
        ])
        self.assertEqual(result["size"], sum(map(len, swarm.files.values())))
        return result["ticket"]

    def add(self, ticket, files, **options):
        job, = self.rill.call("add", input={
            "torrent_ticket": ticket, "torrent_files": files, **options,
        })
        return job

    def check_output(self, swarm, job, files, pieces, uploaded=0):
        result = self.rill.wait(job, "completed")
        members = list(swarm.files.items())
        chosen = dict(members[index] for index in files)
        size = sum(map(len, chosen.values()))
        self.assertEqual((result["done"], result["total"]), (size, size))
        info = result["torrent"]
        self.assertTrue(info["multi"])
        self.assertEqual((info["files"], info["available"]), (len(files), len(members)))
        self.assertEqual(info.get("selected"), files if len(files) < len(members) else None)
        self.assertEqual((info["uploaded"], swarm.uploaded), (uploaded, uploaded))
        self.assertEqual(swarm.errors, [])
        self.assertEqual({i for i, _, _ in swarm.requests}, set(pieces))
        # The temporary profile prefix can put a legal member beyond MAX_PATH.
        folder = Path("\\\\?\\" + str(self.rill.folder)) if os.name == "nt" else self.rill.folder
        output = folder / result["name"]
        self.assertEqual(sorted(folder.iterdir()), [output])
        self.assertEqual({p.relative_to(folder).as_posix(): p.read_bytes()
                          for p in output.rglob("*") if p.is_file()}, chosen)
        expected_dirs = {str(folder) for name in chosen for folder in Path(name).parents}
        self.assertEqual({str(p.relative_to(folder)) for p in output.rglob("*")
                          if p.is_dir()}, expected_dirs - {".", swarm.name})

    def test_archive_padding_in_a_direct_magnet(self):
        with torrent_fixture(multi=True, size=3 * BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("bundle.7z", 2 * BLOCK - 17), (None, 17),
                                 ("thumb.jpg", 311), (None, BLOCK - 311)], archive_padding=True)
            self.rill.settings()
            self.check_output(swarm, self.rill.add(swarm), [0, 1], range(3))
            self.assertGreater(swarm.metadata_requests, 0)

    def test_archive_padding_before_and_after_a_selected_file(self):
        with torrent_fixture(multi=True, size=2 * BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("skip.bin", BLOCK - 9), (None, 9),
                                 ("keep.bin", 111), (None, BLOCK - 111)], archive_padding=True)
            self.rill.settings()
            job = self.add(self.preview(swarm), [1])
            self.check_output(swarm, job, [1], [1])

    def test_repeated_padding_spans_whole_pieces_and_shared_boundaries(self):
        # Three identically named .pad entries. Piece 4 contains padding,
        # skipped bytes and the second selected file.
        members = [(None, 2 * BLOCK), ("folder/a", 17), (None, 2 * BLOCK),
                   ("skip", 23), ("empty", 0), ("folder/b", BLOCK - 40), (None, 2 * BLOCK)]
        with torrent_fixture(multi=True, size=7 * BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, members)
            self.rill.settings()
            job = self.add(self.preview(swarm), [0, 2, 3])
            self.check_output(swarm, job, [0, 2, 3], [2, 4])

    def test_file_selection_is_ticket_bound_and_only_requests_needed_pieces(self):
        with torrent_fixture(multi=True, size=12 * BLOCK + 21, delay=0.003) as swarm, self.rill.driver():
            self.rill.settings()
            ticket = self.preview(swarm)
            for invalid in ([], [2], [-1], [0, 0], ["first.bin"], [False]):
                result = self.rill.command("add", input={
                    "torrent_ticket": ticket, "torrent_files": invalid, "torrent_upload": True,
                })
                self.assertFalse(result["ok"], invalid)
            for url in (swarm.magnet, swarm.url):
                result = self.rill.command("add", input={"urls": url, "torrent_files": [0]})
                self.assertFalse(result["ok"])
            state = self.rill.call("snapshot")
            self.assertFalse(state["settings"]["torrent_upload"])
            self.assertEqual(state["jobs"], [])
            job = self.add(ticket, [0])
            self.check_output(swarm, job, [0], range(5))
            replay = self.rill.command("add", input={"torrent_ticket": ticket})
            self.assertFalse(replay["ok"])
            self.assertEqual(swarm.metadata_requests, 0)

    def test_magnet_lookup_pause_restart_and_resume_nested_selection(self):
        with torrent_fixture(multi=True, delay=0.019, request_upload=True) as swarm:
            cut = len(next(iter(swarm.files.values())))
            with self.rill.driver():
                self.rill.settings(torrent_upload=True)
                ticket = self.preview(swarm, magnet=True)
                self.assertEqual(self.rill.call("snapshot")["jobs"], [])
                lookups = swarm.metadata_requests
                job = self.add(ticket, [1], torrent_upload=False)
                current = self.rill.wait(job, "downloading", lambda j: j["done"] >= BLOCK * 8)
                self.assertEqual(current["total"], swarm.size - cut)
                self.assertFalse(current["torrent"]["from_file"])
                self.assertEqual(self.rill.call("action", action="pause", ids=[job]), 1)
                paused = self.rill.wait(job, "paused")
                self.assertTrue(0 < paused["done"] < paused["total"])
                stage = self.rill.folder / (".rill-" + job.replace("-", ""))
                self.assertTrue((stage / "torrent-data/nested/second.bin").is_file())
                self.assertFalse((stage / "torrent-data/first.bin").exists())
                self.assertLessEqual((stage / "torrent-overlap.part").stat().st_size, cut % BLOCK)
            self.rill.check_queue(swarm)
            count = len(swarm.requests)
            swarm.delay = 0.001
            with self.rill.driver():
                saved = self.rill.call("target", id=job)
                self.assertEqual(saved["torrent"]["selected"], [1])
                self.assertEqual(saved["done"], paused["done"])
                self.assertEqual(self.rill.call("action", action="resume", ids=[job]), 1)
                self.check_output(swarm, job, [1], range(cut // BLOCK, swarm.count))
                self.assertEqual(swarm.metadata_requests, lookups)
                self.assertGreater(swarm.upload_requests, 0)
                fetched = {i for i, _, _ in swarm.requests[count:]}
                self.assertLessEqual(sum(len(swarm.piece(i)) for i in fetched),
                                     saved["total"] - saved["done"] + BLOCK)

    def test_padding_disjoint_ranges_empty_member_and_two_shared_boundaries(self):
        members = [("omit", BLOCK), (None, 7), ("one", BLOCK + 12),
                   ("skip/gap", BLOCK * 5), ("folder/two", BLOCK - 22),
                   ("folder/empty", 0), ("ignored", BLOCK)]
        with torrent_fixture(multi=True, size=sum(n for _, n in members), delay=0) as swarm, self.rill.driver():
            split_bundle(swarm, members)
            self.rill.settings()
            job = self.add(self.preview(swarm), [4, 1, 3])
            self.check_output(swarm, job, [1, 3, 4], [1, 2, 7])

    def test_cached_shared_piece_is_rechecked_and_corruption_is_redownloaded(self):
        # Simulate interruption after the last verified block but before the
        # final rename. The skipped prefix occupies several whole pieces.
        with torrent_fixture(multi=True, size=11 * BLOCK + 181, delay=0) as swarm, self.rill.driver():
            self.rill.settings()
            first, second = swarm.files.values()
            shared = first[-(len(first) % BLOCK):]
            for corrupt in (False, True):
                with self.subTest(corrupt=corrupt):
                    swarm.announces.clear()
                    swarm.requests.clear()
                    ticket = self.preview(swarm)
                    job = self.add(ticket, [1], paused=True)
                    stage = self.rill.folder / (".rill-" + job.replace("-", ""))
                    nested = stage / "torrent-data/nested"
                    nested.mkdir(parents=True)
                    (nested / "second.bin").write_bytes(second)
                    (stage / "torrent-overlap.part").write_bytes(bytes(len(shared)) if corrupt else shared)
                    self.rill.call("action", action="resume", ids=[job])
                    result = self.rill.wait(job, "completed")
                    self.assertEqual([i for i, _, _ in swarm.requests],
                                     [len(first) // BLOCK] if corrupt else [])
                    output = self.rill.folder / result["name"]
                    self.assertEqual((output / "nested/second.bin").read_bytes(), second)
                    self.assertFalse((output / "first.bin").exists())
                    self.assertFalse(stage.exists())

    def test_empty_file_alone_does_not_contact_peers(self):
        with torrent_fixture(multi=True, size=BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("notes/empty", 0), ("skip", BLOCK)])
            self.rill.settings()
            job = self.add(self.preview(swarm), [0])
            self.check_output(swarm, job, [0], [])
            self.assertEqual(swarm.announces, [])

    def test_marking_every_file_keeps_default_whole_torrent_behavior(self):
        with torrent_fixture(multi=True, size=8 * BLOCK + 3) as swarm, self.rill.driver():
            self.rill.settings()
            job = self.add(self.preview(swarm), [1, 0])
            self.check_output(swarm, job, [0, 1], range(swarm.count))

    def test_shared_directories_with_different_capitalization(self):
        members = [("Photos/Trip/a.jpg", BLOCK + 3), ("photos/trip/b.jpg", 91),
                   ("PHOTOS/notes.txt", 12), ("skip.bin", BLOCK)]
        with torrent_fixture(multi=True, size=sum(n for _, n in members)) as swarm, self.rill.driver():
            split_bundle(swarm, members)
            self.rill.settings()
            job = self.add(self.preview(swarm), [0, 1, 2])
            result = self.rill.wait(job, "completed")
            output = self.rill.folder / result["name"]
            chosen = list(swarm.files.items())[:3]
            for name, data in chosen:
                self.assertEqual((self.rill.folder / name).read_bytes(), data)
            self.assertEqual(sum(p.is_file() for p in output.rglob("*")), len(chosen))
            size = sum(len(data) for _, data in chosen)
            self.assertEqual((result["done"], result["total"]), (size, size))

    def test_dotfiles_and_maximum_size_members_are_saved_exactly(self):
        # 255 UTF-16 units on Windows or 255 UTF-8 bytes on Unix.
        long_name = "📦" * 125 + "x.bin" if os.name == "nt" else "📦" * 62 + "xyz.bin"
        members = [(".github/workflows/check.yml", 23), (".gitignore", 41),
                   ("empty/.nomedia", 0), ("a" * 177 + ".dat", 17),
                   ("data/" + long_name, BLOCK), ("skip.bin", BLOCK)]
        with torrent_fixture(multi=True, size=sum(n for _, n in members)) as swarm, self.rill.driver():
            split_bundle(swarm, members)
            self.rill.settings()
            chosen = [0, 1, 2, 3, 4]
            job = self.add(self.preview(swarm), chosen)
            self.check_output(swarm, job, chosen, [0, 1])

    @unittest.skipUnless(os.name == "posix", "Unix filenames use native volume semantics")
    def test_unix_member_spelling_matches_the_destination_volume(self):
        # A case-sensitive volume can store both names. Other volumes must
        # reject the collision before a peer can write into either member.
        probe = self.rill.root / "Photo"
        probe.write_bytes(b"case test")
        insensitive = (self.rill.root / "photo").exists()
        with torrent_fixture(multi=True, size=3 * BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("Photo", BLOCK), ("photo", BLOCK), ("notes:2026", BLOCK)])
            self.rill.settings()
            job = self.add(self.preview(swarm), [0, 1, 2])
            if insensitive:
                result = self.rill.wait(job, "failed")
                self.assertIn("collide", result["error"])
                self.assertEqual(swarm.requests, [])
            else:
                self.check_output(swarm, job, [0, 1, 2], range(3))

    @unittest.skipUnless(os.name == "posix", "Unix volumes can normalize Unicode names")
    def test_unicode_directory_normalization_preserves_both_members(self):
        with torrent_fixture(multi=True, size=2 * BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("caf\u00e9/a", BLOCK), ("cafe\u0301/b", BLOCK)])
            self.rill.settings()
            job = self.add(self.preview(swarm), [0, 1])
            self.rill.wait(job, "completed")
            swarm.assert_files(self.rill.folder)

    def test_overlong_member_is_a_permanent_metadata_error(self):
        with torrent_fixture(multi=True, size=BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("keep", 1), ("a" * 256, BLOCK - 1)])
            self.rill.settings(retries=2)
            result = self.rill.wait(self.rill.add(swarm), "failed")
            self.assertIn("too long", result["error"])
            self.assertEqual(swarm.metadata_requests, 1)
            self.assertEqual(swarm.requests, [])

    def test_opted_in_peer_can_read_a_verified_shared_piece(self):
        # Every requested piece spans more than one member. The receiver
        # compares each byte, including the omitted members' fragments.
        count = 48
        members = []
        for index in range(count):
            members += [(f"keep/{index}", BLOCK - 5), (f"skip/{index}", 5)]
        with torrent_fixture(multi=True, size=count * BLOCK, delay=0.025,
                             request_upload=True) as swarm, self.rill.driver():
            split_bundle(swarm, members)
            self.rill.settings()
            chosen = list(range(0, len(members), 2))
            job = self.add(self.preview(swarm), chosen, torrent_upload=True)
            self.check_output(swarm, job, chosen, range(count), uploaded=BLOCK)

    def test_unsafe_skipped_path_still_rejects_whole_manifest(self):
        with torrent_fixture(multi=True, size=BLOCK) as swarm, self.rill.driver():
            split_bundle(swarm, [("keep", 1), ("../outside", BLOCK - 1)])
            path = swarm.write_torrent(self.rill.root)
            self.assertFalse(self.rill.command("preview_torrent", path=str(path))["ok"])
            self.assertEqual(swarm.announces, [])

    def test_overlap_must_not_be_a_hard_link(self):
        with torrent_fixture(multi=True, size=BLOCK + 9) as swarm, self.rill.driver():
            self.rill.settings()
            job = self.add(self.preview(swarm), [1], paused=True)
            stage = self.rill.folder / (".rill-" + job.replace("-", ""))
            outside = self.rill.root / "untouched"
            outside.write_bytes(b"original")
            overlap = stage / "torrent-overlap.part"
            os.link(outside, overlap)
            self.rill.call("action", action="resume", ids=[job])
            self.rill.wait(job, "failed")
            self.assertEqual(outside.read_bytes(), b"original")
            self.assertEqual(swarm.requests, [])
            overlap.unlink()
            self.rill.call("action", action="remove", ids=[job])
            deadline = time.monotonic() + 5
            while stage.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertFalse(stage.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
