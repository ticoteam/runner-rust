"""Measure the two release profiles in isolation on the four-hour source."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

from measure import check_reply, run, stage


def compare(root, profile, order):
    target = root / profile
    target.mkdir()
    os.environ["CARGO_TARGET_DIR"] = str(target)
    binary = target / "release/tico-runner"
    build = ["cargo", "build", "--frozen", "--release"]
    if profile == "thin":
        build.extend(["--config", 'profile.release.lto="thin"',
                      "--config", "profile.release.strip=true"])
    source = Path("src/synthetic.rs")
    original = source.read_bytes()
    stat = source.stat()
    row = dict(cache=profile, order=order, seconds={}, round=int(os.environ["ROUND"]),
               source=os.environ["SOURCE_SHA"], driver=os.environ["GITHUB_SHA"])
    try:
        for name, expected in [("build", "Synthetic reply"), ("rebuild", "Measured reply")]:
            if name == "rebuild":
                with stage(row, "edit"):
                    needle = b'let text = "Synthetic reply";'
                    if original.count(needle) != 1:
                        raise ValueError("edit site changed")
                    source.write_bytes(original.replace(needle, b'let text = "Measured reply";'))
            with stage(row, name):
                run(*build)
            row[name + "_bytes"] = binary.stat().st_size
            with stage(row, "verify_" + name):
                check_reply(binary, expected)
            row[name + "_verified"] = True
    finally:
        source.write_bytes(original)
        os.utime(source, ns=(stat.st_atime_ns, stat.st_mtime_ns))
        print("RELEASE_PAIR", json.dumps(row), flush=True)


def main(root):
    if subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip() != os.environ["SOURCE_SHA"]:
        raise SystemExit("unexpected source")
    subprocess.run(["git", "diff", "--exit-code", "--quiet", "HEAD"], check=True)
    os.environ.update(CARGO_HOME=str(root / "cargo"), CARGO_TERM_COLOR="never")
    for key in list(os.environ):
        if key.startswith("CARGO_PROFILE_RELEASE_") or key in {
                "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER"}:
            del os.environ[key]
    with stage(dict(cache="shared", seconds={}), "compiler_init"):
        cpu = next(line.split(":", 1)[1].strip() for line in Path("/proc/cpuinfo").read_text()
                   .splitlines() if line.startswith("model name"))
        print("RELEASE_HOST", json.dumps(dict(cpu=cpu, cores=os.cpu_count(),
              memory_kib=int(Path("/proc/meminfo").read_text().split()[1]),
              rustc=run("rustc", "-V").strip(), cargo=run("cargo", "-V").strip())), flush=True)
        run("cargo", "fetch", "--locked")
    profiles = ["default", "thin"]
    if os.environ["ROUND"] == "2":
        profiles.reverse()
    failed = False
    for order, profile in enumerate(profiles, 1):
        try:
            compare(root, profile, order)
        except (ValueError, OSError, subprocess.CalledProcessError):
            failed = True
        subprocess.run(["git", "diff", "--exit-code", "--quiet", "HEAD"], check=True)
    if failed:
        raise SystemExit("release comparison incomplete")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        main(Path(directory))
