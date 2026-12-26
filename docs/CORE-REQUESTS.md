# Yêu cầu lên core

Khả năng dùng chung mà module cần nhưng không viết trong module (luật ở `CLAUDE.md`, mục "Chia module và ranh giới với
core"). Đủ cả ba điều kiện mới ghi vào đây: (1) không chứa khái niệm của một ngành; (2) từ hai module trở lên sẽ cần,
hoặc rõ ràng chung; (3) hợp hướng core — cắm module dễ, chạy SQLite + Postgres.

Ghi xong thì báo phiên điều phối bằng `send_message` và làm tiếp phần khác. Core làm xong, nâng mốc ghim rồi thì xoá mục
(git giữ lịch sử).

Ứng viên đã thấy, chỉ ghi khi một việc thật sự cần: tìm kiếm toàn văn, đánh số chứng từ theo mẫu, thẻ / phân loại dùng
chung, bình luận. ("Lịch đăng bài" đã xét ở C10: làm trong `content`, xem `DECISIONS.md`.)

## Mẫu

```markdown

### <Tên khả năng>

- **Cần gì:** <hành vi cụ thể, API mong muốn ở mức trait / endpoint>
- **Vì sao chung:** <vì sao không thuộc một ngành; đủ ba điều kiện thế nào>
- **Module dùng:** <module đang cần> (ngay), <module sẽ cần> (sau)
- **Tạm thời trong module:** <làm gì trong lúc chờ, hay hoãn tính năng nào>
- **Ngày ghi / báo điều phối:** <dd/mm/yyyy>
```

## Đang chờ

### Danh mục tỉnh, xã và kiểm địa chỉ trong phần ổn định

- **Cần gì:** đưa `autoxide_address::api` (`AdministrativeUnits`, `Address`, `AddressInput`) vào `xtask/stable-surface.txt`. Kèm theo: đồ giả cho test dùng được mà không bật feature `testing` của crate (bật ở một
  module thì mọi lệnh `-p <module khác>` phải dựng lại core), vd đặt trong `autoxide-testkit`.
- **Vì sao chung:** khách, đơn hàng, kho, chi nhánh đều cần địa chỉ đúng danh mục hành chính; không thuộc ngành nào; `address` đã chạy trên hai database.
- **Module dùng:** `customers` (ngay); `orders`, `inventory` (sau).
- **Tạm thời trong module:** `customers` dùng thẳng `autoxide_address::api` và chép mã, tên vào địa chỉ, nên API đổi thì chỉ sửa `addresses.rs`; test có danh mục giả riêng (`tests/units.rs`).
- **Ngày ghi / báo điều phối:** 26/12/2026

### Đồ thử ổn định: xuất và xoá dữ liệu của một người, tạo người phải xác nhận lại đăng nhập

- **Cần gì:** (1) `TestApp` xuất / xoá dữ liệu cá nhân qua đúng các sổ mà core hỏi (`PersonalData`, `SubjectData`): nay phải đi qua `TestApp::modules` (`unstable`), còn
  `personal_data_modules` / `subject_data_modules` chỉ nói tên module; (2) tạo `Principal` đăng nhập đã lâu ở khách có đánh dấu permission nhạy cảm (nay
  là `unstable::access::StepUp`); (3) lùi rồi nâng lại vài migration trên database đang có dữ liệu (nay là `unstable::migration::Migrator`).
- **Vì sao chung:** module nào giữ dữ liệu người, có lệnh nhạy cảm hay có bước dữ liệu trong migration đều phải thử; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** mọi module đang có (ngay); mọi module sau.
- **Tạm thời trong module:** chỉ test dùng, trong khối `#[cfg(test)] mod … {}`; feature `unstable` của `autoxide-testkit` chỉ ở `[dev-dependencies]`.
- **Ngày ghi / báo điều phối:** 24/12/2026

### Điều kiện khớp chữ dùng chỉ mục được trong câu con

- **Cần gì:** `TextSearch::matches` (core 0.6.0) dùng chỉ mục trên SQLite khi đứng thẳng trong câu đọc bảng có chữ. Khi bảng có chữ nằm trong câu con
  (`EXISTS`: bản dịch của một sản phẩm, một bài) thì SQLite vẫn đọc từng dòng chữ. Cần một dạng cho câu con, vd danh sách khoá của dòng khớp.
- **Vì sao chung:** bản ghi nhiều ngôn ngữ nào cũng để chữ ở bảng con; không thuộc ngành nào; PostgreSQL không bị.
- **Module dùng:** `catalog` (ngay); `content` (sau).
- **Tạm thời trong module:** sắp theo giá hay ngày thì `catalog` ghép `LIKE '% từ%'` cùng luật (`search::matching`).
- **Ngày ghi / báo điều phối:** 24/12/2026

### Nhóm dòng phải ghi cùng nhau trong khung nhập

- **Cần gì:** `ImportHandler` khai khoá nhóm của một dòng (vd `fn group(&self, row: &Self::Row) -> Option<String>`); các dòng cùng nhóm luôn ở cùng một lượt ghi, một dòng trong nhóm bị từ chối thì cả nhóm không ghi, và chạy thử đưa cả nhóm.
- **Vì sao chung:** file nào có nhiều dòng tả MỘT việc cũng cần (các lô của một mặt hàng, các vế của một bút toán); không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `inventory` (ngay: kiểm kê nhiều lô của một mặt hàng); `finance` (sau: bút toán nhiều dòng).
- **Tạm thời trong module:** xét theo lượt 200 dòng của core; dòng bị từ chối thì nhập lại với cột `take_held`.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Hỏi một lần nhiều đơn vị có đang khoá không

- **Cần gì:** `OrgTree::ensure_writable_unlocked` cho nhiều nút trong một câu truy vấn, vd `OrgTree::writable_of(db, tenant, &[OrgId]) -> HashSet<OrgId>` (nút có mọi nút trên đều đang mở).
- **Vì sao chung:** module nào gom dữ liệu của nhiều đơn vị cho một câu trả lời cũng phải bỏ đơn vị đang khoá; không thuộc ngành nào; `OrgTree::ancestors_of` đã làm vậy cho nút trên.
- **Module dùng:** `inventory` (ngay: kho nào bán được); `orders` (sau).
- **Tạm thời trong module:** hỏi từng nút có kho (`warehouses.rs`, `usable`): số câu theo số đơn vị có kho phục vụ, không theo số hàng.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Dựng lại người làm từ event, giữ dấu MCP

- **Cần gì:** dựng `Principal` không quyền từ `&Actor` (`user_id`, API key, đường vào, loại, `via_mcp`), vd `Principal::from_event(&Actor)`; hay `Attachments::detach` nhận `Actor` như `RecordFiles` đã nhận.
  Nay chỉ kernel đặt được `via_mcp` lên `Principal`.
- **Vì sao chung:** module nào làm nốt việc sau event (gỡ file) cũng phải nói đúng ai làm trong nhật ký; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `content`, `catalog` (ngay).
- **Tạm thời trong module:** `modules_common::caller::doer` ghi lệnh của một người đi qua MCP là loại `agent`, thay cho dấu `via: "mcp"`.
- **Ngày ghi / báo điều phối:** 25/12/2026

### Luật `mcp-parity` và hàm đọc `version` cho module ngoài repo core

- **Cần gì:** (1) `cargo autoxide check` (hay một hàm của testkit) kiểm: endpoint nhận `If-Match` thì tool cùng việc nhận `version`, endpoint chờ duyệt thì tool cũng chờ duyệt; nay chỉ `cargo xtask check` của core có luật này.
  (2) `version::{text, expected, require}` ra hạng ổn định, nay ở `unstable`.
- **Vì sao chung:** luật áp cho mọi module có tool MCP; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** mọi module (ngay).
- **Tạm thời trong module:** `server/tests/mcp.rs` kiểm luật đó cho mọi module; mỗi module tự đọc `version` bằng `IfMatch::from_value`.
- **Ngày ghi / báo điều phối:** 25/12/2026

### Khai trường nội dung ở hạng ổn định

- **Cần gì:** đưa `unstable::content` (`ContentKind`, `ContentField`, `ContentSource`, `ContentRecord`, `ContentText`, `Want`, `ContentChecker`, `Verdict`…, và `Contents` cho bộ quét), `Manifest::unstable(…).content`, cùng `TestApp::undeclared_content`,
  `unloaded_content` ra hạng ổn định.
- **Vì sao chung:** luật "sáu thứ" bắt mọi module khai, nên mọi module phải bật feature `unstable` cho mã chạy thật; khi đó trình biên dịch không còn chặn thứ thử nghiệm nào khác. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** cả sáu module (ngay); mọi module sau.
- **Tạm thời trong module:** dùng bản thử nghiệm, chỉ phần này (`DECISIONS.md`, mục Cách làm).
- **Ngày ghi / báo điều phối:** 26/12/2026

### Khung xuất chặn công thức sau dấu `;` trong một ô

- **Cần gì:** ô chữ của khung xuất có đoạn sau `;`, tab hay xuống dòng chạy như công thức thì cũng được thêm `'`, và khung nhập gỡ đúng các dấu đó. Nay core chỉ chặn ở đầu ô và dặn mở file bằng dấu phẩy, nhưng Excel cài tiếng Việt mặc định tách cột ở `;`.
- **Vì sao chung:** bộ xuất nào có chữ người dùng gõ cũng gặp, kể cả của core; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog`, `content` (ngay); mọi module có exporter.
- **Tạm thời trong module:** `modules_common::csv::exported` lúc xuất; `catalog` gỡ ở `transfers/cells.rs`, `content` gỡ khi đọc file.
- **Ngày ghi / báo điều phối:** 26/12/2026

## Core đã có, module chưa dùng

Ghi lý do ở đây; module chuyển sang rồi thì xoá mục.

- **Khung xuất** (`Manifest::exporters`): `catalog`, `content`, `moderation` đã dùng. `engage` không dùng vì file là dữ liệu cá nhân (`DECISIONS.md`).
- **Kết luận của bộ quét** (`Contents::conclude`, `ContentSource::concluded`): chưa module nào làm gì với kết luận (`DECISIONS.md`, mục Module `moderation`).
- **Giữ file làm chứng cứ** (`RecordFiles::hold_evidence…`): giữ thêm bản sao của file mà chưa có chỗ xem lại nó và chưa có hạn huỷ thì chỉ là giữ thêm dữ liệu, có khi là dữ liệu cá nhân.
  Dùng khi sổ lệnh ẩn và bản đã đăng có endpoint đọc file được giữ và ngày hết hạn. Tới lúc đó sổ chỉ giữ ID file.

## Theo dõi

Chưa đủ điều kiện, ghi lại để khi có module thứ hai thì xét lại.

### Thẻ / phân loại dùng chung

- **Cần gì:** phân loại có cây (chuyên mục) và phẳng (thẻ), tên / slug theo ngôn ngữ, gắn vào bản ghi của module bất kỳ
  qua ID, chặn vòng và giới hạn độ sâu.
- **Vì sao chung:** không chứa khái niệm ngành; `catalog` (danh mục sản phẩm, nhãn) sau này có thể cần đúng cơ chế này.
  Chưa đủ điều kiện (2): hiện chỉ `content` cần.
- **Module dùng:** `content` (ngay, trong `terms.rs`), `catalog` (có thể, sau).
- **Tạm thời trong module:** `content` tự giữ bảng `content_term*`; khi `catalog` bắt đầu thì xét có đưa lên core hay chép.
- **Ngày ghi / báo điều phối:** 21/12/2026
