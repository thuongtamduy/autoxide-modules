#!/usr/bin/env python3
"""Chia việc test của CI: module nào bị đụng, và shard nào chạy gì (.github/workflows/ci.yml, job `plan`).

    scripts/ci-plan.py --all                 mọi crate trên cả hai database
    scripts/ci-plan.py --base <commit>       chỉ crate bị đụng từ <commit> tới HEAD (không chắc thì mọi crate)
    scripts/ci-plan.py --base <commit> --files    như trên, in thêm file đổi và crate được chọn ra stderr
    scripts/ci-plan.py --self-test           thử quy tắc chọn

In ra stdout ba dòng cho `$GITHUB_OUTPUT`: `code=true|false` (có gì để dựng và test không), `full=true|false` (lượt này có
chạy mọi crate trên cả hai database không; scripts/ci-reuse.py dựa vào nó) và `matrix=<json>`.

Crate "bị đụng": crate có file đổi, mọi crate dùng nó (trực tiếp hay gián tiếp qua `[dependencies]`), và mọi crate chỉ
dùng một trong số đó ở `[dev-dependencies]` (chỉ test của crate ấy đổi nên không lan tiếp). Đổi bất cứ thứ gì ngoài
`modules/<tên>/` và tài liệu thì chạy hết.
"""

import argparse
import json
import pathlib
import re
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
DATABASES = ("sqlite", "postgres")

# Đổi mấy crate này thì chạy hết dù chúng nằm ở đâu.
ALWAYS_ALL = {"modules-common", "modules-money", "server"}

# Chia shard theo thời gian chạy test đo ở CI (docs/DECISIONS.md, mục Cách làm). Shard `REST` nhận mọi crate không được
# nêu tên ở shard khác của cùng database, nên module mới không bao giờ bị sót. Một crate chia `k` lát thì có đủ `k` shard
# `slice:1/k` … `slice:k/k` (cargo-nextest chia từng test vào đúng một lát). Nextest chia trên danh sách test của CẢ nhóm
# crate trong lệnh, nên các lát phải nêu đúng cùng một nhóm. `plan` kiểm những điều này mỗi lần chạy.
REST = "*"
SHARDS = [
    # (tên, database, crate, lát)
    ("postgres-promotions-1", "postgres", ["promotions", "shipping"], "slice:1/3"),
    ("postgres-promotions-2", "postgres", ["promotions", "shipping"], "slice:2/3"),
    ("postgres-promotions-3", "postgres", ["promotions", "shipping"], "slice:3/3"),
    ("postgres-orders-1", "postgres", ["orders", "inventory", "catalog", "customers", "engage"], "slice:1/3"),
    ("postgres-orders-2", "postgres", ["orders", "inventory", "catalog", "customers", "engage"], "slice:2/3"),
    ("postgres-orders-3", "postgres", ["orders", "inventory", "catalog", "customers", "engage"], "slice:3/3"),
    ("postgres-rest", "postgres", [REST], ""),
    ("sqlite-shipping", "sqlite", ["shipping", "orders"], ""),
    ("sqlite-promotions", "sqlite", ["promotions", "inventory"], ""),
    ("sqlite-rest", "sqlite", [REST], ""),
]


def workspace():
    """{tên crate: (thư mục, phụ thuộc thường, phụ thuộc chỉ cho test)} của các crate trong repo."""
    root = tomllib.loads((ROOT / "Cargo.toml").read_text())
    manifests = [path for member in root["workspace"]["members"] for path in ROOT.glob(f"{member}/Cargo.toml")]
    parsed = {path.parent.relative_to(ROOT).as_posix(): tomllib.loads(path.read_text()) for path in manifests}
    names = {data["package"]["name"] for data in parsed.values()}

    def local(tables):
        found = set()
        for table in tables:
            for key, value in table.items():
                name = value.get("package", key) if isinstance(value, dict) else key
                if name in names:
                    found.add(name)
        return found

    crates = {}
    for directory, data in parsed.items():
        sections = [data, *data.get("target", {}).values()]
        normal = local(s.get(kind, {}) for s in sections for kind in ("dependencies", "build-dependencies"))
        dev = local(s.get("dev-dependencies", {}) for s in sections)
        crates[data["package"]["name"]] = (directory, normal, dev)
    return crates


def is_doc(path):
    """Tài liệu: không dựng, không test. `*.md` trong một crate thì không tính (`ERRORS.md` là một phần của module)."""
    return re.fullmatch(r"docs/.*|[^/]+\.md", path) is not None


def select(crates, changed):
    """Crate phải test khi các file `changed` đổi. `None` = tất cả."""
    touched = set()
    for path in changed:
        if is_doc(path):
            continue
        owner = next((n for n, (directory, _, _) in crates.items() if path.startswith(directory + "/")), None)
        if owner is None or owner in ALWAYS_ALL:
            return None
        touched.add(owner)
    while True:
        more = {n for n, (_, normal, _) in crates.items() if n not in touched and normal & touched}
        if not more:
            break
        touched |= more
    return touched | {n for n, (_, _, dev) in crates.items() if dev & touched}


def matrix(crates, selected, table=SHARDS):
    """Các shard phải chạy. Ném lỗi nếu bảng `SHARDS` bỏ sót hay chạy trùng một crate."""
    jobs = []
    for database in DATABASES:
        shards = [s for s in table if s[1] == database]
        named = {c for _, _, packages, _ in shards for c in packages if c != REST}
        if unknown := named - set(crates):
            raise SystemExit(f"error: SHARDS names crates that do not exist: {sorted(unknown)}")
        slices, groups = {}, {}
        for _, _, packages, partition in shards:
            for crate in sorted(set(crates) - named) if packages == [REST] else packages:
                slices.setdefault(crate, []).append(partition)
                groups.setdefault(crate, set()).add(tuple(sorted(packages)))
        for crate in crates:
            found = sorted(slices.get(crate, []))
            whole = found == [""]
            complete = len(found) > 0 and found == sorted(f"slice:{i}/{len(found)}" for i in range(1, len(found) + 1))
            if not whole and not complete:
                raise SystemExit(f"error: SHARDS: {database} does not run `{crate}` exactly once: {found}")
            if len(groups[crate]) > 1:
                raise SystemExit(f"error: SHARDS: the {database} slices of `{crate}` do not name the same crates")
        for name, _, packages, partition in shards:
            if packages == [REST]:
                packages = sorted(set(crates) - named)
            packages = [c for c in packages if selected is None or c in selected]
            if packages:
                jobs.append({"name": name, "db": database, "packages": " ".join(packages), "partition": partition})
    return {"include": jobs}


def changed_files(base):
    # `--no-renames`: chuyển một file code vào `docs/` vẫn hiện dòng xoá ở chỗ cũ.
    command = ["git", "diff", "--name-only", "--no-renames", "-z", base, "HEAD"]
    out = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout
    return [path for path in out.split("\0") if path]


def self_test():
    crates = {
        "base": ("modules/base", set(), set()),
        "mid": ("modules/mid", {"base"}, set()),
        "top": ("modules/top", {"mid"}, set()),
        "tester": ("modules/tester", set(), {"mid"}),
        "after": ("modules/after", {"tester"}, set()),
        "alone": ("modules/alone", set(), set()),
        "server": ("server", {"base", "mid", "top", "tester", "after", "alone"}, set()),
        "modules-money": ("modules-money", set(), set()),
    }
    assert select(crates, ["modules/top/src/lib.rs"]) == {"top", "server"}
    assert select(crates, ["modules/base/ERRORS.md"]) == {"base", "mid", "top", "tester", "server"}
    assert select(crates, ["modules/alone/src/a.rs", "docs/x.md", "README.md"]) == {"alone", "server"}
    assert select(crates, ["docs/x.md", "CLAUDE.md"]) == set()
    for path in ("Cargo.lock", "Cargo.toml", "check.sh", "scripts/ci-plan.py", ".github/workflows/ci.yml",
                 "server/src/main.rs", "modules-money/src/lib.rs", "modules/gone/src/lib.rs", ".cargo/config.toml"):
        assert select(crates, [path, "modules/top/src/lib.rs"]) is None, path

    real = workspace()
    everything = matrix(real, None)["include"]
    assert {c for job in everything for c in job["packages"].split()} == set(real)
    assert matrix(real, set())["include"] == []

    # Bảng sai thì phải dừng: sót lát, chạy trùng, các lát không cùng nhóm crate, sót hẳn một database.
    sqlite = ("s", "sqlite", [REST], "")
    good = [sqlite, ("a", "postgres", ["top", "mid"], "slice:1/2"), ("b", "postgres", ["top", "mid"], "slice:2/2"),
            ("c", "postgres", [REST], "")]
    matrix(crates, None, good)
    for table in ([sqlite, good[1], good[3]], [*good, ("d", "postgres", ["top"], "")], [sqlite],
                  [sqlite, good[1], ("b", "postgres", ["top"], "slice:2/2"), ("m", "postgres", ["mid"], "slice:2/2"), good[3]]):
        try:
            matrix(crates, None, table)
        except SystemExit:
            continue
        raise AssertionError(f"a wrong table was accepted: {table}")
    print("ci-plan: self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    what = parser.add_mutually_exclusive_group(required=True)
    what.add_argument("--all", action="store_true")
    what.add_argument("--base", help="commit to diff against; empty means everything")
    what.add_argument("--self-test", action="store_true")
    parser.add_argument("--docs-only-skips", action="store_true", help="with --all: still skip a documents-only change")
    parser.add_argument("--since", help="with --all --docs-only-skips: the commit to diff against")
    parser.add_argument("--files", action="store_true", help="explain the choice on stderr")
    args = parser.parse_args()
    if args.self_test:
        return self_test()

    crates = workspace()
    since = args.since if args.all else args.base
    changed = changed_files(since) if since else []
    selected = None
    if args.all:
        if args.docs_only_skips and changed and all(map(is_doc, changed)):
            selected = set()
    elif changed:
        selected = select(crates, changed)

    jobs = matrix(crates, selected)
    if args.files:
        print(f"changed since {since or '-'}:", *changed, sep="\n  ", file=sys.stderr)
    print("tests:", "everything" if selected is None else " ".join(sorted(selected)) or "nothing", file=sys.stderr)
    print(f"code={'true' if jobs['include'] else 'false'}")
    print(f"full={'true' if jobs == matrix(crates, None) else 'false'}")
    print(f"matrix={json.dumps(jobs, separators=(',', ':'))}")


if __name__ == "__main__":
    main()
