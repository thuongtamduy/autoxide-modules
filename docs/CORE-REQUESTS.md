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

### Đồ thử ổn định: nâng đúng một migration, và phần khai trường nội dung của app

- **Cần gì:** (1) `TestApp` chạy đúng một migration đang chờ (hay `n` bước), như `migrate_down` đã nhận số bước: `migrate_up` chỉ chạy hết mọi bước, nên bài thử từng bước lùi – nâng – lùi trên dữ liệu thật phải gọi `unstable::migration::Migrator::up_where`;
  (2) `TestApp` đưa `Contents` của app: phần khai nội dung đã ổn định, mà test muốn nạp thử một bản ghi, hỏi phần được ra ngoài hay ai được xem thì phải đi qua `TestApp::modules` (`unstable`).
- **Vì sao chung:** module nào có migration sửa dữ liệu, hay khai trường nội dung, cũng phải thử hai việc này; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** (1) `content` (ngay); (2) mọi module có khai nội dung (ngay).
- **Tạm thời trong module:** chỉ test dùng, qua feature `unstable` của `autoxide-testkit` ở `[dev-dependencies]`.
- **Ngày ghi / báo điều phối:** 24/12/2026, thu hẹp 31/12/2026 (core 0.11.0 đã có phần xuất và xoá dữ liệu của một người, lùi và nâng lại migration, người đăng nhập đã lâu)

### Duyệt được lệnh `allowed_while_read_only` khi khách đang chỉ đọc

- **Cần gì:** `POST /kernel/approvals/{id}/approve` (và từ chối) chạy được khi khách chỉ đọc, ít nhất với yêu cầu của lệnh có dấu `allowed_while_read_only`. Nay lệnh đó xin duyệt được mà bấm duyệt thì `tenant_read_only`.
- **Vì sao chung:** hai dấu này của core dùng chung một tool thì dấu sau mất tác dụng; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `content`, `catalog` (ngay: gỡ ẩn).
- **Tạm thời trong module:** lúc khách chỉ đọc thì người gỡ ẩn làm ở REST.
- **Ngày ghi / báo điều phối:** 31/12/2026

### Mở bản sạch của file theo bản ghi đang giữ nó

- **Cần gì:** `Attachments::open_cleaned(tenant, record, file_id)`: như `Attachments::open`, nhưng ảnh không kèm thông tin trong ảnh, như `Files::open_cleaned`.
- **Vì sao chung:** `Files::open_cleaned` cần một người xem được file, mà việc gửi file ra ngoài thường nằm trong job, không có người gọi; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `moderation` (ngay: ảnh cho AI xem); module sau gửi file của bản ghi cho đối tác.
- **Tạm thời trong module:** `moderation` mở qua `Attachments` để biết ảnh gắn vào đúng bản ghi, rồi đọc bản sạch bằng quyền `files.manage` của riêng job.
- **Ngày ghi / báo điều phối:** 31/12/2026

## Core đã có, module chưa dùng

Ghi lý do ở đây; module chuyển sang rồi thì xoá mục.

- **Khung xuất** (`Manifest::exporters`): `catalog`, `content`, `inventory`, `moderation` đã dùng. `engage` không dùng vì file là dữ liệu cá nhân (`DECISIONS.md`).
- **Nhóm dòng ghi cùng nhau** (`Importer::grouped_by`, `ImportHandler::check_group`): `inventory` chưa dùng cho kiểm kê nhiều lô của một mặt hàng; nay vẫn xét theo lượt 200 dòng, dòng bị từ chối thì nhập lại với cột `take_held`.
- **Hỏi một lần nhiều nút có đang khoá không** (`OrgTree::frozen_among`): `inventory` (`warehouses.rs`, `usable`) còn hỏi từng nút có kho.
- **Header riêng cho CORS** (`Manifest::cors_request_headers`): `orders` vẫn nhận khoá giỏ và khoá mở đơn trong thân request. Đổi sang header là đổi hợp đồng với website đang viết, và thân request thì không vào log của máy chủ trung gian.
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
