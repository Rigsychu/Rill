"""Check the draft pairing workflow without changing either real extension ID."""
import json
from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from pair_store import extension_id, pair

KEY = json.loads((ROOT / "extension/manifest.json").read_text("utf-8"))["key"]
ID = (ROOT / "assets/extension-id.txt").read_text("ascii")
FIXTURE = "b" * 32


class WebStorePairing(unittest.TestCase):
    def test_same_key_in_base64_and_pem(self):
        pem = "-----BEGIN PUBLIC KEY-----\r\n" + "\r\n".join(
            KEY[n:n+64] for n in range(0, len(KEY), 64)) + "\r\n-----END PUBLIC KEY-----\r\n"
        self.assertEqual(extension_id(pem), ID)
        self.assertEqual(extension_id(KEY), ID)
        self.assertEqual(pair(pem, ID, "", FIXTURE), ID)
        self.assertEqual(pair(KEY, ID, ID, FIXTURE), ID)

    def test_invalid_pairings_are_refused(self):
        for args in [(KEY, ID, "", ID), (KEY, ID, FIXTURE, "c"*32), (KEY, FIXTURE, "", ID),
                     (KEY, "*", "", ID), ("", ID, "", FIXTURE), ("bad public key", ID, "", FIXTURE)]:
            with self.assertRaises(ValueError):
                pair(*args)


if __name__ == "__main__":
    unittest.main()
