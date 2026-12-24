#!/usr/bin/env bash
# Thử nâng một database tạo bởi bản cũ của repo này lên bản hiện tại: `scripts/upgrade-check.sh <commit / tag cũ>`.
#
# Dựng chương trình ở commit cũ (git worktree), tạo database bằng nó (`migrate up`, thêm một tài khoản để có dữ liệu),
# rồi chạy `migrate up` của chương trình hiện tại trên chính database đó và kiểm không còn migration nào chờ. Trên
# SQLite, và trên PostgreSQL khi có POSTGRES_URL (người dùng phải được CREATE DATABASE). Dùng khi nâng core
# (docs/UPGRADING-CORE.md) và trước khi phát hành một bản có migration mới.
set -euo pipefail
cd "$(dirname "$0")/.."
old=${1:?"cách dùng: scripts/upgrade-check.sh <commit hay tag cũ của repo này>"}
work=$PWD/target/upgrade-check
rm -rf "$work"
mkdir -p "$work"
git worktree remove --force "$work/old" 2>/dev/null || true
git worktree add -q --detach "$work/old" "$old"
trap 'git worktree remove --force "$work/old" 2>/dev/null || true' EXIT

bin_of() { sed -n '/^\[\[bin\]\]/,/^$/s/^name = "\(.*\)"/\1/p' "$1/server/Cargo.toml"; }
# Dùng chung thư mục target: phần core cùng mốc không phải dựng lại. Nhưng crate của repo (`server`, `content`…) cùng
# tên ở hai bản nên cũng chung file dựng: dựng bản cũ sau thì cargo tưởng bản hiện tại "đã dựng" và để nguyên file của
# bản cũ. Vì vậy dựng bản HIỆN TẠI TRƯỚC và chép binary ra; lần `cargo build` sau script tự dựng lại (worktree đã xoá).
cargo build -q -p server
cp "target/debug/$(bin_of .)" "$work/new-bin"
new_bin="$work/new-bin"
cargo build -q -p server --manifest-path "$work/old/Cargo.toml" --target-dir "$PWD/target"
cp "target/debug/$(bin_of "$work/old")" "$work/old-bin"
# Chốt chặn: mã khác bản cũ mà binary giống hệt thì việc dựng ở trên đã hỏng, phép kiểm sẽ qua mà không kiểm gì.
if cmp -s "$work/old-bin" "$new_bin" && ! git diff --quiet "$old" -- .; then
  echo "error: binary hiện tại giống hệt binary của $old dù mã đã khác: không dựng lại được" >&2
  exit 1
fi

check() {
  local label=$1 url=$2 dir="$work/$1"
  mkdir -p "$dir"
  echo "== $label: tạo database bằng bản $old"
  (cd "$dir" && env -i PATH="$PATH" DATABASE_URL="$url" "$work/old-bin" migrate up >/dev/null 2>>"$dir/log")
  (cd "$dir" && env -i PATH="$PATH" DATABASE_URL="$url" "$work/old-bin" user create \
    --email upgrade-check@example.com --name "Upgrade check" >/dev/null 2>>"$dir/log")
  echo "== $label: nâng bằng bản hiện tại"
  (cd "$dir" && env -i PATH="$PATH" DATABASE_URL="$url" "$new_bin" migrate up >/dev/null 2>>"$dir/log")
  local status
  status=$(cd "$dir" && env -i PATH="$PATH" DATABASE_URL="$url" "$new_bin" migrate status 2>>"$dir/log")
  grep -q ', 0 pending' <<<"$status" || { echo "$status"; echo "error: $label: còn migration chờ" >&2; exit 1; }
  echo "$label: ok"
}

check sqlite "sqlite://$work/sqlite/upgrade.sqlite?mode=rwc"
if [ -n "${POSTGRES_URL:-}" ]; then
  db="upgrade_check_$$"
  psql "$POSTGRES_URL" -qc "CREATE DATABASE $db" >/dev/null
  check postgres "${POSTGRES_URL%/*}/$db"
  psql "$POSTGRES_URL" -qc "DROP DATABASE $db" >/dev/null
else
  echo "== postgres: bỏ qua (đặt POSTGRES_URL để chạy)"
fi
echo "upgrade check passed"
