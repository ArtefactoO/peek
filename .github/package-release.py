import filecmp
import gzip
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path


def verify_archive(archive, binary, target, tag):
    extracted = archive.parent / "peek"
    with gzip.open(archive, "rb") as stream, tarfile.open(fileobj=stream) as package:
        members = package.getmembers()
        if len(members) != 1:
            raise SystemExit(f"{archive.name}: expected exactly one archive member")
        member = members[0]
        if member.name != "peek" or not member.isfile() or not member.mode & 0o100:
            raise SystemExit(f"{archive.name}: expected one regular, executable peek")
        with package.extractfile(member) as source, extracted.open("wb") as output:
            shutil.copyfileobj(source, output)
        if any(stream.read()):
            raise SystemExit(f"{archive.name}: unexpected data after peek")
        extracted.chmod(0o755)
    if not filecmp.cmp(binary, extracted, shallow=False):
        raise SystemExit(f"{archive.name}: archived binary differs from the build")

    if target.endswith("-apple-darwin"):
        arch = "arm64" if target.startswith("aarch64-") else "x86_64"
        actual = subprocess.check_output(["lipo", "-archs", extracted], text=True).strip()
        if actual != arch:
            raise SystemExit(f"{archive.name}: expected architecture {arch}, got {actual}")
        if platform.machine() != arch:
            return f"architecture {arch} verified"

    actual = subprocess.check_output([extracted, "--version"], text=True).strip()
    if actual != f"peek {tag.removeprefix('v')}":
        raise SystemExit(f"{archive.name}: expected version {tag}, got {actual}")
    return actual


def main():
    target, binary_path = sys.argv[1:]
    binary = Path(binary_path)
    name = f"peek-{target}.tar.gz"
    with tempfile.TemporaryDirectory(dir=os.environ.get("RUNNER_TEMP")) as work:
        archive = Path(work) / name
        with tarfile.open(archive, "w:gz", format=tarfile.USTAR_FORMAT) as package:
            package.add(binary, arcname="peek", recursive=False)
        smoke = verify_archive(archive, binary, target, os.environ["GITHUB_REF_NAME"])
        shutil.move(archive, name)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
        print(
            f"- `{name}`: binary {binary.stat().st_size} bytes, "
            f"archive {Path(name).stat().st_size} bytes ({smoke})",
            file=summary,
        )


if __name__ == "__main__":
    main()
