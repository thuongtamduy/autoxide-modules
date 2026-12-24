#!/usr/bin/env python3
"""Thư viện bên ngoài nào được dựng với tính năng khác nhau giữa `cargo test -p <module>` và `cargo test --workspace`.

Lệch một thư viện ở đáy là cargo dựng lại mọi thứ trên nó, cả core. Chỉ đọc kế hoạch của cargo, không dựng gì (vài giây).
Thoát 1 khi có lệch; sửa: thêm tính năng còn thiếu vào các dòng `same-…` của `modules-common/Cargo.toml`.
"""

import json
import os
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def plan(*scope):
    """(crate, tính năng, cấu hình dựng) của mọi thư viện bên ngoài trong kế hoạch test."""
    # `--unit-graph` chỉ mở cho nightly; biến này mở nó ở bản ổn định, chỉ cho lệnh đọc này.
    env = dict(os.environ, RUSTC_BOOTSTRAP="1")
    command = ["cargo", "test", "-Zunstable-options", "--unit-graph", "--locked", *scope]
    graph = json.loads(subprocess.run(command, cwd=ROOT, env=env, check=True, stdout=subprocess.PIPE).stdout)
    return {
        (unit["pkg_id"].rsplit("/", 1)[-1], tuple(sorted(unit["features"])), unit["mode"],
         unit["target"]["name"], json.dumps([unit["platform"], unit["profile"]], sort_keys=True))
        for unit in graph["units"]
        if unit["pkg_id"].startswith("registry+")
    }


def main():
    whole = plan("--workspace")
    bad = False
    for module in sorted(path.parent.name for path in ROOT.glob("modules/*/Cargo.toml")):
        for crate, features, mode, target, profile in sorted(plan("-p", module) - whole):
            if mode != "build":
                continue
            bad = True
            wanted = [set(other[1]) for other in whole if other[0] == crate and other[2:] == (mode, target, profile)]
            missing = sorted(set().union(*wanted) - set(features))
            print(f"{module}: {crate} thiếu tính năng {missing}")
    if not bad:
        print("Mọi module dùng chung thư viện với cả workspace.")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
