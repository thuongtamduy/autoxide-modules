# CLAUDE.md

Luật cho AI agent trong repo này (nội bộ, tiếng Việt), nạp vào mọi lượt — chỉ giữ LUẬT và CON TRỎ. `AGENTS.md` là bản
tiếng Anh ngắn cho agent của công cụ khác; hai file không mâu thuẫn (luật mới ghi ở đây, chép tóm tắt sang `AGENTS.md`).

## Dự án

**Module nghiệp vụ** xây trên core Autoxide (`thuongtamduy/autoxide`) và chương trình chạy (`server/`) ghép core + module. Repo
này công khai hay sắp công khai: viết như người lạ sẽ đọc; lộ trình, danh sách việc và lỗi bảo mật chưa sửa KHÔNG ghi ở đây, ở mọi nhánh.
Giấy phép PolyForm Shield 1.0.0 (`LICENSE.md`, `NOTICE`), khác core. Làm gì tiếp → việc phiên điều phối giao.
Mỗi module phủ gì → [`docs/MODULES.md`](docs/MODULES.md).
Đã chốt gì → [`docs/DECISIONS.md`](docs/DECISIONS.md) (theo chủ đề, chỉ điều đang áp dụng; mục "(chủ dự án)" không
tự đổi). Cần core thêm gì → [`docs/CORE-REQUESTS.md`](docs/CORE-REQUESTS.md). Cách viết module → `docs/MODULE_GUIDE.md`
của core (đúng mốc đang ghim).

## Luật số một: chạy được trên CẢ SQLite và Postgres

Áp cho mọi thứ chạm database (migration, record, query, transaction, index, test).

- Chỉ chạy trên một database là **chưa xong**. Không dùng kiểu, hàm, cú pháp chỉ một bên có.
- Test mới chạy trên cả hai; không bỏ qua test cho một database.
- Không thấy cách chạy trên cả hai thì đổi thiết kế; muốn bỏ yêu cầu cho một trường hợp thì hỏi chủ dự án.

## Luật số hai: tuân thủ pháp luật Việt Nam

Áp cho thương mại điện tử, dữ liệu cá nhân, an ninh mạng, nội dung đăng tải, thuế, hoá đơn, thanh toán, sở hữu trí tuệ.

- Tính năng tuân thủ ghi căn cứ (văn bản, điều, ngày hiệu lực) trong `docs/DECISIONS.md`, nhãn "do AI rà <ngày>" kèm
  nguồn đã đọc (ưu tiên văn bản gốc: Công báo, vbpl.vn, chinhphu.vn; xem văn bản sửa đổi / thay thế).
- Quy định hay đổi (biểu thuế, thời hạn, mẫu hồ sơ) là dữ liệu có ngày hiệu lực, không viết cứng.
- **Không tự giữ tiền người mua:** thanh toán qua đối tác có giấy phép.
- Agent tự quyết theo luật hiện hành, không chờ người có chuyên môn pháp lý; không làm tính năng giúp né luật.

## Chia module và ranh giới với core (chủ dự án)

- **Chia theo phân hệ nghiệp vụ, không theo giao diện.** Giao diện (web, mobile web, trang quản trị) là repo riêng,
  gọi chung một API; mỗi module phục vụ cả endpoint quản trị lẫn endpoint công khai.
- Phải ghi chung một transaction → cùng module; chỉ tham chiếu bằng ID → tách module.
- **Không sửa core.** Màn core đã có (tổ chức, người dùng & quyền, đăng nhập, hộp việc / thông báo, file, API key,
  webhook, nền tảng, dữ liệu cá nhân) không làm module mới — giao diện gọi thẳng API core.
- **Yêu cầu lên core:** khả năng đủ cả ba — (1) không chứa khái niệm của một ngành, (2) từ hai module trở lên sẽ cần
  hoặc rõ ràng chung, (3) hợp hướng core (cắm module dễ, chạy SQLite + Postgres) — thì KHÔNG viết trong module: ghi
  `docs/CORE-REQUESTS.md` theo mẫu, báo phiên điều phối bằng `send_message`, làm tiếp phần khác, không ngồi chờ.
  Thiếu một trong ba thì viết trong module.
- **Crate dùng chung `modules-common/`** (không phải module): chỉ nhận thứ từ hai module trở lên cần với CÙNG luật (slug, bỏ
  dấu, khai ngôn ngữ, phạm vi theo nút), dựa trên phần ổn định của kernel. Có sẵn ở đó thì dùng, không chép. Không cho vào:
  bảng, route, permission, event, migration, khái niệm của một ngành, mã lỗi / câu gửi client; không phụ thuộc module
  nào. Trông giống mà khác luật thì để nguyên ở module (`docs/DECISIONS.md`, mục "Crate dùng chung").
- **Phép tính tiền ở `modules-money/`:** làm tròn, chia, thuế, giảm giá, quy đổi, giá theo đơn vị đều gọi thư viện này, không tự viết ở module (`docs/MONEY.md`).

## Luật của core áp cho module

Nguyên văn và lý do ở `CLAUDE.md` của core; tóm lại:

- **Kiến trúc:** module sở hữu bảng `<module>_…`, không đọc / ghi / join bảng module khác, không foreign key xuyên
  module (chỉ giữ ID, kể cả user). Gọi module khác qua trait trong `api` (`provide` / `require`). Việc phụ qua event
  ghi cùng transaction (`Outbox::record`). Logic ở service; handler chỉ lấy vào → kiểm permission → gọi service → trả
  envelope. Mọi route có `#[endpoint]` + `routes![…]`, dưới `/api/v1/<module>`. Kiểm quyền bằng permission
  `<module>.<việc>`, không tên role. REST và MCP dùng chung service. Crate module chỉ mở `pub mod api` và `pub fn module`.
- **Mỗi module bắt buộc có MCP (chủ dự án, 29/12/2026; luật chung của core):** việc nào làm được qua REST thì có tool cùng quyền, cùng service. AI (bộ quét nội dung), thông báo, nhập / xuất file, tìm kiếm chung,
  số liệu tổng quan làm khi có nhu cầu, không làm thì khỏi ghi lý do. Cách làm từng thứ: `docs/DECISIONS.md`, "MCP bắt buộc, năm thứ còn lại tuỳ chọn".
- **Dữ liệu:** ID UUIDv7 sinh trong ứng dụng; tiền là số nguyên đơn vị nhỏ nhất + mã tiền tệ; thời gian UTC. Bảng cấp
  khách có `tenant_id`, truy vấn qua `tenant.db()`. Đọc `read()`, dữ liệu dẫn tới ghi đọc `read_latest()` hay trong
  transaction; transaction ngắn, không gọi mạng. Migration qua `autoxide_kernel::migration`, có `down`; đã phát hành
  thì không sửa. Truy vấn qua `autoxide_kernel::db` (`#[derive(Record)]`), không khai `sea-orm` / `sea-query`.
- **Code:** cấm `unsafe`; không `unwrap` / `expect` / `panic!` ngoài test. File `.rs` trên 800 dòng thì tách. Một kiểu
  lỗi `autoxide_kernel::error::Error`, `code` có tiền tố `<module>.`, là i18n key — bản tiếng Việt ở `locales/vi.json`,
  mô tả ở `ERRORS.md` của module. Mọi danh sách là `Page<T>` keyset, có index khớp, không `OFFSET`. Log `tracing`,
  không log secret / thân request. Cấu hình khai bằng `Setting`, tiền tố `APP_<MODULE>_` (không dùng `AUTOXIDE_`).
- **Ngôn ngữ:** tên trong code, OpenAPI, `///` trên handler và kiểu `Schema` / `Params`: **tiếng Anh**
  (server từ chối tài liệu OpenAPI không phải tiếng Anh). Comment `//`, tên test, tài liệu nội bộ: tiếng Việt;
  chỗ Rust khác thói quen TypeScript (ownership, mượn, trait, `async`) thì comment giải thích VÌ SAO.
- **Không đoán API thư viện / kernel:** tra mã nguồn core đúng mốc ghim (`~/.cargo/git/checkouts/autoxide-*/<rev>/`)
  hay module mẫu `modules/notes` của core, để `cargo clippy -p <crate> --all-targets` xác nhận.

## Gate — định nghĩa "xong"

- `./check.sh` xanh (định dạng, `cargo autoxide check modules`, clippy `-D warnings`, build, test SQLite). CI chạy đúng file này, thêm
  PostgreSQL; commit cuối phải xanh trên CI.
- CI chạy tay ở nhánh chỉ test crate bị đụng và crate dùng nó; `full=true` thì chạy đủ, `main` luôn đủ, trừ khi một lượt đủ đã xanh trên đúng tree đó
  (`docs/DECISIONS.md`, "CI chia shard").
- Gate đỏ thì sửa code — không nới gate, không tắt lint, không bỏ qua test.
- Code mới có test; test chạm database dùng `TestDatabase::run`, test REST / MCP dùng `TestApp::builder`. Thứ ghi
  đồng thời (slug duy nhất, `If-Match`, tồn kho, số chứng từ) có test đồng thời. Mỗi module có test cách ly khách
  (`leak_check`) và test bảng đúng luật (`schema_ownership_violations`, `schema_tenancy_violations`).
- **Test PostgreSQL chỉ chạy trên CI** (chủ dự án, 29/12/2026). Trên máy chỉ chạy SQLite, phần vừa sửa: `CHECK_PACKAGE=<crate> ./check.sh`.
  Postgres trên máy chỉ khi gỡ lỗi chỉ Postgres có (`POSTGRES_URL=postgres://…/postgres`).
- Lệnh cargo gõ tay luôn kèm `--all-targets` (cả code test). Sắp chạy clippy (hay `./check.sh`) thì không chạy
  `cargo check` trước: clippy làm cả việc đó, chạy cả hai là trả tiền hai lần.
- **Kiểm độc lập** bắt buộc với thay đổi chạm bảo mật / phân quyền, nội dung người dùng đưa vào rồi hiển thị (lọc
  HTML, link), tiền, thuế, chứng từ, dữ liệu cá nhân, cách ly dữ liệu giữa khách, hay migration xoá dữ liệu; việc khác
  thì không cần (`docs/DECISIONS.md`, "Nhịp làm"). Trước khi push, một agent
  khác (effort cao) chỉ đọc diff và hợp đồng, không đọc kết luận của người viết. Lặp tới khi một lượt không còn lỗi chặn / cao (chủ dự án, 29/12/2026), rồi
  dừng; lỗi vừa / thấp còn lại KHÔNG ghi vào repo, liệt kê trong báo cáo.

## Phát triển nhanh (chủ dự án)

- Core ghim một mốc ở một chỗ (các dòng `autoxide*` trong `Cargo.toml`, cùng một tag); không đụng core. Nâng core là một việc riêng,
  làm theo [`docs/UPGRADING-CORE.md`](docs/UPGRADING-CORE.md) (`scripts/upgrade-core.sh`, `scripts/upgrade-check.sh`).
- **Chỉ dùng API ổn định của core** (`xtask/stable-surface.txt` và `docs/COMPATIBILITY.md` của core). Không dùng
  `autoxide_kernel::unstable::…` trừ khi bắt buộc — khi đó ghi lý do vào `docs/DECISIONS.md` và gửi yêu cầu đưa nó
  thành ổn định qua `docs/CORE-REQUESTS.md`.
- Migration của module phải lùi được (`down`) và nâng được từ database của bản trước (test `server/tests/cli.rs`,
  `scripts/upgrade-check.sh <commit cũ>`).
- Việc nhỏ 1–3 mục mỗi phiên; 3–5 phiên song song khi không chung file (phiên điều phối chia
  việc). Số migration được chia trước để phiên song song không trùng.
- Nhánh (chủ dự án, 22/12/2026): việc của một module làm trên nhánh `claude/<module>`; mọi phiên của module đó chỉ
  push vào nhánh này (trước khi push: `git fetch origin claude/<module> && git merge --no-edit FETCH_HEAD`, test phần
  mình xanh trên SQLite). Xong cả module mới merge vào `main` một lần, sau khi CI đủ (`full=true`) xanh trên hai database.
  Hotfix: nhánh `claude/hotfix-<tên>` từ `main`. Không mở PR, không force-push, không tag, không phát hành khi chưa được
  giao. Chi tiết: `docs/DECISIONS.md`, mục Cách làm.

## Không bao giờ

- Secret vào git (chỉ `.env.example`, không `.env`). Thông tin cá nhân thật trong code, test, tài liệu (dữ liệu mẫu
  dùng `example.com`). Tên model AI trong commit, PR, comment code. Mã quyết định (`D-…`) trong code / tài liệu.

## Báo cáo

Chủ dự án mới học Rust: báo cáo tiếng Việt, lời thường — kết quả và việc họ cần làm, không giả định họ đọc được diff.
