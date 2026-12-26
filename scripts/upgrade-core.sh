#!/usr/bin/env bash
# Đổi mốc core đang ghim: `scripts/upgrade-core.sh v0.2.0` (tag) hay `scripts/upgrade-core.sh <commit đầy đủ>`.
#
# Làm đúng phần máy móc của việc nâng core (docs/UPGRADING-CORE.md), để mọi phiên làm giống nhau:
#   1. sáu dòng `autoxide`, `autoxide-kernel`, `autoxide-testkit`, `autoxide-files`, `autoxide-notifications`, `autoxide-address` trong Cargo.toml trỏ cùng mốc mới;
#   2. `Cargo.lock` lấy từ core ở mốc mới (bộ thư viện core đã test), rồi `cargo update --workspace`;
#   3. cài `cargo autoxide` đúng mốc mới;
#   4. in các mục CHANGELOG của core cần đọc (file chép vào target/core-upgrade/CHANGELOG.md).
# Phần còn lại (đọc ghi chú, sửa code, test cả hai database, thử nâng database cũ) làm theo docs/UPGRADING-CORE.md.
set -euo pipefail
cd "$(dirname "$0")/.."
new=${1:?"cách dùng: scripts/upgrade-core.sh <tag vX.Y.Z | commit đầy đủ>"}
old=$(scripts/core-ref.sh)
if [[ $new == v* ]]; then key=tag; else key=rev; fi

work=target/core-upgrade
rm -rf "$work/core"
mkdir -p "$work"
git init -q "$work/core"
git -C "$work/core" fetch -q --depth 1 https://github.com/thuongtamduy/autoxide "$new"
git -C "$work/core" checkout -q FETCH_HEAD
cp "$work/core/Cargo.lock" Cargo.lock
cp "$work/core/CHANGELOG.md" "$work/CHANGELOG.md"

sed -i -E "s#^(autoxide(-kernel|-testkit|-files|-notifications|-address)? = \{ git = \"https://github.com/thuongtamduy/autoxide\", )(tag|rev) = \"[^\"]+\" \}#\1${key} = \"${new}\" }#" Cargo.toml
[ "$(grep -cE "^autoxide(-kernel|-testkit|-files|-notifications|-address)? = .*${key} = \"${new}\"" Cargo.toml)" = 6 ] \
  || { echo "error: không đổi được đủ sáu dòng autoxide* trong Cargo.toml" >&2; exit 1; }

cargo update --workspace
# shellcheck disable=SC2046 # `core-ref.sh` in hai từ: cờ và giá trị.
cargo install --locked --git https://github.com/thuongtamduy/autoxide $(scripts/core-ref.sh) autoxide-cli

echo
echo "Đã đổi mốc core: ${old} -> --${key} ${new}"
echo "Đọc mọi mục 'Upgrade notes' và 'Breaking (Rust)' từ bản sau mốc cũ tới ${new} trong ${work}/CHANGELOG.md:"
grep -nE '^## |^### (Upgrade notes|Breaking \(Rust\))' "$work/CHANGELOG.md" | head -40
echo "Tiếp: cargo autoxide check modules; sửa code; POSTGRES_URL=… ./check.sh; scripts/upgrade-check.sh <commit cũ>"
