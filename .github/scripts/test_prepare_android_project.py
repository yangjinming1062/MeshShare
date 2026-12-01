import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

from prepare_android_project import ANDROID, configure_manifest


class AndroidManifestTests(unittest.TestCase):
    def test_fresh_and_existing_projects_converge(self):
        template = '<manifest xmlns:android="http://schemas.android.com/apk/res/android"><application{}/></manifest>'
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "AndroidManifest.xml"
            path.write_text(template.format(""), encoding="utf-8")
            configure_manifest(path)
            expected = path.read_bytes()
            path.write_text(template.format(' android:requestLegacyExternalStorage="true"'), encoding="utf-8")
            for _ in range(2):
                configure_manifest(path)
                self.assertEqual(path.read_bytes(), expected)
                self.assertNotIn(ANDROID + "requestLegacyExternalStorage", ET.parse(path).find("application").attrib)
