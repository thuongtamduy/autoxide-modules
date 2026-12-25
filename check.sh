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
# cho nhiều job chạy song song (.github/workflows/ci.yml), lệnh của từng bước chỉ ghi ở file này.
# CHECK_EXCLUDE="engage menus" bỏ các crate đó (CI chia test PostgreSQL làm hai nửa). Dùng `--exclude` chứ không `-p`:
# `server` phụ thuộc mọi module, còn nó trong phạm vi thì feature hợp nhất như cả workspace, không phải dựng lại.
set -euo pipefail
cd "$(dirname "$0")"

if [ -n "${CHECK_PACKAGE:-}" ]; then
  SCOPE=(-p "$CHECK_PACKAGE")
else
  SCOPE=(--workspace)
  for package in ${CHECK_EXCLUDE:-}; do SCOPE+=(--exclude "$package"); done
fi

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
  env -u TEST_DATABASE_URL cargo test "${SCOPE[@]}"
fi
if want postgres; then
  if [ -n "${POSTGRES_URL:-}" ]; then
    echo "== tests on PostgreSQL"
    # Every test creates a database of its own: keep the number of tests running at once below the
    # connection limit of the server.
    TEST_DATABASE_URL="$POSTGRES_URL" cargo test "${SCOPE[@]}" -- --test-threads="${POSTGRES_TEST_THREADS:-4}"
  else
    echo "== tests on PostgreSQL: skipped (set POSTGRES_URL to run them)"
  fi
fi
if [ -n "${CHECK_STEPS:-}${CHECK_EXCLUDE:-}" ]; then echo "checks passed: $STEPS${CHECK_EXCLUDE:+ (without $CHECK_EXCLUDE)}"; else echo "all checks passed"; fi
