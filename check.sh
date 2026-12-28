#!/usr/bin/env bash
# Gate của repo: định dạng, luật của core (`cargo autoxide check`), lint, build, rồi mọi test trên SQLite và — khi
# có PostgreSQL — trên PostgreSQL. Xanh = xong (CLAUDE.md, mục Gate). CI chạy đúng file này.
#
#   ./check.sh                                         SQLite only
#   POSTGRES_URL=postgres://user:password@host:5432/postgres ./check.sh
#                                                      SQLite, then PostgreSQL (the user must be
#                                                      allowed to CREATE DATABASE)
#
# REQUIRE_AUTOXIDE_CHECK=1 makes a missing `cargo autoxide` command an error instead of a skipped step (CI sets it).
#
# Chỉ lint + test một crate (khi sửa một module): CHECK_PACKAGE=content ./check.sh
#
# Chỉ chạy một phần: CHECK_STEPS="format rules lint build sqlite postgres" (bỏ trống = tất cả). CI chia các bước này
# cho nhiều job chạy song song (.github/workflows/ci.yml), lệnh của từng bước chỉ ghi ở file này. CI dùng thêm:
#   CHECK_PACKAGES="orders server"  nhiều crate thay vì cả workspace
#   CHECK_TEST_RUNNER=nextest       test bằng cargo-nextest (mỗi test một tiến trình, nhiều file test chạy cùng lúc) thay
#                                   cho `cargo test`; doc test vẫn do `cargo test --doc` chạy khi phạm vi có `server`
#   CHECK_PARTITION=slice:1/2       (cần nextest) chỉ chạy một lát test, để chia một crate lớn cho nhiều máy
set -euo pipefail
cd "$(dirname "$0")"

PACKAGES=${CHECK_PACKAGES:-${CHECK_PACKAGE:-}}
if [ -n "$PACKAGES" ]; then
  SCOPE=()
  for package in $PACKAGES; do SCOPE+=(-p "$package"); done
else
  SCOPE=(--workspace)
fi

RUNNER=${CHECK_TEST_RUNNER:-cargo}
case "$RUNNER" in
  cargo | nextest) ;;
  *) echo "error: CHECK_TEST_RUNNER: cargo or nextest, not \`$RUNNER\`" >&2; exit 1 ;;
esac
# Lát mà chạy bằng `cargo test` thì mỗi máy chạy trọn bộ mà tưởng đã chia.
if [ -n "${CHECK_PARTITION:-}" ] && [ "$RUNNER" != nextest ]; then
  echo "error: CHECK_PARTITION needs CHECK_TEST_RUNNER=nextest" >&2
  exit 1
fi

# run_tests [số test chạy cùng lúc]
run_tests() {
  if [ "$RUNNER" = cargo ]; then
    cargo test "${SCOPE[@]}" ${1:+-- --test-threads="$1"}
    return
  fi
  cargo nextest run "${SCOPE[@]}" ${CHECK_PARTITION:+--partition "$CHECK_PARTITION"} ${1:+--test-threads "$1"}
  # nextest không chạy doc test. Chỉ phạm vi có `server` chạy (mọi module đã được dựng thường cho nó), một lần cả repo.
  case " ${PACKAGES:-server} " in
    *" server "*) cargo test --workspace --doc ;;
  esac
}

ALL_STEPS="format rules lint build sqlite postgres"
STEPS=${CHECK_STEPS:-$ALL_STEPS}
# A misspelled step must not turn into a run that checks nothing and passes.
for step in $STEPS; do
  case " $ALL_STEPS " in
    *" $step "*) ;;
    *) echo "error: CHECK_STEPS: unknown step \`$step\` (steps: $ALL_STEPS)" >&2; exit 1 ;;
  esac
done
want() { case " $STEPS " in *" $1 "*) return 0 ;; *) return 1 ;; esac; }
# Asked for by name, PostgreSQL must run: only the full run may skip it when there is no server.
if [ -n "${CHECK_STEPS:-}" ] && want postgres && [ -z "${POSTGRES_URL:-}" ]; then
  echo "error: CHECK_STEPS asks for \`postgres\` but POSTGRES_URL is not set" >&2
  exit 1
fi

if want format; then
  echo "== format"
  cargo fmt --all --check
fi
if want rules; then
  echo "== rules of the core"
  if command -v cargo-autoxide >/dev/null 2>&1; then
    cargo autoxide check modules
  elif [ -n "${REQUIRE_AUTOXIDE_CHECK:-}" ]; then
    # CI sets this variable (.github/workflows/ci.yml): it installs the command first and must not skip the rules.
    echo "error: \`cargo autoxide\` is not installed, so the rules of the core cannot run" >&2
    exit 1
  else
    echo "skipped: install the \`cargo autoxide\` command to run them (README.md, \"Next\")"
  fi
fi
if want lint; then
  echo "== lints"
  # Lệnh `-p <module>` phải dùng lại được thư viện của cả workspace (chỉ đọc kế hoạch của cargo, vài giây).
  scripts/same-features.py
  cargo clippy "${SCOPE[@]}" --all-targets -- -D warnings
fi
if want build; then
  echo "== build"
  # The server as `cargo run` builds it. Tests compile the core with the features of the test kit, a
  # server must not: this is a second build of the core, done here once so that `cargo run` starts at once.
  cargo build --workspace
fi
if want sqlite; then
  echo "== tests on SQLite"
  (unset TEST_DATABASE_URL; run_tests)
fi
if want postgres; then
  if [ -n "${POSTGRES_URL:-}" ]; then
    echo "== tests on PostgreSQL"
    # Every test creates a database of its own: keep the number of tests running at once below the
    # connection limit of the server.
    (export TEST_DATABASE_URL="$POSTGRES_URL"; run_tests "${POSTGRES_TEST_THREADS:-4}")
  else
    echo "== tests on PostgreSQL: skipped (set POSTGRES_URL to run them)"
  fi
fi
if [ -n "${CHECK_STEPS:-}${CHECK_PACKAGES:-}" ]; then
  echo "checks passed: $STEPS${CHECK_PACKAGES:+ (only $CHECK_PACKAGES)}${CHECK_PARTITION:+ ($CHECK_PARTITION)}"
else
  echo "all checks passed"
fi
