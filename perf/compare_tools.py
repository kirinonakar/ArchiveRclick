"""Windows CLI benchmark. Run from the repository root after a release build."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import random
import statistics
import subprocess
import tempfile
import time
import zipfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--baseline", type=Path)
parser.add_argument("--runs", type=int, default=3)
parser.add_argument("--case", action="append", choices=["small", "mixed", "single", "7z", "selective", "large", "random", "gzip", "hybrid", "select100k", "select-many", "select-nested", "select-deflate", "tiny", "bulk", "bulk-flat", "bulk-deep"])
parser.add_argument("--zlib-ng", action="store_true", help="include ArchiveRclick zlib-ng on ZIP cases")
parser.add_argument("--extract-only", action="store_true", help="only extract and verify the common input")
parser.add_argument("--local-only", action="store_true")
args = parser.parse_args()
if args.runs < 1:
    parser.error("runs must be positive")
tools = {"ArchiveRclick": Path("target/release/archive-rclick-cli.exe").resolve()}
if args.zlib_ng:
    tools["ArchiveRclick-ng"] = tools["ArchiveRclick"]
if args.baseline:
    tools["baseline"] = args.baseline.resolve()
seven = Path(os.environ["ProgramFiles"]) / "7-Zip/7z.exe"
if not args.local_only:
    tools.update({"7-Zip": seven, "Bandizip": seven.parents[1] / "Bandizip/bz.exe",
                  "KingZip": Path(os.environ["LOCALAPPDATA"]) / "KingZip/kz.exe"})
results = Path("perf/results")
results.mkdir(parents=True, exist_ok=True)
report = results / f"tools-{time.time_ns()}.json"
print(report, flush=True)
rows = []


def run(name, cwd, archive, extract=False, member=None):
    exe = tools[name]
    if name in ("Bandizip", "KingZip"):
        cmd = (["x", "-y", "-o:out", archive] if extract else
               ["c", "-l:5", archive, "data"])
    else:
        cmd = ["x", "-y", "-oout", archive] if extract else ["a", "-mx=5", archive, "data"]
        cmd.append("-bd")
        if exe != seven:
            cmd.append("-zip-backend=zlib-ng" if name == "ArchiveRclick-ng" else "-zip-backend=zlib-rs")
    if member:
        cmd.extend(member)
    start = time.perf_counter()
    subprocess.run([exe, *cmd], cwd=cwd, check=True, stdout=subprocess.DEVNULL, timeout=180)
    return round((time.perf_counter() - start) * 1000, 2)


def digest(stream):
    with stream:
        sha = hashlib.sha256()
        while block := stream.read(1024 * 1024):
            sha.update(block)
        return sha.hexdigest()


def hashes(root):
    return {p.relative_to(root).as_posix(): digest(p.open("rb"))
            for p in root.rglob("*") if p.is_file()}


def fixture(data, case):
    data.mkdir()
    rng = random.Random(42)
    if case == "small":
        for i in range(600):
            (data / f"{i}.txt").write_bytes((f"record {i:04d} abc\n".encode() * 128))
        return
    block = b"".join(f"INSERT INTO logs VALUES ({i}, 'user{i % 997}', {17*i});\n".encode()
                     for i in range(16384))
    mib = 1 << 20
    if case in ("single", "large"):
        remaining = (64 if case == "single" else 256) * mib
        with (data / "large.sql").open("wb") as output:
            while remaining:
                remaining -= output.write(block[:remaining])
    elif case == "gzip":
        # Compress hex text so the fixture contains real compressed blocks.
        with gzip.GzipFile(data / "records.gz", "wb", compresslevel=5, mtime=0) as output:
            for _ in range(32):
                output.write(rng.randbytes(mib).hex().encode("ascii"))
    elif case == "hybrid":
        sql = (block * 4)[:2*mib]
        with (data / "hybrid.bin").open("wb") as output:
            for _ in range(16):
                output.write(rng.randbytes(2*mib))
                output.write(sql)
    elif case == "random":
        with (data / "random.bin").open("wb") as output:
            for _ in range(64):
                output.write(rng.randbytes(mib))
    else:
        for i in range(16):
            payload = rng.randbytes(4*mib) if i % 2 else (block * 8)[:4*mib]
            (data / f"{i}.bin").write_bytes(payload)


def selective(root, case):
    # Measure indexing separately from the cost of creating thousands of files.
    archive = root / "many.zip"
    total = 100000 if case in ("select100k", "select-nested", "select-deflate") else 20000
    if case == "tiny":
        total = 600
    bulk = case in ("bulk", "bulk-flat", "bulk-deep")
    if bulk:
        total = 5000 if case == "bulk" else 2000
    selected = 100 if case == "select-many" else 1
    expected = {}
    members = []
    method = zipfile.ZIP_DEFLATED if bulk or case == "select-deflate" else zipfile.ZIP_STORED
    with zipfile.ZipFile(archive, "w", compression=method) as z:
        for i in range(total):
            name = f"entry{i}.txt"
            if case == "select-nested":
                name = f"project/section{i // 1000}/{name}"
            if case == "bulk":
                name = f"project/section{i // 100}/{name}"
            if case == "bulk-deep":
                # Interleave 200 leaves under shared ancestors, ten files per leaf.
                leaf = i % 200
                name = f"project/tree{leaf // 40}/group{leaf // 10}/assets/leaf{leaf}/{name}"
            data = str(i).encode()
            if bulk or case == "select-deflate":
                data = (f"row {i:06d}: log entry for test\n".encode() * 80)[:2048]
            z.writestr(name, data)
            if bulk or case == "tiny" or i >= total - selected:
                expected[name] = hashlib.sha256(data).hexdigest()
                if not bulk and case != "tiny":
                    members.append(name.replace("/", os.sep))
    extract_runs(root, case, archive, expected, members)


def extract_runs(root, case, archive, expected, members=None):
    order = [name for name in tools if archive.suffix == ".zip" or name != "ArchiveRclick-ng"]
    for iteration in range(args.runs + 1):
        for name in order:
            with tempfile.TemporaryDirectory(dir=root) as work:
                ms = run(name, work, archive, True, members)
                if hashes(Path(work) / "out") != expected:
                    raise ValueError((name, "selection verification failed"))
                rows.append(dict(case=case, tool=name, iteration=iteration, extract_ms=ms))
                print(case, name, iteration, ms, flush=True)
                report.write_text(json.dumps(rows, indent=2))
        order = order[1:] + order[:1]
    for name in order:
        samples = [r["extract_ms"] for r in rows if r["case"] == case
                   and r["tool"] == name and r["iteration"]]
        print("median", case, name, statistics.median(samples), flush=True)


for case in args.case or ["small", "mixed", "single", "7z"]:
    with tempfile.TemporaryDirectory(dir=results) as tmp:
        root = Path(tmp).resolve()
        if case in ("selective", "select100k", "select-many", "select-nested", "select-deflate", "tiny", "bulk", "bulk-flat", "bulk-deep"):
            selective(root, case)
            continue
        fixture(root / "data", case)
        expected = hashes(root)
        ext = "7z" if case == "7z" else "zip"
        common = root / f"common.{ext}"
        subprocess.run([seven, "a", "-mx=5", common, "data"], cwd=root,
                       check=True, stdout=subprocess.DEVNULL)
        if args.extract_only:
            if case in ("single", "large"):
                with zipfile.ZipFile(common) as z:
                    files = [m for m in z.infolist() if not m.is_dir()]
                    if len(files) != 1 or files[0].compress_type != zipfile.ZIP_DEFLATED:
                        raise ValueError("expected a single DEFLATE member")
            extract_runs(root, case, common, expected)
            continue
        order = [name for name in tools if ext == "zip" or name != "ArchiveRclick-ng"]
        for iteration in range(args.runs + 1):
            for name in order:
                with tempfile.TemporaryDirectory(dir=root) as work:
                    archive = Path(work) / f"test.{ext}"
                    create = run(name, root, archive)
                    extract = run(name, work, common, True)
                    if ext == "zip":
                        with zipfile.ZipFile(archive) as z:
                            members = [m for m in z.infolist() if not m.is_dir()]
                            created = {m.filename: digest(z.open(m))
                                       for m in members}
                            if len(created) != len(members):
                                raise ValueError("duplicate ZIP entries")
                    else:
                        subprocess.run([seven, "x", "-y", "-ocheck", archive], cwd=work,
                                       check=True, stdout=subprocess.DEVNULL)
                        created = hashes(Path(work) / "check")
                    if created != expected or hashes(Path(work) / "out") != expected:
                        raise ValueError((case, name, "file verification failed"))
                    row = dict(case=case, tool=name, iteration=iteration, create_ms=create,
                               extract_ms=extract, size=archive.stat().st_size)
                    rows.append(row)
                    report.write_text(json.dumps(rows, indent=2))
                    print(*row.values(), flush=True)
            order = order[1:] + order[:1]
        for name in order:
            samples = [r for r in rows if r["case"] == case and r["tool"] == name and r["iteration"]]
            print("median", case, name, *(statistics.median(r[k] for r in samples)
                  for k in ["create_ms", "extract_ms", "size"]), flush=True)
