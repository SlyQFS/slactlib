#!/usr/bin/env python3
"""Build and test native packages in isolated official Docker containers."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tarfile
import tempfile
import uuid

ROOT = Path(__file__).resolve().parents[1]
VERSION = "0.2.1"
TARGETS = {
    "debian-13": ("deb", "debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c"),
    "ubuntu-24.04": ("deb", "ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09"),
    "ubuntu-26.04": ("deb", "ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd"),
    "fedora-43": ("fedora", "registry.fedoraproject.org/fedora:43@sha256:540a478fc25d266a6c63f13050b6dfd6232e9937c8af9025e7eb3c4e6e7d8a51"),
    "fedora-44": ("fedora", "registry.fedoraproject.org/fedora:44@sha256:b8670ec4ae7a81d1494fc7e40e1aa8a4fc6b26646441ec48a162857456b90d86"),
    "opensuse-tumbleweed": ("suse", "registry.opensuse.org/opensuse/tumbleweed:latest@sha256:dd4b785a39f517e93ffe1fc56ff019b6de1c13931f101308901f9a0e87c1d6d6"),
}


def extract_source(archive, destination):
    """Validate a supplied archive before writing any of its entries."""
    root = f"slactlib-{VERSION}"
    limit = 256 * 1024 * 1024
    with tarfile.open(archive, "r:gz") as tar:
        entries = []
        seen = set()
        files = set()
        total = 0
        for entry in tar:
            name = entry.name.rstrip("/") if entry.isdir() else entry.name
            parts = name.split("/")
            if (not parts or parts[0] != root or any(p in ("", ".", "..") for p in parts)
                    or "\\" in name or any(ord(c) < 32 for c in name)
                    or len(name) > 4096 or name in seen
                    or entry.type not in (tarfile.REGTYPE, tarfile.AREGTYPE, tarfile.DIRTYPE)
                    or entry.sparse is not None or entry.size < 0
                    or (entry.isdir() and entry.size != 0)
                    or (len(parts) == 1 and not entry.isdir())):
                raise ValueError(f"Unsafe source archive entry: {entry.name!r}")
            total += entry.size
            if total > limit or len(entries) >= 50000:
                raise ValueError("Source archive exceeds size or entry limit")
            seen.add(name)
            if entry.isfile():
                files.add(name)
            entries.append((entry, parts))
        if not files:
            raise ValueError("Source archive contains no files")
        for _, parts in entries:
            if any("/".join(parts[:i]) in files for i in range(1, len(parts))):
                raise ValueError("Source archive contains a file used as a directory")
        for entry, parts in entries:
            path = destination.joinpath(*parts)
            if entry.isdir():
                path.mkdir(parents=True, exist_ok=True)
            else:
                path.parent.mkdir(parents=True, exist_ok=True)
                with tar.extractfile(entry) as src, path.open("xb") as dst:
                    shutil.copyfileobj(src, dst)
                path.chmod(0o755 if entry.mode & 0o111 else 0o644)


def command(args, log, capture=False):
    log.write("$ " + " ".join(map(str, args)) + "\n")
    log.flush()
    result = subprocess.run(
        list(map(str, args)), stdout=subprocess.PIPE if capture else log,
        stderr=log, text=True, check=True,
    )
    if capture:
        log.write(result.stdout)
        log.flush()
        return result.stdout.strip()


def docker(args, log, capture=False):
    return command(["docker", *args], log, capture)


def create(image, log, volume=None):
    options = [
        "create", "--platform", "linux/amd64",
        "--cpus=1.5" if volume else "--cpus=0.5",
        "--memory=3g" if volume else "--memory=1g",
        "--memory-swap=3g" if volume else "--memory-swap=1g",
        "--pids-limit=512", "--security-opt=no-new-privileges",
        "--network=bridge",
    ]
    if volume:
        options += ["--mount", f"type=volume,source={volume},target=/tool-cache",
                    "--env", "RUSTUP_HOME=/tool-cache/rustup",
                    "--env", "CARGO_HOME=/tool-cache/cargo"]
    return docker([*options, image, "sleep", "infinity"], log, True)


def build_and_test(target, archive, out, logs, replace, volume, test_only):
    family, image = TARGETS[target]
    containers = []
    result = {"target": target, "image": image, "build": "failed", "test": "not run"}
    dest = out / target
    log_name = target + (".retest.log" if test_only else ".log")
    with (logs / log_name).open("w") as log:
        try:
            if test_only:
                result = json.loads((dest / "test-result.json").read_text())
                if result["build"] != "passed":
                    raise RuntimeError("no successful build to test")
                result.pop("error", None)
                result["test"] = "not run"
                package = dest / result["package"]
            if subprocess.run(["docker", "image", "inspect", image],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode:
                docker(["pull", "--platform", "linux/amd64", image], log)
            if not test_only:
                cid = create(image, log, volume)
                containers.append(cid)
                docker(["start", cid], log)
                docker(["exec", cid, "mkdir", "-p", "/work"], log)
                docker(["cp", archive, cid + ":/work/slactlib-" + VERSION + ".tar.gz"], log)
                docker(["cp", archive.parent / ("slactlib-" + VERSION),
                        cid + ":/work/"], log)
                docker(["exec", cid, "bash", "/work/slactlib-" + VERSION +
                        "/packaging/containers/build.sh", family], log)
                with tempfile.TemporaryDirectory() as stage:
                    docker(["cp", cid + ":/out/.", stage], log)
                    files = list(Path(stage).iterdir())
                    if len(files) != 1 or files[0].suffix not in (".deb", ".rpm"):
                        raise RuntimeError("expected exactly one native package")
                    dest.mkdir(parents=True, exist_ok=True)
                    package = dest / files[0].name
                    if package.exists() and not replace:
                        raise RuntimeError(f"{package} exists; use --replace for this target")
                    shutil.copyfile(files[0], package)
                result.update(build="passed", package=package.name)
                docker(["rm", "-f", cid], log)
                containers.remove(cid)

            cid = create(image, log)
            containers.append(cid)
            docker(["start", cid], log)
            docker(["exec", cid, "mkdir", "-p", "/work"], log)
            for name in ("bootstrap.sh", "test.sh", "pty_smoke.py"):
                docker(["cp", archive.parent / ("slactlib-" + VERSION) /
                        "packaging/containers" / name, cid + ":/work/" + name], log)
            docker(["cp", package, cid + ":/work/" + package.name], log)
            docker(["exec", cid, "bash", "/work/bootstrap.sh", family, "test"], log)
            docker(["network", "disconnect", "bridge", cid], log)
            docker(["exec", cid, "bash", "/work/test.sh", family, "/work/" + package.name], log)
            result["test"] = "passed"
        except (OSError, RuntimeError, subprocess.CalledProcessError) as exc:
            result["error"] = str(exc)
            if result["build"] == "passed":
                result["test"] = "failed"
            log.write("ERROR: " + str(exc) + "\n")
        finally:
            for cid in containers:
                try:
                    docker(["rm", "-f", cid], log)
                except subprocess.CalledProcessError:
                    log.write("Could not remove own container " + cid + "\n")
    dest.mkdir(parents=True, exist_ok=True)
    (dest / "test-result.json").write_text(json.dumps(result, indent=2) + "\n")
    return result


def summarize(out, logs):
    rows = ["# Native container test report", "",
            "Each test uses a fresh container, with network disconnected before",
            "package lifecycle and application checks. No host mounts or GPU.", "",
            "| Target | Build | Cargo passed / ignored | Lifecycle / PTY / dry-run | Package | Package bytes | Binary bytes (UI / watch) |",
            "| --- | --- | --- | --- | --- | --- | --- |"]
    sums = []
    for target in TARGETS:
        path = out / target / "test-result.json"
        if not path.exists():
            rows.append(f"| {target} | not recorded | — | not recorded | — | — | — |")
            continue
        data = json.loads(path.read_text())
        candidates = [p for p in (logs / (target + ".log"), logs / (target + ".retest.log"))
                      if p.exists()]
        latest = max(candidates, key=lambda p: p.stat().st_mtime) if candidates else None
        text = latest.read_text(errors="replace") if latest else ""
        sizes = re.findall(r"/usr/bin/(slactlib(?:-watch)?): (\d+) bytes", text)
        sizes = dict(sizes)
        size_text = (sizes.get("slactlib", "—") + " / " + sizes.get("slactlib-watch", "—"))
        build_log = logs / (target + ".log")
        cargo = re.findall(r"test result: ok\. (\d+) passed; \d+ failed; (\d+) ignored",
                           build_log.read_text(errors="replace") if build_log.exists() else "")
        cargo_text = f"{sum(int(a) for a, _ in cargo)} / {sum(int(b) for _, b in cargo)}" if cargo else "—"
        package_bytes = (path.parent / data["package"]).stat().st_size if "package" in data else "—"
        rows.append(f"| {target} | {data['build']} | {cargo_text} | {data['test']} | {data.get('package', '—')} | {package_bytes} | {size_text} |")
        if "package" in data:
            pkg = path.parent / data["package"]
            digest = hashlib.sha256(pkg.read_bytes()).hexdigest()
            (path.parent / "SHA256SUMS").write_text(f"{digest}  {pkg.name}\n")
            sums.append(f"{digest}  {target}/{pkg.name}")
    rows += ["", "Builds run cargo tests (including fake IPC). Lifecycle tests use",
             "dpkg or rpm, with no LACT; both forced fallback and automatic",
             "watcher dry-runs are exercised. Live LACT and GPU behavior are not",
             "tested. User units are installed but not enabled or started.",
             "Local packages are unsigned; repository verification is left enabled.",
             "See per-target logs for package dependencies and test output."]
    (out / "test-report.md").write_text("\n".join(rows) + "\n")
    (out / "NATIVE-SHA256SUMS").write_text("\n".join(sums) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", action="append", choices=TARGETS)
    parser.add_argument("--out", type=Path, default=ROOT / "dist" / VERSION)
    parser.add_argument("--logs", type=Path, default=ROOT / "dist" / VERSION / "container-logs")
    parser.add_argument("--replace", action="store_true", help="replace packages for selected targets")
    parser.add_argument("--test-only", action="store_true", help="test previously built packages")
    parser.add_argument("--source", type=Path, help="use an existing local source archive")
    parser.add_argument("--no-summary", action="store_true", help="leave summary to the caller")
    args = parser.parse_args()
    out, logs = args.out.resolve(), args.logs.resolve()
    targets = args.target or list(TARGETS)
    if not args.replace and not args.test_only:
        for target in targets:
            if (out / target / "test-result.json").exists():
                parser.error(f"{target} already has results; use --replace")
    with tempfile.TemporaryDirectory() as temp:
        archive = Path(temp) / f"slactlib-{VERSION}.tar.gz"
        if args.source:
            if args.source.stat().st_size > 300 * 1024 * 1024:
                parser.error("source archive exceeds compressed size limit")
            shutil.copyfile(args.source, archive)
        else:
            subprocess.run([
                "tar", "--sort=name", "--mtime=@0", "--owner=0", "--group=0", "--numeric-owner",
                "--exclude=*/__pycache__", "--exclude=*.pyc",
                f"--transform=s,^,slactlib-{VERSION}/,", "-czf", archive,
                "Cargo.toml", "Cargo.lock", "src", "tests", "examples", "scripts", "packaging",
                "README.md", "README.ru.md", "AI_GUIDE.md", "AGENTS.md", "docs",
            ], cwd=ROOT, check=True)
        if args.source:
            extract_source(archive, Path(temp))
        else:
            subprocess.run(["tar", "-xzf", archive, "-C", temp], check=True)
        out.mkdir(parents=True, exist_ok=True)
        logs.mkdir(parents=True, exist_ok=True)
        results = []
        volume = "slactlib-native-" + uuid.uuid4().hex
        cache_log = "retest-tool-cache.log" if args.test_only else "tool-cache.log"
        with (logs / cache_log).open("w") as log:
            if not args.test_only:
                docker(["volume", "create", "--label", "purpose=slactlib-native", volume], log)
            try:
                for target in targets:
                    print(f"Building and testing {target} (log: {logs / (target + '.log')})", flush=True)
                    result = build_and_test(target, archive, out, logs, args.replace, volume,
                                            args.test_only)
                    results.append(result)
                    print(f"{target}: build={result['build']} test={result['test']}", flush=True)
            finally:
                if not args.test_only:
                    docker(["volume", "rm", volume], log)
    if not args.no_summary:
        summarize(out, logs)
    return int(any(r["build"] != "passed" or r["test"] != "passed" for r in results))


if __name__ == "__main__":
    raise SystemExit(main())
