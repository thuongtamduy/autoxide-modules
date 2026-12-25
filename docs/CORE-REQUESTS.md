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

### Đồ thử ổn định: xuất và xoá dữ liệu của một người, tạo người phải xác nhận lại đăng nhập

- **Cần gì:** (1) `TestApp` xuất / xoá dữ liệu cá nhân qua đúng các sổ mà core hỏi (`PersonalData`, `SubjectData`): nay phải đi qua `TestApp::modules` (`unstable`), còn
  `personal_data_modules` / `subject_data_modules` chỉ nói tên module; (2) tạo `Principal` đăng nhập đã lâu ở khách có đánh dấu permission nhạy cảm (nay
  là `unstable::access::StepUp`); (3) lùi rồi nâng lại vài migration trên database đang có dữ liệu (nay là `unstable::migration::Migrator`).
- **Vì sao chung:** module nào giữ dữ liệu người, có lệnh nhạy cảm hay có bước dữ liệu trong migration đều phải thử; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** cả năm module đang có (ngay); mọi module sau.
- **Tạm thời trong module:** chỉ test dùng, trong khối `#[cfg(test)] mod … {}`; feature `unstable` của `autoxide-testkit` chỉ ở `[dev-dependencies]`.
- **Ngày ghi / báo điều phối:** 24/12/2026

### Điều kiện khớp chữ dùng chỉ mục được trong câu con

- **Cần gì:** `TextSearch::matches` (core 0.6.0) dùng chỉ mục trên SQLite khi đứng thẳng trong câu đọc bảng có chữ. Khi bảng có chữ nằm trong câu con
  (`EXISTS`: bản dịch của một sản phẩm, một bài) thì SQLite vẫn đọc từng dòng chữ. Cần một dạng cho câu con, vd danh sách khoá của dòng khớp.
- **Vì sao chung:** bản ghi nhiều ngôn ngữ nào cũng để chữ ở bảng con; không thuộc ngành nào; PostgreSQL không bị.
- **Module dùng:** `catalog` (ngay); `content` (sau).
- **Tạm thời trong module:** sắp theo giá hay ngày thì `catalog` ghép `LIKE '% từ%'` cùng luật (`search::matching`).
- **Ngày ghi / báo điều phối:** 24/12/2026

### Bộ lọc cho khung xuất

- **Cần gì:** `Exporter` khai tham số lọc (tên, kiểu, mô tả), `POST /kernel/exports` và tool `create_export` nhận và kiểm chúng, `ExportContext` đưa lại cho module; lượt xuất cho xem đã lọc gì.
  Ít nhất: chọn đơn vị (`org_id`, `scope`) như tìm kiếm chung và số liệu tổng quan đã có.
- **Vì sao chung:** module nào có nhiều dòng cũng cần xuất một phần (một chi nhánh, một trạng thái, một khoảng ngày); không thuộc ngành nào; không phụ thuộc database. Chia file bằng bộ lọc cũng là cách duy nhất
  người dùng tự làm được khi quá `AUTOXIDE_EXPORT_MAX_ROWS`, và để file không quá trần của lượt nhập.
- **Module dùng:** `catalog` (ngay: đơn vị, trạng thái, thương hiệu, danh mục kèm danh mục con); `content` (ngay: ngôn ngữ, trạng thái, đơn vị, ngày); `engage` (sau).
- **Tạm thời trong module:** `catalog` giữ phần xuất của mình (`transfers/export.rs`, `files.rs`), `content` giữ `sheets/export.rs`; chuyển hẳn sang khung của core khi có bộ lọc, không chạy hai đường.
- **Ngày ghi / báo điều phối:** 24/12/2026

## Core đã có, module chưa dùng

Ghi lý do ở đây; module chuyển sang rồi thì xoá mục.

- **Nguồn tìm kiếm chung** (`autoxide_kernel::find::FinderSource`), **số liệu tổng quan** (`autoxide_kernel::figures::FigureSource`) và **khung xuất** (`Manifest::exporters`): bản core 0.6.0 mới
  đưa ra hạng ổn định. Cả năm module đã dùng tìm kiếm và số liệu ở chỗ mình cần; `moderation` dùng khung xuất. `content`, `catalog` chưa dùng khung xuất vì khung chưa nhận bộ lọc: xuất file bằng cách của mình
  (`modules/catalog/src/transfers/`, `modules_common::csv`). `engage` không dùng khung xuất vì file là dữ liệu cá nhân (`DECISIONS.md`).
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
