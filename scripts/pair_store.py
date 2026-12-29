"""Bind the public identity of a Chrome Web Store draft to the next Rill build."""
import argparse
import base64
import hashlib
from pathlib import Path
import re
import string

ROOT = Path(__file__).resolve().parents[1]
PAIR = ROOT / "assets" / "store-extension-id.txt"


def extension_id(public_key):
    """Chromium uses the first 128 bits of SHA-256, encoding nibbles as a–p."""
    key = public_key.strip()
    prefix = "-----BEGIN PUBLIC KEY-----"
    suffix = "-----END PUBLIC KEY-----"
    if key.startswith(prefix) and key.endswith(suffix):
        key = key[len(prefix):-len(suffix)]
    data = base64.b64decode("".join(key.split()), validate=True)
    if len(data) < 64 or not data.startswith(b"\x30"):
        raise ValueError("Expected the public key from the Web Store Package tab.")
    digest = hashlib.sha256(data).hexdigest()[:32]
    return digest.translate(str.maketrans(string.hexdigits[:16], string.ascii_lowercase[:16]))


def pair(key, item_id, existing, unpacked):
    if not re.fullmatch("[a-p]{32}", item_id) or extension_id(key) != item_id:
        raise ValueError("Check that the item ID and public key belong to the same Web Store draft.")
    if item_id == unpacked:
        raise ValueError("This is already the unpacked extension ID.")
    if existing and existing != item_id:
        raise ValueError("Another Web Store ID is already paired. Review the publisher change first.")
    return item_id


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("item_id", help="32-letter ID from your own Web Store dashboard")
    parser.add_argument("public_key", type=Path, help="The draft's View public key export, in PEM or base64")
    args = parser.parse_args()
    item = pair(args.public_key.read_text("ascii"), args.item_id, PAIR.read_text("ascii").strip(),
                (PAIR.parent / "extension-id.txt").read_text("ascii"))
    if not PAIR.read_text("ascii").strip():
        PAIR.write_text(item, "ascii")
    print(f"Paired {item}. Rebuild Rill, then re-enable browser integration before testing.")


if __name__ == "__main__":
    main()
