# Nâng core

Mỗi bản core mới (hay mốc commit mới) là **một việc riêng**, một phiên, không gộp với việc tính năng. Core ở `0.x` không
giữ tương thích (`docs/COMPATIBILITY.md` của core): bản nào cũng có thể đổi API Rust, migration chưa phát hành, tên cấu
hình — ghi chú nâng cấp nằm trong `CHANGELOG.md` của core.

## Vì sao nâng được

- Core ghim **một chỗ**: sáu dòng `autoxide`, `autoxide-kernel`, `autoxide-testkit`, `autoxide-notifications`, `autoxide-files`, `autoxide-address` (module
  `files`, `address`… của core, các module ở đây dùng `api` của chúng) trong `[workspace.dependencies]` của
  `Cargo.toml`, cùng một mốc. CI đọc mốc từ đó (`scripts/core-ref.sh`).
- Module chỉ dùng **API ổn định** của core (`xtask/stable-surface.txt`, `docs/COMPATIBILITY.md` mục "Rust API for
  modules"), không dùng `autoxide_kernel::unstable::…` (ngoại lệ ghi ở `docs/DECISIONS.md`). `autoxide_address::api` mà `customers` dùng
  chưa thuộc phần ổn định (`docs/CORE-REQUESTS.md`): bản core mới thì xem lại `modules/customers/src/addresses.rs`.
- `cargo autoxide check` đúng mốc mới chỉ ra chỗ vi phạm luật mới của core, kèm cách sửa.

## Các bước

Để có thư viện dựng sẵn của mốc mới, trước khi bắt tay vào: chạy workflow `core-libs` với mốc đó (chừng 20 phút):
`gh api -X POST repos/<chủ>/<repo>/actions/workflows/core-libs.yml/dispatches -f ref=main -f "inputs[tag]=v0.2.0"`.
Đổi mốc xong (bước 1) thì `rm -rf target && scripts/core-libs.sh fetch`. Push nhánh `claude/core-*` đổi `Cargo.lock` cũng tự
dựng gói.

1. **Đổi mốc** (phần máy móc, giống nhau mọi phiên):

   ```bash
   scripts/upgrade-core.sh v0.2.0          # hay một commit đầy đủ của core
   ```

   Script đổi sáu dòng `autoxide*`, lấy `Cargo.lock` của core ở mốc mới rồi `cargo update --workspace`, cài
   `cargo autoxide` đúng mốc, chép `CHANGELOG.md` của core vào `target/core-upgrade/` và in vị trí các mục cần đọc.
2. **Đọc ghi chú:** mọi mục `### Upgrade notes` và `### Breaking (Rust)` của **mọi bản** từ sau mốc cũ tới mốc mới
   (không chỉ bản mới nhất). Ghi lại những điều chạm module này.
3. **Luật của core:** `cargo autoxide check modules` — sửa từng vi phạm theo "how to fix".
4. **Sửa code** theo ghi chú: `cargo clippy --workspace --all-targets` tới khi sạch (không chạy `cargo check` hay
   `cargo build` trước: clippy làm cả việc đó); đổi tên cấu hình / API theo
   changelog; cập nhật `.env.example` nếu core đổi cấu hình.
   Rồi chạy `scripts/same-features.py`: nó nêu thư viện nào (cả core) bị dựng lại khi đổi giữa `-p <module>` và cả
   workspace, và cách sửa.
5. **Test cả hai database:** `POSTGRES_URL=postgres://…/postgres ./check.sh`.
6. **Nâng database đã có dữ liệu ở mốc cũ:** `POSTGRES_URL=… scripts/upgrade-check.sh <commit cuối dùng mốc cũ>` — dựng
   chương trình ở commit cũ, tạo database (SQLite và PostgreSQL), rồi `migrate up` bằng chương trình mới và kiểm không
   còn migration chờ.
7. **Ghi lại:** sửa mốc nêu trong comment của `Cargo.toml` và trong `docs/DECISIONS.md`; điều gì đổi cách làm thì ghi `docs/DECISIONS.md`;
   yêu cầu lên core đã được core làm thì xoá khỏi `docs/CORE-REQUESTS.md` và bỏ phần tạm trong module.
8. Commit một lần ("Nâng core lên …"), CI xanh.

## Kiểm migration hằng ngày

- `server/tests/cli.rs` chạy `migrate up` → `migrate down content` → `migrate up` trên cả hai database: migration của
  module phải lùi được và chạy lại được.
- Trước khi phát hành một bản có migration mới: `scripts/upgrade-check.sh <bản phát hành trước>`.
- Migration có bước dữ liệu: test bằng `TestDatabase::run_upgrade(module, các migration đã có, ghi dữ liệu cũ, kiểm)` —
  nâng, lùi, nâng lại trên dữ liệu theo schema cũ, cả hai database (mẫu: `content/src/search_tests.rs`).
