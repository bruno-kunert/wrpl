"""Build and package the tagged CLI on a GitHub-hosted runner."""

import hashlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tarfile
import zipfile


def check_executable(data, build_paths):
    for path in build_paths:
        for spelling in {str(path), path.as_posix()}:
            for encoding in ("utf-8", "utf-16le"):
                if re.search(re.escape(spelling.encode(encoding)), data, re.IGNORECASE):
                    raise SystemExit("Release executable contains an absolute build path")
    if re.search(rb"[\w.%+-]+@[\w.-]+\.[a-z]{2,}", data, re.IGNORECASE):
        raise SystemExit("Release executable contains an email address")


def dependency_terms(packages):
    for package in packages:
        if package["source"] is None:
            continue
        root = Path(package["manifest_path"]).parent
        terms = {
            p for p in root.iterdir()
            if p.is_file() and p.name.upper().startswith(("LICENSE", "COPYING", "NOTICE"))
        }
        if package["license_file"]:
            terms.add(root / package["license_file"])
        name = f'{package["name"]}-{package["version"]}'
        if not terms:
            raise SystemExit(f"No redistribution terms found for {name}")
        for path in sorted(terms):
            yield f"licenses/{name}/{path.relative_to(root).as_posix()}", path.read_bytes()


def write_archive(output, name, executable, files):
    if executable.endswith(".exe"):
        archive = output / f"{name}.zip"
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as z:
            for path, data in files:
                z.writestr(f"{name}/{path}", data)
    else:
        archive = output / f"{name}.tar.gz"
        with tarfile.open(archive, "w:gz") as tar:
            for path, data in files:
                member = tarfile.TarInfo(f"{name}/{path}")
                member.size = len(data)
                member.mode = 0o755 if path == executable else 0o644
                tar.addfile(member, io.BytesIO(data))
    with archive.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    archive.with_name(f"{archive.name}.sha256").write_text(
        f"{digest}  {archive.name}\n", encoding="ascii", newline="\n"
    )


def main(target):
    temp = Path(os.environ["RUNNER_TEMP"])
    tag = os.environ["GITHUB_REF_NAME"]
    cargo = ["cargo", "+stable"]
    metadata = json.loads(subprocess.check_output(
        [*cargo, "metadata", "--locked", "--format-version", "1", "--filter-platform", target]
    ))
    root_id = metadata["resolve"]["root"]
    package = next(p for p in metadata["packages"] if p["id"] == root_id)
    if tag != f'v{package["version"]}':
        raise SystemExit("Release tag does not match Cargo package version")

    home = Path.home()
    target_dir = temp / "wrpl-target"
    prefixes = {
        home: "/build-home",
        Path.cwd(): "/wrpl",
        Path(os.environ.get("CARGO_HOME", home / ".cargo")): "/cargo",
        Path(os.environ.get("RUSTUP_HOME", home / ".rustup")): "/rustup",
        temp: "/build-temp",
    }
    flags = [
        f"--remap-path-prefix={path}={prefixes[path]}"
        for path in sorted(prefixes, key=lambda p: len(str(p)))
    ]
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir), CARGO_PROFILE_RELEASE_DEBUG="0",
               CARGO_PROFILE_RELEASE_STRIP="symbols", CARGO_ENCODED_RUSTFLAGS="\x1f".join(flags))
    subprocess.run([*cargo, "build", "--release", "--locked", "--bin", "wrpl", "--target", target],
                   env=env, check=True)
    executable = "wrpl.exe" if target.endswith("-windows-msvc") else "wrpl"
    binary = target_dir / target / "release" / executable
    data = binary.read_bytes()
    check_executable(data, prefixes)
    subprocess.run([binary, "--help"], check=True)

    output = temp / "wrpl-release"
    output.mkdir()
    files = [(executable, data)]
    files.extend((name, Path(name).read_bytes()) for name in ("LICENSE", "THIRD-PARTY-NOTICES.md"))
    files.extend(dependency_terms(metadata["packages"]))
    write_archive(output, f"wrpl-{tag}-{target}", executable, files)


if __name__ == "__main__":
    main(sys.argv[1])
