#!/usr/bin/env bash
# In ra mốc core đang ghim, dạng cờ của `cargo install --git …`: `--tag vX.Y.Z` hay `--rev <commit>`.
# Nguồn duy nhất là dòng `autoxide = …` trong `[workspace.dependencies]` của Cargo.toml (CI và scripts đọc từ đây).
set -euo pipefail
cd "$(dirname "$0")/.."
line=$(grep -E '^autoxide = \{' Cargo.toml)
if [[ $line =~ tag\ =\ \"([^\"]+)\" ]]; then
  echo "--tag ${BASH_REMATCH[1]}"
elif [[ $line =~ rev\ =\ \"([^\"]+)\" ]]; then
  echo "--rev ${BASH_REMATCH[1]}"
else
  echo "error: Cargo.toml: dòng \`autoxide = …\` không có tag hay rev" >&2
  exit 1
fi
