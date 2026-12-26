"""Platform-independent checks for the development bundle layout."""
from pathlib import Path
import plistlib
import struct
import tempfile
import unittest

import build


class BundleTests(unittest.TestCase):
    def test_layout_and_separate_builds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            binary = root / "fixture"
            binary.write_bytes(b"test payload")
            binary.chmod(0o755)
            app = build.bundle(binary, root / "应用")
            self.assertNotEqual(app, build.bundle(binary, root / "应用"))
            self.assertEqual(app.name, "q-scp.app")
            contents = app / "Contents"
            info = plistlib.loads((contents / "Info.plist").read_bytes())
            self.assertEqual(info["CFBundlePackageType"], "APPL")
            self.assertEqual(info["LSMinimumSystemVersion"], "13.0")
            self.assertTrue(info["NSHighResolutionCapable"])
            executable = contents / "MacOS" / info["CFBundleExecutable"]
            self.assertTrue(executable.stat().st_mode & 0o100)
            self.assertEqual(executable.read_bytes(), binary.read_bytes())
            icon = (contents / "Resources" / info["CFBundleIconFile"]).read_bytes()
            self.assertEqual(struct.unpack_from(">4sI4sI", icon),
                             (b"icns", len(icon), b"ic07", len(icon) - 8))
            self.assertEqual(icon[16:24], b"\x89PNG\r\n\x1a\n")


if __name__ == "__main__":
    unittest.main()
