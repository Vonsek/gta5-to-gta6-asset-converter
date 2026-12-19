"""Build shared-material scenery batches using the standalone pack command."""
import argparse
from collections.abc import Callable
import json
from pathlib import Path
import re
import subprocess
import tempfile


def jobs(text: str) -> list[tuple[str, int, int]]:
    rows = json.loads(text)
    if not isinstance(rows, list) or not rows:
        raise ValueError("expected a nonempty job list")
    result: list[tuple[str, int, int]] = []
    seen: set[str] = set()
    for row in rows:
        if not isinstance(row, list) or len(row) != 3:
            raise ValueError("expected name, placement count and triangle count")
        name, placements, triangles = row
        if (not isinstance(name, str) or not re.fullmatch(r"[a-z0-9_]{1,63}", name)
                or name in seen or any(type(n) is not int or n <= 0 for n in row[1:])):
            raise ValueError(f"invalid or duplicate job {row!r}")
        seen.add(name)
        result.append((name, placements, triangles))
    return result


def check_counts(report: str, placements: int, triangles: int) -> None:
    fields = report.split()
    if f"placements={placements}" not in fields or f"triangles={triangles}" not in fields:
        raise ValueError(f"unexpected geometry counts in {report}")


def invoke(args: list[str]) -> str:
    return subprocess.run(args, stdout=subprocess.PIPE, text=True, check=True).stdout.strip()


def run(root: Path, output: Path, converter: str, pack: Callable[[list[str]], str] = invoke) -> None:
    queue = jobs((root / "jobs.json").read_text(encoding="utf-8"))
    if output.exists():
        raise FileExistsError(output)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        result = Path(temp) / "batch"
        result.mkdir()
        for name, placements, triangles in queue:
            stage = result / name
            args = [converter, "pack", name, str(root / f"{name}.tsv"), str(stage),
                    "--repair-uv", "--shared-materials", str(root / f"{name}.keys"), "--merge-static"]
            lights = root / f"{name}.lights.tsv"
            if lights.is_file():
                args.extend(["--lights", str(lights)])
            report = pack(args)
            check_counts(report, placements, triangles)
            pairs = [{p.stem for p in stage.glob("*." + ext) if p.stat().st_size}
                     for ext in ("zdr", "ztyp")]
            if not pairs[0] or pairs[0] != pairs[1] or f"tiles={len(pairs[0])}" not in report.split():
                raise ValueError(f"missing or unmatched scene files for {name}")
            print(name, report, flush=True)
        result.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--converter", default="americasm-assetconv")
    options = parser.parse_args()
    run(options.input, options.output, options.converter)
