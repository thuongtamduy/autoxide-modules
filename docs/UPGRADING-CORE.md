# Nâng core

Mỗi bản core mới (hay mốc commit mới) là **một việc riêng**, một phiên, không gộp với việc tính năng. Core ở `0.x` không
giữ tương thích (`docs/COMPATIBILITY.md` của core): bản nào cũng có thể đổi API Rust, migration chưa phát hành, tên cấu
hình — ghi chú nâng cấp nằm trong `CHANGELOG.md` của core.

## Vì sao nâng được

- Core ghim **một chỗ**: các dòng `autoxide`, `autoxide-…` (kernel, bộ đồ thử, và những module của core mà module ở đây dùng `api`, hay test của `server` cần) trong `[workspace.dependencies]` của
  `Cargo.toml`, cùng một mốc. CI đọc mốc từ đó (`scripts/core-ref.sh`).
- Module chỉ dùng **API ổn định** của core (`xtask/stable-surface.txt`, `docs/COMPATIBILITY.md` mục "Rust API for
  modules"), không dùng `autoxide_kernel::unstable::…` (ngoại lệ ghi ở `docs/DECISIONS.md`).
- `cargo autoxide check` đúng mốc mới chỉ ra chỗ vi phạm luật mới của core, kèm cách sửa.

## Các bước

Để có thư viện dựng sẵn của mốc mới, trước khi bắt tay vào: chạy workflow `core-libs` với mốc đó (chừng 20 phút):
`gh api -X POST repos/<chủ>/<repo>/actions/workflows/core-libs.yml/dispatches -f ref=main -f "inputs[tag]=v0.2.0"`.
Mốc mới bỏ một feature hay một crate mà `main` còn khai thì workflow này hỏng: bỏ qua, gói sẽ có khi push nhánh `claude/core-*`. Đổi mốc xong (bước 1) thì `rm -rf target && scripts/core-libs.sh fetch`. Push nhánh `claude/core-*` đổi `Cargo.lock` cũng tự
dựng gói.

1. **Đổi mốc** (phần máy móc, giống nhau mọi phiên):

   ```bash
   scripts/upgrade-core.sh v0.2.0          # hay một commit đầy đủ của core
   ```

   Script đổi mọi dòng `autoxide*`, lấy `Cargo.lock` của core ở mốc mới rồi `cargo update --workspace`, cài
   `cargo autoxide` đúng mốc, chép `CHANGELOG.md` của core vào `target/core-upgrade/` và in vị trí các mục cần đọc.
   Mốc mới bỏ một feature mà `modules/*/Cargo.toml` còn bật thì `cargo update` trong script báo lỗi: đọc mục Breaking trước, gỡ feature đó rồi chạy lại script.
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

## Việc riêng của từng mốc

Điều người vận hành và người viết bộ nối phải biết khi lên mốc đó, ngoài ghi chú của core.

### v0.9.1

- **Trước khi nâng, khách có gói liệt kê module** (`modules` khác `["*"]`): thêm module gửi SMS, đẩy web, đẩy di động vào gói (`PATCH /api/v1/kernel/plans/{plan}`; `modules` thay cả danh sách). Thiếu thì sau khi nâng, xác nhận số điện thoại trả `503 auth.sms_unavailable`, còn thông báo qua kênh đó bị bỏ, sửa gói xong cũng không gửi lại.
- **Bộ nối gọi `NewFile::uploaded_by`:** chỉ nêu người có tài khoản ở khách đó, trong test cũng vậy (`422 files.uploader_unknown`). Không module nào ở repo này nêu người gửi.
- **Giữ chứng cứ và có bộ quét virus:** quét lại một lần ở từng khách (`POST /api/v1/files/scan`), lúc vắng. Gộp khách mà hai bên biết khác nhau về một file thì file đóng chờ quét lại (`409 files.scan_pending`, khoảng một giờ): ảnh của bài, sản phẩm, nhãn vận đơn có thể thiếu trong lúc đó.

### v0.9.0

- **Trước đêm đầu tiên:** `docs/DECISIONS.md`, mục "Vận hành": job dọn dữ liệu của người đã mất tài khoản nay chạy qua mọi module. Từng tách khách thuê thì đọc cả phần nói về khách cũ: đừng xoá hẳn nó.
- **Địa chỉ nhận tin của hãng vận chuyển phải dán lại** (`GET /shipping/carriers`): đường dẫn giữ nguyên nhưng phần mã cuối khác. Hãng gửi tới địa chỉ cũ nhận `404`.
- **Bộ nối tới hãng, cổng thanh toán** (module ngoài repo này) phải sửa cùng lúc:
  - `orders`: bỏ `plug_payments`, `plug_shipping`, `plug_discounts`; đưa phần của mình bằng `context.contribute::<dyn Payments>`, `context.provide::<dyn ShippingRates>` (khai `provides` trong `manifest`), `context.provide::<dyn Discounts>`. Bộ nối không tự hỏi gói của khách nữa.
  - `shipping`: bỏ `plug_carrier`, `read_webhook`, `CarrierMessage`; đăng ký TRƯỚC `shipping`, `context.contribute::<dyn Carrier>`, khai `webhook()`, và tách việc nhận tin thành `check_message` (chỉ kiểm chữ ký) và `read_message` (chỉ đọc thân).
- Trả lời cho hãng đổi mã: chữ ký sai `401` (trước `403`), địa chỉ lạ `404 inbound.webhook_unknown`, khách chỉ đọc hay tạm nghỉ `403` (trước `503`).

## Kiểm migration hằng ngày

- `server/tests/cli.rs` chạy `migrate up` → `migrate down content` → `migrate up` trên cả hai database: migration của
  module phải lùi được và chạy lại được.
- Trước khi phát hành một bản có migration mới: `scripts/upgrade-check.sh <bản phát hành trước>`.
- Migration có bước dữ liệu: test bằng `TestDatabase::run_upgrade(module, các migration đã có, ghi dữ liệu cũ, kiểm)` —
  nâng, lùi, nâng lại trên dữ liệu theo schema cũ, cả hai database (mẫu: `content/src/search_tests.rs`).
