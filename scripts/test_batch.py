import json
from pathlib import Path
import tempfile
import unittest

import batch


class JobTests(unittest.TestCase):
    def test_invalid_names_counts_and_duplicates(self) -> None:
        for rows in ([], [["../outside", 1, 2]], [["tile", True, 2]],
                     [["tile", 1, 0]], [["a", 1, 2], ["a", 2, 1]]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                batch.jobs(json.dumps(rows))

    def test_counts_are_exact(self) -> None:
        with self.assertRaises(ValueError):
            batch.check_counts("placements=10 triangles=30 tiles=1", 1, 3)
        batch.check_counts("placements=1 tiles=1 triangles=3", 1, 3)

    def test_paths_and_matched_outputs(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "jobs.json").write_text('[["harbor", 1, 3]]')
            (root / "harbor.tsv").touch()
            (root / "harbor.keys").touch()
            seen: list[list[str]] = []

            def pack(args: list[str]) -> str:
                seen.append(args)
                dest = Path(args[4])
                dest.mkdir()
                (dest / "x.zdr").write_bytes(b"x")
                (dest / "wrong.ztyp").write_bytes(b"x")
                return "placements=1 tiles=1 triangles=3"

            with self.assertRaises(ValueError):
                batch.run(root, root / "new", "converter", pack)
            self.assertEqual(seen[0][3], str(root / "harbor.tsv"))
            self.assertIn(str(root / "harbor.keys"), seen[0])
            self.assertFalse((root / "new").exists())
