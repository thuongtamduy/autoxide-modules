#!/usr/bin/env bash
# Gói thư viện dựng sẵn (core và thư viện ngoài, `opt-level = 1`): phiên làm việc mới tải về thay vì dựng lại từ đầu.
#
#   scripts/core-libs.sh name           tên gói ứng với thư viện của commit này
#   scripts/core-libs.sh pack <file>    dựng rồi đóng gói. CHỈ chạy trên bản clone bỏ đi: nó thay code module bằng file rỗng
#   scripts/core-libs.sh fetch          tải gói về `target/` (hook SessionStart gọi). Hỏng ở đâu thì thôi, cargo dựng như thường
#
# Gói nằm ở release `core-libs` của repo (không phải bản phát hành), do `.github/workflows/core-libs.yml` ghi. Lý do, số đo: docs/DECISIONS.md.
set -euo pipefail
cd "$(dirname "$0")/.."

RELEASE=core-libs
toolchain=$(sed -n 's/^channel *= *"\(.*\)"/\1/p' rust-toolchain.toml)

name() {
  # Mọi thư viện ngoài repo kèm phiên bản và tính năng bật, cấu hình dựng, và chính file này: đổi thứ nào cũng là gói khác.
  local libraries
  # `--color never`: CI đặt `CARGO_TERM_COLOR=always`, mã màu lọt vào đây thì CI và máy phiên đặt hai tên khác nhau.
  libraries=$(cargo tree --color never --workspace --locked -e normal,build,dev --prefix none -f '{p} {f}' | sed 's/ (\*)$//' |
    grep -v " ($PWD" | sort -u)
  local key
  key=$({ echo "$libraries"; cat .cargo/config.toml scripts/core-libs.sh; } | sha256sum | cut -c1-12)
  echo "core-libs-$toolchain-$key.tar.gz"
}

optimize() {
  local config="${CARGO_HOME:-$HOME/.cargo}/config.toml"
  if ! grep -qsF '[profile.dev.package."*"]' "$config"; then
    printf '[profile.dev.package."*"]\nopt-level = 1\n' >>"$config"
  fi
}

pack() {
  local out=$1 manifest crate packer=gzip
  [ -e target ] && { echo "error: target/ đã có: pack chỉ chạy trên bản clone mới" >&2; exit 1; }
  optimize
  # Tính năng của thư viện chỉ do các `Cargo.toml` quyết: code module rỗng vẫn ra đúng thư viện đó, mà khỏi dựng module.
  for manifest in modules/*/Cargo.toml modules-common/Cargo.toml server/Cargo.toml; do
    crate=$(dirname "$manifest")
    find "$crate" -name '*.rs' -print0 | while IFS= read -r -d '' file; do echo 'fn main() {}' >"$file"; done
  done
  export CARGO_INCREMENTAL=0
  cargo test --workspace --no-run --locked
  # Clippy và `cargo check` dùng chung bản này của thư viện.
  cargo check --workspace --all-targets --locked
  # `cargo autoxide check` (`cargo check --lib -p <module>`): không kéo `[dev-dependencies]` nên core có ít tính năng hơn.
  # Ba lệnh này đổi thì sửa `COMMANDS` của `scripts/same-features.py`.
  cargo check --workspace --exclude server --lib --locked
  local skip=(--exclude=debug/incremental --exclude=debug/examples)
  for manifest in modules/*/Cargo.toml modules-common/Cargo.toml server/Cargo.toml; do
    crate=$(sed -n 's/^name *= *"\(.*\)"/\1/p' "$manifest" | head -1)
    skip+=("--exclude=debug/build/$crate" "--exclude=debug/.fingerprint/$crate-*")
  done
  if command -v pigz >/dev/null; then packer=pigz; fi
  tar -C target "${skip[@]}" -c debug | $packer >"$out"
}

fetch() {
  if [ -e target/debug ]; then echo "core-libs: target/ đã có, không tải"; return 0; fi
  local repo assets asset wanted size free
  repo=$(git remote get-url origin | sed -E 's#(\.git)?/*$##; s#.*[/:]([^/]+/[^/]+)$#\1#')
  # Đúng tên thì lấy; không thì gói mới nhất cùng toolchain: thư viện nào khác thì cargo tự dựng lại.
  assets=$(gh api "repos/$repo/releases/tags/$RELEASE" \
    --jq ".assets[] | select(.name | startswith(\"core-libs-$toolchain-\")) | \"\(.created_at) \(.id) \(.size) \(.name)\"" |
    sort) || return 1
  [ -n "$assets" ] || { echo "core-libs: chưa có gói cho Rust $toolchain"; return 1; }
  asset=$(tail -n 1 <<<"$assets")
  # Có nhiều gói (`main` và nhánh nâng core) mới phải tính tên của commit này: `cargo tree` tải mã nguồn thư viện, lâu hơn.
  if [ "$(wc -l <<<"$assets")" -gt 1 ]; then
    wanted=$(name)
    asset=$(awk -v wanted="$wanted" '$4 == wanted { found = $0 } END { print found }' <<<"$assets")
    [ -n "$asset" ] || asset=$(tail -n 1 <<<"$assets")
  fi
  read -r _ asset size _ <<<"$asset"
  # Giải nén ra gấp khoảng năm lần, và còn phải chừa chỗ để dựng.
  free=$(df -Pk . | awk 'NR == 2 {print $4 * 1024}')
  if [ "$free" -lt $((size * 5 + 10000000000)) ]; then echo "core-libs: thiếu đĩa, không tải"; return 1; fi
  rm -rf target/.core-libs
  mkdir -p target/.core-libs
  # Giải nén ở chỗ tạm rồi mới đổi tên: đứt giữa chừng thì không để lại `target/debug` dở.
  if ! gh api -H 'Accept: application/octet-stream' "repos/$repo/releases/assets/$asset" | tar -xz -C target/.core-libs; then
    rm -rf target/.core-libs
    return 1
  fi
  mv -T -n target/.core-libs/debug target/debug
  rmdir target/.core-libs
  optimize
  echo "core-libs: đã có thư viện dựng sẵn"
}

case "${1:-}" in
  name) name ;;
  pack) pack "$(realpath -m "${2:?thiếu tên file}")" ;;
  fetch) fetch || echo "core-libs: không dùng được gói, cargo sẽ dựng từ đầu" ;;
  *) sed -n '2,8p' "$0" >&2; exit 2 ;;
esac
