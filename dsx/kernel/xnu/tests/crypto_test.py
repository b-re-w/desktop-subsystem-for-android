# SPDX-License-Identifier: Apache-2.0
"""Checks crypto/ against other implementations: Python's own digests and HMAC, and OpenSSL
through the `cryptography` package, on messages, keys and pieces of random lengths.

    bash dsx/kernel/xnu/build.sh crypto
    uv run --no-project --with cryptography==44.0.0 python dsx/kernel/xnu/tests/crypto_test.py \
        <the folder build.sh fetched into>

It compiles the layer and the two libraries for the computer it runs on, with the kernel's
definitions, so the same code is checked that goes into the kernel.
"""

import ctypes
import hashlib
import hmac
import pathlib
import random
import subprocess
import sys
import tempfile
import unittest

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.decrepit.ciphers.algorithms import TripleDES
from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric import padding, rsa
from cryptography.hazmat.primitives.asymmetric.utils import Prehashed
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes
from cryptography.hazmat.primitives.ciphers.aead import ChaCha20Poly1305

XNU = pathlib.Path(__file__).resolve().parent.parent
DIGESTS = ["md5", "sha1", "sha256", "sha384", "sha512"]
ROUNDS = 300


def build(work, into):
    library = into / "crypto.so"
    listed = (XNU / "crypto" / "bearssl.files").read_text().split()
    subprocess.run(
        ["cc", "-shared", "-fPIC", "-Wl,-z,defs", "-O2", "-std=gnu17", "-fno-strict-aliasing", "-Wall"]
        + ["-DBR_AES_X86NI=0", "-DBR_SSE2=0", "-DBR_RDRAND=0"]
        + ["-DBR_USE_URANDOM=0", "-DBR_USE_GETENTROPY=0", "-DBR_USE_UNIX_TIME=0"]
        + [f"-I{XNU / 'crypto' / name}" for name in ("library", "include")]
        + [f"-I{work / name}" for name in ("bearssl/inc", "bearssl/src", "monocypher/src")]
        + ["-o", str(library), str(XNU / "tests" / "crypto_shim.c")]
        + [str(path) for path in sorted((XNU / "crypto").glob("*.c"))]
        + [str(work / "bearssl" / "src" / name) for name in listed]
        + [str(work / "monocypher" / "src" / "monocypher.c")],
        check=True,
    )
    made = ctypes.CDLL(str(library))
    made.shim_uniform.restype = ctypes.c_uint64
    return made


def size(data):
    return ctypes.c_size_t(len(data))


class Crypto(unittest.TestCase):
    def setUp(self):
        # The same cases each time, so that a failure is found again.
        self.random = random.Random(self.id())

    def data(self, most):
        return self.random.randbytes(self.random.randrange(most + 1))

    def piece(self):
        return ctypes.c_size_t(self.random.choice([1, 7, 15, 16, 17, 63, 64, 65, 129, 4096]))

    def test_known_answers(self):
        out = ctypes.create_string_buffer(64)
        lib.shim_digest(2, ctypes.c_size_t(3), b"abc", ctypes.c_size_t(3), out)
        self.assertEqual(
            out.raw[:32].hex(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
        # NIST SP 800-38A, F.2.1.
        block = ctypes.create_string_buffer(16)
        key = bytes.fromhex("2b7e151628aed2a6abf7158809cf4f3c")
        text = bytes.fromhex("6bc1bee22e409f96e93d7e117393172a")
        lib.shim_cbc(1, size(key), key, bytes(range(16)), ctypes.c_size_t(1), text, block)
        self.assertEqual(block.raw.hex(), "7649abac8119b246cee98e9b12e9197d")

    def test_digests(self):
        for which, name in enumerate(DIGESTS):
            for _ in range(ROUNDS):
                data = self.data(600)
                out = ctypes.create_string_buffer(64)
                lib.shim_digest(which, size(data), data, self.piece(), out)
                want = hashlib.new(name, data).digest()
                self.assertEqual(out.raw[: len(want)], want, name)

    def test_hmac(self):
        for which, name in enumerate(DIGESTS):
            for _ in range(ROUNDS):
                key, data = self.data(300), self.data(600)
                out = ctypes.create_string_buffer(64)
                lib.shim_hmac(which, size(key), key, size(data), data, self.piece(), out)
                want = hmac.digest(key, data, name)
                self.assertEqual(out.raw[: len(want)], want, name)

    def test_contexts_fit(self):
        self.assertEqual(lib.shim_sizes(), 1)

    def test_aes_cbc(self):
        for _ in range(ROUNDS):
            key = self.random.randbytes(self.random.choice([16, 24, 32]))
            iv, blocks = self.random.randbytes(16), self.random.randrange(1, 40)
            text = self.random.randbytes(16 * blocks)
            made = Cipher(algorithms.AES(key), modes.CBC(iv)).encryptor()
            want = made.update(text) + made.finalize()
            out = ctypes.create_string_buffer(len(text))
            self.assertEqual(
                lib.shim_cbc(1, size(key), key, iv, ctypes.c_size_t(blocks), text, out), 0
            )
            self.assertEqual(out.raw, want)
            # In place, as the kernel does it to a packet.
            lib.shim_cbc(0, size(key), key, iv, ctypes.c_size_t(blocks), out, out)
            self.assertEqual(out.raw, text)
        out = ctypes.create_string_buffer(16)
        self.assertEqual(
            lib.shim_cbc(
                1, ctypes.c_size_t(17), bytes(17), bytes(16), ctypes.c_size_t(1), out, out
            ),
            -1,
        )

    def gcm(self, encrypt, key, iv, first, aad, text, tag):
        out = ctypes.create_string_buffer(max(1, len(text)))
        result = lib.shim_gcm(
            encrypt, size(key), key, size(iv or b""), iv, first, size(aad), aad, size(text),
            text or b"\0", self.piece(), out, size(tag), tag,
        )  # fmt: skip
        return result, out.raw[: len(text)]

    def test_aes_gcm(self):
        for _ in range(ROUNDS):
            key = self.random.randbytes(self.random.choice([16, 24, 32]))
            iv = self.random.randbytes(self.random.choice([12, 12, 8, 16, 60]))
            aad, text = self.data(100), self.data(500)
            made = Cipher(algorithms.AES(key), modes.GCM(iv)).encryptor()
            made.authenticate_additional_data(aad)
            want = made.update(text) + made.finalize()
            tag = ctypes.create_string_buffer(16)
            self.assertEqual(self.gcm(1, key, iv, None, aad, text, tag), (0, want))
            self.assertEqual(tag.raw, made.tag)
            self.assertEqual(self.gcm(0, key, iv, None, aad, want, tag), (0, text))
            wrong = ctypes.create_string_buffer(made.tag, 16)
            at = self.random.randrange(16)
            wrong[at] = made.tag[at] ^ (1 << self.random.randrange(8))
            self.assertEqual(self.gcm(0, key, iv, None, aad, want, wrong)[0], -1)

    def test_aes_gcm_counts_its_ivs(self):
        for start in (0, 0xFF, 2**32 - 1, 2**64 - 1):
            key, salt = self.random.randbytes(16), self.random.randbytes(4)
            iv = ctypes.create_string_buffer(salt + start.to_bytes(8, "big"), 12)
            text = self.data(100)
            tag = ctypes.create_string_buffer(16)
            result, out = self.gcm(1, key, None, iv, b"", text, tag)
            used = salt + ((start + 2) % 2**64).to_bytes(8, "big")
            self.assertEqual((result, iv.raw), (0, used))
            made = Cipher(algorithms.AES(key), modes.GCM(used)).encryptor()
            self.assertEqual(out, made.update(text) + made.finalize())
            self.assertEqual(tag.raw, made.tag)

    def chacha(self, encrypt, key, nonce, aad, text, tag):
        out = ctypes.create_string_buffer(max(1, len(text)))
        result = lib.shim_chacha(
            encrypt, key, nonce, size(aad), aad, size(text), text, self.piece(), out, tag
        )
        return result, out.raw[: len(text)]

    def test_chacha20_poly1305(self):
        for _ in range(ROUNDS):
            key, nonce = self.random.randbytes(32), self.random.randbytes(12)
            aad, text = self.data(100), self.data(500)
            both = ChaCha20Poly1305(key).encrypt(nonce, text, aad)
            want, want_tag = both[:-16], both[-16:]
            tag = ctypes.create_string_buffer(16)
            self.assertEqual(self.chacha(1, key, nonce, aad, text, tag), (0, want))
            self.assertEqual(tag.raw, want_tag)
            self.assertEqual(self.chacha(0, key, nonce, aad, want, tag), (0, text))
            wrong = bytearray(want_tag)
            wrong[self.random.randrange(16)] ^= 1 << self.random.randrange(8)
            self.assertNotEqual(self.chacha(0, key, nonce, aad, want, bytes(wrong))[0], 0)
            with self.assertRaises(InvalidTag):
                ChaCha20Poly1305(key).decrypt(nonce, want + bytes(wrong), aad)

    def test_des(self):
        for _ in range(ROUNDS):
            key = self.random.randbytes(self.random.choice([8, 24]))
            blocks = self.random.randrange(1, 10)
            text = self.random.randbytes(8 * blocks)
            # Triple DES with one key three times is DES.
            made = Cipher(TripleDES(key * (24 // len(key))), modes.ECB()).encryptor()
            out = ctypes.create_string_buffer(len(text))
            count = ctypes.c_size_t(blocks)
            self.assertEqual(lib.shim_des(1, size(key), key, count, text, out), 0)
            self.assertEqual(out.raw, made.update(text) + made.finalize())
            self.assertEqual(lib.shim_des(0, size(key), key, count, out, out), 0)
            self.assertEqual(out.raw, text)

    def test_weak_des_keys(self):
        def turned(key):
            """Encrypting with one key and then with itself gives the text only for a weak one."""
            out = ctypes.create_string_buffer(8)
            lib.shim_des(1, size(key), key, ctypes.c_size_t(1), b"8 bytes.", out)
            lib.shim_des(1, size(key), key, ctypes.c_size_t(1), out, out)
            return out.raw == b"8 bytes."

        weak = ("01" * 8, "fe" * 8, "e0" * 4 + "f1" * 4, "1f" * 4 + "0e" * 4)
        weak = [bytes.fromhex(key) for key in weak]
        half_weak = ["011f011f010e010e", "01e001e001f101f1", "01fe01fe01fe01fe"]
        half_weak += ["1fe01fe00ef10ef1", "1ffe1ffe0efe0efe", "e0fee0fef1fef1fe"]
        for key in weak:
            self.assertTrue(turned(key))
            self.assertEqual(lib.dsx_des_key_is_weak(key, ctypes.c_ulong(8)), 1)
            without_parity = bytes(byte ^ 1 for byte in key)
            self.assertEqual(lib.dsx_des_key_is_weak(without_parity, ctypes.c_ulong(8)), 1)
        for first in map(bytes.fromhex, half_weak):
            # The two of a pair undo each other.
            second = bytes(first[at ^ 1] for at in range(8))
            out = ctypes.create_string_buffer(8)
            lib.shim_des(1, size(first), first, ctypes.c_size_t(1), b"8 bytes.", out)
            lib.shim_des(1, size(second), second, ctypes.c_size_t(1), out, out)
            self.assertEqual(out.raw, b"8 bytes.")
            for key in (first, second):
                self.assertEqual(lib.dsx_des_key_is_weak(key, ctypes.c_ulong(8)), 1)
        for _ in range(ROUNDS):
            key = self.random.randbytes(8)
            self.assertEqual(lib.dsx_des_key_is_weak(key, ctypes.c_ulong(8)), 0)

    def test_rsa(self):
        for bits in (1024, 2048, 3072, 4096):
            for exponent in (3, 65537) if bits == 2048 else (65537,):
                key = rsa.generate_private_key(public_exponent=exponent, key_size=bits)
                numbers = key.public_key().public_numbers()
                modulus = numbers.n.to_bytes(bits // 8, "big")
                public = exponent.to_bytes(4, "big")
                digest = hashlib.sha256(self.data(100)).digest()
                signature = key.sign(digest, padding.PKCS1v15(), Prehashed(hashes.SHA256()))

                def verify(digest, signature, modulus=modulus):
                    return lib.shim_rsa(
                        size(public), public, size(modulus), modulus, size(digest), digest,
                        size(signature), signature,
                    )  # fmt: skip

                self.assertEqual(verify(digest, signature), 1)
                self.assertEqual(verify(digest, signature, b"\0" + modulus), 1)
                self.assertEqual(verify(digest[::-1], signature), 0)
                wrong = bytearray(signature)
                wrong[self.random.randrange(len(wrong))] ^= 1
                self.assertEqual(verify(digest, bytes(wrong)), 0)
                self.assertEqual(verify(digest, signature[:-1]), 0)
                # The digest's bytes alone, without the name of the digest, are no signature.
                raw = pow(
                    int.from_bytes(b"\0\1" + b"\xff" * (bits // 8 - 35) + b"\0" + digest, "big"),
                    key.private_numbers().d,
                    numbers.n,
                )
                self.assertEqual(verify(digest, raw.to_bytes(bits // 8, "big")), 0)
        self.assertEqual(
            lib.shim_rsa(size(b"\3"), b"\3", ctypes.c_size_t(513), b"\xff" * 513, size(digest),
                         digest, size(signature), signature),
            -1,
        )  # fmt: skip

    def test_drbg(self):
        # NIST SP 800-90A, 10.1.2, said again with Python's HMAC.
        for _ in range(ROUNDS):
            entropy, nonce = self.random.randbytes(self.random.randrange(16, 65)), self.data(16)
            personal, count = self.data(40), self.random.randrange(1, 300)
            key, value, want = bytes(32), b"\1" * 32, b""

            def update(seed):
                nonlocal key, value
                for byte in (b"\0", b"\1") if seed else (b"\0",):
                    key = hmac.digest(key, value + byte + seed, "sha256")
                    value = hmac.digest(key, value, "sha256")

            for seed in (entropy + nonce + personal, entropy + nonce):
                update(seed)
                made = b""
                while len(made) < count:
                    value = hmac.digest(key, value, "sha256")
                    made += value
                want += made[:count]
                update(b"")
            out = ctypes.create_string_buffer(2 * count)
            result = lib.shim_drbg(
                size(entropy), entropy, size(nonce), nonce, size(personal), personal,
                ctypes.c_size_t(count), out,
            )  # fmt: skip
            self.assertEqual((result, out.raw), (0, want))
        self.assertEqual(
            lib.shim_drbg(ctypes.c_size_t(15), bytes(15), ctypes.c_size_t(0), b"",
                          ctypes.c_size_t(0), b"", ctypes.c_size_t(1), out),
            -1,
        )  # fmt: skip

    def test_uniform(self):
        key, block = self.random.randbytes(32), ctypes.c_uint64(0)

        def uniform(bound):
            return lib.shim_uniform(key, ctypes.byref(block), ctypes.c_uint64(bound))

        self.assertEqual(uniform(0), 0)
        self.assertEqual(uniform(1), 0)
        counts = [0] * 7
        for _ in range(7000):
            counts[uniform(7)] += 1
        # Each is 1000 with a deviation of 29.
        self.assertTrue(all(800 < count < 1200 for count in counts), counts)
        most = 2**63 + 1
        self.assertTrue(all(uniform(most) < most for _ in range(1000)))
        # No number is given twice.
        self.assertGreater(block.value, 8000)


if __name__ == "__main__":
    fetched = pathlib.Path(sys.argv.pop(1)).resolve()
    with tempfile.TemporaryDirectory() as folder:
        lib = build(fetched, pathlib.Path(folder))
        unittest.main()
