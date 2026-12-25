#!/usr/bin/env python3
"""Lệnh chỉ làm một module (`-p <module>`) có dùng lại được thư viện (cả core) của cả workspace không?

Gói dựng sẵn (`scripts/core-libs.sh`) và lần dựng cả workspace để lại đúng các bản của ba lệnh `--workspace` dưới đây.
Lệnh `-p` cần một bản khác (lệch một tính năng ở đáy) thì cargo dựng lại mọi thứ trên nó. Chỉ đọc kế hoạch của cargo,
không dựng gì (vài giây). Thoát 1 khi có lệch.

So theo từng BẢN dựng, không theo tên thư viện: một thư viện thường có một bản cho macro / build script (chạy lúc biên
dịch) và một bản cho code chạy, tính năng khác nhau. Hai bản chỉ là một khi cả tính năng lẫn mọi thứ bên dưới giống nhau.

Sửa: tính năng thiếu ở thư viện ngoài thì thêm vào các dòng `same-…` của `modules-common/Cargo.toml`; ở crate core thì
thêm vào `[dev-dependencies]` của module được nêu (vd `testing`: không được bật ở `[dependencies]`).
"""

import functools
import hashlib
import json
import os
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

# (lệnh của phiên làm việc, lệnh cả workspace tương ứng). Vế phải phải khớp với các lệnh trong `pack` của `core-libs.sh`.
# Clippy dựng thư viện y như `check`, nên không cần dòng riêng.
COMMANDS = [
    (["test"], ["test"]),
    (["check", "--all-targets"], ["check", "--all-targets"]),
    # `cargo autoxide check`, luật `compile-alone`: không kéo `[dev-dependencies]`. Vế cả workspace bỏ `server`: có nó
    # thì core bật thêm tính năng của chương trình chạy, không bản nào dùng lại được.
    (["check", "--lib"], ["check", "--lib", "--exclude", "server"]),
]


def plan(command):
    """{mã bản dựng: thông tin} của mọi thư viện ngoài repo (crates.io và git, gồm core) mà lệnh sẽ dựng."""
    # `--unit-graph` chỉ mở cho nightly; biến này mở nó ở bản ổn định, chỉ cho lệnh đọc này.
    env = dict(os.environ, RUSTC_BOOTSTRAP="1")
    full = ["cargo", command[0], "-Zunstable-options", "--unit-graph", "--locked", *command[1:]]
    graph = json.loads(subprocess.run(full, cwd=ROOT, env=env, check=True, stdout=subprocess.PIPE).stdout)
    units = graph["units"]

    # Phía nào dùng bản này: dưới một macro hay build script là "macro", còn lại là "code chạy".
    sides = [set() for _ in units]
    todo = [(index, "code chạy") for index in graph["roots"]]
    while todo:
        index, side = todo.pop()
        if {"proc-macro", "custom-build"} & set(units[index]["target"]["kind"]):
            side = "macro / build script"
        if side not in sides[index]:
            sides[index].add(side)
            todo.extend((dep["index"], side) for dep in units[index]["dependencies"])

    # Mã của một bản gồm cả mã của mọi thứ nó phụ thuộc, như cargo đặt tên file.
    @functools.cache
    def key(index):
        unit = units[index]
        own = [unit["pkg_id"], unit["target"], unit["mode"], unit["platform"], unit["profile"], sorted(unit["features"])]
        below = sorted((dep["extern_crate_name"], key(dep["index"])) for dep in unit["dependencies"])
        return hashlib.sha256(json.dumps([own, below], sort_keys=True).encode()).hexdigest()

    result = {}
    for index, unit in enumerate(units):
        if unit["pkg_id"].startswith("path+") or unit["mode"] == "run-custom-build":
            continue
        source, _, fragment = unit["pkg_id"].partition("#")
        result[key(index)] = {
            "crate": fragment if "@" in fragment else f"{source.rsplit('/', 1)[-1]}@{fragment}",
            "same": (unit["pkg_id"], unit["target"]["name"], unit["mode"]),
            "features": set(unit["features"]),
            "sides": sides[index],
            "deps": {
                dep["extern_crate_name"]: key(dep["index"])
                for dep in unit["dependencies"]
                if not units[dep["index"]]["pkg_id"].startswith("path+") and units[dep["index"]]["mode"] != "run-custom-build"
            },
        }
    return result


def reasons(unit, scope, shared):
    """Vì sao `shared` không có bản `unit`, khi mọi thứ bên dưới nó đều dùng chung được hoặc chính nó khác."""
    others = [other for other in shared.values() if other["same"] == unit["same"] and other["sides"] & unit["sides"]]
    found = []
    # Bản có mọi thứ bên dưới y hệt thì khác nhau chỉ ở tính năng của chính nó.
    alike = [other for other in others if other["deps"] == unit["deps"]]
    if not alike:
        # Cùng tính năng mà vẫn khác: một thư viện ngay dưới nó đang là bản khác (hay gặp: trùng với bản cho macro).
        same = [other for other in others if other["features"] == unit["features"]]
        if same:
            differs = lambda other: [n for n, code in unit["deps"].items() if other["deps"].get(n, code) != code]
            closest = min(same, key=lambda other: (len(differs(other)), sorted(differs(other))))
            for name in differs(closest):
                if closest["deps"][name] in shared:
                    found.append((scope[unit["deps"][name]], shared[closest["deps"][name]]["features"]))
    if not found:
        found.append((unit, set().union(*(other["features"] for other in alike or others))))
    lines = set()
    for lacking, wanted in found:
        side = ", ".join(sorted(lacking["sides"]))
        missing = sorted(wanted - lacking["features"])
        what = f"thiếu tính năng {missing}" if missing else f"bật tính năng khác: {sorted(lacking['features'])}"
        lines.add(f"{lacking['crate']} (cho {side}) {what}")
    return lines or {f"{unit['crate']} khác bản của cả workspace"}


def main():
    shared = {}
    for _, command in COMMANDS:
        for code, unit in plan([command[0], "--workspace", *command[1:]]).items():
            sides = shared.get(code, {}).get("sides", set())
            shared[code] = dict(unit, sides=unit["sides"] | sides)

    modules = sorted(path.parent.name for path in ROOT.glob("modules/*/Cargo.toml"))
    bad = False
    for command, _ in COMMANDS:
        for module in modules:
            scope = plan([*command, "-p", module])
            missing = {code for code in scope if code not in shared}
            if not missing:
                continue
            bad = True
            print(f"cargo {' '.join(command)} -p {module}: phải dựng lại {len(missing)} thư viện, bắt đầu từ:")
            # Chỉ nêu gốc: bản mà mọi thứ nó phụ thuộc đều đã dùng chung được.
            roots = [scope[code] for code in missing if not missing & set(scope[code]["deps"].values())]
            for line in sorted(set().union(*(reasons(unit, scope, shared) for unit in roots))):
                print(f"  {line}")
    if not bad:
        print("Mọi module dùng chung thư viện với cả workspace.")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
