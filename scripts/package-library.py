#!/usr/bin/env python3
"""Package a licensed music folder as the standalone release archive."""

import argparse
import os
from pathlib import Path
import tempfile
import zipfile


AUDIO_EXTENSIONS = {".mp3", ".m4a", ".flac", ".wav", ".ogg"}
DEFAULT_OUTPUT = Path(__file__).resolve().parents[1] / "target/macos"


def audio_files(root: Path):
    for directory, folders, files in os.walk(root):
        current = Path(directory)
        folders[:] = sorted(
            name for name in folders
            if not name.startswith(".") and not (current / name).is_symlink()
        )
        for name in sorted(files):
            path = current / name
            if (
                not name.startswith(".")
                and path.suffix.lower() in AUDIO_EXTENSIONS
                and not path.is_symlink()
                and path.is_file()
            ):
                yield path


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="Curated audio root with category folders")
    parser.add_argument("--output-dir", type=Path, default=DEFAULT_OUTPUT)
    args = parser.parse_args()
    root = args.source.expanduser().resolve()
    tracks = list(audio_files(root))
    if not tracks:
        parser.error(f"no supported audio found in {root}")

    output = args.output_dir.expanduser().resolve()
    output.mkdir(parents=True, exist_ok=True)
    target = output / "bgm.zip"
    with tempfile.TemporaryDirectory(dir=output) as temporary:
        archive_path = Path(temporary) / target.name
        with zipfile.ZipFile(archive_path, "w") as archive:
            archive.writestr("bgm/", b"")
            for path in tracks:
                compression = zipfile.ZIP_DEFLATED if path.suffix.lower() == ".wav" else zipfile.ZIP_STORED
                archive.write(
                    path,
                    (Path("bgm") / path.relative_to(root)).as_posix(),
                    compress_type=compression,
                )
        os.replace(archive_path, target)
    print(f"{target}: {len(tracks)} audio files")


if __name__ == "__main__":
    main()
